//! Finds the `claude` program.

use std::{
    env,
    path::{Path, PathBuf},
};

use homepigeon_process::find_program;

/// npm installs a `.cmd` script on Windows, the native installer an `.exe`.
const NAMES: &[&str] = if cfg!(windows) {
    &["claude.exe", "claude.cmd"]
} else {
    &["claude"]
};

pub fn find() -> Option<PathBuf> {
    find_program(NAMES, usual_places())
}

fn usual_places() -> impl Iterator<Item = PathBuf> {
    let home = env::home_dir().into_iter();
    let in_home = home.flat_map(|home| {
        [".local/bin", ".claude/local", ".npm-global/bin"].map(|place| home.join(place))
    });
    let npm = env::var_os("APPDATA").map(|data| Path::new(&data).join("npm"));
    let shared = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    in_home.chain(npm).chain(shared)
}
