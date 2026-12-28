//! Agent runs and the conversations they continue.

use std::{path::PathBuf, time::SystemTime};

use homepigeon_core::{
    agent::{SessionId, ToolServer},
    channel::{ChannelId, ChatId},
    sensitive::Sensitive,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{AgentProfile, Result, Store, agents, unix_millis};

/// Takes the run's id, the text and the time.
pub(crate) const ADD_RUN_MESSAGE: &str = "
    INSERT INTO outbox (run_id, channel_id, chat_id, body, created_at)
    SELECT id, channel_id, chat_id, ?2, ?3 FROM runs WHERE id = ?1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedSession {
    pub id: SessionId,
    /// Agents keep conversations per directory.
    pub working_dir: PathBuf,
}

#[derive(Debug)]
pub struct StartedRun {
    pub id: i64,
    pub channel: ChannelId,
    pub chat: ChatId,
    pub prompt: Sensitive<String>,
    /// What this chat talked about before.
    pub session: Option<SavedSession>,
    /// `None` if none was set up.
    pub agent: Option<AgentProfile>,
    /// The owner does not know yet that this agent took over from another
    /// one: how many runs that stopped.
    pub took_over: Option<u32>,
    /// The same, if the agent is no other one but sees less than before.
    pub narrowed: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEnd {
    Succeeded,
    Failed,
    /// By the owner.
    Stopped,
    /// Because the broker ended.
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Workload {
    pub queued: u32,
    /// The latest run that is queued or running.
    pub unfinished: Option<i64>,
    /// Permission requests that wait for the owner.
    pub approvals: u32,
}

impl Store {
    /// Starts the run of the channel that has waited longest. Must not be
    /// called while another one is running there.
    pub fn start_next_run(&self, channel: &ChannelId) -> Result<Option<StartedRun>> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let mut next = transaction
            .query_row(
                "SELECT runs.id, runs.channel_id, runs.chat_id, events.body,
                        sessions.session_id, sessions.working_dir,
                        runs.agent_id, channel_agents.stopped_runs, channel_agents.narrowed
                 FROM runs
                 JOIN events ON events.id = runs.event_id
                 LEFT JOIN sessions ON sessions.channel_id = runs.channel_id
                                   AND sessions.chat_id = runs.chat_id
                 LEFT JOIN channel_agents ON channel_agents.channel_id = runs.channel_id
                                         AND channel_agents.agent_id = runs.agent_id
                 WHERE runs.state = 'queued' AND runs.channel_id = ?1
                 ORDER BY runs.id LIMIT 1",
                [channel.as_str()],
                |row| {
                    let session: Option<String> = row.get(4)?;
                    let working_dir: Option<String> = row.get(5)?;
                    let agent: Option<i64> = row.get(6)?;
                    let stopped: Option<u32> = row.get(7)?;
                    let narrowed = row.get::<_, Option<bool>>(8)?.unwrap_or_default();
                    let run = StartedRun {
                        id: row.get(0)?,
                        channel: ChannelId::new(row.get::<_, String>(1)?),
                        chat: ChatId::new(row.get::<_, String>(2)?),
                        prompt: Sensitive::new(
                            row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        ),
                        session: session.zip(working_dir).map(|(id, dir)| SavedSession {
                            id: SessionId::new(id),
                            working_dir: dir.into(),
                        }),
                        agent: None,
                        took_over: stopped.filter(|_| !narrowed),
                        narrowed: stopped.filter(|_| narrowed),
                    };
                    Ok((run, agent))
                },
            )
            .optional()?;
        if let Some((run, agent)) = &mut next {
            if let Some(agent) = *agent {
                run.agent = agents::find(&transaction, agent)?;
            }
            transaction.execute(
                "UPDATE runs SET state = 'running', started_at = ?2 WHERE id = ?1",
                params![run.id, unix_millis(SystemTime::now())],
            )?;
            // It need not be told any more that it is waiting.
            transaction.execute(
                "DELETE FROM outbox WHERE run_id = ?1 AND state = 'pending'",
                [run.id],
            )?;
        }
        transaction.commit()?;
        Ok(next.map(|(run, _)| run))
    }

    /// Whether the run is still wanted. It is not after its owner left.
    pub fn is_running(&self, run: i64) -> Result<bool> {
        Ok(is_running(&self.connection(), run)?)
    }

    /// Makes later messages in the run's chat continue `session`, and records
    /// which tool servers were `missing`. Does nothing if the run has ended.
    pub fn set_run_session(
        &self,
        run: i64,
        session: &SavedSession,
        missing: &[ToolServer],
    ) -> Result<()> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !is_running(&transaction, run)? {
            return Ok(());
        }
        transaction.execute(
            "UPDATE runs SET session_id = ?2 WHERE id = ?1",
            params![run, session.id.as_str()],
        )?;
        transaction.execute(
            "INSERT OR REPLACE INTO sessions
                 (channel_id, chat_id, session_id, working_dir, updated_at)
             SELECT channel_id, chat_id, ?2, ?3, ?4 FROM runs WHERE id = ?1",
            params![
                run,
                session.id.as_str(),
                session.working_dir.to_string_lossy(),
                unix_millis(SystemTime::now())
            ],
        )?;
        for server in missing {
            transaction.execute(
                "INSERT OR REPLACE INTO run_tool_servers (run_id, name, status)
                 VALUES (?1, ?2, ?3)",
                params![run, server.name, server.status],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Ends a run and leaves `message` in the outbox in one step. Returns
    /// `false`, saving nothing, if the run had already been ended.
    pub fn finish_run(&self, run: i64, end: RunEnd, message: &str) -> Result<bool> {
        let (state, error) = match end {
            RunEnd::Succeeded => ("succeeded", None),
            RunEnd::Failed => ("failed", Some(message)),
            RunEnd::Stopped => ("stopped", None),
            RunEnd::Interrupted => ("interrupted", None),
        };
        let now = unix_millis(SystemTime::now());
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let ended = transaction.execute(
            "UPDATE runs SET state = ?2, error = ?3, finished_at = ?4
             WHERE id = ?1 AND state = 'running'",
            params![run, state, error, now],
        )?;
        if ended == 0 {
            return Ok(false);
        }
        transaction.execute(
            "UPDATE approvals SET state = 'void', decided_at = ?2
             WHERE run_id = ?1 AND state = 'pending'",
            params![run, now],
        )?;
        transaction.execute(ADD_RUN_MESSAGE, params![run, message, now])?;
        if end != RunEnd::Interrupted {
            // The message told that its agent took over.
            transaction.execute(
                "UPDATE channel_agents SET stopped_runs = NULL, narrowed = 0
                 WHERE (channel_id, agent_id) IN
                       (SELECT channel_id, agent_id FROM runs WHERE id = ?1)",
                [run],
            )?;
        }
        transaction.commit()?;
        Ok(true)
    }

    /// Call once at startup. Ends the run of the channel that a crash cut off,
    /// since running it again could repeat what it did. Returns the number of
    /// such runs.
    pub fn interrupt_running(&self, channel: &ChannelId, notice: &str) -> Result<usize> {
        let running: Option<i64> = self
            .connection()
            .query_row(
                "SELECT id FROM runs WHERE state = 'running' AND channel_id = ?1",
                [channel.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        match running {
            Some(run) => Ok(self.finish_run(run, RunEnd::Interrupted, notice)?.into()),
            None => Ok(0),
        }
    }

    /// Makes the next message in a chat start a new conversation.
    pub fn clear_session(&self, channel: &ChannelId, chat: &ChatId) -> Result<()> {
        self.connection().execute(
            "DELETE FROM sessions WHERE channel_id = ?1 AND chat_id = ?2",
            params![channel.as_str(), chat.as_str()],
        )?;
        Ok(())
    }

    pub fn workload(&self, channel: &ChannelId) -> Result<Workload> {
        Ok(self.connection().query_row(
            "SELECT (SELECT count(*) FROM runs WHERE state = 'queued' AND channel_id = ?1),
                    (SELECT count(*) FROM approvals JOIN runs ON runs.id = run_id
                     WHERE approvals.state = 'pending' AND channel_id = ?1),
                    (SELECT max(id) FROM runs
                     WHERE state IN ('queued', 'running') AND channel_id = ?1)",
            [channel.as_str()],
            |row| {
                Ok(Workload {
                    queued: row.get(0)?,
                    approvals: row.get(1)?,
                    unfinished: row.get(2)?,
                })
            },
        )?)
    }
}

pub(crate) fn is_running(connection: &Connection, run: i64) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM runs WHERE id = ?1 AND state = 'running')",
        [run],
        |row| row.get(0),
    )
}
