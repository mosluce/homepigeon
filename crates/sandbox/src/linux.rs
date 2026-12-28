//! Uses `bwrap` from the bubblewrap package. The program gets a file system
//! of its own that holds only what it may see.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use tokio::process::Command;

use crate::{Error, Limits, keep_in_place};

const PROGRAMS: [&str; 2] = ["/usr/bin/bwrap", "/usr/local/bin/bwrap"];
/// Those that do not exist are left out.
const SYSTEM: [&str; 6] = [
    "/usr",
    "/etc",
    "/opt",
    "/nix/store",
    "/home/linuxbrew/.linuxbrew",
    // Where /etc/resolv.conf usually leads to.
    "/run/systemd/resolve",
];
/// Links into /usr on current systems, and directories on others.
const LINKS: [&str; 5] = ["/bin", "/sbin", "/lib", "/lib32", "/lib64"];
/// They lead to programs outside, which would act for whoever asks.
const VARIABLES: [&str; 5] = [
    "DBUS_SESSION_BUS_ADDRESS",
    "DISPLAY",
    "SSH_AUTH_SOCK",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
];

pub struct Sandbox {
    program: PathBuf,
    args: Vec<PathBuf>,
    _placeholders: Vec<Placeholder>,
}

impl Sandbox {
    pub fn new(limits: &Limits) -> Result<Self, Error> {
        let program = PROGRAMS.into_iter().map(PathBuf::from);
        let program = program
            .into_iter()
            .find(|path| path.is_file())
            .ok_or(Error::NotInstalled)?;
        let mut args: Vec<PathBuf> = Vec::new();
        let mut add = |parts: &[&Path]| args.extend(parts.iter().map(|part| part.to_path_buf()));
        let option = Path::new;
        for flag in [
            "--die-with-parent",
            "--unshare-pid",
            "--unshare-ipc",
            // Otherwise it could type into the terminal of the broker.
            "--new-session",
        ] {
            add(&[option(flag)]);
        }
        add(&[option("--proc"), option("/proc")]);
        add(&[option("--dev"), option("/dev")]);
        add(&[option("--tmpfs"), option("/tmp")]);
        for path in SYSTEM.map(Path::new) {
            add(&[option("--ro-bind-try"), path, path]);
        }
        for path in LINKS.map(Path::new) {
            match fs::read_link(path) {
                Ok(target) => add(&[option("--symlink"), &target, path]),
                Err(_) => add(&[option("--ro-bind-try"), path, path]),
            }
        }
        // What comes later covers what came before.
        for path in &limits.read {
            add(&[option("--ro-bind"), path, path]);
        }
        for path in &limits.write {
            add(&[option("--bind"), path, path]);
        }
        // A directory that something is mounted on cannot be renamed.
        for path in keep_in_place(limits) {
            if path.is_dir() && !path.is_symlink() {
                add(&[option("--bind"), path, path]);
            }
        }
        let mut placeholders = Vec::new();
        for path in &limits.protected {
            // The program cannot create it anywhere else, and not without the
            // directory it belongs to.
            let writable = limits.write.iter().any(|root| path.starts_with(root));
            if writable && path.parent().is_some_and(Path::is_dir) {
                placeholders.extend(Placeholder::if_missing(path)?);
            }
            if !path.exists() {
                continue;
            }
            // Nothing can be mounted on a link, so it could be replaced.
            if path.canonicalize()? != *path {
                return Err(Error::Unusable(path.clone()));
            }
            add(&[option("--ro-bind"), path, path]);
        }
        for path in &limits.hidden {
            if path.is_dir() {
                add(&[option("--tmpfs"), path]);
                add(&[option("--remount-ro"), path]);
            }
        }
        // What is written next to the mounts would seem to be saved, and be
        // gone afterwards.
        add(&[option("--remount-ro"), option("/")]);
        Ok(Self {
            program,
            args,
            _placeholders: placeholders,
        })
    }

    pub fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args).arg("--").arg(program);
        for name in VARIABLES {
            command.env_remove(name);
        }
        command
    }
}

/// Something harmless in the place of a protected path that does not exist,
/// since only what exists can be made read-only. Goes away with the last
/// sandbox that uses it.
struct Placeholder(PathBuf);

static PLACEHOLDERS: Mutex<BTreeMap<PathBuf, usize>> = Mutex::new(BTreeMap::new());
const EMPTY_JSON: &str = "{}\n";

impl Placeholder {
    fn if_missing(path: &Path) -> io::Result<Option<Self>> {
        let mut used = PLACEHOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = used.get_mut(path) {
            *count += 1;
            return Ok(Some(Self(path.into())));
        }
        if path.symlink_metadata().is_ok() {
            return Ok(None);
        }
        if path.extension().is_some_and(|end| end == "json") {
            fs::File::create_new(path)?.write_all(EMPTY_JSON.as_bytes())?;
        } else {
            fs::create_dir(path)?;
        }
        used.insert(path.into(), 1);
        Ok(Some(Self(path.into())))
    }
}

impl Drop for Placeholder {
    fn drop(&mut self) {
        let mut used = PLACEHOLDERS.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(count) = used.get_mut(&self.0) else {
            return;
        };
        *count -= 1;
        if *count > 0 {
            return;
        }
        used.remove(&self.0);
        // The owner may have put something there meanwhile.
        if self.0.is_dir() {
            let _ = fs::remove_dir(&self.0);
        } else if fs::read_to_string(&self.0).is_ok_and(|text| text == EMPTY_JSON) {
            let _ = fs::remove_file(&self.0);
        }
    }
}
