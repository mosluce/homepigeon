//! Who may use the broker: pairing, and the check on every incoming event.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime},
};

use async_trait::async_trait;
use homepigeon_core::{
    channel::{ChannelId, ChatId, EventSink, Inbound, InboundBody, NotStored, SenderId},
    sensitive::Sensitive,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use tokio::sync::{Notify, watch};

use crate::{
    Result, Store, StoreError, approvals::void_pending, events, line_accounts, unix_millis,
};

/// Takes the place of the pairing code in the inbox. Handling it needs no
/// agent run, but its reply handle can deliver the confirmation.
pub const PAIRED_ACTION: &str = "paired";

const VALID_FOR: Duration = Duration::from_secs(10 * 60);
const MAX_WRONG_ATTEMPTS: u32 = 10;
/// Crockford's Base32 has no letters that look like digits. Eight of its
/// characters carry 40 bits.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LENGTH: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingStatus {
    /// No code was requested, or it was used.
    Idle,
    Waiting {
        expires_at: SystemTime,
    },
    Expired,
    /// Someone tried too many wrong codes.
    Locked,
}

#[derive(Debug, thiserror::Error)]
pub enum StartPairingError {
    #[error("there already is an owner; confirm that they should be replaced")]
    WouldReplaceOwner,
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Clone)]
struct Pairing {
    code: Sensitive<[u8; CODE_LENGTH]>,
    expires_at: SystemTime,
    wrong_attempts: u32,
}

impl Pairing {
    fn status(&self, now: SystemTime) -> PairingStatus {
        if self.wrong_attempts >= MAX_WRONG_ATTEMPTS {
            PairingStatus::Locked
        } else if now >= self.expires_at {
            PairingStatus::Expired
        } else {
            PairingStatus::Waiting {
                expires_at: self.expires_at,
            }
        }
    }

    fn accepts(&self, attempt: [u8; CODE_LENGTH]) -> bool {
        let code = self.code.expose();
        // Looks at every character, so timing does not tell how many matched.
        code.iter().zip(attempt).fold(0, |d, (a, b)| d | (a ^ b)) == 0
    }
}

/// The only way for events of one official account to get into the store. Lets
/// the owner's events through, handles pairing, and drops everything else without storing it.
#[derive(Clone)]
pub struct Gatekeeper(Arc<Inner>);

struct Inner {
    store: Arc<Store>,
    channel: ChannelId,
    /// Kept in memory only, so restarting cancels an unused code. Held while
    /// the owner is read or changed, so that no event slips through between.
    pairing: Mutex<Option<Pairing>>,
    owner: watch::Sender<Option<SenderId>>,
    paired_notice: String,
    stored: Notify,
}

impl Gatekeeper {
    /// `paired_notice` is what a new owner is told.
    pub fn new(store: Arc<Store>, channel: ChannelId, paired_notice: &str) -> Result<Self> {
        let owner = read_owner(&store.connection(), &channel)?;
        Ok(Self(Arc::new(Inner {
            store,
            channel,
            pairing: Mutex::new(None),
            owner: watch::Sender::new(owner),
            paired_notice: paired_notice.to_string(),
            stored: Notify::new(),
        })))
    }

    /// The current owner, and every change. Whoever runs the agent must stop
    /// it when this changes, because the run belongs to the previous owner.
    pub fn owner(&self) -> watch::Receiver<Option<SenderId>> {
        self.0.owner.subscribe()
    }

    /// Waits until events were stored since the last call. For one caller.
    pub async fn event_stored(&self) {
        self.0.stored.notified().await;
    }

    pub fn pairing_status(&self) -> PairingStatus {
        self.status_at(SystemTime::now())
    }

    /// Creates a code to show in the local console, replacing an earlier one.
    /// The current owner stays until someone else has paired.
    pub fn start_pairing(
        &self,
        replace_owner: bool,
    ) -> Result<Sensitive<String>, StartPairingError> {
        self.start_pairing_at(replace_owner, SystemTime::now())
    }

    pub fn cancel_pairing(&self) {
        *self.pairing() = None;
    }

