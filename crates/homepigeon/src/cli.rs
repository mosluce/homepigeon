use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use homepigeon_agent_claude::{APPROVAL_COMMAND, serve_approvals};
use homepigeon_console::Console;
use homepigeon_engine::Engine;
use homepigeon_store::{Retention, Store};

use tokio_util::sync::CancellationToken;

use crate::{
    data_dir::DataDir,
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
    Run,
    /// Open the local console in a browser.
    Open {
        /// Print the link instead of starting a browser.
        #[arg(long)]
        print: bool,
    },
    /// Asks the broker for permission on behalf of the agent.
    #[command(name = APPROVAL_COMMAND, hide = true)]
    McpApproval,
    /// Start the broker automatically when you sign in.
    #[command(subcommand)]
    Service(ServiceCommand),
}

#[derive(Subcommand)]
enum ServiceCommand {
    Install,
    Uninstall,
}

impl Cli {
    pub fn execute(self) -> anyhow::Result<()> {
        match self.command {
            Command::Run => run(&DataDir::open(self.data_dir)?),
            Command::Open { print } => open::open(DataDir::open(self.data_dir)?.path(), print),
            Command::McpApproval => Ok(serve_approvals()?),
            Command::Service(ServiceCommand::Install | ServiceCommand::Uninstall) => {
                bail!("`service` is not implemented yet")
            }
        }
    }
}

fn run(data: &DataDir) -> anyhow::Result<()> {
    // Held until the function returns; the OS releases it if we crash.
    let _lock = data.lock()?;
    let _logs = logging::init(&data.logs())?;
    let store = Arc::new(Store::open(data.path())?);
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("could not start the async runtime")?
        .block_on(async {
            let approver = std::env::current_exe().context("could not find this program")?;
            let engine = Engine::new(store.clone(), data.path().to_path_buf(), approver)?;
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
                    let result = asked_to_end().await;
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
