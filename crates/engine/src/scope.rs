//! Which directories an agent in the sandbox may see.

use std::path::{Path, PathBuf};

use homepigeon_core::agent::{AgentError, RunRequest};

use crate::{Engine, Refused, settings::unquote};

/// Where agents keep their settings, sign-ins and conversations, if the owner
/// did not choose another place with the variable.
const AGENT_DIRS: [(&str, &str); 2] = [("CLAUDE_CONFIG_DIR", ".claude"), ("CODEX_HOME", ".codex")];

impl Engine {
    /// Returns the real path of a directory that an agent may see, which is
    /// what must be saved: a link could lead to somewhere else later.
    pub async fn check_folder(&self, path: &str) -> Result<PathBuf, Refused> {
        look_at(PathBuf::from(unquote(path)), &self.dir).await
    }
}

async fn look_at(path: PathBuf, data: &Path) -> Result<PathBuf, Refused> {
    let data = data.to_path_buf();
    tokio::task::spawn_blocking(move || check(&path, &Private::of_this_user(&data)))
        .await
        .expect("looking at a directory does not panic")
}

/// Looks at the directories again right before a run, since what is behind a
/// path can change after it was saved.
pub(crate) async fn confirm(request: &mut RunRequest, data: &Path) -> Result<(), AgentError> {
    let Some(confinement) = &mut request.sandbox else {
        return Ok(());
    };
    let folders = confinement.folders.iter().map(|folder| &folder.path);
    for path in folders.chain([&request.working_dir]) {
        let real = look_at(path.clone(), data).await;
        if !real.is_ok_and(|real| real == *path) {
            return Err(AgentError::FolderMoved(path.clone()));
        }
    }
    confinement.hidden.extend(data.canonicalize());
    Ok(())
}

/// Real paths that are never shared.
struct Private {
    home: Option<PathBuf>,
    data: PathBuf,
    agents: Vec<PathBuf>,
}

impl Private {
    fn of_this_user(data: &Path) -> Self {
        let real = |path: PathBuf| path.canonicalize().unwrap_or(path);
        let home = std::env::home_dir().map(real);
        let agents = AGENT_DIRS.into_iter().filter_map(|(variable, name)| {
            let chosen = std::env::var_os(variable).filter(|dir| !dir.is_empty());
            let default = || home.as_ref().map(|home| home.join(name));
            chosen.map(PathBuf::from).or_else(default).map(real)
        });
        Self {
            agents: agents.collect(),
            data: real(data.into()),
            home,
        }
    }
}

fn check(path: &Path, private: &Private) -> Result<PathBuf, Refused> {
    if !path.is_absolute() {
        return Err(Refused::invalid("請填入完整的絕對路徑。"));
    }
    let real = path.canonicalize().ok().filter(|path| path.is_dir());
    let real = real.ok_or_else(|| Refused::invalid("找不到這個資料夾，請先建立它。"))?;
    // Both ways, since a directory shows everything in it.
    let touches = |other: &PathBuf| real.starts_with(other) || other.starts_with(&real);
    let refused = if real.parent().is_none() {
        "不能選擇整個磁碟，請選擇範圍較小的資料夾。"
    } else if private
        .home
        .as_ref()
        .is_some_and(|home| home.starts_with(&real))
    {
        "不能選擇家目錄或它的上層，請選擇範圍較小的資料夾。"
    } else if touches(&private.data) {
        "這個資料夾含有 homepigeon 的資料，不能讓 agent 看到。"
    } else if private.agents.iter().any(touches) {
        "這個資料夾含有 agent 的設定與登入資料，不能選擇。"
    } else {
        // It is saved as text, and must lead back to the same directory.
        let plain = plain(real);
        let usable = plain.to_str().is_some();
        return usable
            .then_some(plain)
            .ok_or_else(|| Refused::invalid("路徑含有無法使用的字元。"));
    };
    Err(Refused::invalid(refused))
}

