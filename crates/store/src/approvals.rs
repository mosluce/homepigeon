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

/// A request that waits for the owner.
#[derive(Debug)]
pub struct PendingApproval {
    pub request: ApprovalRequest,
    pub run: i64,
    /// The name of the agent that asks.
    pub agent: Option<String>,
    pub channel: ChannelId,
    pub chat: ChatId,
}

impl Store {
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

    /// Oldest first.
    pub fn pending_approvals(&self) -> Result<Vec<PendingApproval>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(
            "SELECT approvals.id, tool, input, runs.id, channel_id, chat_id, agents.name
             FROM approvals JOIN runs ON runs.id = run_id
                            LEFT JOIN agents ON agents.id = runs.agent_id
             WHERE approvals.state = 'pending' ORDER BY approvals.rowid",
        )?;
        let rows = query.query_map([], |row| {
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
    /// request was already decided, which then stands.
    pub fn decide_approval(&self, id: &ApprovalId, decision: Decision) -> Result<bool> {
        Ok(decide(&self.connection(), id, decision, None)?)
    }

    /// Handles a tap on a request's button. Only requests from the chat that
    /// the tap came from count, and `gone` is answered if this one cannot be
    /// decided any more.
    pub fn tap_approval(
        &self,
        event: i64,
        id: &ApprovalId,
        decision: Decision,
        gone: &str,
    ) -> Result<()> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !mark_handled(&transaction, event)? {
            return Ok(());
        }
        if !decide(&transaction, id, decision, Some(event))? {
            transaction.execute(
                "INSERT INTO outbox (channel_id, chat_id, body, created_at)
                 SELECT channel_id, chat_id, ?2, ?3 FROM events WHERE id = ?1",
                params![event, gone, unix_millis(SystemTime::now())],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Handles a request to stop: from here on nothing can be approved.
    /// Returns whether the event still was to be handled.
    pub fn stop_requested(&self, event: i64) -> Result<bool> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !mark_handled(&transaction, event)? {
            return Ok(false);
        }
        void_pending(&transaction)?;
        transaction.commit()?;
        Ok(true)
    }

    /// For the local console: like [`Self::stop_requested`], without an event.
    pub fn void_approvals(&self) -> Result<()> {
        Ok(void_pending(&self.connection())?)
    }
}

fn void_pending(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE approvals SET state = 'void', decided_at = ?1 WHERE state = 'pending'",
        [unix_millis(SystemTime::now())],
    )?;
    Ok(())
}

fn decide(
    connection: &Connection,
    id: &ApprovalId,
    decision: Decision,
    tap: Option<i64>,
) -> rusqlite::Result<bool> {
    let state = match decision {
        Decision::Allow => "allowed",
        Decision::Deny => "denied",
        Decision::TimedOut => "timed_out",
    };
    let decided = connection.execute(
        "UPDATE approvals SET state = ?2, decided_at = ?3
         WHERE id = ?1 AND state = 'pending'
           AND (?4 IS NULL
                OR EXISTS (SELECT 1 FROM runs JOIN events USING (channel_id, chat_id)
                           WHERE runs.id = approvals.run_id AND events.id = ?4))",
        params![id.as_str(), state, unix_millis(SystemTime::now()), tap],
    )?;
    Ok(decided > 0)
}
