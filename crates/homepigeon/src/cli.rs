use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};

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
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("could not start the async runtime")?
        .block_on(async {
            tracing::info!(version = env!("CARGO_PKG_VERSION"), "broker started");
            tokio::signal::ctrl_c()
                .await
                .context("could not listen for Ctrl-C")?;
            tracing::info!("broker stopped");
            Ok(())
        })
}
