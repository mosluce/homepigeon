//! Opening, upgrading and backing up the database.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use rusqlite::{Connection, OpenFlags, TransactionBehavior};

use crate::{Result, StoreError, unix_millis};

/// Entry `n` upgrades format `n` to `n + 1`. Never edit a released entry.
pub const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/0001_initial.sql"),
    include_str!("../migrations/0002_agents.sql"),
    include_str!("../migrations/0003_line_accounts.sql"),
    include_str!("../migrations/0004_granted.sql"),
    include_str!("../migrations/0005_sandbox.sql"),
];

/// Marks the file as ours, so another program's database is never upgraded.
const APPLICATION_ID: i64 = 0x484f_5049; // "HOPI"
const BACKUP_PREFIX: &str = "homepigeon-before-upgrade-";
const KEEP_BACKUPS: usize = 3;

pub fn open(dir: &Path, path: &Path, migrations: &[&str]) -> Result<Connection> {
    let latest = i64::try_from(migrations.len()).expect("few migrations");
    // A leftover empty file means an earlier first start was cut short.
    let exists = fs::metadata(path).is_ok_and(|file| file.len() > 0);
    if exists {
        check_format(path, latest)?;
    }

    let mut connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    // Events must survive a power cut once the channel was told we have them.
    connection.pragma_update(None, "synchronous", "FULL")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    // Overwrite deleted messages instead of leaving them in free pages.
    connection.pragma_update(None, "secure_delete", true)?;

    let current = format(&connection)?;
    if current < latest {
        if current > 0 {
            back_up(&connection, dir, current).map_err(StoreError::Backup)?;
        }
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for migration in &migrations[usize::try_from(current).expect("checked above")..] {
            transaction.execute_batch(migration)?;
        }
        transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
        transaction.pragma_update(None, "user_version", latest)?;
        transaction.commit()?;
        tracing::info!(from = current, to = latest, "database format upgraded");
    }
    Ok(connection)
}

/// Uses a read-only connection, so data we must not touch stays as it is.
fn check_format(path: &Path, latest: i64) -> Result<()> {
    let connection = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let found = format(&connection)?;
    let id: i64 = connection.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let tables: i64 =
        connection.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
    // Creating the tables and marking the file happen in one transaction, so
    // an unmarked file is only ours if it is still empty.
    if id != APPLICATION_ID && (id, found, tables) != (0, 0, 0) {
        return Err(StoreError::NotOurs(path.to_path_buf()));
    }
    if found > latest {
        return Err(StoreError::TooNew {
            found,
            supported: latest,
        });
    }
    Ok(())
}

fn format(connection: &Connection) -> rusqlite::Result<i64> {
    connection.pragma_query_value(None, "user_version", |row| row.get(0))
}

pub fn back_up(connection: &Connection, dir: &Path, format: i64) -> io::Result<()> {
    let name = format!(
        "{BACKUP_PREFIX}{:015}-format{format}.db",
        unix_millis(SystemTime::now())
    );
    // A crash here must not leave a partial file that looks like a backup.
    let partial = dir.join("homepigeon-backup.partial");
    match fs::remove_file(&partial) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let target = partial
        .to_str()
        .ok_or_else(|| io::Error::other("the data directory path is not valid Unicode"))?;
    connection
        .execute("VACUUM INTO ?1", [target])
        .map_err(io::Error::other)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&partial)?
        .sync_all()?;
    fs::rename(&partial, dir.join(name))?;

    let mut old = backups(dir)?;
    old.truncate(old.len().saturating_sub(KEEP_BACKUPS));
    for path in old {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Backups made by [`back_up`], oldest first.
pub fn backups(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(BACKUP_PREFIX) && name.ends_with(".db") {
            found.push(entry.path());
        }
    }
    found.sort();
    Ok(found)
}
