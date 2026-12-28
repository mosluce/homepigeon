//! Codex runs commands in a sandbox of its own, which does not work inside
//! another one. So it gets rules for that one instead of being put into ours.

use std::path::{Path, PathBuf};

use homepigeon_core::agent::{AgentError, Confinement};
use homepigeon_sandbox::{Error, TAKES_EFFECT, Trial, git_settings, program_files};
use serde_json::{Map, Value, json};
use tokio::process::Command;

use crate::{failed, server::Server, text};

/// Everyone's temporary files, which Codex shows on macOS. On Linux it does
/// not, and forbidding them would cover what is shared inside.
const SHARED_TEMP: &[&str] = if cfg!(target_os = "macos") {
    &["/tmp", "/private/tmp", "/var/tmp", "/private/var/tmp"]
} else {
    &[]
};
/// Codex always shows the operating system, but not all installed programs.
const PROGRAMS: [&str; 3] = ["/opt", "/Applications", "/Library/Developer"];
/// They run outside of the sandbox of Codex, or start something that does.
const FEATURES: [&str; 5] = ["apps", "plugins", "hooks", "computer_use", "browser_use"];
const TRIAL_TIMEOUT_MS: u64 = 20_000;

/// Rules under names that nobody can guess, because Codex would mix them with
/// rules of the same name in the settings of its user.
pub struct Confined {
    rules: String,
    /// Codex wants to know which ones to use if nothing else is said.
    default: String,
    trial_name: String,
    trial: Trial,
    agent_name: String,
    temp: tempfile::TempDir,
}

impl Confined {
    /// Without an agent, they are only good for a trial.
    pub fn new(
        program: &Path,
        agent: Option<(&PathBuf, &Confinement)>,
    ) -> Result<Self, AgentError> {
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(Error::Unsupported.into());
        }
        let trial = Trial::new()?;
        let temp = tempfile::Builder::new().prefix("homepigeon-").tempdir();
        let temp = temp.map_err(Error::Io)?;
        let real_temp = temp.path().canonicalize().map_err(Error::Io)?;
        let mut visible = program_files(program);
        // The official package keeps tools for its commands next to them.
        let package = program.canonicalize().ok();
        let package = package.as_ref().and_then(|path| path.parent()?.parent());
        let tools = package.map(|package| package.join("codex-path"));
        visible.extend(tools.filter(|tools| tools.is_dir()));
        visible.extend(git_settings());
        visible.extend(compiler_places());
        let rules_for =
            |dir: &Path, sandbox: &Confinement| rules(dir, sandbox, &visible, &real_temp);

        let name = || format!("homepigeon-{}", uuid::Uuid::new_v4().simple());
        let (trial_name, agent_name) = (name(), name());
        let mut all = Map::new();
        let confinement = trial.confinement();
        all.insert(
            trial_name.clone(),
            rules_for(trial.working_dir(), &confinement)?,
        );
        if let Some((dir, sandbox)) = agent {
            let shared = sandbox.folders.iter().map(|folder| &folder.path);
            for path in shared.chain([dir]) {
                if path.canonicalize().ok().as_ref() != Some(path) {
                    return Err(AgentError::FolderMoved(path.clone()));
                }
            }
            all.insert(agent_name.clone(), rules_for(dir, sandbox)?);
        }
        Ok(Self {
            rules: format!("permissions={}", toml(&all.into())),
            default: format!("default_permissions={}", json!(trial_name)),
            trial_name,
            trial,
            agent_name,
            temp,
        })
    }

    pub fn command(&self, mut command: Command) -> Command {
        command
            .arg("-c")
            .arg(&self.rules)
            .arg("-c")
            .arg(&self.default)
            .env("TMPDIR", self.temp.path())
            // Git copies hooks into new repositories, which is not allowed.
            .env("GIT_TEMPLATE_DIR", "");
        command
    }

    /// Tries the rules in the program that is about to use them.
    pub async fn check(&self, server: &mut Server) -> Result<(), AgentError> {
        let mut command = vec!["/bin/sh".to_string()];
        for arg in self.trial.args() {
            command.push(arg.into_string().map_err(|_| Error::Unsupported)?);
        }
        let params = json!({
            "command": command,
            "cwd": text(self.trial.working_dir())?,
            "permissionProfile": self.trial_name,
            "timeoutMs": TRIAL_TIMEOUT_MS,
        });
        let result = match server.call("command/exec", params).await? {
            Ok(result) => {
                let said = |name: &str| result[name].as_str().unwrap_or_default();
                self.trial.judge(said("stdout"), said("stderr"))
            }
            Err(reason) => Err(Error::Broken(reason)),
        };
        Ok(result?)
    }

    /// Like `crate::permissions`. The owner is asked before every command and
    /// every change, and what they allow can then change the directory.
    pub async fn permissions(
        &self,
        server: &mut Server,
        directory: &Path,
    ) -> Result<Value, AgentError> {
        let directory = text(directory)?;
        let settings = server
            .call("config/read", json!({ "cwd": directory }))
            .await?
            .map_err(|reason| failed(&reason))?;
        let off = |names: Vec<&str>, value: Value| -> Value {
            let all = names.into_iter().map(|name| (name.into(), value.clone()));
            all.collect::<Map<_, _>>().into()
        };
        let servers = settings["config"]["mcp_servers"].as_object();
        let servers = servers.map(|servers| servers.keys().map(String::as_str).collect());
        Ok(json!({
            "cwd": directory,
            "permissions": self.agent_name,
            "approvalPolicy": "untrusted",
            "approvalsReviewer": "user",
            "config": {
                "features": off(FEATURES.to_vec(), false.into()),
                "mcp_servers": off(servers.unwrap_or_default(), json!({ "enabled": false })),
                // Codex starts to trust directories that it may change.
                "projects": { directory: { "trust_level": "untrusted" } },
            },
        }))
    }
}

