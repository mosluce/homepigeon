//! Starts the broker when the user signs in, with what each system offers to
//! its users, so that it runs as them and without administrator rights.
//!
//! Turning it on or off only concerns the next sign-in. The broker that runs
//! now is left alone, because it may be the one that is asked.

#[cfg(any(test, target_os = "linux"))]
mod linux;
#[cfg(any(test, target_os = "macos"))]
mod macos;
#[cfg(any(test, windows))]
mod windows;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;
#[cfg(windows)]
use windows as system;

use std::{
    io,
    path::{Path, PathBuf},
};

/// Runs the broker.
pub const RUN_COMMAND: &str = "run";
/// Starts the same without a window, for Windows.
pub const BACKGROUND_COMMAND: &str = "background";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Off,
    On,
    /// It starts another program or data directory than this one.
    Other,
}

/// The text is for the owner.
#[derive(Debug)]
pub enum Error {
    Unsupported(&'static str),
    Io(io::Error),
}

impl std::error::Error for Error {}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(reason) => f.write_str(reason),
            Self::Io(error) => write!(f, "無法變更自動啟動：{error}"),
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// What to start, and where that is noted.
#[derive(Debug, Clone)]
pub struct Autostart {
    program: PathBuf,
    data_dir: Option<PathBuf>,
    command: &'static str,
    /// A directory, or a registry key on Windows.
    place: Option<PathBuf>,
    /// The system looks at `place`, so it has to be told about changes.
    real: bool,
}

impl Autostart {
    /// `data_dir` can be left out if the program finds it on its own.
    /// `command` tells the program what to do.
    pub fn new(program: PathBuf, data_dir: Option<PathBuf>, command: &'static str) -> Self {
        Self {
            program,
            data_dir,
            command,
            place: system::place(),
            real: true,
        }
    }

    /// Notes everything at `place`, where the system does not look.
    #[doc(hidden)]
    pub fn for_test(program: PathBuf, place: PathBuf) -> Self {
        Self {
            program,
            data_dir: Some(place.clone()),
            command: RUN_COMMAND,
            place: Some(place),
            real: false,
        }
    }

    pub fn program(&self) -> &Path {
        &self.program
    }

    pub fn state(&self) -> Result<State, Error> {
        let Some(place) = &self.place else {
            return Ok(State::Off);
        };
        let Some(found) = system::read(place)? else {
            return Ok(State::Off);
        };
        let expected = self.arguments().and_then(|(program, data_dir)| {
            system::entry(program, data_dir, self.command, "").map_err(Error::Unsupported)
        });
        Ok(match expected {
            Ok(expected) if without_path(&found).eq(without_path(&expected)) => State::On,
            _ => State::Other,
        })
    }

    pub fn enable(&self) -> Result<(), Error> {
        if self.real {
            system::check().map_err(Error::Unsupported)?;
        }
        let place = self.place.as_ref().ok_or(NO_HOME)?;
        let (program, data_dir) = self.arguments()?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let entry = system::entry(program, data_dir, self.command, &usable_path(&path))
            .map_err(Error::Unsupported)?;
        system::write(place, &entry)?;
        if self.real {
            system::changed();
        }
        Ok(())
    }

    /// Succeeds if there was nothing to remove.
    pub fn disable(&self) -> Result<(), Error> {
        let Some(place) = &self.place else {
            return Ok(());
        };
        system::remove(place)?;
        if self.real {
            system::changed();
        }
        Ok(())
    }

    fn arguments(&self) -> Result<(&str, Option<&str>), Error> {
        fn text(path: &Path) -> Result<&str, Error> {
            path.to_str().filter(|text| plain(text)).ok_or(ODD_PATH)
        }
        let data_dir = self.data_dir.as_deref().map(text).transpose()?;
        Ok((text(&self.program)?, data_dir))
    }
}

#[cfg(unix)]
fn read_file(file: &Path) -> io::Result<Option<String>> {
    match std::fs::read(file) {
        // Whatever cannot be read as text is not ours.
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn remove_file(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

const NO_HOME: Error = Error::Unsupported("找不到你的家目錄，無法設定自動啟動。");
const ODD_PATH: Error =
    Error::Unsupported("homepigeon 或資料目錄的路徑含有無法使用的字元，請移到其他位置。");

fn plain(text: &str) -> bool {
    !text.contains(char::is_control)
}

/// The `PATH` line changes from terminal to terminal, which does not matter.
fn without_path(entry: &str) -> impl Iterator<Item = &str> {
    entry.lines().filter(|line| {
        let line = line.trim_start();
        !line.starts_with("<key>PATH</key>") && !line.starts_with("Environment=\"PATH=")
    })
}

/// What starts at sign-in does not get the `PATH` of a terminal, but the agent
/// needs it to find its tools. No other variable is kept, because there may be
/// keys in them.
fn usable_path(path: &std::ffi::OsStr) -> String {
    let mut seen = Vec::new();
    for directory in std::env::split_paths(path) {
        let Some(text) = directory.to_str() else {
            continue;
        };
        if directory.is_absolute() && plain(text) && !seen.iter().any(|s| s == text) {
            seen.push(text.to_string());
        }
    }
    seen.join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_can_be_turned_on_and_off_again() {
        let root = tempfile::tempdir().unwrap();
        let place = root.path().join("new & <odd> 位置");
        let program = root.path().join("homepigeon 100% $HOME");
        let ours = Autostart::for_test(program, place.clone());
        assert_eq!(ours.state().unwrap(), State::Off);
        ours.disable().unwrap();
        ours.enable().unwrap();
        assert_eq!(ours.state().unwrap(), State::On);

        let moved = Autostart::for_test(root.path().join("moved"), place);
        assert_eq!(moved.state().unwrap(), State::Other);
        moved.enable().unwrap();
        assert_eq!(moved.state().unwrap(), State::On);
        assert_eq!(ours.state().unwrap(), State::Other);

        ours.disable().unwrap();
        assert_eq!(moved.state().unwrap(), State::Off);
    }

    #[test]
    fn a_path_that_would_break_the_entry_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let odd = Autostart::for_test("/a\nb".into(), root.path().join("place"));
        assert!(matches!(odd.enable(), Err(Error::Unsupported(_))));
        assert_eq!(odd.state().unwrap(), State::Off);
    }

    #[cfg(unix)]
    #[test]
    fn only_usable_directories_are_kept() {
        let path = usable_path("/b:relative:~/x:/a:/b::/c\n/d:/usr/bin".as_ref());
        assert_eq!(path, "/b:/a:/usr/bin");
    }
}
