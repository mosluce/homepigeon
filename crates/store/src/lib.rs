//! SQLite storage, migrations and secret storage.
//!
//! Everything here blocks, so async code must call it through `spawn_blocking`.

mod agents;
mod approvals;
mod events;
mod history;
mod line_accounts;
mod migrate;
mod outbox;
mod owner;
mod records;
mod runs;
pub mod secrets;

use std::{
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, params};

pub use agents::{AgentProfile, Choice, Removal, Saved, Scope};
pub use approvals::{Grant, PendingApproval};
pub use events::{Queueing, StoredEvent};
pub use history::{Cleaned, Retention};
pub use homepigeon_core::agent::SharedFolder;
pub use line_accounts::{LEGACY_ACCOUNT, LineAccount, Linked, Note};
pub use outbox::{Claimed, Delivery};
pub use owner::{Gatekeeper, PAIRED_ACTION, PairingStatus, StartPairingError};
pub use records::{ApprovalState, RunDetails, RunRecord, RunState};
pub use runs::{RunEnd, SavedSession, StartedRun, Workload};

const FILE_NAME: &str = "homepigeon.db";

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(
        "the data was written by a newer version of homepigeon (format {found}, this version reads up to {supported}); install that version or restore a backup"
    )]
    TooNew { found: i64, supported: i64 },
    #[error("{} is not a homepigeon database", .0.display())]
    NotOurs(PathBuf),
    #[error("could not back up the data before upgrading it")]
    Backup(#[source] std::io::Error),
    #[error("database error")]
    Sqlite(#[from] rusqlite::Error),
    #[error("could not delete an old backup")]
    DeleteBackup(#[source] std::io::Error),
}

pub type Result<T, E = StoreError> = std::result::Result<T, E>;

/// The broker's database. The caller must hold the data directory's lock and
/// keep that directory private, because the database contains messages.
pub struct Store {
    connection: Mutex<Connection>,
    dir: PathBuf,
}

impl Store {
    /// Opens the database in `dir`, creating or upgrading it if needed.
    pub fn open(dir: &Path) -> Result<Self> {
        Self::open_with(dir, migrate::MIGRATIONS)
    }

    fn open_with(dir: &Path, migrations: &[&str]) -> Result<Self> {
        let connection = migrate::open(dir, &dir.join(FILE_NAME), migrations)?;
        Ok(Self {
            connection: Mutex::new(connection),
            dir: dir.to_path_buf(),
        })
    }

    /// A panic elsewhere cannot leave a transaction half done, because
    /// dropping one rolls it back. The connection stays usable.
    fn connection(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads a setting. Settings must not hold secrets; see [`secrets`].
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .connection()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.connection().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// A random id for this data directory, created on first use. It keeps the
    /// secrets of separate installations apart in the shared OS keychain.
    pub fn installation_id(&self) -> Result<String> {
        const KEY: &str = "installation_id";
        self.connection().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO NOTHING",
            params![KEY, random_id()],
        )?;
        Ok(self.setting(KEY)?.expect("inserted above"))
    }
}

fn random_id() -> String {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn unix_millis(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH).map_or(0, millis)
}

#[cfg(test)]
mod tests;
