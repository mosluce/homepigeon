//! Uses `sandbox-exec`, which is part of macOS. Apple calls it deprecated, but
//! its own programs depend on the same rules.
//!
//! The rules name the general `file-read*` and `file-write*` only. A rule for
//! one kind of reading, such as `file-read-data`, wins over a general one
//! wherever it stands, and would block what was allowed.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

use tokio::process::Command;

use crate::{Error, Limits, keep_in_place};

const PROGRAM: &str = "/usr/bin/sandbox-exec";

/// What every program needs, and what would let one act outside: other
/// programs do not run in the sandbox, so asking them is not allowed.
const BASE: &str = r##"(version 1)
(allow default)
(deny file-read* file-write* (subpath "/"))
(allow file-read-metadata (subpath "/"))
(allow file-read* (literal "/")
    (subpath "/System") (subpath "/usr") (subpath "/bin") (subpath "/sbin")
    (subpath "/Library") (subpath "/Applications") (subpath "/opt")
    (subpath "/private/etc") (subpath "/private/var/select")
    (subpath "/private/var/db/timezone") (subpath "/private/var/db/dyld")
    (subpath "/private/var/db/xcode_select_link")
    ; Where Apple's git and compilers are. If it could be changed, the owner's
    ; next git would start another program.
    (regex #"^/private/var/folders/[^/]+/[^/]+/T/xcrun_db"))
(allow file-read* file-write* (subpath "/dev"))
(deny mach-lookup)
(allow mach-lookup
    (global-name "com.apple.SecurityServer")
    (global-name "com.apple.SystemConfiguration.configd")
    (global-name "com.apple.bsd.dirhelper")
    (global-name "com.apple.dnssd.service")
    (global-name "com.apple.logd")
    (global-name "com.apple.securityd.xpc")
    (global-name "com.apple.system.logger")
    (global-name "com.apple.system.notification_center")
    (global-name "com.apple.system.opendirectoryd.libinfo")
    (global-name "com.apple.system.opendirectoryd.membership")
    (global-name "com.apple.trustd")
    (global-name "com.apple.trustd.agent"))
(deny network-outbound (remote unix-socket))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
(deny appleevent-send lsopen job-creation mach-priv-task-port)
(deny user-preference-read user-preference-write)
(deny signal)
(allow signal (target same-sandbox))
"##;

pub struct Sandbox {
    rules: String,
    /// The paths that the rules name, in order. They are passed as values, so
    /// that no character in them can change a rule.
    paths: Vec<PathBuf>,
}

impl Sandbox {
    pub fn new(limits: &Limits) -> Result<Self, Error> {
        let mut sandbox = Self {
            rules: BASE.into(),
            paths: Vec::new(),
        };
        // The last rule that fits wins.
        for path in &limits.read {
            sandbox.rule("allow file-read*", "subpath", path)?;
        }
        if limits.keychain {
            let home = std::env::home_dir().ok_or(Error::Unsupported)?;
            let keychains = home.join("Library/Keychains");
            sandbox.rule("allow file-read*", "subpath", &keychains)?;
            // The program changes the file itself, through a new one that
            // then replaces it.
            for (filter, name) in [
                ("literal", "login.keychain-db"),
                ("prefix", "login.keychain-db.sb-"),
                ("prefix", ".fl"),
            ] {
                sandbox.rule("allow file-write*", filter, &keychains.join(name))?;
            }
        }
        for path in &limits.write {
            sandbox.rule("allow file-read* file-write*", "subpath", path)?;
            sandbox.rule("allow network-outbound", "subpath", path)?;
        }
        for path in &limits.protected {
            sandbox.rule("deny file-write*", "subpath", path)?;
            // The rules see where a link leads to, not the link.
            if let Ok(real) = path.canonicalize()
                && real != *path
            {
                sandbox.rule("deny file-write*", "subpath", &real)?;
            }
        }
        for path in keep_in_place(limits) {
            sandbox.rule("deny file-write-unlink", "literal", path)?;
        }
        for path in &limits.hidden {
            let everything = "deny file-read* file-write* network-outbound";
            sandbox.rule(everything, "subpath", path)?;
        }
        Ok(sandbox)
    }

    fn rule(&mut self, action: &str, filter: &str, path: &Path) -> Result<(), Error> {
        if path.to_str().is_none() || !path.is_absolute() {
            return Err(Error::Unusable(path.into()));
        }
        let number = self.paths.len();
        let _ = writeln!(self.rules, "({action} ({filter} (param \"P{number}\")))");
        self.paths.push(path.into());
        Ok(())
    }

    pub fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(PROGRAM);
        command.arg("-p").arg(&self.rules);
        for (number, path) in self.paths.iter().enumerate() {
            command
                .arg("-D")
                .arg(format!("P{number}={}", path.display()));
        }
        command.arg(program);
        command
    }
}
