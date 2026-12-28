//! The agents that the owner set up, and which one answers in a channel.

use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};

use homepigeon_core::{agent::SharedFolder, channel::ChannelId};
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, params};

use crate::{Result, Store, approvals::void_pending, unix_millis};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentProfile {
    pub id: i64,
    pub name: String,
    /// The program that does the work, for example `claude`.
    pub kind: String,
    pub working_dir: PathBuf,
    /// It may do everything without asking.
    pub yolo: bool,
    pub scope: Scope,
}

/// What an agent can see.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// Only its directory and the folders. Otherwise as much as its owner.
    pub sandbox: bool,
    /// In the order of their paths, and each path only once.
    pub folders: Vec<SharedFolder>,
}

impl Scope {
    /// Whether something that `before` allowed is not allowed any more.
    fn is_narrower_than(&self, before: &Self) -> bool {
        let keeps = |old: &SharedFolder| {
            let same = |new: &&SharedFolder| new.path == old.path;
            let new = self.folders.iter().find(same);
            new.is_some_and(|new| new.writable || !old.writable)
        };
        self.sandbox && !(before.sandbox && before.folders.iter().all(keeps))
    }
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

const SELECT: &str = "SELECT id, name, kind, working_dir, yolo, sandbox FROM agents";

impl Store {
    /// The oldest first.
    pub fn agents(&self) -> Result<Vec<AgentProfile>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(&format!("{SELECT} ORDER BY id"))?;
        let mut agents: Vec<_> = query.query_map([], read)?.collect::<Result<_, _>>()?;
        for agent in &mut agents {
            agent.scope.folders = folders(&connection, agent.id)?;
        }
        Ok(agents)
    }

    pub fn agent(&self, id: i64) -> Result<Option<AgentProfile>> {
        Ok(find(&self.connection(), id)?)
    }

