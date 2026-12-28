//! Which directories an agent in the sandbox may see.

use std::path::{Path, PathBuf};

use homepigeon_core::agent::{AgentError, RunRequest};

use homepigeon_broker::agent_error;
use homepigeon_store::{Choice, Scope, SharedFolder};

use crate::{AgentKind, Engine, Refused, agents::gone, settings::unquote};

/// Where agents keep their settings, sign-ins and conversations, if the owner
/// did not choose another place with the variable.
const AGENT_DIRS: [(&str, &str); 2] = [("CLAUDE_CONFIG_DIR", ".claude"), ("CODEX_HOME", ".codex")];

/// What the owner changes about what an agent can see. Folders are named by
/// their saved paths, except for a new one.
#[derive(Debug, Clone)]
pub enum ScopeChange {
    Sandbox(bool),
    /// Read-only at first.
    Share(String),
    Writable(String, bool),
    Unshare(String),
}

impl Engine {
    /// If the agent sees less afterwards, what it is doing has to stop, which
    /// needs `consent`. See [`homepigeon_store::Store::set_scope`].
    pub async fn change_scope(
        &self,
        id: i64,
        change: ScopeChange,
        consent: bool,
    ) -> Result<Choice, Refused> {
        let _alone = self.scopes.lock().await;
        let agent = self.db(move |store| store.agent(id)).await?;
        let agent = agent.ok_or_else(gone)?;
        let mut scope = agent.scope.clone();
        let mut dir = agent.working_dir.clone();
        let position = |path: &str, scope: &Scope| {
            let mut folders = scope.folders.iter();
            let found = folders.position(|folder| folder.path.to_str() == Some(path));
            found.ok_or_else(|| Refused::invalid("這個資料夾已經不在清單裡。"))
        };
        match change {
            ScopeChange::Sandbox(on) => {
                if on {
                    let kind = AgentKind::parse(&agent.kind).ok_or_else(gone)?;
                    let tried = self.programs.of(kind).try_sandbox().await;
                    tried.map_err(|error| Refused::Invalid(no_sandbox_here(&error)))?;
                    dir = look_at(dir, &self.dir)
                        .await
                        .map_err(|error| Refused::Invalid(format!("工作目錄：{error}")))?;
                    for folder in &scope.folders {
                        let real = look_at(folder.path.clone(), &self.dir).await;
                        if !real.is_ok_and(|real| real == folder.path) {
                            return Err(Refused::Invalid(format!(
                                "共享資料夾「{}」已不存在或不能使用，請先移除。",
                                folder.path.display()
                            )));
                        }
                    }
                }
                scope.sandbox = on;
            }
            ScopeChange::Share(path) => {
                let path = self.check_folder(&path).await?;
                if scope.folders.iter().any(|folder| folder.path == path) {
                    return Err(Refused::invalid("這個資料夾已經在清單裡。"));
                }
                scope.folders.push(SharedFolder {
                    path,
                    writable: false,
                });
            }
            ScopeChange::Writable(path, writable) => {
                let position = position(&path, &scope)?;
                scope.folders[position].writable = writable;
            }
            ScopeChange::Unshare(path) => {
                let position = position(&path, &scope)?;
                scope.folders.remove(position);
            }
        }
        check_overlap(&dir, &scope)?;
        let choice = self
            .db(move |store| {
                let choice = store.set_scope(id, &scope, consent)?;
                if matches!(choice, Choice::Changed(_)) && dir != agent.working_dir {
                    store.change_agent(id, &agent.name, &dir)?;
                }
                Ok(choice)
            })
            .await;
        // Also after a failure: what was saved before that has to count.
        for broker in self.brokers() {
            broker.scope_changed(id).await;
        }
        match choice? {
            Choice::Gone => Err(gone()),
            choice => {
                tracing::info!(agent = id, ?choice, "what the agent can see was changed");
                Ok(choice)
            }
        }
    }

    /// Whether a new agent can use the sandbox in this directory, or else why
    /// not, for the owner.
    pub(crate) async fn may_confine(&self, kind: AgentKind, dir: &Path) -> Result<PathBuf, String> {
        let tried = self.programs.of(kind).try_sandbox().await;
        tried.map_err(|error| no_sandbox_here(&error))?;
        let real = look_at(dir.into(), &self.dir).await;
        real.map_err(|error| error.to_string())
    }

    /// Returns the real path of a directory that an agent may see, which is
    /// what must be saved: a link could lead to somewhere else later.
    pub async fn check_folder(&self, path: &str) -> Result<PathBuf, Refused> {
        look_at(PathBuf::from(unquote(path)), &self.dir).await
    }
}

fn no_sandbox_here(error: &AgentError) -> String {
    match error {
        AgentError::NoSandbox(why) => homepigeon_broker::no_sandbox(*why).into(),
        error => format!("無法確認沙箱能否使用。{}", agent_error(error)),
    }
}

/// What is inside a directory that may be changed can be changed, too.
pub(crate) fn check_overlap(dir: &Path, scope: &Scope) -> Result<(), Refused> {
    let (writable, read_only): (Vec<_>, Vec<_>) =
        scope.folders.iter().partition(|folder| folder.writable);
    let writable: Vec<_> = writable.iter().map(|folder| &*folder.path).collect();
    for folder in read_only {
        if folder.path.starts_with(dir) {
            return Err(Refused::Invalid(format!(
                "「{}」在工作目錄裡面，agent 本來就可以讀寫，不能設為唯讀的共享資料夾。",
                folder.path.display()
            )));
        }
        if let Some(root) = writable.iter().find(|root| folder.path.starts_with(root)) {
            return Err(Refused::Invalid(format!(
                "「{}」在可以寫入的「{}」裡面，無法維持唯讀。",
                folder.path.display(),
                root.display()
            )));
        }
    }
    Ok(())
}

pub(crate) async fn look_at(path: PathBuf, data: &Path) -> Result<PathBuf, Refused> {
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
