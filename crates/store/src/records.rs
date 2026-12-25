//! What the local console shows about past and present runs.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, ToolServer},
    channel::ChannelId,
    sensitive::Sensitive,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Grant, Result, Store};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Stopped,
    Interrupted,
    Expired,
}

#[derive(Debug, Clone)]
pub struct RunRecord {
    pub id: i64,
    pub state: RunState,
    pub prompt: Sensitive<String>,
    pub created_at: SystemTime,
    pub started_at: Option<SystemTime>,
    pub finished_at: Option<SystemTime>,
    /// Tool servers that it had to do without.
    pub missing: Vec<ToolServer>,
    /// The name of the agent. Runs of old versions have none.
    pub agent: Option<String>,
    pub agent_removed: bool,
    pub channel: ChannelId,
    /// The name of the official account.
    pub account: Option<String>,
    pub account_removed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalState {
    Pending,
    Allowed,
    /// Without asking, because of what the owner had allowed before.
    Granted(Grant),
    Denied,
    TimedOut,
    /// Nobody could decide it any more.
    Void,
}

#[derive(Debug)]
pub struct RunDetails {
    pub run: RunRecord,
    /// What was said about it, oldest first.
    pub messages: Vec<Sensitive<String>>,
    pub approvals: Vec<(ApprovalRequest, ApprovalState)>,
}

const SELECT: &str = "SELECT runs.id, state, body, runs.created_at, started_at, finished_at,
            coalesce(agents.name, removed_agent), agents.name IS NULL AND removed_agent IS NOT NULL,
            runs.channel_id, line_accounts.name, removed_at IS NOT NULL
     FROM runs JOIN events ON events.id = runs.event_id
               LEFT JOIN agents ON agents.id = runs.agent_id
               LEFT JOIN line_accounts ON line_accounts.channel_id = runs.channel_id";

impl Store {
    /// The newest first, starting below the id `before` if it is given.
    pub fn recent_runs(&self, before: Option<i64>, limit: u32) -> Result<Vec<RunRecord>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(&format!(
            "{SELECT} WHERE runs.id < ?1 ORDER BY runs.id DESC LIMIT ?2"
        ))?;
        let runs = query
            .query_map(params![before.unwrap_or(i64::MAX), limit], read_run)?
            .collect::<Result<Vec<_>, _>>()?;
        runs.into_iter()
            .map(|run| with_missing(&connection, run))
            .collect()
    }

    /// Of every channel.
    pub fn running_runs(&self) -> Result<Vec<RunRecord>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(&format!(
            "{SELECT} WHERE state = 'running' ORDER BY runs.id"
        ))?;
        let runs = query
            .query_map([], read_run)?
            .collect::<Result<Vec<_>, _>>()?;
        runs.into_iter()
            .map(|run| with_missing(&connection, run))
            .collect()
    }

    pub fn run_details(&self, run: i64) -> Result<Option<RunDetails>> {
        let connection = self.connection();
        let Some(run) = connection
            .query_row(&format!("{SELECT} WHERE runs.id = ?1"), [run], read_run)
            .optional()?
        else {
            return Ok(None);
        };
        let messages = connection
            .prepare_cached(
                "SELECT body FROM outbox WHERE run_id = ?1 AND body IS NOT NULL ORDER BY id",
            )?
            .query_map([run.id], |row| Ok(Sensitive::new(row.get(0)?)))?
            .collect::<Result<_, _>>()?;
        let approvals = connection
            .prepare_cached(
                "SELECT id, tool, input, state, granted FROM approvals
                 WHERE run_id = ?1 ORDER BY rowid",
            )?
            .query_map([run.id], |row| {
                let request = ApprovalRequest {
                    id: ApprovalId::new(row.get::<_, String>(0)?),
                    tool: row.get(1)?,
                    input: Sensitive::new(row.get::<_, Option<String>>(2)?.unwrap_or_default()),
                };
                let granted: Option<String> = row.get(4)?;
                let state = match row.get::<_, String>(3)?.as_str() {
                    "pending" => ApprovalState::Pending,
                    "allowed" => match granted.as_deref() {
                        None => ApprovalState::Allowed,
                        Some("run") => ApprovalState::Granted(Grant::Run),
                        Some("hour") => ApprovalState::Granted(Grant::Hour),
                        Some(_) => ApprovalState::Granted(Grant::Yolo),
                    },
                    "denied" => ApprovalState::Denied,
                    "timed_out" => ApprovalState::TimedOut,
                    _ => ApprovalState::Void,
                };
                Ok((request, state))
            })?
            .collect::<Result<_, _>>()?;
        Ok(Some(RunDetails {
            run: with_missing(&connection, run)?,
            messages,
            approvals,
        }))
    }
}

fn read_run(row: &Row<'_>) -> rusqlite::Result<RunRecord> {
    let time = |millis: i64| UNIX_EPOCH + Duration::from_millis(millis.try_into().unwrap_or(0));
    Ok(RunRecord {
        id: row.get(0)?,
        state: match row.get::<_, String>(1)?.as_str() {
            "queued" => RunState::Queued,
            "running" => RunState::Running,
            "succeeded" => RunState::Succeeded,
            "failed" => RunState::Failed,
            "stopped" => RunState::Stopped,
            "expired" => RunState::Expired,
            _ => RunState::Interrupted,
        },
        prompt: Sensitive::new(row.get::<_, Option<String>>(2)?.unwrap_or_default()),
        created_at: time(row.get(3)?),
        started_at: row.get::<_, Option<i64>>(4)?.map(time),
        finished_at: row.get::<_, Option<i64>>(5)?.map(time),
        missing: Vec::new(),
        agent: row.get(6)?,
        agent_removed: row.get(7)?,
        channel: ChannelId::new(row.get::<_, String>(8)?),
        account: row.get(9)?,
        account_removed: row.get(10)?,
    })
}

fn with_missing(connection: &Connection, mut run: RunRecord) -> Result<RunRecord> {
    run.missing = connection
        .prepare_cached(
            "SELECT name, status FROM run_tool_servers WHERE run_id = ?1 ORDER BY name",
        )?
        .query_map([run.id], |row| {
            Ok(ToolServer {
                name: row.get(0)?,
                status: row.get(1)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(run)
}
