//! What is still to be said to the owner.
//!
//! A message is claimed before it is sent. If the outcome is never recorded,
//! it counts as uncertain and is sent again, because a duplicate is better
//! than a lost answer.

use std::time::SystemTime;

use homepigeon_core::{
    channel::{ChannelId, ChatId},
    sensitive::Sensitive,
};
use rusqlite::{OptionalExtension, Params, params};

use crate::{Result, Store, events::mark_handled, unix_millis};

/// After this many refusals a message gives way to others, even those still
/// being worked on. Otherwise one that the channel never accepts would use up
/// every reply handle.
const PATIENCE: u32 = 3;

/// A message that only the caller may send, until it calls [`Store::settle`].
#[derive(Debug)]
pub struct Claimed {
    pub id: i64,
    pub run: Option<i64>,
    pub channel: ChannelId,
    pub chat: ChatId,
    pub body: Sensitive<String>,
    pub page: usize,
    /// An earlier attempt may have arrived.
    pub maybe_duplicate: bool,
    /// Whether other messages wait behind this one.
    pub more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The channel took the claimed page.
    Accepted {
        last_page: bool,
    },
    /// Nothing was sent, for example because the reply handle had expired.
    NotSent,
    Rejected,
    Uncertain,
}

impl Store {
    /// Claims the oldest waiting message of a chat.
    pub fn claim_next(&self, channel: &ChannelId, chat: &ChatId) -> Result<Option<Claimed>> {
        self.claim(
            &format!(
                "channel_id = ?1 AND chat_id = ?2
                 AND (rejections < {PATIENCE}
                      OR NOT EXISTS (SELECT 1 FROM runs
                                     WHERE finished_at IS NULL AND channel_id = ?1))
                 ORDER BY rejections >= {PATIENCE}, id LIMIT 1"
            ),
            [channel.as_str(), chat.as_str()],
        )
    }

    /// Claims the oldest result of the channel with an id above `after` that
    /// the owner has seen nothing of.
    pub fn claim_result(&self, channel: &ChannelId, after: i64) -> Result<Option<Claimed>> {
        self.claim(
            "id > ?1 AND channel_id = ?2 AND next_page = 0
             AND run_id IN (SELECT id FROM runs WHERE finished_at IS NOT NULL)
             ORDER BY id LIMIT 1",
            params![after, channel.as_str()],
        )
    }

    fn claim(&self, which: &str, parameters: impl Params) -> Result<Option<Claimed>> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let claimed = transaction
            .query_row(
                &format!(
                    "SELECT id, run_id, channel_id, chat_id, body, next_page, state = 'uncertain',
                            EXISTS (SELECT 1 FROM outbox AS other
                                    WHERE other.id <> outbox.id
                                      AND other.channel_id = outbox.channel_id
                                      AND other.chat_id = outbox.chat_id
                                      AND other.state IN ('pending', 'uncertain'))
                     FROM outbox WHERE state IN ('pending', 'uncertain') AND {which}"
                ),
                parameters,
                |row| {
                    Ok(Claimed {
                        id: row.get(0)?,
                        run: row.get(1)?,
                        channel: ChannelId::new(row.get::<_, String>(2)?),
                        chat: ChatId::new(row.get::<_, String>(3)?),
                        body: Sensitive::new(row.get::<_, Option<String>>(4)?.unwrap_or_default()),
                        page: row.get::<_, u32>(5)? as usize,
                        maybe_duplicate: row.get(6)?,
                        more: row.get(7)?,
                    })
                },
            )
            .optional()?;
        if let Some(message) = &claimed {
            transaction.execute(
                "UPDATE outbox SET state = 'sending' WHERE id = ?1",
                [message.id],
            )?;
        }
        transaction.commit()?;
        Ok(claimed)
    }

    /// Records what became of a claimed message. Does nothing if it was
    /// deleted meanwhile because its owner left.
    pub fn settle(&self, id: i64, maybe_duplicate: bool, delivery: Delivery) -> Result<()> {
        let unsent = if maybe_duplicate {
            "uncertain"
        } else {
            "pending"
        };
        let (state, pages, rejections) = match delivery {
            Delivery::Accepted { last_page: true } => ("delivered", 1, 0),
            Delivery::Accepted { last_page: false } => ("pending", 1, 0),
            Delivery::NotSent => (unsent, 0, 0),
            Delivery::Rejected => (unsent, 0, 1),
            Delivery::Uncertain => ("uncertain", 0, 0),
        };
        self.connection().execute(
            "UPDATE outbox
             SET state = ?2, next_page = next_page + ?3, rejections = rejections + ?4,
                 delivered_at = CASE ?2 WHEN 'delivered' THEN ?5 END
             WHERE id = ?1 AND state = 'sending'",
            params![id, state, pages, rejections, unix_millis(SystemTime::now())],
        )?;
        Ok(())
    }

    /// Call once at startup: nobody is sending what a crash left claimed.
    pub fn release_claims(&self, channel: &ChannelId) -> Result<usize> {
        Ok(self.connection().execute(
            "UPDATE outbox SET state = 'uncertain' WHERE state = 'sending' AND channel_id = ?1",
            [channel.as_str()],
        )?)
    }

    /// Handles a tap on a button that asks for the result of `run`. Unless
    /// something is waiting anyway or the run is not finished, its result is
    /// delivered again, and if there is none, `nothing` is answered.
    pub fn show_again(&self, event: i64, run: Option<i64>, nothing: &str) -> Result<()> {
        let now = unix_millis(SystemTime::now());
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        if !mark_handled(&transaction, event)? {
            return Ok(());
        }
        // Only what was said in the same chat, whatever the button claims.
        let busy: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM outbox JOIN events USING (channel_id, chat_id)
                            WHERE events.id = ?1 AND outbox.state <> 'delivered')
                 OR EXISTS (SELECT 1 FROM runs JOIN events USING (channel_id, chat_id)
                            WHERE events.id = ?1 AND runs.finished_at IS NULL
                              AND (?2 IS NULL OR runs.id = ?2))",
            params![event, run],
            |row| row.get(0),
        )?;
        if !busy {
            let again = transaction.execute(
                "UPDATE outbox SET state = 'pending', next_page = 0, delivered_at = NULL
                 WHERE id = (SELECT max(outbox.id)
                             FROM outbox JOIN events USING (channel_id, chat_id)
                             WHERE events.id = ?1 AND outbox.run_id = ?2)",
                params![event, run],
            )?;
            if again == 0 {
                transaction.execute(
                    "INSERT INTO outbox (channel_id, chat_id, body, created_at)
                     SELECT channel_id, chat_id, ?2, ?3 FROM events WHERE id = ?1",
                    params![event, nothing, now],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }
}
