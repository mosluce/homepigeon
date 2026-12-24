//! The inbox. Events are durable before a channel acknowledges them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use homepigeon_core::{
    channel::{ChannelId, ChatId, EventId, Inbound, InboundBody, ReplyHandle, SenderId},
    sensitive::Sensitive,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{Result, Store, millis, runs::ADD_RUN_MESSAGE, unix_millis};

#[derive(Debug)]
pub struct StoredEvent {
    /// Row id, which also gives the order of arrival.
    pub id: i64,
    pub event_id: EventId,
    pub channel: ChannelId,
    pub sender: SenderId,
    pub chat: ChatId,
    pub occurred_at: SystemTime,
    pub received_at: SystemTime,
    pub reply: Option<ReplyHandle>,
    pub body: InboundBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Queueing {
    /// Holds the id of the run.
    Queued(i64),
    /// Too many runs are waiting. The event is still to be handled.
    Full,
    AlreadyHandled,
}

impl Store {
    /// The oldest event of the channel that nothing has handled yet. It stays
    /// first in line until it is finished, answered or queued.
    pub fn next_event(&self, channel: &ChannelId) -> Result<Option<StoredEvent>> {
        Ok(self
            .connection()
            .query_row(
                "SELECT id, event_id, channel_id, sender_id, chat_id, occurred_at,
                        reply_token, kind, body, received_at
                 FROM events WHERE processed_at IS NULL AND channel_id = ?1
                 ORDER BY id LIMIT 1",
                [channel.as_str()],
                |row| {
                    let kind: String = row.get(7)?;
                    let body = Sensitive::new(row.get::<_, Option<String>>(8)?.unwrap_or_default());
                    Ok(StoredEvent {
                        id: row.get(0)?,
                        event_id: EventId::new(row.get::<_, String>(1)?),
                        channel: ChannelId::new(row.get::<_, String>(2)?),
                        sender: SenderId::new(row.get::<_, String>(3)?),
                        chat: ChatId::new(row.get::<_, String>(4)?),
                        occurred_at: from_millis(row.get(5)?),
                        received_at: from_millis(row.get(9)?),
                        reply: row.get::<_, Option<String>>(6)?.map(ReplyHandle::new),
                        body: match kind.as_str() {
                            "text" => InboundBody::Text(body),
                            "action" => InboundBody::Action(body),
                            _ => InboundBody::Unsupported,
                        },
                    })
                },
            )
            .optional()?)
    }

    /// Marks an event that needs no agent run as handled. Returns whether it
    /// still was to be handled.
    pub fn finish_event(&self, id: i64) -> Result<bool> {
        Ok(mark_handled(&self.connection(), id)?)
    }

