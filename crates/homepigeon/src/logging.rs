//! Logs to stderr and to daily files. Message contents and secrets are kept out
//! by wrapping them in `homepigeon_core::sensitive::Sensitive`.

use std::path::Path;

use anyhow::Context;
use tracing_appender::{
    non_blocking::WorkerGuard,
    rolling::{RollingFileAppender, Rotation},
};
use tracing_subscriber::{EnvFilter, fmt, layer::SubscriberExt, util::SubscriberInitExt};

const KEEP_DAYS: usize = 7;

/// `quiet` leaves out stderr. Keep the guard alive for as long as logs should be written.
pub fn init(dir: &Path, quiet: bool) -> anyhow::Result<WorkerGuard> {
    // Looking for old files complains if there is no directory yet.
    std::fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let file = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("homepigeon")
        .filename_suffix("log")
        .max_log_files(KEEP_DAYS)
        .build(dir)
        .with_context(|| format!("could not write logs to {}", dir.display()))?;
    let (file, guard) = tracing_appender::non_blocking(file);
    let filter = EnvFilter::try_from_env("HOMEPIGEON_LOG").unwrap_or_else(|_| "info".into());
    tracing_subscriber::registry()
        .with(filter)
        .with((!quiet).then(|| fmt::layer().with_writer(std::io::stderr)))
        .with(fmt::layer().with_ansi(false).with_writer(file))
        .init();
    Ok(guard)
}
