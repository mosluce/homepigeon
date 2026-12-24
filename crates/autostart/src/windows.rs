//! The `Run` key of the user. The Task Scheduler and services do not fit: the
//! first may ask for an administrator, and the second runs outside of the
//! user's session. The user can see and turn off the entry in the Task Manager.

#[cfg(windows)]
pub use real::*;

/// Windows ignores longer commands.
const LONGEST: usize = 260;

fn quote(text: &str) -> String {
    // A path has no quotes, but one at the end would escape ours.
    let trailing = text.chars().rev().take_while(|c| *c == '\\').count();
    format!("\"{text}{}\"", "\\".repeat(trailing))
}

/// Programs get the user's own `PATH` here.
pub fn entry(
    program: &str,
    data_dir: Option<&str>,
    verb: &str,
    _path: &str,
) -> Result<String, &'static str> {
    let mut command = quote(program);
    if let Some(dir) = data_dir {
        command += &format!(" --data-dir {}", quote(dir));
    }
    command += &format!(" {verb}");
    if command.encode_utf16().count() > LONGEST {
        return Err("homepigeon 或資料目錄的路徑太長，Windows 無法自動啟動。請移到較短的路徑。");
    }
    Ok(command)
}

#[cfg(windows)]
mod real {
    use std::{
        io,
        path::{Path, PathBuf},
    };

    use windows_registry::CURRENT_USER;

    const NAME: &str = "homepigeon";
    /// `ERROR_FILE_NOT_FOUND`
    const NOT_FOUND: i32 = 2;

    pub fn place() -> Option<PathBuf> {
        Some(r"Software\Microsoft\Windows\CurrentVersion\Run".into())
    }

    pub fn check() -> Result<(), &'static str> {
        Ok(())
    }

    /// Tests use paths, which can be keys as well.
    fn key(place: &Path) -> io::Result<String> {
        let place = place.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        Ok(match place.split_once(':') {
            Some((_, path)) => format!(r"Software\homepigeon-test{path}"),
            None => place.to_string(),
        })
    }

    fn found<T>(result: windows_registry::Result<T>) -> io::Result<Option<T>> {
        match result.map_err(io::Error::from) {
            Ok(value) => Ok(Some(value)),
            Err(error) if error.raw_os_error() == Some(NOT_FOUND) => Ok(None),
            // Some versions of the crate keep it in the form of an HRESULT.
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) if error.raw_os_error() == Some(0x8007_0002_u32 as i32) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn read(place: &Path) -> io::Result<Option<String>> {
        let Some(key) = found(CURRENT_USER.open(key(place)?))? else {
            return Ok(None);
        };
        found(key.get_string(NAME))
    }

    pub fn write(place: &Path, entry: &str) -> io::Result<()> {
        let key = CURRENT_USER.create(key(place)?)?;
        Ok(key.set_string(NAME, entry)?)
    }

    pub fn remove(place: &Path) -> io::Result<()> {
        let options = CURRENT_USER.options().read().write().open(key(place)?);
        if let Some(key) = found(options)? {
            found(key.remove_value(NAME))?;
        }
        Ok(())
    }

    pub fn changed() {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_keeps_paths_together() {
        let entry = entry(r"C:\a b\homepigeon.exe", Some(r"D:\"), "background", "").unwrap();
        assert_eq!(
            entry,
            r#""C:\a b\homepigeon.exe" --data-dir "D:\\" background"#
        );
        assert!(super::entry(&"x".repeat(260), None, "background", "").is_err());
    }
}
