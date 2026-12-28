//! What every agent needs from the sandbox.

use std::path::{Path, PathBuf};

use homepigeon_core::agent::{AgentError, Confinement, NoSandbox};

use crate::{Error, Limits};

/// Programs outside of the sandbox act on these when they use the directory.
pub const TAKES_EFFECT: [&str; 4] = [".claude", ".mcp.json", ".codex", ".git/hooks"];

impl Limits {
    /// The directory of an agent and what else its owner shares with it.
    pub fn of_agent(working_dir: &Path, confinement: &Confinement) -> Self {
        let mut limits = Self {
            write: vec![working_dir.into()],
            hidden: confinement.hidden.clone(),
            ..Self::default()
        };
        for folder in &confinement.folders {
            match folder.writable {
                true => limits.write.push(folder.path.clone()),
                false => limits.read.push(folder.path.clone()),
            }
        }
        for dir in &limits.write {
            let inside = TAKES_EFFECT.map(|name| dir.join(name));
            limits.protected.extend(inside);
        }
        limits
    }
}

/// The files of an installed program, wherever that is. Never the directory
/// it is in, since that can be one with other things of the owner.
pub fn program_files(program: &Path) -> Vec<PathBuf> {
    let Ok(program) = program.canonicalize() else {
        return Vec::new();
    };
    let mut files = vec![program.clone()];
    // npm keeps the parts of a program in packages next to each other.
    let packages = program
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "node_modules"));
    files.extend(packages.map(Path::to_path_buf));
    let helpers = program.file_stem().and_then(|name| name.to_str());
    if let (Some(name), Some(dir)) = (helpers, program.parent()) {
        let prefix = format!("{name}-");
        let entries = dir.read_dir().into_iter().flatten().flatten();
        let ours = entries.filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix));
        let ours = ours.filter_map(|entry| entry.path().canonicalize().ok());
        files.extend(ours.filter(|path| path.is_file()));
    }
    files
}

/// The settings of git, with the name for commits.
pub fn git_settings() -> Vec<PathBuf> {
    let home = std::env::home_dir();
    let files = home.map(|home| [home.join(".gitconfig"), home.join(".config/git")]);
    let files = files.into_iter().flatten();
    files.filter_map(|path| path.canonicalize().ok()).collect()
}

impl From<Error> for AgentError {
    fn from(error: Error) -> Self {
        let why = match error {
            Error::Moved(path) => return Self::FolderMoved(path),
            Error::Unsupported => NoSandbox::Unsupported,
            Error::NotInstalled => NoSandbox::NotInstalled,
            Error::NotPermitted => NoSandbox::NotPermitted,
            Error::Unusable(_) | Error::Broken(_) | Error::Io(_) => NoSandbox::Broken,
        };
        // Without the path, which can name what the owner works on.
        match &error {
            Error::Unusable(_) => tracing::warn!("a path cannot be used in the sandbox"),
            error => tracing::warn!(%error, "the sandbox cannot be used"),
        }
        Self::NoSandbox(why)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use homepigeon_core::agent::SharedFolder;

    use super::*;

    #[test]
    fn only_the_files_of_the_program_itself_are_shown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let module = root.join("lib/node_modules/@maker/tool");
        fs::create_dir_all(&module).unwrap();
        for file in ["tool", "tool-helper", "taxes.pdf"] {
            fs::write(root.join(file), "").unwrap();
        }
        fs::create_dir(root.join("tool-secrets")).unwrap();
        fs::write(module.join("cli.js"), "").unwrap();
        let expected = [root.join("tool"), root.join("tool-helper")];
        assert_eq!(program_files(&root.join("tool")), expected);
        let expected = [module.join("cli.js"), root.join("lib/node_modules")];
        assert_eq!(program_files(&module.join("cli.js")), expected);
        assert!(program_files(&root.join("gone")).is_empty());
    }

    #[test]
    fn a_folder_can_be_changed_only_if_the_owner_said_so() {
        let folder = |path: &str, writable| SharedFolder {
            path: path.into(),
            writable,
        };
        let confinement = Confinement {
            folders: vec![folder("/read", false), folder("/write", true)],
            hidden: vec!["/data".into()],
        };
        let limits = Limits::of_agent(Path::new("/work"), &confinement);
        assert_eq!(limits.read, [Path::new("/read")]);
        assert_eq!(limits.write, ["/work", "/write"].map(Path::new));
        assert_eq!(limits.hidden, [Path::new("/data")]);
        assert_eq!(limits.protected.len(), 2 * TAKES_EFFECT.len());
        let hooks = PathBuf::from("/write").join(".git/hooks");
        assert!(limits.protected.contains(&hooks));
    }
}
