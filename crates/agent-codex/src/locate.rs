//! Finds the `codex` program.

use std::{
    env,
    path::{Path, PathBuf},
};

use homepigeon_process::find_program;

/// npm installs a `.cmd` script on Windows, the native installer an `.exe`.
const NAMES: &[&str] = if cfg!(windows) {
    &["codex.exe", "codex.cmd"]
} else {
    &["codex"]
};

pub fn find() -> Option<PathBuf> {
    find_program(NAMES, usual_places())
}

fn usual_places() -> impl Iterator<Item = PathBuf> {
    let home = env::home_dir().into_iter();
    let in_home =
        home.flat_map(|home| [".local/bin", ".npm-global/bin"].map(|place| home.join(place)));
    let below = |variable: &str, place: &str| {
        env::var_os(variable).map(|directory| Path::new(&directory).join(place))
    };
    let shared = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
    in_home
        .chain(below("LOCALAPPDATA", "Programs/OpenAI/Codex/bin"))
        .chain(below("APPDATA", "npm"))
        .chain(shared)
}
