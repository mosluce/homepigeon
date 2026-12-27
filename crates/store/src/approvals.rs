//! Permission requests. Each is decided once, and only by the owner; a
//! request that nobody can decide any more is `void`, which means no.

use std::time::SystemTime;

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, Decision},
    channel::{ChannelId, ChatId},
    sensitive::Sensitive,
};
use rusqlite::{Connection, params};

use crate::{Result, Store, events::mark_handled, runs::is_running, unix_millis};

/// What the owner allowed beyond a single request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Run,
    Hour,
    /// Everything, until the owner turns it off in the console.
    Yolo,
}

impl Grant {
    fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Hour => "hour",
            Self::Yolo => "yolo",
        }
    }
}

/// A request that waits for the owner.
#[derive(Debug)]
pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub run: i64,
    /// Which one of its run this is, from 1.
    pub number: u32,
    /// The name of the agent that asks.
    pub agent: Option<String>,
    pub channel: ChannelId,
    pub chat: ChatId,
}

impl Store {
    /// Lets the agent do everything without asking, or no longer. Returns
    /// `false` if there is no such agent. Once it is off, nothing more is
    /// allowed as [`Grant::Yolo`].
    pub fn set_yolo(&self, agent: i64, on: bool) -> Result<bool> {
        let changed = self.connection().execute(
            "UPDATE agents SET yolo = ?2 WHERE id = ?1",
            params![agent, on],
        )?;
        Ok(changed > 0)
    }

