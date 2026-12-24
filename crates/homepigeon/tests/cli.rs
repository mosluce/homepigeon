use std::{
    fs,
    io::{BufRead, BufReader, Write},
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
fn stop_returns_when_the_broker_has_ended() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let mut broker = start(&dir);
    let stop = || homepigeon(&dir).arg("stop").output().unwrap();
    let output = stop();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(broker.0.wait().unwrap().success());
    assert!(!dir.join("console.json").exists());
    assert!(logs(&dir).contains("broker stopped"));
    let output = stop();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("not running"));
}

#[test]
fn a_broker_in_the_background_outlives_what_started_it() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data dir");
    // Not `output`: on Windows the broker would keep the pipes open.
    let mut background = homepigeon(&dir);
    background.arg("background").stdin(Stdio::null());
    background.stdout(Stdio::null()).stderr(Stdio::null());
    assert!(background.status().unwrap().success());
    let since = Instant::now();
    while !homepigeon(&dir)
        .arg("stop")
        .output()
        .unwrap()
        .status
        .success()
    {
        assert!(since.elapsed() < Duration::from_secs(20), "{}", logs(&dir));
        thread::sleep(Duration::from_millis(50));
    }
    assert!(logs(&dir).contains("broker stopped"));
}

#[test]
fn open_needs_a_running_broker_and_gives_a_link_to_it() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let open = || homepigeon(&dir).args(["open", "--print"]).output().unwrap();
    let output = open();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("not running"));

    let broker = start(&dir);
    let output = open();
    assert!(output.status.success(), "{}", stderr(&output));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("/login?link=") && text.contains("ssh -L "));
    assert!(!logs(&dir).contains("login?link="));

    // What a killed broker leaves behind leads nowhere.
    drop(broker);
    assert!(dir.join("console.json").exists());
    let output = open();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("not running"));
}

#[test]
fn the_approval_server_needs_the_broker_and_keeps_out_of_its_data() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let output = homepigeon(&dir).arg("mcp-approval").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(!dir.exists());

    // Without a broker the answer is no.
    let mut server = homepigeon(&dir)
        .arg("mcp-approval")
        .env("HOMEPIGEON_APPROVAL_ADDRESS", "127.0.0.1:1")
        .env("HOMEPIGEON_APPROVAL_TOKEN", "x")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let call = r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"approve","arguments":{"tool_name":"Bash","input":{}}}}"#;
    writeln!(input, "{call}").unwrap();
    let mut answer = String::new();
    BufReader::new(server.stdout.take().unwrap())
        .read_line(&mut answer)
        .unwrap();
    assert!(
        answer.contains("deny") && answer.contains("\"id\":7"),
        "{answer}"
    );
    drop(input);
    assert!(server.wait().unwrap().success());
}

#[cfg(unix)]
mod unix {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_broker_that_is_asked_to_end_cleans_up() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        let mut broker = start(&dir);
        let access = dir.join("console.json");
        let mode = fs::metadata(&access).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let pid = broker.0.id().to_string();
        assert!(Command::new("kill").arg(pid).status().unwrap().success());
        assert!(broker.0.wait().unwrap().success());
        assert!(!access.exists());
        assert!(logs(&dir).contains("broker stopped"));
    }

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
