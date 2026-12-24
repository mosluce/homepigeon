//! A systemd user unit.

#[cfg(target_os = "linux")]
pub use real::*;

/// Double quotes keep spaces; `%` and, in commands, `$` have a meaning.
fn quote(text: &str) -> String {
    let text = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{}\"", text.replace('%', "%%"))
}

/// It is not started again after it ended, so that it can be ended.
pub fn entry(
    program: &str,
    data_dir: Option<&str>,
    verb: &str,
    path: &str,
) -> Result<String, &'static str> {
    // `:` turns off the meaning of `$` for the whole command.
    let mut command = format!(":{}", quote(program));
    if let Some(dir) = data_dir {
        command += &format!(" --data-dir {}", quote(dir));
    }
    let path = quote(&format!("PATH={path}"));
    Ok(format!(
        "[Unit]\n\
         Description=homepigeon\n\
         \n\
         [Service]\n\
         ExecStart={command} {verb}\n\
         Environment={path}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    ))
}

#[cfg(target_os = "linux")]
mod real {
    use std::{
        env, fs, io,
        path::{Path, PathBuf},
        process::{Command, Stdio},
    };

    const UNIT: &str = "homepigeon.service";

    pub fn place() -> Option<PathBuf> {
        let config = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .or_else(|| Some(env::home_dir()?.join(".config")))?;
        Some(config.join("systemd/user"))
    }

    pub fn check() -> Result<(), &'static str> {
        // How `sd_booted` finds out.
        if Path::new("/run/systemd/system").is_dir() {
            Ok(())
        } else {
            Err("這台電腦沒有使用 systemd，請以你的系統提供的方式啟動 homepigeon run。")
        }
    }

    /// Makes the unit start at sign-in, as `systemctl enable` does. That needs
    /// a connection to the user's systemd, which not every session has.
    fn link(place: &Path) -> PathBuf {
        place.join("default.target.wants").join(UNIT)
    }

    pub fn read(place: &Path) -> io::Result<Option<String>> {
        if link(place).symlink_metadata().is_err() {
            return Ok(None);
        }
        crate::read_file(&place.join(UNIT))
    }

    pub fn write(place: &Path, entry: &str) -> io::Result<()> {
        let link = link(place);
        fs::create_dir_all(place.join("default.target.wants"))?;
        fs::write(place.join(UNIT), entry)?;
        crate::remove_file(&link)?;
        std::os::unix::fs::symlink(place.join(UNIT), link)
    }

    pub fn remove(place: &Path) -> io::Result<()> {
        crate::remove_file(&link(place))?;
        crate::remove_file(&place.join(UNIT))
    }

    /// Otherwise it is noticed at the next sign-in, which is soon enough.
    pub fn changed() {
        let _ = Command::new("systemctl")
            .args(["--user", "daemon-reload"])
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
    fn the_command_is_not_interpreted() {
        let entry = entry("/a b/100%", Some("/$HOME/\"q\"\\"), "run", "/bin:/opt/%x").unwrap();
        let command =
            r#"ExecStart=:"/a b/100%%" --data-dir "/$HOME/\"q\"\\" run"#.to_string() + "\n";
        assert!(entry.contains(&command), "{entry}");
        assert!(entry.contains("Environment=\"PATH=/bin:/opt/%%x\"\n"));
    }
}
