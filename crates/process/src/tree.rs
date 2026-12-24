//! Starts a program so that it can be ended together with everything it
//! started.

#[cfg(unix)]
pub use unix::ProcessTree;
#[cfg(windows)]
pub use windows::ProcessTree;

/// Claude Code puts each shell command into a process group of its own, so
/// signalling a group misses them. Asked to terminate, it ends its commands
/// itself; killed outright, it leaves them running.
#[cfg(unix)]
mod unix {
    use std::{collections::HashSet, io, time::Duration};

    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System};
    use tokio::{
        process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
        time::timeout,
    };

    const TERMINATE_GRACE: Duration = Duration::from_secs(5);

    pub struct ProcessTree(Child);

    impl ProcessTree {
        /// Runs in its own process group, so Ctrl-C in the broker's terminal
        /// reaches only the broker.
        pub fn spawn(mut command: Command) -> io::Result<Self> {
            command
                .process_group(0)
                .kill_on_drop(true)
                .spawn()
                .map(Self)
        }

        pub fn stdin(&mut self) -> ChildStdin {
            self.0.stdin.take().expect("piped and taken once")
        }

        pub fn stdout(&mut self) -> ChildStdout {
            self.0.stdout.take().expect("piped and taken once")
        }

        pub fn stderr(&mut self) -> ChildStderr {
            self.0.stderr.take().expect("piped and taken once")
        }

        pub async fn wait(&mut self) {
            let _ = self.0.wait().await;
        }

        /// Waits, and returns whether the program was content.
        pub async fn success(&mut self) -> bool {
            self.0.wait().await.is_ok_and(|status| status.success())
        }

        pub async fn stop(&mut self) {
            // `None` once it was waited for; its id may belong to another by now.
            let Some(id) = self.0.id() else { return };
            let root = Pid::from_u32(id);
            let mut started = descendants(root).await;
            signal(
                vec![Known {
                    pid: root,
                    start: None,
                }],
                Signal::Term,
            )
            .await;
            if timeout(TERMINATE_GRACE, self.0.wait()).await.is_err() {
                // It ignored the request, so look again before its children
                // lose their parent.
                started.extend(descendants(root).await);
                let _ = self.0.kill().await;
            }
            signal(started, Signal::Kill).await;
        }
    }

    #[derive(Clone, Copy)]
    struct Known {
        pid: Pid,
        /// Tells whether the id was reused for another process.
        start: Option<u64>,
    }

    async fn descendants(root: Pid) -> Vec<Known> {
        blocking(move |system| {
            let mut tree = HashSet::from([root]);
            let mut found = Vec::new();
            loop {
                let before = found.len();
                for (pid, process) in system.processes() {
                    if process.parent().is_some_and(|p| tree.contains(&p)) && tree.insert(*pid) {
                        found.push(Known {
                            pid: *pid,
                            start: Some(process.start_time()),
                        });
                    }
                }
                if found.len() == before {
                    return found;
                }
            }
        })
        .await
    }

    async fn signal(targets: Vec<Known>, signal: Signal) {
        if targets.is_empty() {
            return;
        }
        blocking(move |system| {
            for target in targets {
                if let Some(process) = system.process(target.pid)
                    && target
                        .start
                        .is_none_or(|start| start == process.start_time())
                {
                    process.kill_with(signal);
                }
            }
        })
        .await;
    }

    /// Runs `work` with a fresh list of processes, off the async threads.
    async fn blocking<T: Send + Default + 'static>(
        work: impl FnOnce(&System) -> T + Send + 'static,
    ) -> T {
        tokio::task::spawn_blocking(move || {
            let mut system = System::new().ok()?;
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing(),
            );
            Some(work(&system))
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
    }
}

/// A job object holds the program and everything it starts, and Windows ends
/// them all when the job is closed, even if the broker crashes.
#[cfg(windows)]
mod windows {
    use std::io;

    use process_wrap::tokio::{ChildWrapper, CommandWrap, JobObject, KillOnDrop};
    use tokio::process::{ChildStderr, ChildStdin, ChildStdout, Command};

    pub struct ProcessTree(Box<dyn ChildWrapper>);

    impl ProcessTree {
        pub fn spawn(command: Command) -> io::Result<Self> {
            CommandWrap::from(command)
                .wrap(KillOnDrop)
                .wrap(JobObject)
                .spawn()
                .map(Self)
        }

        pub fn stdin(&mut self) -> ChildStdin {
            self.0.stdin().take().expect("piped and taken once")
        }

        pub fn stdout(&mut self) -> ChildStdout {
            self.0.stdout().take().expect("piped and taken once")
        }

        pub fn stderr(&mut self) -> ChildStderr {
            self.0.stderr().take().expect("piped and taken once")
        }

        /// Waits for the program only. The job's own `wait` would also wait
        /// for everything the program left behind.
        pub async fn wait(&mut self) {
            let _ = self.0.inner_mut().wait().await;
        }

        /// Waits like that, and returns whether the program was content.
        pub async fn success(&mut self) -> bool {
            let status = self.0.inner_mut().wait().await;
            status.is_ok_and(|status| status.success())
        }

        pub async fn stop(&mut self) {
            if self.0.start_kill().is_ok() {
                let _ = self.0.wait().await;
            }
        }
    }
}
