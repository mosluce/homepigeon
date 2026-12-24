//! A LaunchAgent.

#[cfg(target_os = "macos")]
pub use real::*;

pub const LABEL: &str = "io.github.mosluce.homepigeon";

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `Interactive` because the owner waits for the answers; the system slows
/// down other agents. It is not started again after it ended, so that it can
/// be ended.
pub fn entry(
    program: &str,
    data_dir: Option<&str>,
    command: &str,
    path: &str,
) -> Result<String, &'static str> {
    let mut arguments = vec![program];
    if let Some(dir) = data_dir {
        arguments.extend(["--data-dir", dir]);
    }
    arguments.push(command);
    let arguments: String = arguments
        .into_iter()
        .map(|argument| format!("    <string>{}</string>\n", escape(argument)))
        .collect();
    let path = escape(path);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{arguments}  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>{path}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    ))
}

#[cfg(target_os = "macos")]
mod real {
    use std::{
        fs, io,
        os::unix::fs::MetadataExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
    };

    use super::LABEL;

    pub fn place() -> Option<PathBuf> {
        Some(std::env::home_dir()?.join("Library/LaunchAgents"))
    }

    pub fn check() -> Result<(), &'static str> {
        Ok(())
    }

    fn file(place: &Path) -> PathBuf {
        place.join(format!("{LABEL}.plist"))
    }

    pub fn read(place: &Path) -> io::Result<Option<String>> {
        crate::read_file(&file(place))
    }

    pub fn write(place: &Path, entry: &str) -> io::Result<()> {
        fs::create_dir_all(place)?;
        fs::write(file(place), entry)
    }

    pub fn remove(place: &Path) -> io::Result<()> {
        crate::remove_file(&file(place))
    }

    /// The system reads the directory at sign-in. It keeps a list of what the
    /// user turned off elsewhere, which turning it on here should end.
    pub fn changed() {
        let Some(user) = std::env::home_dir().and_then(|home| fs::metadata(home).ok()) else {
            return;
        };
        let _ = Command::new("/bin/launchctl")
            .args(["enable", &format!("gui/{}/{LABEL}", user.uid())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_gets_exact_arguments_and_only_the_path() {
        let entry = entry("/a & b/<x>", Some("/data dir"), "run", "/bin:/usr/bin").unwrap();
        let arguments = "    <string>/a &amp; b/&lt;x&gt;</string>\n    \
            <string>--data-dir</string>\n    <string>/data dir</string>\n    <string>run</string>\n";
        assert!(entry.contains(arguments), "{entry}");
        assert!(entry.contains("<key>PATH</key><string>/bin:/usr/bin</string>"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_can_read_it() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("x.plist");
        let entry = entry("/a & b/<x>", Some("/資料"), "run", "/bin").unwrap();
        std::fs::write(&file, entry).unwrap();
        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", "ProgramArguments", "json", "-o", "-"])
            .arg(&file)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(output.status.success(), "{text}");
        assert!(text.contains(r#"["\/a & b\/<x>","--data-dir","#), "{text}");
    }
}
