//! Expiring and erasing stored conversations.

use std::{
    fs,
    time::{Duration, SystemTime},
};

use rusqlite::params;

use crate::{
    Result, Store, StoreError, line_accounts::forget_removed, migrate, millis, unix_millis,
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// How long finished work is kept.
#[derive(Debug, Clone, Copy)]
pub struct Retention {
    /// Replies the owner never collected.
    pub undelivered: Duration,
    /// Everything else, including upgrade backups.
    pub history: Duration,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            undelivered: 7 * DAY,
            history: 30 * DAY,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub messages: usize,
    pub events: usize,
    pub backups: usize,
}

impl Store {
    /// Deletes expired data. Queued and running work is never touched.
    pub fn clean_up(&self, now: SystemTime, retention: Retention) -> Result<Cleaned> {
        let now = unix_millis(now);
        let undelivered_before = now.saturating_sub(millis(retention.undelivered));
        let history_before = now.saturating_sub(millis(retention.history));

        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        let messages = transaction.execute(
            "DELETE FROM outbox
             WHERE (state <> 'delivered' AND created_at < ?1)
                OR (state = 'delivered' AND delivered_at < ?2)",
            params![undelivered_before, history_before],
        )?;
        // Runs and approvals go with their event. An event whose reply is
        // still waiting stays until that reply is delivered or expires.
        let events = transaction.execute(
            "DELETE FROM events
             WHERE processed_at IS NOT NULL
               AND received_at < ?1
               AND NOT EXISTS (
                   SELECT 1 FROM runs
                   WHERE runs.event_id = events.id
                     AND (runs.finished_at IS NULL
                          OR runs.finished_at >= ?1
                          OR EXISTS (SELECT 1 FROM outbox WHERE outbox.run_id = runs.id)))",
            [history_before],
        )?;
        forget_removed(&transaction)?;
        transaction.commit()?;
        drop(connection);

        let backups = self.delete_backups(|age| age > retention.history)?;
        Ok(Cleaned {
            messages,
            events,
            backups,
        })
    }

    /// Erases every stored message, reply and tool input, including those in
    /// upgrade backups. Work in progress keeps its data so that it can finish.
    /// Event ids stay, so a redelivered event still does not run twice.
    pub fn erase_history(&self) -> Result<()> {
        let mut connection = self.connection();
        let transaction = connection.transaction()?;
        transaction.execute_batch(
            "DELETE FROM outbox
             WHERE run_id IS NULL
                OR run_id IN (SELECT id FROM runs WHERE finished_at IS NOT NULL);
             DELETE FROM runs WHERE finished_at IS NOT NULL;
             UPDATE events SET body = NULL, reply_token = NULL
             WHERE processed_at IS NOT NULL
               AND id NOT IN (SELECT event_id FROM runs);",
        )?;
        forget_removed(&transaction)?;
        transaction.commit()?;
        // The write-ahead log still holds the old pages until it is emptied.
        connection.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        drop(connection);

        self.delete_backups(|_| true)?;
        Ok(())
    }

    fn delete_backups(&self, expired: impl Fn(Duration) -> bool) -> Result<usize> {
        let mut deleted = 0;
        for path in migrate::backups(&self.dir).map_err(StoreError::DeleteBackup)? {
            let age = fs::metadata(&path)
                .and_then(|file| file.modified())
                .map_err(StoreError::DeleteBackup)?
                .elapsed()
                .unwrap_or_default();
            if expired(age) {
                fs::remove_file(&path).map_err(StoreError::DeleteBackup)?;
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}