    /// The one that answers in the channel.
    pub fn channel_agent(&self, channel: &ChannelId) -> Result<Option<AgentProfile>> {
        let connection = self.connection();
        let id = connection
            .query_row(
                "SELECT agent_id FROM channel_agents WHERE channel_id = ?1",
                [channel.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        match id {
            Some(id) => Ok(find(&connection, id)?),
            None => Ok(None),
        }
    }

    pub fn add_agent(
        &self,
        name: &str,
        kind: &str,
        working_dir: &Path,
        sandbox: bool,
    ) -> Result<Saved> {
        let connection = self.connection();
        let added = connection.execute(
            "INSERT INTO agents (name, kind, working_dir, created_at, sandbox)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                name,
                kind,
                working_dir.to_string_lossy(),
                unix_millis(SystemTime::now()),
                sandbox
            ],
        );
        if is_taken(&added) {
            return Ok(Saved::NameTaken);
        }
        added?;
        Ok(Saved::Done(connection.last_insert_rowid()))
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
        start_over(&transaction, channel)?;
        // What was stopped by an earlier change may not have been told yet.
        transaction.execute(
            "INSERT INTO channel_agents (channel_id, agent_id, stopped_runs) VALUES (?1, ?2, ?3)
             ON CONFLICT (channel_id) DO UPDATE SET agent_id = excluded.agent_id, narrowed = 0,
                 stopped_runs = coalesce(stopped_runs, 0) + excluded.stopped_runs",
            params![channel, id, unfinished],
        )?;
        transaction.commit()?;
        Ok(Choice::Changed(unfinished))
    }

    /// Changes what the agent can see. If that is less than before, everything
    /// it was doing ends in every channel, and new conversations start there,
    /// because the old ones may hold what it must not see any more. If that
    /// would stop runs, it needs `consent`. More only counts for later runs.
    ///
    /// Whoever runs the agent must stop it afterwards, if its run is not
    /// [`Store::is_running`] any more.
    pub fn set_scope(&self, id: i64, scope: &Scope, consent: bool) -> Result<Choice> {
        let mut scope = scope.clone();
        scope.folders.sort_by(|a, b| a.path.cmp(&b.path));
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let Some(agent) = find(&transaction, id)? else {
            return Ok(Choice::Gone);
        };
        if agent.scope == scope {
            return Ok(Choice::Same);
        }
        let mut stopped = 0;
        if scope.is_narrower_than(&agent.scope) {
            let channels: Vec<String> = transaction
                .prepare("SELECT channel_id FROM channel_agents WHERE agent_id = ?1")?
                .query_map([id], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            for channel in &channels {
                let unfinished = unfinished(&transaction, channel)?;
                stopped += unfinished;
                start_over(&transaction, channel)?;
                // That another agent took over says more, if it was not told yet.
                transaction.execute(
                    "UPDATE channel_agents SET narrowed = (stopped_runs IS NULL OR narrowed),
                         stopped_runs = coalesce(stopped_runs, 0) + ?2
                     WHERE channel_id = ?1",
                    params![channel, unfinished],
                )?;
            }
            // Leaving the transaction here undoes all of that.
            if stopped > 0 && !consent {
                return Ok(Choice::WouldStop(stopped));
            }
        }
        transaction.execute(
            "UPDATE agents SET sandbox = ?2 WHERE id = ?1",
            params![id, scope.sandbox],
        )?;
        transaction.execute("DELETE FROM agent_folders WHERE agent_id = ?1", [id])?;
        for folder in &scope.folders {
            transaction.execute(
                "INSERT INTO agent_folders (agent_id, path, writable) VALUES (?1, ?2, ?3)",
                params![id, folder.path.to_string_lossy(), folder.writable],
            )?;
        }
        transaction.commit()?;
        Ok(Choice::Changed(stopped))
    }
}

/// Ends everything that is not finished in the channel, and its conversations.
fn start_over(connection: &Connection, channel: &str) -> rusqlite::Result<()> {
    void_pending(connection, channel)?;
    // It need not be told any more that they are waiting.
    connection.execute(
        "DELETE FROM outbox WHERE state = 'pending' AND run_id IN
             (SELECT id FROM runs WHERE channel_id = ?1 AND finished_at IS NULL)",
        [channel],
    )?;
    connection.execute(
        "UPDATE runs SET state = 'stopped', finished_at = ?2
         WHERE channel_id = ?1 AND finished_at IS NULL",
        params![channel, unix_millis(SystemTime::now())],
    )?;
    connection.execute("DELETE FROM sessions WHERE channel_id = ?1", [channel])?;
    Ok(())
}

pub(crate) fn find(connection: &Connection, id: i64) -> rusqlite::Result<Option<AgentProfile>> {
    let agent = connection
        .query_row(&format!("{SELECT} WHERE id = ?1"), [id], read)
        .optional()?;
    let Some(mut agent) = agent else {
        return Ok(None);
    };
    agent.scope.folders = folders(connection, id)?;
    Ok(Some(agent))
}

fn folders(connection: &Connection, agent: i64) -> rusqlite::Result<Vec<SharedFolder>> {
    connection
        .prepare_cached("SELECT path, writable FROM agent_folders WHERE agent_id = ?1")?
        .query_map([agent], |row| {
            Ok(SharedFolder {
                path: PathBuf::from(row.get::<_, String>(0)?),
                writable: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map(|mut folders| {
            folders.sort_by(|a, b| a.path.cmp(&b.path));
            folders
        })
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

/// Without the folders, which are in a table of their own.
fn read(row: &Row<'_>) -> rusqlite::Result<AgentProfile> {
    Ok(AgentProfile {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: row.get(2)?,
        working_dir: PathBuf::from(row.get::<_, String>(3)?),
        yolo: row.get(4)?,
        scope: Scope {
            sandbox: row.get(5)?,
            folders: Vec::new(),
        },
    })
}

#[cfg(test)]
mod tests;
