//! Looking through the folders of this computer to choose one. The browser's
//! own dialog does not tell a page the full path.

use std::{
    fs, io,
    path::{Component, Path, PathBuf},
};

use crate::{Engine, Refused, settings::unquote};

/// More than anybody would look through.
const MOST: usize = 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub path: String,
}

/// A folder and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folders {
    pub path: String,
    pub parent: Option<String>,
    /// Sorted by name.
    pub inside: Vec<Folder>,
    /// How many are left out because their names start with a dot.
    pub hidden: usize,
    /// There are more than are listed.
    pub more: bool,
    /// Why the content is not known.
    pub problem: Option<String>,
    /// The folder that was asked for does not exist, so this is one around it.
    pub instead: bool,
    pub home: Option<String>,
    /// The other places to start from, on Windows.
    pub drives: Vec<String>,
}

impl Engine {
    /// Starts at the home directory if `path` is empty.
    pub async fn folders(&self, path: &str, with_hidden: bool) -> Result<Folders, Refused> {
        let path = PathBuf::from(unquote(path));
        tokio::task::spawn_blocking(move || look(&path, with_hidden))
            .await
            .expect("looking at a directory does not panic")
            .ok_or_else(|| Refused::invalid("找不到可以瀏覽的資料夾，請直接輸入路徑。"))
    }

    /// Returns the path of the new folder.
    pub async fn create_folder(&self, parent: &str, name: &str) -> Result<String, Refused> {
        let (parent, name) = (PathBuf::from(parent), name.trim().to_string());
        if !parent.is_absolute() {
            return Err(Refused::invalid("請填入完整的絕對路徑。"));
        }
        if !is_plain_name(&name) {
            return Err(Refused::invalid(
                "請填入資料夾名稱，不能包含 / \\ : * ? \" < > | 等字元。",
            ));
        }
        let path = parent.join(name);
        let text = path
            .to_str()
            .ok_or_else(|| Refused::invalid("路徑含有無法使用的字元。"))?
            .to_string();
        tokio::task::spawn_blocking(move || fs::create_dir(path))
            .await
            .expect("creating a directory does not panic")
            .map_err(|error| {
                Refused::Invalid(match error.kind() {
                    io::ErrorKind::AlreadyExists => "已經有同名的檔案或資料夾。".into(),
                    io::ErrorKind::PermissionDenied => "沒有權限在這裡建立資料夾。".into(),
                    _ => format!("無法建立資料夾：{error}"),
                })
            })?;
        Ok(text)
    }
}

/// One new level, and nothing that Windows reads in another way.
fn is_plain_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(part)) if part == name)
        && parts.next().is_none()
        && !name.contains(|c: char| c.is_control() || "/\\:*?\"<>|".contains(c))
}

fn look(asked: &Path, with_hidden: bool) -> Option<Folders> {
    let home = std::env::home_dir().filter(|home| home.is_dir());
    let found = asked
        .ancestors()
        .find(|path| path.is_absolute() && path.is_dir());
    let path = found.or(home.as_deref())?;
    let mut folders = Folders {
        path: path.to_str()?.into(),
        parent: path.parent().and_then(Path::to_str).map(Into::into),
        inside: Vec::new(),
        hidden: 0,
        more: false,
        problem: None,
        instead: !asked.as_os_str().is_empty() && found != Some(asked),
        home: home.as_deref().and_then(Path::to_str).map(Into::into),
        drives: drives(),
    };
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            folders.problem = Some(match error.kind() {
                io::ErrorKind::PermissionDenied => "沒有權限讀取這個資料夾。".into(),
                _ => format!("無法讀取這個資料夾：{error}"),
            });
            return Some(folders);
        }
    };
    for entry in entries.flatten() {
        // The setting is text, so other names cannot be chosen.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        // Links to folders count as well.
        let is_dir = match entry.file_type() {
            Ok(kind) if kind.is_symlink() => path.is_dir(),
            Ok(kind) => kind.is_dir(),
            Err(_) => false,
        };
        if !is_dir {
            continue;
        }
        if name.starts_with('.') && !with_hidden {
            folders.hidden += 1;
        } else if let Some(path) = path.to_str() {
            let path = path.to_string();
            folders.inside.push(Folder { name, path });
        }
    }
    folders
        .inside
        .sort_by_cached_key(|folder| (folder.name.to_lowercase(), folder.name.clone()));
    folders.more = folders.inside.len() > MOST;
    folders.inside.truncate(MOST);
    Some(folders)
}

fn drives() -> Vec<String> {
    if !cfg!(windows) {
        return Vec::new();
    }
    ('A'..='Z')
        .map(|letter| format!("{letter}:\\"))
        .filter(|drive| Path::new(drive).is_dir())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_are_listed_and_hidden_ones_on_request() {
        let root = tempfile::tempdir().unwrap();
        for name in ["b", "A", ".git", "空 白"] {
            fs::create_dir(root.path().join(name)).unwrap();
        }
        fs::write(root.path().join("file"), "").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.path().join("b"), root.path().join("link")).unwrap();
            std::os::unix::fs::symlink("nowhere", root.path().join("broken")).unwrap();
        }
        let names = |folders: &Folders| {
            let names = folders.inside.iter().map(|f| f.name.clone());
            names.filter(|name| name != "link").collect::<Vec<_>>()
        };
        let folders = look(root.path(), false).unwrap();
        assert_eq!(names(&folders), ["A", "b", "空 白"]);
        assert_eq!((folders.hidden, folders.instead), (1, false));
        assert_eq!(folders.inside.len(), if cfg!(unix) { 4 } else { 3 });
        assert_eq!(
            folders.parent.as_deref(),
            root.path().parent().unwrap().to_str()
        );
        let all = look(root.path(), true).unwrap();
        assert_eq!(names(&all), [".git", "A", "b", "空 白"]);
        assert_eq!(all.hidden, 0);
        assert!(Path::new(&all.inside[1].path).is_dir());
    }

    #[test]
    fn a_missing_folder_leads_to_the_nearest_one() {
        let root = tempfile::tempdir().unwrap();
        let folders = look(&root.path().join("gone/deeper"), false).unwrap();
        assert_eq!(folders.path, root.path().to_str().unwrap());
        assert!(folders.instead);
        let start = look(Path::new(""), false).unwrap();
        assert_eq!(Some(&start.path), start.home.as_ref());
        assert!(!start.instead);
        let relative = look(Path::new("src"), false).unwrap();
        assert_eq!(Some(&relative.path), relative.home.as_ref());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_permission_is_explained() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let closed = root.path().join("closed");
        fs::create_dir(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // Permissions do not apply to root.
        if fs::read_dir(&closed).is_err() {
            let folders = look(&closed, false).unwrap();
            assert!(folders.problem.unwrap().contains("沒有權限"));
            assert!(folders.parent.is_some());
        }
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn a_new_folder_is_one_level_only() {
        for good in ["homepigeon", "新 資料夾", ".hidden", "a.b"] {
            assert!(is_plain_name(good), "{good}");
        }
        for bad in [
            "", ".", "..", "a/b", "/a", "a/", "a\\b", "C:", "a:b", "a\nb", "a?",
        ] {
            assert!(!is_plain_name(bad), "{bad:?}");
        }
    }
}