    /// Marks an event as handled and leaves an answer in the outbox.
    pub fn answer_event(&self, id: i64, answer: &str) -> Result<()> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if mark_handled(&transaction, id)? {
            transaction.execute(
                "INSERT INTO outbox (channel_id, chat_id, body, created_at)
                 SELECT channel_id, chat_id, ?2, ?3 FROM events WHERE id = ?1",
                params![id, answer, unix_millis(SystemTime::now())],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Marks an event as handled and queues its run in one step, so a crash
    /// can neither lose the run nor queue it twice. It belongs to the agent that
    /// answers in the channel now. If other work there goes first, `notice` is
    /// left in the outbox.
    pub fn queue_run(&self, event: i64, limit: u32, notice: &str) -> Result<Queueing> {
        let now = unix_millis(SystemTime::now());
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let (queued, running): (u32, u32) = transaction.query_row(
            "SELECT count(*) FILTER (WHERE state = 'queued'),
                    count(*) FILTER (WHERE state = 'running')
             FROM runs WHERE state IN ('queued', 'running')
                         AND channel_id = (SELECT channel_id FROM events WHERE id = ?1)",
            [event],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if !mark_handled(&transaction, event)? {
            return Ok(Queueing::AlreadyHandled);
        }
        if queued >= limit {
            // Not committed, so the event can still be answered.
            return Ok(Queueing::Full);
        }
        transaction.execute(
            "INSERT INTO runs (event_id, channel_id, chat_id, state, created_at, agent_id)
             SELECT id, channel_id, chat_id, 'queued', ?2,
                    (SELECT agent_id FROM channel_agents
                     WHERE channel_agents.channel_id = events.channel_id)
             FROM events WHERE id = ?1",
            params![event, now],
        )?;
        let run = transaction.last_insert_rowid();
        if queued + running > 0 {
            transaction.execute(ADD_RUN_MESSAGE, params![run, notice, now])?;
        }
        transaction.commit()?;
        Ok(Queueing::Queued(run))
    }

    /// Call once at startup, before handling events. Gives up on messages of
    /// the channel that were waiting for longer than `max_age`, and leaves
    /// `notice` in the outbox for each so that the owner learns about it.
    /// Returns their number.
    pub fn expire_waiting(
        &self,
        channel: &ChannelId,
        now: SystemTime,
        max_age: Duration,
        notice: &str,
    ) -> Result<usize> {
        let now = unix_millis(now);
        let before = now.saturating_sub(millis(max_age));
        let channel = channel.as_str();
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO runs (event_id, channel_id, chat_id, state, created_at, agent_id)
             SELECT id, channel_id, chat_id, 'queued', ?1,
                    (SELECT agent_id FROM channel_agents
                     WHERE channel_agents.channel_id = events.channel_id)
             FROM events
             WHERE processed_at IS NULL AND kind = 'text' AND occurred_at < ?2
                   AND channel_id = ?3",
            params![now, before, channel],
        )?;
        transaction.execute(
            "UPDATE events SET processed_at = ?1
             WHERE processed_at IS NULL AND occurred_at < ?2 AND channel_id = ?3",
            params![now, before, channel],
        )?;
        // Its place in the queue does not matter any more.
        transaction.execute(
            "DELETE FROM outbox WHERE state = 'pending' AND run_id IN
                 (SELECT id FROM runs WHERE state = 'queued' AND channel_id = ?2
                  AND event_id IN (SELECT id FROM events WHERE occurred_at < ?1))",
            params![before, channel],
        )?;
        const WAITING: &str = "state = 'queued' AND channel_id = ?3
             AND event_id IN (SELECT id FROM events WHERE occurred_at < ?2)";
        transaction.execute(
            &format!(
                "INSERT INTO outbox (run_id, channel_id, chat_id, body, created_at)
                 SELECT id, channel_id, chat_id, ?4, ?1 FROM runs WHERE {WAITING} ORDER BY event_id"
            ),
            params![now, before, channel, notice],
        )?;
        let expired = transaction.execute(
            &format!("UPDATE runs SET state = 'expired', finished_at = ?1 WHERE {WAITING}"),
            params![now, before, channel],
        )?;
        transaction.commit()?;
        Ok(expired)
    }
}

fn from_millis(time: i64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(time.try_into().unwrap_or(0))
}

pub(crate) fn mark_handled(connection: &Connection, event: i64) -> rusqlite::Result<bool> {
    let marked = connection.execute(
        "UPDATE events SET processed_at = ?2 WHERE id = ?1 AND processed_at IS NULL",
        params![event, unix_millis(SystemTime::now())],
    )?;
    Ok(marked > 0)
}

/// Stores an event unless it was seen before, whatever became of it. Returns
/// whether it was new. The caller must have checked the sender.
pub(crate) fn insert(transaction: &Transaction<'_>, event: Inbound) -> rusqlite::Result<bool> {
    let (kind, body) = match event.body {
        InboundBody::Text(text) => ("text", Some(text.into_exposed())),
        InboundBody::Action(data) => ("action", Some(data.into_exposed())),
        InboundBody::Unsupported => ("unsupported", None),
    };
    let new = transaction
        .prepare_cached(
            "INSERT INTO events
                 (channel_id, event_id, sender_id, chat_id, kind, body, reply_token,
                  occurred_at, received_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (channel_id, event_id) DO NOTHING",
        )?
        .execute(params![
            event.channel.as_str(),
            event.event_id.as_str(),
            event.sender.as_str(),
            event.chat.as_str(),
            kind,
            body,
            event.reply.map(|r| r.into_token().into_exposed()),
            unix_millis(event.occurred_at),
            unix_millis(SystemTime::now()),
        ])?;
    Ok(new > 0)
}
