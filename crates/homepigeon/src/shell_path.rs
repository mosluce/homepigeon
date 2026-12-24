//! The `PATH` of the user's terminal. What starts from the Finder or at sign-in
//! only gets the one of the system, with which the agent would not find the
//! tools that it uses there.

use std::ffi::OsString;

#[cfg(target_os = "macos")]
pub fn find() -> Option<OsString> {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let found = unix::ask(&shell, std::time::Duration::from_secs(10))?;
    let inherited = std::env::var_os("PATH").unwrap_or_default();
    let mut all: Vec<_> = std::env::split_paths(&found).collect();
    for directory in std::env::split_paths(&inherited) {
        if !all.contains(&directory) {
            all.push(directory);
        }
    }
    std::env::join_paths(all).ok()
}

/// Programs get the user's `PATH` on Windows.
#[cfg(not(target_os = "macos"))]
pub fn find() -> Option<OsString> {
    None
}

#[cfg(any(target_os = "macos", all(test, unix)))]
mod unix {
    use std::{
        ffi::OsStr,
        io::{BufRead, BufReader},
        os::unix::process::CommandExt,
        process::{Command, Stdio},
        sync::mpsc,
        thread,
        time::Duration,
    };

    const MARK: &str = "__homepigeon_path__";

    /// Nothing but the `PATH` is taken over, because other variables may hold
    /// keys. The shell's files may print something of their own.
    pub fn ask(shell: &OsStr, patience: Duration) -> Option<String> {
        let mut child = Command::new(shell)
            .args(["-l", "-i", "-c"])
            .arg(format!("printf '\\n%s%s%s\\n' {MARK} \"$PATH\" {MARK}"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Away from a terminal that we may have been started from.
            .process_group(0)
            .spawn()
            .ok()?;
        let output = BufReader::new(child.stdout.take()?);
        let (send, receive) = mpsc::channel();
        // Not waited for: something the shell started may keep the pipe open.
        thread::spawn(move || {
            let found = output.split(b'\n').map_while(Result::ok).find_map(|line| {
                let line = String::from_utf8(line).ok()?;
                let path = line.strip_prefix(MARK)?.strip_suffix(MARK)?;
                Some(path.to_string())
            });
            let _ = send.send(found);
        });
        let found = receive.recv_timeout(patience).ok().flatten();
        let _ = child.kill();
        let _ = child.wait();
        found.filter(|path| path.starts_with('/'))
    }

    #[cfg(test)]
    mod tests {
        use std::time::Instant;

        use super::*;

        fn shell(body: &str) -> (tempfile::TempDir, std::path::PathBuf) {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("shell");
            // Written by another process. If this one had the file open while
            // another test starts a program, that program would keep it open
            // for a moment, and Linux refuses to run a file being written.
            let written = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                    "sh",
                    body,
                ])
                .arg(&file)
                .status()
                .unwrap();
            assert!(written.success());
            (dir, file)
        }

        #[test]
        fn the_path_is_found_among_other_output() {
            let (_dir, file) =
                shell("echo welcome; export PATH='/my tools:/usr/bin:/bin'; eval \"$4\"; echo bye");
            let path = ask(file.as_os_str(), Duration::from_secs(10));
            assert_eq!(path.as_deref(), Some("/my tools:/usr/bin:/bin"));
        }

        #[test]
        fn a_shell_that_fails_or_hangs_is_given_up() {
            let (_dir, file) = shell("exit 1");
            assert_eq!(ask(file.as_os_str(), Duration::from_secs(10)), None);
            assert_eq!(ask("/no/shell".as_ref(), Duration::from_secs(10)), None);
            let (_dir, file) = shell("exec sleep 30");
            let since = Instant::now();
            assert_eq!(ask(file.as_os_str(), Duration::from_millis(200)), None);
            assert!(since.elapsed() < Duration::from_secs(10));
        }
    }
}
