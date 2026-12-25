//! The LINE official accounts that the owner linked, and what is known about
//! each. Their credentials are in [`crate::secrets`].

use std::time::SystemTime;

use homepigeon_core::channel::ChannelId;
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{Result, Store, owner::retire_owner, random_id, unix_millis};

/// The id of the account from the time when there was only one. It keeps its
/// secrets and the path of its webhook.
pub const LEGACY_ACCOUNT: &str = "line";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineAccount {
    pub channel: ChannelId,
    /// The id that LINE gives the account itself.
    pub user_id: String,
    pub basic_id: String,
    pub name: String,
    /// LINE has reached this computer with the current settings.
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Linked {
    Done,
    /// This one is the same official account.
    Already(ChannelId),
    /// There is no such agent any more.
    AgentGone,
}

/// What an account remembers as text. Empty is the same as nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The last two webhook URLs set by us, one per line: two, because a crash
    /// can come between writing this down and telling LINE.
    WebhookOurs,
    /// The URL of another service that the owner agreed to replace.
    WebhookConsent,
    /// The URL that was replaced, for the owner to look up.
    WebhookReplaced,
    /// The default rich menu that ours replaced.
    MenuReplaced,
    /// Whether messages may cost quota.
    Push,
    /// Set to a time in Unix seconds when the quota was found to be used up,
    /// and emptied when a push works again.
    PushQuotaExhausted,
}

impl Note {
    fn column(self) -> &'static str {
        match self {
            Self::WebhookOurs => "webhook_ours",
            Self::WebhookConsent => "webhook_consent",
            Self::WebhookReplaced => "webhook_replaced",
            Self::MenuReplaced => "menu_replaced",
            Self::Push => "push",
            Self::PushQuotaExhausted => "push_quota_exhausted",
        }
    }
}

const SELECT: &str = "SELECT channel_id, bot_user_id, basic_id, name, verified
     FROM line_accounts WHERE removed_at IS NULL";

impl LineAccount {
    /// A new one with an id of its own.
    pub fn new(user_id: String, basic_id: String, name: String) -> Self {
        Self {
            channel: ChannelId::new(random_id()),
            user_id,
            basic_id,
            name,
            verified: false,
        }
    }
}

impl Store {
    /// The oldest first, without those that were removed.
    pub fn line_accounts(&self) -> Result<Vec<LineAccount>> {
        let connection = self.connection();
        let mut query = connection.prepare_cached(&format!("{SELECT} ORDER BY rowid"))?;
        Ok(query.query_map([], read)?.collect::<Result<_, _>>()?)
    }

    pub fn line_account(&self, channel: &ChannelId) -> Result<Option<LineAccount>> {
        Ok(self
            .connection()
            .query_row(
                &format!("{SELECT} AND channel_id = ?1"),
                [channel.as_str()],
                read,
            )
            .optional()?)
    }

