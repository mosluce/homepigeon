//! What the desktop app does with real brokers, without its icon.

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use homepigeon_lib::{
    data_dir::{DataDir, LockError},
    keeper::{Keeper, News, Request},
};

struct Desk {
    requests: Sender<Request>,
    news: Receiver<News>,
}

impl Desk {
    fn new(dir: &Path, program: &str) -> Self {
        let data = DataDir::open(Some(dir.into())).unwrap();
        // As at sign-in, so that no browser opens.
        let keeper = Keeper::new(data, PathBuf::from(program), true).unwrap();
        let (requests, receiver) = mpsc::channel();
        let (sender, news) = mpsc::channel();
        thread::spawn(move || {
            keeper.run(&receiver, |news| {
                let _ = sender.send(news);
            });
        });
        Self { requests, news }
    }

    fn wait_for(&self, text: &str) {
        let since = Instant::now();
        loop {
            let news = self.news.recv_timeout(Duration::from_secs(30));
            match news.unwrap_or_else(|_| panic!("no news of {text}")) {
                News::View(view) if view.text.contains(text) => return,
                News::View(_) => assert!(since.elapsed() < Duration::from_secs(60)),
                News::Ended => panic!("ended before {text}"),
            }
        }
    }

    fn wait_for_the_end(&self) {
        while self.news.recv_timeout(Duration::from_secs(30)).unwrap() != News::Ended {}
    }
}

fn homepigeon(dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_homepigeon"));
    command.arg("--data-dir").arg(dir);
    command.stdin(Stdio::null()).stdout(Stdio::null());
    command.stderr(Stdio::null());
    command
}

fn is_running(dir: &Path) -> bool {
    let data = DataDir::open(Some(dir.into())).unwrap();
    matches!(data.lock(), Err(LockError::AlreadyRunning))
}

struct Broker(Child);

impl Drop for Broker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path) -> Broker {
    let broker = Broker(homepigeon(dir).arg("run").spawn().unwrap());
    let since = Instant::now();
    while !dir.join("console.json").exists() {
        assert!(since.elapsed() < Duration::from_secs(20));
        thread::sleep(Duration::from_millis(50));
    }
    broker
}

const PROGRAM: &str = env!("CARGO_BIN_EXE_homepigeon");

#[test]
fn the_broker_starts_restarts_and_ends_with_the_app() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data 資料");
    let desk = Desk::new(&dir, PROGRAM);
    desk.wait_for("需要完成設定");
    let before = std::fs::read(dir.join("console.json")).unwrap();
    desk.requests.send(Request::Restart).unwrap();
    desk.wait_for("重新啟動中");
    desk.wait_for("需要完成設定");
    assert_ne!(std::fs::read(dir.join("console.json")).unwrap(), before);
    desk.requests.send(Request::Quit).unwrap();
    desk.wait_for_the_end();
    assert!(!is_running(&dir) && !dir.join("console.json").exists());
}

#[test]
fn stopping_the_broker_ends_the_app() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let desk = Desk::new(&dir, PROGRAM);
    desk.wait_for("需要完成設定");
    assert!(homepigeon(&dir).arg("stop").status().unwrap().success());
    desk.wait_for_the_end();
}

#[test]
fn a_broker_that_runs_already_is_joined() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let mut broker = start(&dir);
    let desk = Desk::new(&dir, "/no/such/program");
    desk.wait_for("需要完成設定");
    assert!(broker.0.try_wait().unwrap().is_none());
    desk.requests.send(Request::Quit).unwrap();
    desk.wait_for_the_end();
    assert!(broker.0.wait().unwrap().success());
}

#[test]
fn a_crash_is_shown_and_can_be_repaired() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    let mut broker = start(&dir);
    let desk = Desk::new(&dir, PROGRAM);
    desk.wait_for("需要完成設定");
    broker.0.kill().unwrap();
    broker.0.wait().unwrap();
    desk.wait_for("已停止");
    desk.requests.send(Request::Restart).unwrap();
    desk.wait_for("需要完成設定");
    desk.requests.send(Request::Quit).unwrap();
    desk.wait_for_the_end();
}

#[test]
fn a_broker_that_cannot_start_leaves_a_reason() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("data");
    drop(DataDir::open(Some(dir.clone())).unwrap());
    std::fs::write(
        dir.join("homepigeon.db"),
        "this is not a database, but it is long enough",
    )
    .unwrap();
    let desk = Desk::new(&dir, PROGRAM);
    desk.wait_for("已停止");
    let reason = std::fs::read_to_string(dir.join("logs/start.log")).unwrap();
    assert!(reason.contains("not a database"), "{reason}");
    desk.requests.send(Request::Quit).unwrap();
    desk.wait_for_the_end();
}
