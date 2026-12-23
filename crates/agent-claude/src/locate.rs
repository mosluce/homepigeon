//! Finds the `claude` program.

use std::{
    env,
    path::{Path, PathBuf},
};

/// npm installs a `.cmd` script on Windows, the native installer an `.exe`.
const NAMES: &[&str] = if cfg!(windows) {
    &["claude.exe", "claude.cmd"]
} else {
    &["claude"]
};

/// Looks in `PATH` first, so the same program runs as in the user's terminal.
/// A broker that starts at sign-in has a shorter `PATH`, hence the rest.
pub fn find() -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    find_in(env::split_paths(&path).chain(usual_places()))
}

fn find_in(directories: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    directories
        // A relative entry would depend on where the broker was started.
        .filter(|directory| directory.is_absolute())
        .flat_map(|directory| NAMES.iter().map(move |name| directory.join(name)))
        .find(|file| is_program(file))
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

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    file.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(file: &Path) -> bool {
    file.is_file()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_first_program_in_the_search_order_wins() {
        let root = tempfile::tempdir().unwrap();
        let place = |name: &str| {
            let directory = root.path().join(name);
            fs::create_dir(&directory).unwrap();
            directory
        };
        let (empty, folder, first, second) = (
            place("empty"),
            place("folder"),
            place("first"),
            place("second"),
        );
        fs::create_dir(folder.join(NAMES[0])).unwrap();
        for directory in [&first, &second] {
            let file = directory.join(NAMES[NAMES.len() - 1]);
            fs::write(&file, "").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let search = |places: &[&PathBuf]| find_in(places.iter().map(|p| p.to_path_buf()));
        let found = search(&[&empty, &folder, &first, &second]).unwrap();
        assert_eq!(found.parent(), Some(first.as_path()));
        assert_eq!(search(&[&empty, &folder]), None);
        assert_eq!(search(&[&PathBuf::from(".")]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_run_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("claude"), "").unwrap();
        assert_eq!(find_in([root.path().to_path_buf()].into_iter()), None);
    }
}