/// Windows gives real paths as `\\?\C:\dir`, which people do not write and
/// many programs do not take.
fn plain(path: PathBuf) -> PathBuf {
    let short = path.to_str().and_then(|path| path.strip_prefix(r"\\?\"));
    match short {
        Some(short) if short.as_bytes().get(1) == Some(&b':') => short.into(),
        _ => path,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use homepigeon_core::{
        agent::{Confinement, SharedFolder},
        sensitive::Sensitive,
    };

    use super::*;

    struct Place {
        _dir: tempfile::TempDir,
        root: PathBuf,
        private: Private,
    }

    impl Place {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            for path in [
                "home/Work (專案) é/deep",
                "home/apps/homepigeon/logs",
                "home/.claude/projects",
                "home/.codex",
            ] {
                fs::create_dir_all(root.join(path)).unwrap();
            }
            fs::write(root.join("home/file"), "").unwrap();
            let home = root.join("home");
            Self {
                private: Private {
                    data: home.join("apps/homepigeon"),
                    agents: vec![home.join(".claude"), home.join(".codex")],
                    home: Some(home),
                },
                root,
                _dir: dir,
            }
        }

        fn check(&self, path: impl AsRef<Path>) -> Result<PathBuf, String> {
            let path = self.root.join(path);
            check(&path, &self.private).map_err(|error| error.to_string())
        }
    }

    #[test]
    fn a_directory_is_saved_as_what_it_really_is() {
        let place = Place::new();
        let work = plain(place.root.join("home/Work (專案) é"));
        for same in [
            "home/Work (專案) é",
            "home/Work (專案) é/",
            "home/./Work (專案) é/deep/..",
        ] {
            assert_eq!(place.check(same).unwrap(), work, "{same}");
        }
        // What was saved can be checked again.
        assert_eq!(place.check(&work).unwrap(), work);
        // Whether this is the same depends on the disk, but not the answer.
        if place.root.join("home/WORK (專案) é").exists() {
            assert_eq!(place.check("home/WORK (專案) é").unwrap(), work);
        }
    }

    #[test]
    fn too_much_is_refused_however_it_is_written() {
        let place = Place::new();
        let refused = |path: &Path, why: &str| {
            let error = place.check(path).unwrap_err();
            assert!(error.contains(why), "{}: {error}", path.display());
        };
        let root = place.root.ancestors().last().unwrap();
        refused(root, "整個磁碟");
        for (path, why) in [
            ("home", "家目錄"),
            (".", "家目錄"),
            ("home/Work (專案) é/..", "家目錄"),
            ("home/apps", "homepigeon"),
            ("home/apps/homepigeon", "homepigeon"),
            ("home/apps/homepigeon/logs", "homepigeon"),
            ("home/.claude", "登入資料"),
            ("home/.claude/projects", "登入資料"),
            ("home/.codex", "登入資料"),
            ("home/gone", "找不到"),
            ("home/file", "找不到"),
        ] {
            refused(Path::new(path), why);
        }
        if place.root.join("HOME").exists() {
            refused(Path::new("HOME/.CLAUDE"), "登入資料");
        }
        let relative = check(Path::new("work"), &place.private);
        assert!(relative.unwrap_err().to_string().contains("絕對路徑"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_counts_as_what_it_leads_to() {
        use std::os::unix::fs::symlink;

        let place = Place::new();
        let link = |to: &str, name: &str| {
            symlink(place.root.join(to), place.root.join(name)).unwrap();
            place.check(name)
        };
        let work = place.root.join("home/Work (專案) é");
        assert_eq!(link("home/Work (專案) é", "a").unwrap(), work);
        assert!(link("home", "b").unwrap_err().contains("家目錄"));
        assert!(link("home/.claude", "c").unwrap_err().contains("登入資料"));
        assert!(link("home/gone", "d").unwrap_err().contains("找不到"));
    }

    #[tokio::test]
    async fn directories_are_looked_at_again_before_a_run() {
        let place = Place::new();
        let make = |name: &str| {
            let path = place.root.join(name);
            fs::create_dir(&path).unwrap();
            plain(path)
        };
        let (work, shared, data) = (make("work"), make("shared"), make("data"));
        let request = |sandbox| RunRequest {
            prompt: Sensitive::new(String::new()),
            working_dir: work.clone(),
            resume: None,
            sandbox,
        };
        let folders = vec![SharedFolder {
            path: shared.clone(),
            writable: false,
        }];
        let confinement = Confinement {
            folders,
            hidden: vec![],
        };
        let mut boxed = request(Some(confinement));
        confirm(&mut boxed, &data).await.unwrap();
        let hidden = &boxed.sandbox.as_ref().unwrap().hidden;
        assert_eq!(*hidden, [data.canonicalize().unwrap()]);

        // It can also become something that is never shown.
        let moved = Err(AgentError::FolderMoved(shared.clone()));
        assert_eq!(confirm(&mut boxed, &shared).await, moved);
        fs::remove_dir(&shared).unwrap();
        assert_eq!(confirm(&mut boxed, &data).await, moved);
        // Without the sandbox, nothing changes.
        assert_eq!(confirm(&mut request(None), &work).await, Ok(()));
    }

    #[test]
    fn only_the_mark_of_windows_is_taken_away() {
        for (path, expected) in [
            (r"\\?\C:\work", r"C:\work"),
            (r"\\?\UNC\server\share", r"\\?\UNC\server\share"),
            ("/work", "/work"),
        ] {
            assert_eq!(plain(path.into()), Path::new(expected));
        }
    }
}
