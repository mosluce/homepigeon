//! `homepigeon-app`: an icon in the menu bar or the notification area.

use std::{path::PathBuf, time::Duration};

use anyhow::Context;
use clap::Parser;

use crate::{
    data_dir::{DataDir, LockError},
    keeper::Keeper,
    open::Remote,
};

pub const AVAILABLE: bool = cfg!(any(target_os = "macos", windows));
/// Given to the app when the system starts it.
pub const AT_SIGN_IN: &str = "--at-sign-in";

/// Shows homepigeon in the menu bar or the notification area.
#[derive(Parser)]
#[command(version)]
pub struct App {
    #[arg(long, env = "HOMEPIGEON_DATA_DIR", value_name = "DIR")]
    data_dir: Option<PathBuf>,
    /// Does not open the browser on its own.
    #[arg(long)]
    at_sign_in: bool,
}

impl App {
    pub fn run(self) -> anyhow::Result<()> {
        anyhow::ensure!(AVAILABLE, "there is no desktop app for this system");
        let data = DataDir::open(self.data_dir)?;
        // Held until this process ends.
        let _lock = match data.lock_app() {
            Ok(lock) => lock,
            Err(LockError::AlreadyRunning) if self.at_sign_in => return Ok(()),
            Err(LockError::AlreadyRunning) => return open_console(&data),
            Err(error) => return Err(error.into()),
        };
        let program = std::env::current_exe()
            .context("could not find this program")?
            .with_file_name(format!("homepigeon{}", std::env::consts::EXE_SUFFIX));
        show(Keeper::new(data, program, self.at_sign_in)?)
    }
}

/// Of the one that runs already, which may have just been started.
fn open_console(data: &DataDir) -> anyhow::Result<()> {
    let remote = Remote::new(data.path())?;
    let mut result = remote.open_console();
    for _ in 0..50 {
        if result.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        result = remote.open_console();
    }
    result
}

#[cfg(not(any(target_os = "macos", windows)))]
fn show(_: Keeper) -> anyhow::Result<()> {
    unreachable!("there is no desktop app for this system")
}

#[cfg(any(target_os = "macos", windows))]
fn show(keeper: Keeper) -> anyhow::Result<()> {
    crate::icon::show(keeper)
}
