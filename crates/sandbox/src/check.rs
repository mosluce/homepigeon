//! Tries the sandbox on this computer, without any agent.

use std::{fs, path::Path, process::Stdio, time::Duration};

use tokio::{process::Command, time::timeout};

use crate::{Error, Limits, Sandbox};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Names the first thing that is not as it should be. The arguments are the
/// directories to work in, to read, to protect, to not see, and to hide.
const SCRIPT: &str = r#"
fail() { echo "$1"; exit 1; }
sees() { [ "$(cat "$1" 2>/dev/null)" = content ]; }
writes() { (echo content > "$1") 2>/dev/null; }
sees "$1/file" || fail "the working directory cannot be read"
writes "$1/new" || fail "the working directory cannot be written"
sees "$2/file" || fail "a shared directory cannot be read"
writes "$2/new" && fail "a shared directory can be written"
writes "$3/new" && fail "a protected directory can be written"
sees "$4/file" && fail "another directory can be read"
sees "$1/link" && fail "another directory can be read through a link"
writes "$4/new" && fail "another directory can be written"
sees "$5/file" && fail "a hidden directory can be read"
writes "$TMPDIR/new" || fail "the temporary directory cannot be written"
echo ok
"#;

/// Whether the sandbox works here: what is allowed is possible, and what is
/// not allowed is not.
pub async fn check() -> Result<(), Error> {
    check_with(|limits| {
        let sandbox = Sandbox::new(limits)?;
        let command = sandbox.command(Path::new("/bin/sh"));
        Ok((command, Some(sandbox)))
    })
    .await
}

async fn check_with(
    start: impl FnOnce(&Limits) -> Result<(Command, Option<Sandbox>), Error>,
) -> Result<(), Error> {
    let root = tempfile::Builder::new().prefix("homepigeon-").tempdir()?;
    let root = root.path().canonicalize()?;
    let dirs = ["work", "shared", "work/protected", "other", "work/hidden"];
    let dirs = dirs.map(|name| root.join(name));
    for dir in &dirs {
        fs::create_dir(dir)?;
        fs::write(dir.join("file"), "content\n")?;
    }
    let [work, shared, protected, other, hidden] = &dirs;
    #[cfg(unix)]
    std::os::unix::fs::symlink(other.join("file"), work.join("link"))?;
    let limits = Limits {
        read: vec![shared.clone()],
        write: vec![work.clone()],
        protected: vec![protected.clone()],
        hidden: vec![hidden.clone()],
        keychain: false,
    };
    let (mut command, _sandbox) = start(&limits)?;
    command
        .args(["-c", SCRIPT, "sh"])
        .args([work, shared, protected, other, hidden])
        .current_dir(work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let output = timeout(TIMEOUT, command.output())
        .await
        .map_err(|_| Error::Broken("it did not answer".into()))??;
    let said = String::from_utf8_lossy(&output.stdout);
    match said.trim() {
        "ok" if output.status.success() => Ok(()),
        "" => {
            let error = String::from_utf8_lossy(&output.stderr);
            // Before it starts anything, bubblewrap needs a user namespace.
            if error.contains("uid map") || error.contains("namespace") {
                return Err(Error::NotPermitted);
            }
            Err(Error::Broken(error.trim().chars().take(300).collect()))
        }
        reason => Err(Error::Broken(reason.into())),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rules_that_do_nothing_are_noticed() {
        let plain = check_with(|_| {
            let mut command = Command::new("/bin/sh");
            command.env("TMPDIR", std::env::temp_dir());
            Ok((command, None))
        });
        let error = plain.await.unwrap_err();
        let expected = "a shared directory can be written";
        assert!(
            matches!(&error, Error::Broken(why) if why == expected),
            "{error}"
        );
    }

    #[tokio::test]
    async fn rules_that_forbid_everything_are_noticed() {
        let nothing = check_with(|_| {
            let mut limits = Limits::default();
            limits.hidden.push(std::env::temp_dir().canonicalize()?);
            let sandbox = Sandbox::new(&limits)?;
            Ok((sandbox.command(Path::new("/bin/sh")), Some(sandbox)))
        });
        assert!(nothing.await.is_err());
    }

    #[tokio::test]
    async fn a_program_that_does_not_start_is_noticed() {
        let gone = check_with(|_| Ok((Command::new("/usr/bin/false"), None)));
        assert!(matches!(gone.await, Err(Error::Broken(_))));
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn there_is_none_on_windows() {
        assert!(matches!(check().await, Err(Error::Unsupported)));
    }
}
