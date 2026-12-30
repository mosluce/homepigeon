//! Looks for installed programs.

use std::{
    env,
    path::{Path, PathBuf},
};

/// Looks for one of `names` in `PATH` first, so the same program runs as in the
/// user's terminal, and then in `places`. A broker that starts at sign-in has a
/// shorter `PATH` than a terminal.
pub fn find_program(names: &[&str], places: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    find_in(names, env::split_paths(&path).chain(places))
}

fn find_in(names: &[&str], directories: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    directories
        // A relative entry would depend on where the broker was started.
        .filter(|directory| directory.is_absolute())
        // The owner sees the path, so Windows should not get a mix of slashes.
        .map(|directory| directory.components().collect::<PathBuf>())
        .flat_map(|directory| names.iter().map(move |name| directory.join(name)))
        .find(|file| is_program(file))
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

    const NAMES: &[&str] = &["tool.exe", "tool"];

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
        let search = |places: &[&PathBuf]| find_in(NAMES, places.iter().map(|p| p.to_path_buf()));
        let found = search(&[&empty, &folder, &first, &second]).unwrap();
        assert_eq!(found.parent(), Some(first.as_path()));
        assert_eq!(search(&[&empty, &folder]), None);
        assert_eq!(search(&[&PathBuf::from(".")]), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_path_has_one_kind_of_slash() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join(".local/bin");
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("tool"), "").unwrap();
        let found = find_in(NAMES, [directory].into_iter()).unwrap();
        let found = found.to_str().unwrap();
        assert!(found.ends_with(r"\.local\bin\tool"), "{found}");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_run_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("tool"), "").unwrap();
        assert_eq!(
            find_in(NAMES, [root.path().to_path_buf()].into_iter()),
            None
        );
    }
}