    /// Goes back to refusing everyone, and stops the owner's work.
    pub fn unpair(&self) -> Result<()> {
        self.leave(|transaction, channel| {
            retire_owner(transaction, channel)?;
            transaction.execute(
                "DELETE FROM owner WHERE channel_id = ?1",
                [channel.as_str()],
            )?;
            Ok(())
        })
    }

    /// Removes the official account and everything that is not history. The
    /// caller must delete its secrets.
    pub fn remove_account(&self) -> Result<()> {
        self.leave(line_accounts::remove)
    }

    fn leave(
        &self,
        change: impl FnOnce(&Connection, &ChannelId) -> rusqlite::Result<()>,
    ) -> Result<()> {
        let mut pairing = self.pairing();
        let mut connection = self.0.store.connection();
        let transaction = connection.transaction()?;
        change(&transaction, &self.0.channel)?;
        transaction.commit()?;
        drop(connection);
        *pairing = None;
        self.0.owner.send_replace(None);
        Ok(())
    }

    fn pairing(&self) -> MutexGuard<'_, Option<Pairing>> {
        self.0
            .pairing
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn status_at(&self, now: SystemTime) -> PairingStatus {
        self.pairing()
            .as_ref()
            .map_or(PairingStatus::Idle, |p| p.status(now))
    }

    fn start_pairing_at(
        &self,
        replace_owner: bool,
        now: SystemTime,
    ) -> Result<Sensitive<String>, StartPairingError> {
        let mut pairing = self.pairing();
        let owner =
            read_owner(&self.0.store.connection(), &self.0.channel).map_err(StoreError::from)?;
        if owner.is_some() && !replace_owner {
            return Err(StartPairingError::WouldReplaceOwner);
        }
        let mut code = [0; CODE_LENGTH];
        getrandom::fill(&mut code).expect("the OS random number generator failed");
        // 256 is a multiple of 32, so every character is equally likely.
        let code = code.map(|byte| ALPHABET[usize::from(byte) % ALPHABET.len()]);
        *pairing = Some(Pairing {
            code: Sensitive::new(code),
            expires_at: now + VALID_FOR,
            wrong_attempts: 0,
        });
        let (left, right) = code.split_at(CODE_LENGTH / 2);
        let ascii = |part: &[u8]| String::from_utf8_lossy(part).into_owned();
        Ok(Sensitive::new(format!("{}-{}", ascii(left), ascii(right))))
    }

    /// Stores all of the owner's events or, on an error, none.
    fn accept_at(&self, events: Vec<Inbound>, now: SystemTime) -> Result<()> {
        let mut pairing = self.pairing();
        let mut connection = self.0.store.connection();
        let transaction = connection.transaction()?;
        let before = read_owner(&transaction, &self.0.channel)?;
        let mut owner = before.clone();
        let mut open = pairing.clone();
        let (mut stored, mut dropped) = (0, 0);

        for mut event in events {
            if event.channel != self.0.channel {
                dropped += 1;
                continue;
            }
            let sender = event.sender.clone();
            let attempt = match &event.body {
                InboundBody::Text(text) => parse_code(text.expose()),
                _ => None,
            };
            if let (Some(attempt), Some(current)) = (attempt, &mut open)
                && matches!(current.status(now), PairingStatus::Waiting { .. })
            {
                if current.accepts(attempt) {
                    // Remembering the event keeps a redelivery of the code
                    // from reaching the agent as the new owner's message.
                    event.body = InboundBody::Action(Sensitive::new(PAIRED_ACTION.into()));
                    let chat = event.chat.clone();
                    if owner.as_ref() != Some(&sender) {
                        retire_owner(&transaction, &self.0.channel)?;
                        write_owner(&transaction, &self.0.channel, &sender, now)?;
                    }
                    if events::insert(&transaction, event)? {
                        self.confirm(&transaction, &chat, now)?;
                    }
                    owner = Some(sender);
                    open = None;
                    continue;
                }
                if owner.as_ref() != Some(&sender) {
                    current.wrong_attempts += 1;
                }
            }
            if owner.as_ref() == Some(&sender) {
                stored += usize::from(events::insert(&transaction, event)?);
            } else {
                dropped += 1;
            }
        }

        transaction.commit()?;
        drop(connection);
        *pairing = open;
        if owner != before {
            tracing::info!("a new owner was paired");
            self.0.owner.send_replace(owner);
        }
        self.0.stored.notify_one();
        tracing::debug!(stored, dropped, "events received");
        Ok(())
    }

