//! The per-user data directory and the lock that keeps one broker per directory.

use std::{
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
};

use anyhow::Context;

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("homepigeon is already running with this data directory")]
    AlreadyRunning,
    #[error("could not lock the data directory")]
    Io(#[from] io::Error),
}

pub struct DataDir(PathBuf);

impl DataDir {
    /// Uses `path`, or the platform's per-user data directory. A directory we
    /// create is private to the user; an existing one must already be.
    pub fn open(path: Option<PathBuf>) -> anyhow::Result<Self> {
        let path = match path {
            Some(path) => path,
            None => {
                default_path().context("could not find your home directory; pass --data-dir")?
            }
        };
        create_private(&path)
            .with_context(|| format!("could not prepare the data directory {}", path.display()))?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn is_default(&self) -> bool {
        default_path().is_ok_and(|path| path == self.0)
    }

    pub fn logs(&self) -> PathBuf {
        self.0.join("logs")
    }

    /// Held by the broker.
    pub fn lock(&self) -> Result<File, LockError> {
        self.lock_file("broker.lock")
    }

    /// Held by the desktop app.
    pub fn lock_app(&self) -> Result<File, LockError> {
        self.lock_file("app.lock")
    }

    fn lock_file(&self, name: &str) -> Result<File, LockError> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.0.join(name))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => Err(LockError::AlreadyRunning),
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

fn default_path() -> anyhow::Result<PathBuf> {
    use etcetera::BaseStrategy;

    let base = etcetera::base_strategy::choose_native_strategy()?;
    // On Windows `data_dir` roams between computers, which would corrupt a
    // live database. `cache_dir` is `%LOCALAPPDATA%`, which does not.
    let parent = if cfg!(windows) {
        base.cache_dir()
    } else {
        base.data_dir()
    };
    Ok(parent.join("homepigeon"))
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let mode = fs::metadata(path)?.permissions().mode();
    if mode & 0o077 != 0 {
        // Refuse rather than chmod: the directory may be shared on purpose.
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "other users can access it (mode {:o}); run chmod 700",
                mode & 0o777
            ),
        ));
    }
    Ok(())
}

/// The default location, `%LOCALAPPDATA%`, is already private to the user and
/// new directories inherit that. A custom `--data-dir` keeps its parent's ACL.
#[cfg(not(unix))]
fn create_private(path: &Path) -> io::Result<()> {
    fs::create_dir_all(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_path_follows_the_platform() {
        let path = default_path().unwrap();
        let expected = if cfg!(windows) {
            Path::new("AppData/Local/homepigeon")
        } else if cfg!(target_os = "macos") {
            Path::new("Library/Application Support/homepigeon")
        } else {
            Path::new(".local/share/homepigeon")
        };
        assert!(path.ends_with(expected), "{}", path.display());
    }
}
