//! Starts a program so that it, and everything it starts, sees only the files
//! it was given. The operating system enforces that.
//!
//! Only what is listed is allowed. A forgotten path then breaks something,
//! while with a list of what is forbidden it would leak.

mod agent;
mod check;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod unsupported;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
use unsupported as system;

use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

use tokio::process::Command;

pub use agent::{TAKES_EFFECT, git_settings, program_files};
pub use check::{Trial, check};

/// What a program can see. The directories of the operating system and of
/// installed programs are always readable.
///
/// If a path is in more than one list, `hidden` counts first, then
/// `protected`, then `write`, and `read` last. Each list also covers
/// everything inside its paths.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    /// Never written, even if it does not exist yet: what would take effect
    /// outside of the sandbox later.
    pub protected: Vec<PathBuf>,
    pub hidden: Vec<PathBuf>,
    /// Lets a program renew a sign-in that it keeps in the keychain of macOS.
    pub keychain: bool,
}

/// Why there is no sandbox. The program must not be started without it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("there is no sandbox for this operating system")]
    Unsupported,
    #[error("bubblewrap is not installed")]
    NotInstalled,
    /// For example because AppArmor restricts user namespaces.
    #[error("the operating system does not let bubblewrap work")]
    NotPermitted,
    /// It is gone, or now leads somewhere else.
    #[error("{} is not the directory it was", .0.display())]
    Moved(PathBuf),
    #[error("{} has characters that cannot be used", .0.display())]
    Unusable(PathBuf),
    /// It started, but did not do what it should.
    #[error("the sandbox does not work: {0}")]
    Broken(String),
    #[error("the sandbox could not be prepared")]
    Io(#[from] io::Error),
}

/// Must be kept until the program has ended.
pub struct Sandbox {
    system: system::Sandbox,
    temp: tempfile::TempDir,
}

impl Sandbox {
    /// Paths in `read` and `write` must exist and be real, without links, so
    /// that nobody can point them elsewhere after the owner chose them.
    pub fn new(limits: &Limits) -> Result<Self, Error> {
        for path in limits.read.iter().chain(&limits.write) {
            if path.canonicalize().ok().as_ref() != Some(path) {
                return Err(Error::Moved(path.clone()));
            }
        }
        let temp = tempfile::Builder::new().prefix("homepigeon-").tempdir()?;
        let mut limits = limits.clone();
        limits.write.push(temp.path().canonicalize()?);
        Ok(Self {
            system: system::Sandbox::new(&limits)?,
            temp,
        })
    }

    /// A directory for temporary files that only this program uses.
    pub fn temp(&self) -> &Path {
        self.temp.path()
    }

    /// Takes arguments, variables and pipes like a command without sandbox.
    pub fn command(&self, program: &Path) -> Command {
        let mut command = self.system.command(program);
        command.env("TMPDIR", self.temp());
        // Git copies hooks into new repositories, which is not allowed.
        command.env("GIT_TEMPLATE_DIR", "");
        command
    }
}

/// The directories between a writable path and a protected one inside it.
/// Whoever renames them could replace what is protected.
#[cfg_attr(windows, allow(dead_code))]
fn keep_in_place(limits: &Limits) -> BTreeSet<&Path> {
    let writable = |path: &Path| {
        let inside = |root: &PathBuf| path.starts_with(root) && path != root;
        limits.write.iter().any(inside)
    };
    limits
        .protected
        .iter()
        .flat_map(|path| path.ancestors().skip(1))
        .filter(|path| writable(path))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_leads_to_something_protected_stays_in_place() {
        let limits = Limits {
            write: vec!["/work".into(), "/work/deep/er".into()],
            protected: vec![
                "/work/.git/hooks".into(),
                "/work/.claude".into(),
                "/work/deep/er/.git/hooks".into(),
                "/other/.git/hooks".into(),
            ],
            ..Limits::default()
        };
        let kept: Vec<_> = keep_in_place(&limits).into_iter().collect();
        let expected = [
            "/work/.git",
            "/work/deep",
            "/work/deep/er",
            "/work/deep/er/.git",
        ];
        assert_eq!(kept, expected.map(Path::new));
    }
}