    fn confirm(
        &self,
        transaction: &Transaction<'_>,
        chat: &ChatId,
        now: SystemTime,
    ) -> rusqlite::Result<()> {
        transaction.execute(
            "INSERT INTO outbox (channel_id, chat_id, body, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                self.0.channel.as_str(),
                chat.as_str(),
                self.0.paired_notice,
                unix_millis(now)
            ],
        )?;
        Ok(())
    }
}

#[async_trait]
impl EventSink for Gatekeeper {
    async fn accept(&self, events: Vec<Inbound>) -> Result<(), NotStored> {
        let gatekeeper = self.clone();
        let task = move || gatekeeper.accept_at(events, SystemTime::now());
        match tokio::task::spawn_blocking(task).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => {
                tracing::error!(%error, "events could not be stored");
                Err(NotStored)
            }
            Err(error) => {
                tracing::error!(%error, "storing events crashed");
                Err(NotStored)
            }
        }
    }
}

/// Reads text that has the shape of a code, tolerating case, spaces, dashes
/// and look-alike letters. Ordinary messages give `None`, so strangers saying
/// hello do not use up attempts.
fn parse_code(text: &str) -> Option<[u8; CODE_LENGTH]> {
    let mut code = [0; CODE_LENGTH];
    let mut length = 0;
    for c in text.chars() {
        let c = match c.to_ascii_uppercase() {
            '-' => continue,
            c if c.is_whitespace() => continue,
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let byte = u8::try_from(c).ok().filter(|b| ALPHABET.contains(b))?;
        *code.get_mut(length)? = byte;
        length += 1;
    }
    (length == CODE_LENGTH).then_some(code)
}

fn read_owner(connection: &Connection, channel: &ChannelId) -> rusqlite::Result<Option<SenderId>> {
    connection
        .query_row(
            "SELECT sender_id FROM owner WHERE channel_id = ?1",
            [channel.as_str()],
            |row| Ok(SenderId::new(row.get::<_, String>(0)?)),
        )
        .optional()
}

fn write_owner(
    transaction: &Transaction<'_>,
    channel: &ChannelId,
    owner: &SenderId,
    now: SystemTime,
) -> rusqlite::Result<()> {
    transaction.execute(
        "INSERT OR REPLACE INTO owner (channel_id, sender_id, paired_at) VALUES (?1, ?2, ?3)",
        params![channel.as_str(), owner.as_str(), unix_millis(now)],
    )?;
    Ok(())
}

/// Takes away what must not outlast the current owner's access: waiting
/// messages, uncollected replies, open approvals and conversations. All of it
/// is theirs, because an account only ever has one owner.
/// Marking the running one as stopped keeps its result from being saved; the
/// agent itself is stopped by whoever watches [`Gatekeeper::owner`].
pub(crate) fn retire_owner(connection: &Connection, channel: &ChannelId) -> rusqlite::Result<()> {
    let channel = channel.as_str();
    let now = unix_millis(SystemTime::now());
    void_pending(connection, channel)?;
    for statement in [
        "UPDATE events SET processed_at = ?2 WHERE channel_id = ?1 AND processed_at IS NULL",
        "UPDATE runs SET state = 'stopped', finished_at = ?2
         WHERE channel_id = ?1 AND state IN ('queued', 'running')",
    ] {
        connection.execute(statement, params![channel, now])?;
    }
    for statement in [
        "DELETE FROM outbox WHERE channel_id = ?1 AND state <> 'delivered'",
        "DELETE FROM sessions WHERE channel_id = ?1",
        "UPDATE channel_agents SET stopped_runs = NULL, narrowed = 0 WHERE channel_id = ?1",
        // The next owner decides themselves whether to be asked. The first one
        // of an account takes over from nobody.
        "UPDATE agents SET yolo = 0
         WHERE id = (SELECT agent_id FROM channel_agents WHERE channel_id = ?1)
             AND EXISTS (SELECT 1 FROM owner WHERE channel_id = ?1)",
    ] {
        connection.execute(statement, [channel])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
