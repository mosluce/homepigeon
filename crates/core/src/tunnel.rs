//! Ways to give the local webhook a public URL.

use std::net::SocketAddr;

use async_trait::async_trait;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelStatus {
    Starting,
    Online { public_url: String },
    Offline { reason: String },
}

#[derive(Debug, thiserror::Error)]
#[error("tunnel failed: {0}")]
pub struct TunnelError(pub String);

#[async_trait]
pub trait Tunnel: Send + Sync {
    /// Exposes `target` until `shutdown` is cancelled, reporting every status
    /// change. `target` must be the webhook listener, never the console.
    async fn run(
        &self,
        target: SocketAddr,
        status: watch::Sender<TunnelStatus>,
        shutdown: CancellationToken,
    ) -> Result<(), TunnelError>;
}
