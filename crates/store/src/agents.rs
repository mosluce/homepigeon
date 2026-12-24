//! The agents that the owner set up, and which one answers in a channel.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use homepigeon_core::channel::ChannelId;
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, params};

use crate::{Result, Store, unix_millis};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub id: i64,
    pub name: String,
    /// The program that does the work, for example `claude`.
    pub kind: String,
    pub working_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Saved {
    /// Holds the id.
    Done(i64),
    NameTaken,
    /// There is no such agent any more.
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    Removed,
    /// It answers in a channel.
    InUse,
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Holds how many runs of the agent before were stopped.
    Changed(u32),
    /// It already is the one.
    Same,
    /// Nothing was changed, because this many runs would be stopped.
    WouldStop(u32),
    Gone,
}

const SELECT: &str = "SELECT id, name, kind, working_dir FROM agents";

impl Store {
    /// The oldest first.
    pub fn agents(&self) -> Result<Vec<AgentProfile>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(&format!("{SELECT} ORDER BY id"))?;
        Ok(query.query_map([], read)?.collect::<Result<_, _>>()?)
    }

    pub fn agent(&self, id: i64) -> Result<Option<AgentProfile>> {
        Ok(self
            .connection()
            .query_row(&format!("{SELECT} WHERE id = ?1"), [id], read)
            .optional()?)
    }

    /// The one that answers in the channel.
    pub fn channel_agent(&self, channel: &ChannelId) -> Result<Option<AgentProfile>> {
        Ok(self
            .connection()
            .query_row(
                &format!(
                    "{SELECT} WHERE id = (SELECT agent_id FROM channel_agents WHERE channel_id = ?1)"
                ),
                [channel.as_str()],
                read,
            )
            .optional()?)
    }

    /// Adds an agent. With `first_for`, it also answers in that channel,
    /// unless another one does already.
    pub fn add_agent(
        &self,
        name: &str,
        kind: &str,
        working_dir: &Path,
        first_for: Option<&ChannelId>,
    ) -> Result<Saved> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let added = transaction.execute(
            "INSERT INTO agents (name, kind, working_dir, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                name,
                kind,
                working_dir.to_string_lossy(),
                unix_millis(SystemTime::now())
            ],
        );
        if is_taken(&added) {
            return Ok(Saved::NameTaken);
        }
        added?;
        let id = transaction.last_insert_rowid();
        if let Some(channel) = first_for {
            transaction.execute(
                "INSERT INTO channel_agents (channel_id, agent_id) VALUES (?1, ?2)
                 ON CONFLICT (channel_id) DO NOTHING",
                params![channel.as_str(), id],
            )?;
        }
        transaction.commit()?;
        Ok(Saved::Done(id))
    }

    /// A run that has started stays in the directory it started in.
    pub fn change_agent(&self, id: i64, name: &str, working_dir: &Path) -> Result<Saved> {
        let changed = self.connection().execute(
            "UPDATE agents SET name = ?2, working_dir = ?3 WHERE id = ?1",
            params![id, name, working_dir.to_string_lossy()],
        );
        if is_taken(&changed) {
            return Ok(Saved::NameTaken);
        }
        Ok(match changed? {
            0 => Saved::Gone,
            _ => Saved::Done(id),
        })
    }

    /// Its runs stay in the history and keep its name.
    pub fn remove_agent(&self, id: i64) -> Result<Removal> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let in_use: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM channel_agents WHERE agent_id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if in_use {
            return Ok(Removal::InUse);
        }
        transaction.execute(
            "UPDATE runs SET removed_agent = (SELECT name FROM agents WHERE id = ?1)
             WHERE agent_id = ?1",
            [id],
        )?;
        let removed = transaction.execute("DELETE FROM agents WHERE id = ?1", [id])?;
        transaction.commit()?;
        Ok(match removed {
            0 => Removal::Gone,
            _ => Removal::Removed,
        })
    }

    /// Lets another agent answer in the channel. That ends everything the one
    /// before was doing there, except that finished results can still be
    /// collected, and starts a new conversation. If it would stop runs, it
    /// needs `consent`.
    ///
    /// Whoever runs the agent must stop it afterwards, if its run is not
    /// [`Store::is_running`] any more.
    pub fn choose_agent(&self, channel: &ChannelId, id: i64, consent: bool) -> Result<Choice> {
        let channel = channel.as_str();
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let exists: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM agents WHERE id = ?1)",
            [id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(Choice::Gone);
        }
        let before: Option<i64> = transaction
            .query_row(
                "SELECT agent_id FROM channel_agents WHERE channel_id = ?1",
                [channel],
                |row| row.get(0),
            )
            .optional()?;
        if before == Some(id) {
            return Ok(Choice::Same);
        }
        let unfinished = unfinished(&transaction, channel)?;
        if unfinished > 0 && !consent {
            return Ok(Choice::WouldStop(unfinished));
        }
        let now = unix_millis(SystemTime::now());
        transaction.execute(
            "UPDATE approvals SET state = 'void', decided_at = ?2 WHERE state = 'pending'
             AND run_id IN (SELECT id FROM runs WHERE channel_id = ?1)",
            params![channel, now],
        )?;
        // It need not be told any more that they are waiting.
        transaction.execute(
            "DELETE FROM outbox WHERE state = 'pending' AND run_id IN
                 (SELECT id FROM runs WHERE channel_id = ?1 AND finished_at IS NULL)",
            [channel],
        )?;
        transaction.execute(
            "UPDATE runs SET state = 'stopped', finished_at = ?2
             WHERE channel_id = ?1 AND finished_at IS NULL",
            params![channel, now],
        )?;
        transaction.execute("DELETE FROM sessions WHERE channel_id = ?1", [channel])?;
        // What was stopped by an earlier change may not have been told yet.
        transaction.execute(
            "INSERT INTO channel_agents (channel_id, agent_id, stopped_runs) VALUES (?1, ?2, ?3)
             ON CONFLICT (channel_id) DO UPDATE SET agent_id = excluded.agent_id,
                 stopped_runs = coalesce(stopped_runs, 0) + excluded.stopped_runs",
            params![channel, id, unfinished],
        )?;
        transaction.commit()?;
        Ok(Choice::Changed(unfinished))
    }
}

fn unfinished(connection: &Connection, channel: &str) -> rusqlite::Result<u32> {
    connection.query_row(
        "SELECT count(*) FROM runs WHERE channel_id = ?1 AND finished_at IS NULL",
        [channel],
        |row| row.get(0),
    )
}

fn is_taken(result: &rusqlite::Result<usize>) -> bool {
    matches!(result, Err(error) if error.sqlite_error_code() == Some(ErrorCode::ConstraintViolation))
}

fn read(row: &Row<'_>) -> rusqlite::Result<AgentProfile> {
    Ok(AgentProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        working_dir: PathBuf::from(row.get::<_, String>(3)?),
    })
}

#[cfg(test)]
mod tests;
