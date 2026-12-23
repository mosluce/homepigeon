use std::{
    fs,
    path::Path,
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

fn homepigeon(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_homepigeon"));
    command
        .env_remove("HOMEPIGEON_LOG")
        .arg("--data-dir")
        .arg(data_dir);
    command
}

/// Kills the broker when a test ends, including when it fails.
struct Broker(Child);

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn logs(data_dir: &Path) -> String {
    let Ok(entries) = fs::read_dir(data_dir.join("logs")) else {
        return String::new();
    };
    entries
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect()
}

fn start(data_dir: &Path) -> Broker {
    let child = homepigeon(data_dir)
        .arg("run")
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let broker = Broker(child);
    let deadline = Instant::now() + Duration::from_secs(20);
    while !logs(data_dir).contains("broker started") {
        assert!(Instant::now() < deadline, "the broker did not start");
        thread::sleep(Duration::from_millis(50));
    }
    broker
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_second_broker_refuses_to_start_and_leaves_the_first_running() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let mut first = start(&dir);

    let second = homepigeon(&dir).arg("run").output().unwrap();
    assert_eq!(second.status.code(), Some(3));
    assert!(stderr(&second).contains("already running"));
    assert!(first.0.try_wait().unwrap().is_none());
}

#[test]
fn the_lock_is_released_when_the_broker_is_killed() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    drop(start(&dir));
    fs::remove_dir_all(dir.join("logs")).unwrap();
    start(&dir);
}

#[test]
fn a_damaged_database_stops_the_broker_with_a_reason() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    drop(start(&dir));
    let database = dir.join("homepigeon.db");
    for leftover in ["homepigeon.db-wal", "homepigeon.db-shm"] {
        let _ = fs::remove_file(dir.join(leftover));
    }
    fs::write(&database, "this is not a database, but it is long enough").unwrap();

    let output = homepigeon(&dir).arg("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("not a database"),
        "{}",
        stderr(&output)
    );
    assert!(fs::read(&database).unwrap().starts_with(b"this is"));
}

#[test]
fn unfinished_commands_fail_instead_of_pretending_to_work() {
    let root = tempfile::tempdir().unwrap();
    for args in [&["open"][..], &["service", "install"]] {
        let output = homepigeon(root.path()).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(stderr(&output).contains("not implemented"));
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_new_data_directory_is_private() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nested/data");
        let _broker = start(&dir);
        let mode = fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_shared_data_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let output = homepigeon(root.path()).arg("run").output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(stderr(&output).contains("other users can access it"));
    }
}
