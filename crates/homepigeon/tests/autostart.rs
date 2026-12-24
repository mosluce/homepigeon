//! Signs in as far as a test can. Changes what the current user really starts
//! at sign-in, so it only runs when asked for:
//! `cargo test -p homepigeon --test autostart -- --ignored`

use std::{
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn homepigeon(dir: &Path, arguments: &[&str]) {
    let output = Command::new(env!("CARGO_BIN_EXE_homepigeon"))
        .arg("--data-dir")
        .arg(dir)
        .args(arguments)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{arguments:?}: {error}");
}

fn succeeds(program: &str, arguments: &[&str]) -> bool {
    let status = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    status.is_ok_and(|status| status.success())
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use std::{fs, os::unix::fs::MetadataExt};

    const LABEL: &str = "io.github.mosluce.homepigeon";

    fn domain() -> String {
        let home = std::env::home_dir().unwrap();
        format!("gui/{}", fs::metadata(home).unwrap().uid())
    }

    fn file() -> String {
        let home = std::env::home_dir().unwrap();
        let file = home.join(format!("Library/LaunchAgents/{LABEL}.plist"));
        file.to_str().unwrap().into()
    }

    pub fn is_installed() -> bool {
        Path::new(&file()).exists()
    }

    pub fn sign_in() {
        assert!(succeeds("launchctl", &["bootstrap", &domain(), &file()]));
    }

    pub fn sign_out() {
        succeeds("launchctl", &["bootout", &format!("{}/{LABEL}", domain())]);
    }
}

/// Needs `loginctl enable-linger` and `sudo` without a password.
#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use std::{fs, os::unix::fs::MetadataExt};

    pub fn is_installed() -> bool {
        let units = std::env::home_dir().unwrap().join(".config/systemd/user");
        units.join("homepigeon.service").exists()
    }

    pub fn sign_in() {
        let user = fs::metadata("/proc/self").unwrap().uid();
        let user = format!("user@{user}.service");
        assert!(succeeds("sudo", &["-n", "systemctl", "restart", &user]));
    }

    pub fn sign_out() {}
}

#[cfg(windows)]
mod system {
    use super::*;

    const KEY: &str = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Run";

    fn powershell(script: &str) -> bool {
        succeeds("powershell", &["-NoProfile", "-Command", script])
    }

    pub fn is_installed() -> bool {
        powershell(&format!(
            "if (-not (Get-ItemProperty '{KEY}').homepigeon) {{ exit 1 }}"
        ))
    }

    /// Exactly what is noted, in the way that Windows starts it.
    pub fn sign_in() {
        assert!(powershell(&format!(
            "$command = (Get-ItemProperty '{KEY}').homepigeon; \
             $made = Invoke-CimMethod Win32_Process -MethodName Create \
             -Arguments @{{ CommandLine = $command }}; exit $made.ReturnValue"
        )));
    }

    pub fn sign_out() {}
}

/// Takes everything back when the test fails, too.
struct Undo<'a>(&'a Path);

impl Drop for Undo<'_> {
    fn drop(&mut self) {
        for arguments in [&["stop"][..], &["service", "uninstall"]] {
            let _ = Command::new(env!("CARGO_BIN_EXE_homepigeon"))
                .arg("--data-dir")
                .arg(self.0)
                .args(arguments)
                .output();
        }
        system::sign_out();
    }
}

#[test]
#[ignore = "changes what the current user starts at sign-in"]
fn the_broker_starts_at_sign_in_until_that_is_turned_off() {
    assert!(!system::is_installed(), "it is in use on this computer");
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data & 100% $HOME 資料");
    let _undo = Undo(&dir);
    homepigeon(&dir, &["service", "install"]);
    assert!(system::is_installed());
    // Only from the next sign-in on.
    assert!(!dir.join("console.json").exists());

    system::sign_in();
    let since = Instant::now();
    while !dir.join("console.json").exists() {
        assert!(
            since.elapsed() < Duration::from_secs(30),
            "it did not start"
        );
        thread::sleep(Duration::from_millis(100));
    }
    homepigeon(&dir, &["open", "--print"]);

    // Turning it off leaves the broker alone.
    homepigeon(&dir, &["service", "uninstall"]);
    assert!(!system::is_installed());
    homepigeon(&dir, &["open", "--print"]);
    homepigeon(&dir, &["stop"]);
    // Nothing starts it again.
    thread::sleep(Duration::from_secs(3));
    assert!(!dir.join("console.json").exists());
}
