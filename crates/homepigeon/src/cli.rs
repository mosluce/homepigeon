use std::{
    path::PathBuf,
    process::Stdio,
    sync::Arc,
    time::{Duration, SystemTime},
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use homepigeon_agent_claude::{APPROVAL_COMMAND, serve_approvals};
use homepigeon_autostart::{Autostart, BACKGROUND_COMMAND, RUN_COMMAND};
use homepigeon_console::Console;
use homepigeon_engine::Engine;
use homepigeon_store::{Retention, Store};

use tokio_util::sync::CancellationToken;

use crate::{
    app::AT_SIGN_IN,
    data_dir::{DataDir, LockError},
    logging,
    open::{self, AccessFile},
};

/// Talk to the AI agent on your own computer from your messaging app.
#[derive(Parser)]
#[command(version)]
pub struct Cli {
    /// Where settings, history and logs are kept.
    #[arg(long, global = true, env = "HOMEPIGEON_DATA_DIR", value_name = "DIR")]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the broker in the foreground.
    Run {
        /// Log to the files only.
        #[arg(long, hide = true)]
        quiet: bool,
    },
    /// Open the local console in a browser.
    Open {
        /// Print the link instead of starting a browser.
        #[arg(long)]
        print: bool,
    },
    /// End the running broker.
    Stop,
    /// Runs the broker without a window. Used when signing in to Windows.
    #[command(name = BACKGROUND_COMMAND, hide = true)]
    Background,
    /// Asks the broker for permission on behalf of the agent.
    #[command(name = APPROVAL_COMMAND, hide = true)]
    McpApproval,
    /// Start the broker automatically when you sign in. Also in the console's settings.
    #[command(subcommand)]
    Service(ServiceCommand),
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// From the next sign-in on, as the current user.
    Install,
    /// Keeps settings, history and a broker that is running.
    Uninstall,
}

impl Cli {
    pub fn execute(self) -> anyhow::Result<()> {
        match self.command {
            Command::Run { quiet } => run(&DataDir::open(self.data_dir)?, quiet),
            Command::Open { print } => open::open(DataDir::open(self.data_dir)?.path(), print),
            Command::McpApproval => Ok(serve_approvals()?),
            Command::Stop => stop(&DataDir::open(self.data_dir)?),
            Command::Background => run_in_background(&DataDir::open(self.data_dir)?),
            Command::Service(command) => {
                let autostart = autostart(&DataDir::open(self.data_dir)?)?;
                match command {
                    ServiceCommand::Install => {
                        autostart.enable()?;
                        println!("下次登入時會自動啟動 {}。", autostart.program().display());
                        println!("現在就要使用，請直接開啟 homepigeon，或執行 `homepigeon run`。");
                    }
                    ServiceCommand::Uninstall => {
                        autostart.disable()?;
                        println!("已關閉自動啟動，設定與紀錄都保留。");
                    }
                }
                Ok(())
            }
        }
    }
}

fn this_program() -> anyhow::Result<PathBuf> {
    std::env::current_exe().context("could not find this program")
}

fn autostart(data: &DataDir) -> anyhow::Result<Autostart> {
    // The variables that lead to the default directory may be missing at
    // sign-in, except on Windows, where the command has to be short.
    let dir = (!cfg!(windows) || !data.is_default())
        .then(|| std::path::absolute(data.path()))
        .transpose()
        .context("could not find the data directory")?;
    let program = this_program()?;
    // With an icon, if that is installed next to this program.
    let app = program.with_file_name(format!("homepigeon-app{}", std::env::consts::EXE_SUFFIX));
    if crate::app::AVAILABLE && app.is_file() {
        return Ok(Autostart::new(app, dir, AT_SIGN_IN));
    }
    let command = if cfg!(windows) {
        BACKGROUND_COMMAND
    } else {
        RUN_COMMAND
    };
    Ok(Autostart::new(program, dir, command))
}

/// Returns when the broker has ended, so that its program can be replaced.
fn stop(data: &DataDir) -> anyhow::Result<()> {
    const PATIENCE: Duration = Duration::from_secs(20);
    open::Remote::new(data.path())?.end()?;
    let since = std::time::Instant::now();
    while let Err(error) = data.lock() {
        if !matches!(error, LockError::AlreadyRunning) {
            return Err(error.into());
        }
        if since.elapsed() > PATIENCE {
            bail!("the broker was asked to end but is still running");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    // The desktop app notices that too, a moment later.
    println!("homepigeon 已結束。");
    Ok(())
}

/// The new process outlives this one, and what it starts shares its hidden
/// console instead of opening windows.
fn run_in_background(data: &DataDir) -> anyhow::Result<()> {
    let mut command = std::process::Command::new(this_program()?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
        .arg("--data-dir")
        .arg(data.path())
        .arg("run")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start the broker")?;
    Ok(())
}

fn run(data: &DataDir, quiet: bool) -> anyhow::Result<()> {
    // Held until the function returns; the OS releases it if we crash.
    let _lock = data.lock()?;
    let _logs = logging::init(&data.logs(), quiet)?;
    let store = Arc::new(Store::open(data.path())?);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("could not start the async runtime")?
        .block_on(async {
            let engine = Engine::new(
                store.clone(),
                data.path().to_path_buf(),
                this_program()?,
                autostart(data)?,
            )?;
            let engine = Arc::new(engine);
            let console = Console::bind(engine.clone())
                .await
                .context("could not start the console")?;
            let _access = AccessFile::write(data.path(), console.url(), console.key())?;
            let cleaner = tokio::spawn(clean_up_daily(store));
            let shutdown = CancellationToken::new();
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "broker started");
            eprintln!("homepigeon 執行中。請在另一個終端機執行 `homepigeon open` 開啟主控台，按 Ctrl-C 結束。");
            let (asked, console, ()) = tokio::join!(
                async {
                    let result = tokio::select! {
                        result = asked_to_end() => result,
                        // Through the console.
                        () = shutdown.cancelled() => Ok(()),
                    };
                    tracing::info!("broker stopping");
                    shutdown.cancel();
                    result
                },
                console.serve(shutdown.clone()),
                engine.run(shutdown.clone()),
            );
            cleaner.abort();
            asked.context("could not listen for the signal to end")?;
            console.context("the console failed")?;
            tracing::info!("broker stopped");
            Ok(())
        })
}

/// Ctrl-C, or the signal with which the system ends programs.
async fn asked_to_end() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

/// Deletes expired data now and then once a day. A failure only delays it.
async fn clean_up_daily(store: Arc<Store>) {
    let mut timer = tokio::time::interval(Duration::from_secs(24 * 60 * 60));
    loop {
        timer.tick().await;
        let store = store.clone();
        let result = tokio::task::spawn_blocking(move || {
            store.clean_up(SystemTime::now(), Retention::default())
        })
        .await;
        match result {
            Ok(Ok(cleaned)) => tracing::info!(?cleaned, "expired data deleted"),
            Ok(Err(error)) => tracing::warn!(%error, "could not delete expired data"),
            Err(error) => tracing::error!(%error, "the clean-up task crashed"),
        }
    }
}
