//! Gives the local webhook a public URL, through cloudflared or a URL that the
//! user takes care of.

mod check;
mod cloudflared;
mod release;

use std::{net::SocketAddr, time::Duration};

use async_trait::async_trait;
use homepigeon_core::tunnel::{Tunnel, TunnelError, TunnelStatus};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::check::{Checker, Seen};
pub use crate::{
    cloudflared::Cloudflared,
    release::{DownloadError, Release},
};

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between checks of the public URL while it works.
    pub interval: Duration,
    /// Between checks while waiting for it to work.
    pub eager: Duration,
    /// How long cloudflared may take to connect.
    pub connect: Duration,
    /// How long a new URL may take to lead here after that.
    pub settle: Duration,
    /// The first pause before starting cloudflared again. It doubles.
    pub backoff: Duration,
    /// The longest pause if the network is to blame. Short, because it has to
    /// work again soon after the computer wakes up.
    pub backoff_network: Duration,
    /// The longest pause if Cloudflare is to blame, to not make it worse.
    pub backoff_service: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(15),
            eager: Duration::from_secs(2),
            connect: Duration::from_secs(45),
            settle: Duration::from_secs(90),
            backoff: Duration::from_secs(1),
            backoff_network: Duration::from_secs(30),
            backoff_service: Duration::from_secs(5 * 60),
        }
    }
}

/// One failed check can be a coincidence.
const MISSES: u32 = 3;

/// The public address without a trailing slash, for example
/// `https://bot.example.com`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicUrl(String);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("a public URL must look like https://bot.example.com")]
pub struct BadUrl;

impl PublicUrl {
    /// LINE accepts nothing but HTTPS.
    pub fn parse(text: &str) -> Result<Self, BadUrl> {
        let url = reqwest::Url::parse(text.trim()).map_err(|_| BadUrl)?;
        let plain = url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        if !plain {
            return Err(BadUrl);
        }
        Ok(Self(url.as_str().trim_end_matches('/').to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A URL that the user routes to the webhook listener on their own.
pub struct OwnUrl {
    url: PublicUrl,
    timing: Timing,
    checker: Checker,
}

impl OwnUrl {
    pub fn new(url: PublicUrl) -> Self {
        Self {
            url,
            timing: Timing::default(),
            checker: Checker::default(),
        }
    }

    /// For tests: asks `edge` instead of the internet.
    #[doc(hidden)]
    pub fn for_test(mut self, edge: &str, timing: Timing) -> Self {
        self.checker = Checker::for_test(edge);
        self.timing = timing;
        self
    }
}

#[async_trait]
impl Tunnel for OwnUrl {
    async fn run(
        &self,
        target: SocketAddr,
        status: watch::Sender<TunnelStatus>,
        shutdown: CancellationToken,
    ) -> Result<(), TunnelError> {
        let instance = self.checker.instance(target).await?;
        report(&status, TunnelStatus::Starting);
        let mut misses = 0;
        let watch = async {
            loop {
                let seen = self.checker.look(&self.url, &instance).await;
                misses = follow(&status, &self.url, &seen, misses);
                let pause = if seen == Seen::Here {
                    self.timing.interval
                } else {
                    self.timing.eager.max(self.timing.interval / 3)
                };
                tokio::time::sleep(pause).await;
            }
        };
        tokio::select! {
            () = watch => {}
            () = shutdown.cancelled() => {}
        }
        report(&status, stopped());
        Ok(())
    }
}

/// Reports what a check saw, and returns the number of failures in a row.
fn follow(status: &watch::Sender<TunnelStatus>, url: &PublicUrl, seen: &Seen, misses: u32) -> u32 {
    let reason = match seen {
        Seen::Here => {
            let public_url = url.as_str().to_string();
            report(status, TunnelStatus::Online { public_url });
            return 0;
        }
        Seen::Elsewhere(code) => format!("公開網址沒有連到這台電腦（HTTP {code}）"),
        Seen::Nothing => "無法連到公開網址，請檢查網路".to_string(),
    };
    if misses + 1 >= MISSES {
        report(status, TunnelStatus::Offline { reason });
    }
    misses + 1
}

fn stopped() -> TunnelStatus {
    TunnelStatus::Offline {
        reason: "已停止".into(),
    }
}

/// Tells only about changes.
fn report(status: &watch::Sender<TunnelStatus>, new: TunnelStatus) {
    status.send_if_modified(|old| {
        let changed = *old != new;
        if changed {
            tracing::info!(status = ?new, "tunnel");
            *old = new;
        }
        changed
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_https_urls_are_accepted() {
        let parse = |text| PublicUrl::parse(text).map(|url| url.0);
        assert_eq!(
            parse(" https://A.example.com/ "),
            Ok("https://a.example.com".into())
        );
        assert_eq!(
            parse("https://a.example:8443/x/"),
            Ok("https://a.example:8443/x".into())
        );
        for bad in [
            "",
            "a.example.com",
            "http://a.example.com",
            "https://",
            "https://user:pw@a.example.com",
            "https://a.example.com/?x=1",
            "https://a.example.com/#x",
        ] {
            assert_eq!(parse(bad), Err(BadUrl), "{bad}");
        }
    }
}