    /// Links an account, in which `agent` answers.
    pub fn add_line_account(&self, account: &LineAccount, agent: i64) -> Result<Linked> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let same = transaction
            .query_row(
                &format!("{SELECT} AND bot_user_id = ?1"),
                [&account.user_id],
                read,
            )
            .optional()?;
        if let Some(same) = same {
            return Ok(Linked::Already(same.channel));
        }
        let exists: bool = transaction.query_row(
            "SELECT EXISTS (SELECT 1 FROM agents WHERE id = ?1)",
            [agent],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(Linked::AgentGone);
        }
        let channel = account.channel.as_str();
        transaction.execute(
            "INSERT INTO line_accounts (channel_id, bot_user_id, basic_id, name, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                channel,
                account.user_id,
                account.basic_id,
                account.name,
                unix_millis(SystemTime::now())
            ],
        )?;
        transaction.execute(
            "INSERT INTO channel_agents (channel_id, agent_id) VALUES (?1, ?2)",
            params![channel, agent],
        )?;
        transaction.commit()?;
        Ok(Linked::Done)
    }

    /// Takes over what LINE says about the account now. The connection has to
    /// be verified again.
    pub fn change_line_account(&self, account: &LineAccount) -> Result<()> {
        self.connection().execute(
            "UPDATE line_accounts SET basic_id = ?2, name = ?3, verified = 0
             WHERE channel_id = ?1",
            params![account.channel.as_str(), account.basic_id, account.name],
        )?;
        Ok(())
    }

    pub fn set_verified(&self, channel: &ChannelId) -> Result<()> {
        self.connection().execute(
            "UPDATE line_accounts SET verified = 1 WHERE channel_id = ?1",
            [channel.as_str()],
        )?;
        Ok(())
    }

    /// For another public address, which all accounts share.
    pub fn verify_all_again(&self) -> Result<()> {
        self.connection()
            .execute("UPDATE line_accounts SET verified = 0", [])?;
        Ok(())
    }

    pub fn note(&self, channel: &ChannelId, note: Note) -> Result<Option<String>> {
        let text: Option<Option<String>> = self
            .connection()
            .query_row(
                &format!(
                    "SELECT nullif({}, '') FROM line_accounts WHERE channel_id = ?1",
                    note.column()
                ),
                [channel.as_str()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(text.flatten())
    }

    pub fn set_note(&self, channel: &ChannelId, note: Note, text: &str) -> Result<()> {
        self.connection().execute(
            &format!(
                "UPDATE line_accounts SET {} = ?2 WHERE channel_id = ?1",
                note.column()
            ),
            params![channel.as_str(), text],
        )?;
        Ok(())
    }

    /// Removed accounts whose secrets may still be stored.
    pub fn accounts_with_secrets_left(&self) -> Result<Vec<ChannelId>> {
        let connection = self.connection();
        let mut query = connection
            .prepare_cached("SELECT channel_id FROM line_accounts WHERE secrets_left = 1")?;
        let rows = query.query_map([], |row| Ok(ChannelId::new(row.get::<_, String>(0)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn secrets_deleted(&self, channel: &ChannelId) -> Result<()> {
        self.connection().execute(
            "UPDATE line_accounts SET secrets_left = 0 WHERE channel_id = ?1",
            [channel.as_str()],
        )?;
        Ok(())
    }
}

/// Ends everything in the account. Its finished runs stay in the history.
pub(crate) fn remove(connection: &Connection, channel: &ChannelId) -> rusqlite::Result<()> {
    retire_owner(connection, channel)?;
    let channel = channel.as_str();
    connection.execute("DELETE FROM owner WHERE channel_id = ?1", [channel])?;
    connection.execute(
        "DELETE FROM channel_agents WHERE channel_id = ?1",
        [channel],
    )?;
    connection.execute(
        "UPDATE line_accounts SET removed_at = ?2, secrets_left = 1, webhook_ours = NULL,
             webhook_consent = NULL, webhook_replaced = NULL, menu_replaced = NULL
         WHERE channel_id = ?1 AND removed_at IS NULL",
        params![channel, unix_millis(SystemTime::now())],
    )?;
    Ok(())
}

/// Forgets the removed accounts that nothing refers to any more.
pub(crate) fn forget_removed(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute(
        "DELETE FROM line_accounts WHERE removed_at IS NOT NULL AND secrets_left = 0
             AND NOT EXISTS (SELECT 1 FROM runs WHERE runs.channel_id = line_accounts.channel_id)",
        [],
    )?;
    Ok(())
}

fn read(row: &Row<'_>) -> rusqlite::Result<LineAccount> {
    Ok(LineAccount {
        channel: ChannelId::new(row.get::<_, String>(0)?),
        user_id: row.get(1)?,
        basic_id: row.get(2)?,
        name: row.get(3)?,
        verified: row.get(4)?,
    })
}

#[cfg(test)]
mod tests;
