//! Looks after the broker for the desktop app: starts it, or joins the one that
//! runs, and tells what to show.

use std::{
    fs::File,
    path::PathBuf,
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use anyhow::Context;

use crate::{
    data_dir::{DataDir, LockError},
    open::{self, Remote},
    shell_path,
};

const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// While it starts.
const LOOK_SOON: Duration = Duration::from_millis(200);
/// The broker stops the agent and the tunnel first.
const PATIENCE: Duration = Duration::from_secs(20);
/// What the broker says before it has a log.
const START_LOG: &str = "start.log";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    OpenConsole,
    Restart,
    OpenLogs,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub text: String,
    /// The owner has to do something.
    pub attention: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum News {
    View(View),
    /// Nothing is left to look after.
    Ended,
}

pub struct Keeper {
    data: DataDir,
    /// The `homepigeon` program.
    program: PathBuf,
    remote: Remote,
    /// Without it, the broker that runs was started by someone else.
    child: Option<Child>,
    /// It ended without being asked.
    failed: bool,
    /// Since the last start.
    answered: bool,
    open_when_ready: bool,
    /// Opens the console if the setup is not finished.
    first_look: bool,
    last: Option<View>,
}

impl Keeper {
    /// At sign-in no browser should open on its own.
    pub fn new(data: DataDir, program: PathBuf, at_sign_in: bool) -> anyhow::Result<Self> {
        Ok(Self {
            remote: Remote::new(data.path())?,
            data,
            program,
            child: None,
            failed: false,
            answered: false,
            open_when_ready: false,
            first_look: !at_sign_in,
            last: None,
        })
    }

    /// Returns after `News::Ended`.
    pub fn run(mut self, requests: &Receiver<Request>, tell: impl Fn(News)) {
        self.show(&tell, "啟動中", false);
        self.start();
        while !self.look(&tell) {
            let pause = if self.answered || self.failed {
                LOOK_AGAIN
            } else {
                LOOK_SOON
            };
            match requests.recv_timeout(pause) {
                Err(RecvTimeoutError::Timeout) => {}
                Ok(Request::OpenConsole) => {
                    self.open_when_ready = true;
                    if self.failed {
                        self.show(&tell, "啟動中", false);
                        self.start();
                    }
                }
                Ok(Request::OpenLogs) => {
                    let _ = open::show(self.data.logs().as_os_str());
                }
                Ok(Request::Restart) => {
                    self.show(&tell, "重新啟動中", false);
                    self.end();
                    self.start();
                }
                Ok(Request::Quit) | Err(RecvTimeoutError::Disconnected) => {
                    self.show(&tell, "正在結束", false);
                    self.end();
                    break;
                }
            }
        }
        tell(News::Ended);
    }

    fn show(&mut self, tell: &impl Fn(News), text: &str, attention: bool) {
        let view = View {
            text: text.into(),
            attention,
        };
        if self.last.as_ref() != Some(&view) {
            self.last = Some(view.clone());
            tell(News::View(view));
        }
    }

    /// Whether some broker has the data directory.
    fn is_running(&self) -> bool {
        matches!(self.data.lock(), Err(LockError::AlreadyRunning))
    }

    fn start(&mut self) {
        self.answered = false;
        self.failed = false;
        if !self.is_running() {
            match self.spawn() {
                Ok(child) => self.child = Some(child),
                Err(_) => self.failed = true,
            }
        }
    }

    fn spawn(&self) -> anyhow::Result<Child> {
        let logs = self.data.logs();
        std::fs::create_dir_all(&logs)?;
        let errors = File::create(logs.join(START_LOG))?;
        let mut command = Command::new(&self.program);
        if let Some(path) = shell_path::find() {
            command.env("PATH", path);
        }
        #[cfg(windows)]
        {
            // What it starts shares its hidden console.
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .arg("--data-dir")
            .arg(self.data.path())
            .args(["run", "--quiet"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(errors)
            .spawn()
            .context("could not start the broker")
    }

    /// Returns whether everything has ended.
    fn look(&mut self, tell: &impl Fn(News)) -> bool {
        if let Some(status) = self.exit_status() {
            self.child = None;
            if status.success() {
                return true;
            }
            // Someone else was faster to start one.
            self.failed = status.code() != Some(3);
        }
        if !self.failed {
            if let Ok(state) = self.remote.state() {
                self.answered = true;
                let unfinished = state.level == "setup";
                let first_look = std::mem::take(&mut self.first_look);
                if std::mem::take(&mut self.open_when_ready) || first_look && unfinished {
                    let _ = self.remote.open_console();
                }
                let attention = unfinished || state.level == "attention";
                self.show(tell, &state.text, attention);
                return false;
            }
            if self.child.is_none() && !self.is_running() {
                // It takes the file away when it ends as it should.
                if !self.remote.has_access_file() {
                    return true;
                }
                self.failed = true;
            }
        }
        if self.failed {
            self.show(tell, "已停止，請重新啟動", true);
        } else if self.answered {
            self.show(tell, "沒有回應", true);
        }
        false
    }

    fn exit_status(&mut self) -> Option<ExitStatus> {
        self.child.as_mut()?.try_wait().ok().flatten()
    }

    fn end(&mut self) {
        let since = Instant::now();
        let mut asked = false;
        while since.elapsed() < PATIENCE {
            let running = match &mut self.child {
                Some(child) => matches!(child.try_wait(), Ok(None)),
                None => self.is_running(),
            };
            if !running {
                break;
            }
            // Not possible right after it started.
            asked = asked || self.remote.end().is_ok();
            thread::sleep(Duration::from_millis(50));
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