    /// Returns whether the owner can be asked. They cannot if the run ended.
    pub fn add_approval(&self, run: i64, request: &ApprovalRequest) -> Result<bool> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !is_running(&transaction, run)? {
            return Ok(false);
        }
        transaction.execute(
            "INSERT INTO approvals (id, run_id, tool, input, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                request.id.as_str(),
                run,
                request.tool,
                request.input.expose(),
                unix_millis(SystemTime::now())
            ],
        )?;
        transaction.commit()?;
        Ok(true)
    }

    /// Adds a request that is allowed without asking. Returns `false` if the
    /// run ended, or the yolo mode of its agent is off and `grant` needs it.
    /// Then it is not allowed.
    pub fn add_granted(&self, run: i64, request: &ApprovalRequest, grant: Grant) -> Result<bool> {
        // One statement, so that it never shows up as pending.
        let added = self.connection().execute(
            "INSERT INTO approvals (id, run_id, tool, input, state, granted, created_at, decided_at)
             SELECT ?1, id, ?3, ?4, 'allowed', ?5, ?6, ?6
             FROM runs WHERE id = ?2 AND state = 'running'
                 AND (?5 <> 'yolo' OR agent_id IN (SELECT id FROM agents WHERE yolo))",
            params![
                request.id.as_str(),
                run,
                request.tool,
                request.input.expose(),
                grant.as_str(),
                unix_millis(SystemTime::now())
            ],
        )?;
        Ok(added > 0)
    }

    /// Allows a request that waits. Returns `false` if it was already decided,
    /// which then stands, or the yolo mode is off and `grant` needs it.
    pub fn grant_pending(&self, id: &ApprovalId, grant: Grant) -> Result<bool> {
        let granted = self.connection().execute(
            "UPDATE approvals SET state = 'allowed', granted = ?2, decided_at = ?3
             WHERE id = ?1 AND state = 'pending'
                 AND (?2 <> 'yolo' OR run_id IN (SELECT runs.id FROM runs
                      JOIN agents ON agents.id = runs.agent_id WHERE agents.yolo))",
            params![id.as_str(), grant.as_str(), unix_millis(SystemTime::now())],
        )?;
        Ok(granted > 0)
    }

    /// How many requests of the run were allowed without asking.
    pub fn granted_in(&self, run: i64) -> Result<u32> {
        Ok(self.connection().query_row(
            "SELECT count(*) FROM approvals WHERE run_id = ?1 AND granted IS NOT NULL",
            [run],
            |row| row.get(0),
        )?)
    }

    /// Of one channel, the oldest first.
    pub fn pending_approvals(&self, channel: &ChannelId) -> Result<Vec<PendingApproval>> {
        self.pending(Some(channel))
    }

    /// Of every channel, for the local console.
    pub fn all_pending_approvals(&self) -> Result<Vec<PendingApproval>> {
        self.pending(None)
    }

    fn pending(&self, channel: Option<&ChannelId>) -> Result<Vec<PendingApproval>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(
            "SELECT approvals.id, tool, input, runs.id, channel_id, chat_id, agents.name,
                    (SELECT count(*) FROM approvals AS earlier
                     WHERE earlier.run_id = runs.id AND earlier.rowid <= approvals.rowid)
             FROM approvals JOIN runs ON runs.id = run_id
                            LEFT JOIN agents ON agents.id = runs.agent_id
             WHERE approvals.state = 'pending' AND (?1 IS NULL OR channel_id = ?1)
             ORDER BY approvals.rowid",
        )?;
        let rows = query.query_map([channel.map(ChannelId::as_str)], |row| {
            Ok(PendingApproval {
                request: ApprovalRequest {
                    id: ApprovalId::new(row.get::<_, String>(0)?),
                    tool: row.get(1)?,
                    input: Sensitive::new(row.get::<_, Option<String>>(2)?.unwrap_or_default()),
                },
                run: row.get(3)?,
                channel: ChannelId::new(row.get::<_, String>(4)?),
                chat: ChatId::new(row.get::<_, String>(5)?),
                agent: row.get(6)?,
                number: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// `None` while the request is pending.
    pub fn approval_decision(&self, id: &ApprovalId) -> Result<Option<Decision>> {
        let state: String = self.connection().query_row(
            "SELECT state FROM approvals WHERE id = ?1",
            [id.as_str()],
            |row| row.get(0),
        )?;
        Ok(match state.as_str() {
            "pending" => None,
            "allowed" => Some(Decision::Allow),
            "timed_out" => Some(Decision::TimedOut),
            _ => Some(Decision::Deny),
        })
    }

    /// For the local console and for time-outs. Returns `false` if the
    /// request is not one of this channel, or was already decided, which then
    /// stands.
    pub fn decide_approval(
        &self,
        channel: &ChannelId,
        id: &ApprovalId,
        decision: Decision,
    ) -> Result<bool> {
        let from = From::Console(channel);
        Ok(decide(&self.connection(), id, decision, from)?)
    }

    /// Handles a tap on a request's button. Only requests from the chat that
    /// the tap came from count, and `gone` is answered if this one cannot be
    /// decided any more. Returns whether this tap decided it.
    pub fn tap_approval(
        &self,
        event: i64,
        id: &ApprovalId,
        decision: Decision,
        gone: &str,
    ) -> Result<bool> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !mark_handled(&transaction, event)? {
            return Ok(false);
        }
        let decided = decide(&transaction, id, decision, From::Tap(event))?;
        if !decided {
            transaction.execute(
                "INSERT INTO outbox (channel_id, chat_id, body, created_at)
                 SELECT channel_id, chat_id, ?2, ?3 FROM events WHERE id = ?1",
                params![event, gone, unix_millis(SystemTime::now())],
            )?;
        }
        transaction.commit()?;
        Ok(decided)
    }

    /// Handles a request to stop: from here on nothing can be approved in its
    /// channel. Returns whether the event still was to be handled.
    pub fn stop_requested(&self, event: i64) -> Result<bool> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !mark_handled(&transaction, event)? {
            return Ok(false);
        }
        let channel: String = transaction.query_row(
            "SELECT channel_id FROM events WHERE id = ?1",
            [event],
            |row| row.get(0),
        )?;
        void_pending(&transaction, &channel)?;
        transaction.commit()?;
        Ok(true)
    }

    /// For the local console: like [`Self::stop_requested`], without an event.
    pub fn void_approvals(&self, channel: &ChannelId) -> Result<()> {
        Ok(void_pending(&self.connection(), channel.as_str())?)
    }
}

pub(crate) fn void_pending(connection: &Connection, channel: &str) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE approvals SET state = 'void', decided_at = ?2 WHERE state = 'pending'
         AND run_id IN (SELECT id FROM runs WHERE channel_id = ?1)",
        params![channel, unix_millis(SystemTime::now())],
    )?;
    Ok(())
}

/// Where a decision comes from, which limits the requests that it can be about.
enum From<'a> {
    Console(&'a ChannelId),
    /// Holds the event. Counts only in the same chat.
    Tap(i64),
}

fn decide(
    connection: &Connection,
    id: &ApprovalId,
    decision: Decision,
    from: From<'_>,
) -> rusqlite::Result<bool> {
    let state = match decision {
        Decision::Allow => "allowed",
        Decision::Deny => "denied",
        Decision::TimedOut => "timed_out",
    };
    let (channel, tap) = match from {
        From::Console(channel) => (Some(channel.as_str()), None),
        From::Tap(event) => (None, Some(event)),
    };
    let decided = connection.execute(
        "UPDATE approvals SET state = ?2, decided_at = ?3
         WHERE id = ?1 AND state = 'pending'
           AND (EXISTS (SELECT 1 FROM runs
                        WHERE runs.id = approvals.run_id AND runs.channel_id = ?4)
                OR EXISTS (SELECT 1 FROM runs JOIN events USING (channel_id, chat_id)
                           WHERE runs.id = approvals.run_id AND events.id = ?5))",
        params![
            id.as_str(),
            state,
            unix_millis(SystemTime::now()),
            channel,
            tap
        ],
    )?;
    Ok(decided > 0)
}
