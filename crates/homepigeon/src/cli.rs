use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use homepigeon_agent_claude::{APPROVAL_COMMAND, serve_approvals};
use homepigeon_store::{Retention, Store};

use crate::{data_dir::DataDir, logging};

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
    Open,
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
            Command::Open => bail!("`open` is not implemented yet"),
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
            let cleaner = tokio::spawn(clean_up_daily(store));
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "broker started");
            tokio::signal::ctrl_c()
                .await
                .context("could not listen for Ctrl-C")?;
            cleaner.abort();
            tracing::info!("broker stopped");
            Ok(())
        })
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
