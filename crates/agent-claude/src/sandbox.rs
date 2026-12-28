//! What Claude Code itself needs in the sandbox, besides what its agent sees.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use homepigeon_core::agent::{AgentError, Confinement};
use homepigeon_sandbox::{Limits, Sandbox, git_settings, program_files};
use serde_json::json;
use tokio::process::Command;

use crate::failed;

/// Parts of its directory that it reads, by how their names begin. They are
/// never written: they would take effect outside of the sandbox. The rest is
/// about other conversations and grows with new versions, so it is not listed
/// and cannot be seen.
const SETTINGS: [&str; 12] = [
    "CLAUDE.md",
    "agents",
    "commands",
    "hooks",
    "output-styles",
    "plugins",
    // Of an organization.
    "policy-limits.json",
    "remote-settings.json",
    "rules",
    "settings.json",
    "settings.local.json",
    "skills",
];
/// Used where there is no keychain. If a new sign-in could not be saved, the
/// owner would be signed out.
const SIGN_IN: &str = ".credentials.json";
/// It shortens longer names in a way that only it knows.
const MAX_NAME: usize = 200;

/// Claude Code in the sandbox. Must be kept until it has ended.
pub struct Confined {
    sandbox: Sandbox,
    program: PathBuf,
    folders: Vec<PathBuf>,
}

impl Confined {
    /// `settings` is where the program keeps its things, if not in the usual
    /// place. Fails if the sandbox does not hold on this computer right now.
    pub async fn new(
        program: &Path,
        approver: &Path,
        working_dir: &Path,
        confinement: &Confinement,
        settings: Option<&Path>,
    ) -> Result<Self, AgentError> {
        homepigeon_sandbox::check().await?;
        let unreadable = |error| failed(&format!("the settings cannot be found: {error}"));
        let mut limits = Limits::of_agent(working_dir, confinement);
        limits.read.extend(program_files(program));
        limits.read.extend(program_files(approver));
        limits.read.extend(git_settings());
        let own = Own::find(settings).map_err(unreadable)?;
        limits.read.extend(own.settings());
        let conversations = own.conversations(working_dir)?;
        limits.write.push(conversations.map_err(unreadable)?);
        limits.write.extend(own.dir.join(SIGN_IN).canonicalize());
        limits.keychain = true;
        Ok(Self {
            sandbox: Sandbox::new(&limits)?,
            program: program.canonicalize().map_err(unreadable)?,
            folders: confinement.folders.iter().map(|f| f.path.clone()).collect(),
        })
    }

    pub fn temp(&self) -> &Path {
        self.sandbox.temp()
    }

    pub fn command(&self) -> Command {
        let mut command = self.sandbox.command(&self.program);
        // Two sandboxes do not fit into each other, and this one also holds
        // hooks and tool servers. With the second setting the CLI refuses by
        // itself what would fail anyway, with a reason that the model gets.
        let settings = json!({
            "sandbox": { "enabled": false },
            "permissions": { "blockReadsOutsideWorkingDirectories": true },
        });
        command
            .arg("--settings")
            .arg(settings.to_string())
            .env("CLAUDE_CODE_TMPDIR", self.temp());
        for folder in &self.folders {
            command.arg("--add-dir").arg(folder);
        }
        command
    }
}

/// Where it keeps what belongs to its user.
struct Own {
    dir: PathBuf,
    /// Also names the tool servers.
    state: PathBuf,
}

impl Own {
    fn find(settings: Option<&Path>) -> io::Result<Self> {
        let chosen = env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty());
        let chosen = settings
            .map(Path::to_path_buf)
            .or(chosen.map(PathBuf::from));
        let (dir, state) = match (chosen, env::home_dir()) {
            (Some(dir), _) => (dir.clone(), dir.join(".claude.json")),
            (None, Some(home)) => (home.join(".claude"), home.join(".claude.json")),
            (None, None) => return Err(io::ErrorKind::NotFound.into()),
        };
        Ok(Self {
            dir: dir.canonicalize()?,
            state,
        })
    }

    fn settings(&self) -> Vec<PathBuf> {
        let entries = self.dir.read_dir().into_iter().flatten().flatten();
        let read = entries.filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let is = |setting: &&str| {
                let rest = name.strip_prefix(*setting);
                // Such as the signature of `policy-limits.json`.
                rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(".s"))
            };
            SETTINGS.iter().any(is)
        });
        read.map(|entry| entry.path())
            .chain([self.state.clone()])
            // The rules count for what a link leads to.
            .filter_map(|path| path.canonicalize().ok())
            .collect()
    }

    /// Those in this directory. Created like the program does it.
    fn conversations(&self, working_dir: &Path) -> Result<io::Result<PathBuf>, AgentError> {
        let name = conversations_name(working_dir)
            .ok_or_else(|| failed("the path of the working directory is too long"))?;
        let dir = self.dir.join("projects").join(name);
        Ok(fs::create_dir_all(&dir).and_then(|()| dir.canonicalize()))
    }
}

fn conversations_name(working_dir: &Path) -> Option<String> {
    let name: String = working_dir
        .to_str()?
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => byte.into(),
            _ => '-',
        })
        .collect();
    (name.len() <= MAX_NAME).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversations_are_found_where_the_program_puts_them() {
        let name = |path: &str| conversations_name(Path::new(path));
        assert_eq!(name("/a/b_c.d/é").as_deref(), Some("-a-b-c-d--"));
        // Two units in JavaScript, which counts like this.
        assert_eq!(name("/𠮷").as_deref(), Some("---"));
        assert_eq!(name(&"/a".repeat(101)), None);
    }

    #[test]
    fn other_conversations_are_not_among_the_settings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let shown = [
            "CLAUDE.md",
            "policy-limits.json.signature.json",
            "settings.json",
        ];
        let not_shown = ["history.jsonl", "projects", "settings.json.bak", "tasks"];
        for name in shown.iter().chain(&not_shown) {
            fs::write(root.join(name), "").unwrap();
        }
        let own = Own {
            state: root.join("gone"),
            dir: root.clone(),
        };
        let mut found = own.settings();
        found.sort();
        assert_eq!(found, shown.map(|name| root.join(name)));
    }
}