/// What is not named cannot be read. The network stays closed, since it would
/// also open the way to programs outside that act for whoever asks.
fn rules(
    dir: &Path,
    sandbox: &Confinement,
    visible: &[PathBuf],
    temp: &Path,
) -> Result<Value, AgentError> {
    let mut files = Map::new();
    let mut allow = |path: &Path, access: &str| {
        let path = text(path)?;
        files.insert(path.into(), access.into());
        Ok::<_, AgentError>(())
    };
    allow(Path::new(":root"), "deny")?;
    allow(Path::new(":minimal"), "read")?;
    for path in SHARED_TEMP {
        allow(Path::new(path), "deny")?;
    }
    for path in PROGRAMS
        .iter()
        .map(Path::new)
        .chain(visible.iter().map(PathBuf::as_path))
    {
        allow(path, "read")?;
    }
    allow(temp, "write")?;
    let changeable = sandbox.folders.iter().filter(|folder| folder.writable);
    for folder in sandbox.folders.iter().filter(|folder| !folder.writable) {
        allow(&folder.path, "read")?;
    }
    for root in changeable.map(|folder| folder.path.as_path()).chain([dir]) {
        allow(root, "write")?;
        // Otherwise all of it is read-only, and nothing could be committed.
        allow(&root.join(".git"), "write")?;
        for name in TAKES_EFFECT {
            allow(&root.join(name), "read")?;
        }
    }
    for path in &sandbox.hidden {
        allow(path, "deny")?;
    }
    Ok(json!({ "filesystem": files }))
}

/// Where Apple's git and compilers noted down the way to each other. Without
/// that they do not start.
fn compiler_places() -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let entries = std::env::temp_dir().read_dir().into_iter().flatten();
    let notes = entries.flatten().filter(|entry| {
        let name = entry.file_name();
        name.to_string_lossy().starts_with("xcrun_db")
    });
    notes
        .filter_map(|entry| entry.path().canonicalize().ok())
        .collect()
}

/// Strings in JSON are also strings in TOML.
fn toml(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let pairs = map
                .iter()
                .map(|(key, value)| format!("{}={}", json!(key), toml(value)));
            format!("{{{}}}", pairs.collect::<Vec<_>>().join(","))
        }
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use homepigeon_core::agent::SharedFolder;

    use super::*;

    #[test]
    fn what_takes_effect_outside_stays_read_only() {
        let folder = |path: &str, writable| SharedFolder {
            path: path.into(),
            writable,
        };
        let sandbox = Confinement {
            folders: vec![folder("/r", false), folder("/w", true)],
            hidden: vec!["/work/data".into()],
        };
        let rules = rules(Path::new("/work"), &sandbox, &[], Path::new("/t")).unwrap();
        // Windows joins them in its own way, and does not use these rules.
        let files: serde_json::Map<_, _> = rules["filesystem"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(path, access)| (path.replace('\\', "/"), access.clone()))
            .collect();
        for (path, access) in [
            (":root", "deny"),
            ("/work", "write"),
            ("/work/.git", "write"),
            ("/work/.git/hooks", "read"),
            ("/work/.claude", "read"),
            ("/work/data", "deny"),
            ("/r", "read"),
            ("/w", "write"),
            ("/w/.codex", "read"),
        ] {
            assert_eq!(files[path], access, "{path}");
        }
        assert!(rules["network"].is_null());
    }

    #[test]
    fn no_character_in_a_path_can_change_a_rule() {
        let rules = json!({ "a\"}=\\ 'é\n": { "b": "read" } });
        assert_eq!(toml(&rules), r#"{"a\"}=\\ 'é\n"={"b"="read"}}"#);
    }
}
