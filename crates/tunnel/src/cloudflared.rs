//! Runs cloudflared and starts it again when it stops working.

use std::{
    env, io,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use async_trait::async_trait;
use homepigeon_core::{
    sensitive::Sensitive,
    tunnel::{Tunnel, TunnelError, TunnelStatus},
};
use homepigeon_process::{ProcessTree, find_program};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, BufReader},
    process::Command,
    sync::{mpsc, watch},
    time::{Instant, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    MISSES, PublicUrl, Timing,
    check::{Checker, Seen},
    follow, report, stopped,
};

const NAME: &str = if cfg!(windows) {
    "cloudflared.exe"
} else {
    "cloudflared"
};
const MAX_REASON: usize = 200;

enum Kind {
    /// Needs no account, and gets another URL on every start.
    Quick,
    /// Set up by the user at Cloudflare, including where it leads.
    Named {
        token: Sensitive<String>,
        url: PublicUrl,
    },
}

pub struct Cloudflared {
    program: PathBuf,
    kind: Kind,
    timing: Timing,
    checker: Checker,
}

/// Why one run of cloudflared ended.
struct Ended {
    reason: String,
    longest_pause: Duration,
    /// Whether it had worked, which makes the next try start afresh.
    worked: bool,
}

enum News {
    Url(PublicUrl),
    Connected,
    Problem(String),
}

impl Cloudflared {
    /// The program that the user installed.
    pub fn find() -> Option<PathBuf> {
        let installed = ["ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(env::var_os)
            .map(|programs| Path::new(&programs).join("cloudflared"));
        let shared = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from);
        find_program(&[NAME], installed.chain(shared))
    }

    pub fn quick(program: PathBuf) -> Self {
        Self::new(program, Kind::Quick)
    }

    /// The user has to point the tunnel's public hostname at the webhook
    /// listener, so that needs a fixed port.
    pub fn named(program: PathBuf, token: Sensitive<String>, url: PublicUrl) -> Self {
        Self::new(program, Kind::Named { token, url })
    }

    fn new(program: PathBuf, kind: Kind) -> Self {
        Self {
            program,
            kind,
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

    fn command(&self, target: SocketAddr, config: &Path) -> Command {
        let mut command = Command::new(&self.program);
        // These would change what is exposed and where.
        for (name, _) in env::vars_os() {
            if name.to_string_lossy().starts_with("TUNNEL_") {
                command.env_remove(name);
            }
        }
        command
            // The user's own configuration is for their other tunnels.
            .args(["tunnel", "--config"])
            .arg(config)
            .args(["--no-autoupdate", "--output", "json"])
            .args(["--metrics", "127.0.0.1:0", "--grace-period", "2s"]);
        if let Kind::Named { token, .. } = &self.kind {
            // Not as an argument, which everyone on the computer can see.
            command.arg("run").env("TUNNEL_TOKEN", token.expose());
        }
        command
            .args(["--url", &format!("http://{target}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }

    /// Runs cloudflared once. Returns `None` on shutdown.
    async fn attempt(
        &self,
        target: SocketAddr,
        instance: &str,
        status: &watch::Sender<TunnelStatus>,
        shutdown: &CancellationToken,
    ) -> Option<Ended> {
        let failed = |reason: String| {
            Some(Ended {
                reason,
                longest_pause: self.timing.backoff_service,
                worked: false,
            })
        };
        let config = match empty_config() {
            Ok(config) => config,
            Err(error) => return failed(format!("無法準備 cloudflared：{error}")),
        };
        let mut process = match ProcessTree::spawn(self.command(target, config.path())) {
            Ok(process) => process,
            Err(error) => return failed(format!("無法啟動 cloudflared：{error}")),
        };
        let (sender, mut news) = mpsc::unbounded_channel();
        tokio::spawn(read(process.stderr(), sender));

        let mut worked = false;
        let (mut problem, mut gone) = (None, false);
        let ended = tokio::select! {
            ended = self.supervise(&mut news, instance, status, &mut worked, &mut problem) => {
                Some(ended)
            }
            () = process.wait() => {
                gone = true;
                None
            }
            () = shutdown.cancelled() => {
                process.stop().await;
                return None;
            }
        };
        if !gone {
            process.stop().await;
        }
        // What it said last explains why it is gone.
        let rest = async {
            while let Some(news) = news.recv().await {
                if let News::Problem(text) = news {
                    problem = Some(text);
                }
            }
        };
        let _ = timeout(Duration::from_secs(1), rest).await;
        let (reason, longest_pause) = ended.unwrap_or_else(|| {
            let reason = match &problem {
                Some(problem) => format!("cloudflared 已結束：{problem}"),
                None => "cloudflared 已結束".to_string(),
            };
            let refused = problem.is_some_and(|p| p.contains("429") || p.contains("Too Many"));
            let pause = if refused {
                self.timing.backoff_service
            } else {
                self.timing.backoff_network
            };
            (reason, pause)
        });
        Some(Ended {
            reason,
            longest_pause,
            worked,
        })
    }

    /// Follows a running cloudflared until it has to be started again.
    async fn supervise(
        &self,
        news: &mut mpsc::UnboundedReceiver<News>,
        instance: &str,
        status: &watch::Sender<TunnelStatus>,
        worked: &mut bool,
        problem: &mut Option<String>,
    ) -> (String, Duration) {
        let mut url = match &self.kind {
            Kind::Quick => None,
            Kind::Named { url, .. } => Some(url.clone()),
        };
        let mut connected = false;
        let connect = async {
            while url.is_none() || !connected {
                match news.recv().await {
                    Some(News::Url(new)) => url = url.take().or(Some(new)),
                    Some(News::Connected) => connected = true,
                    Some(News::Problem(text)) => *problem = Some(text),
                    // It is ending, which the caller notices.
                    None => std::future::pending().await,
                }
            }
        };
        if timeout(self.timing.connect, connect).await.is_err() {
            let reason = match problem {
                Some(problem) => format!("cloudflared 無法連線：{problem}"),
                None => "cloudflared 無法連線".to_string(),
            };
            return (reason, self.timing.backoff_network);
        }
        let Some(url) = url else {
            unreachable!("connected with a URL")
        };

        let since = Instant::now();
        let (mut misses, mut elsewhere) = (0, 0);
        loop {
            sleep(if *worked && misses == 0 {
                self.timing.interval
            } else {
                self.timing.eager
            })
            .await;
            let seen = self.checker.look(&url, instance).await;
            match seen {
                Seen::Here => {
                    *worked = true;
                    elsewhere = 0;
                }
                Seen::Elsewhere(_) => elsewhere += 1,
                // Without a network a new cloudflared would not do better, and
                // this one connects again by itself and keeps its URL.
                Seen::Nothing => elsewhere = 0,
            }
            if *worked || seen == Seen::Nothing {
                misses = follow(status, &url, &seen, misses);
            }
            if *worked && elsewhere >= MISSES {
                let reason = "公開網址不再連到這台電腦，正在重新連線".to_string();
                return (reason, self.timing.backoff_network);
            }
            if let Seen::Elsewhere(code) = seen
                && !*worked
                && since.elapsed() >= self.timing.settle
            {
                let reason = format!(
                    "cloudflared 已連線，但公開網址沒有生效（HTTP {code}），可能是 Cloudflare 的服務異常"
                );
                return (reason, self.timing.backoff_service);
            }
        }
    }
}

#[async_trait]
impl Tunnel for Cloudflared {
    async fn run(
        &self,
        target: SocketAddr,
        status: watch::Sender<TunnelStatus>,
        shutdown: CancellationToken,
    ) -> Result<(), TunnelError> {
        let instance = self.checker.instance(target).await?;
        report(&status, TunnelStatus::Starting);
        let mut pause = self.timing.backoff;
        while let Some(ended) = self.attempt(target, &instance, &status, &shutdown).await {
            report(
                &status,
                TunnelStatus::Offline {
                    reason: ended.reason,
                },
            );
            if ended.worked {
                pause = self.timing.backoff;
            }
            pause = pause.min(ended.longest_pause);
            tokio::select! {
                () = sleep(pause) => {}
                () = shutdown.cancelled() => break,
            }
            pause *= 2;
        }
        report(&status, stopped());
        Ok(())
    }
}

/// Without this cloudflared reads the user's configuration, and then refuses
/// to open a quick tunnel.
fn empty_config() -> io::Result<tempfile::NamedTempFile> {
    let mut file = tempfile::Builder::new()
        .prefix("homepigeon-")
        .suffix(".yml")
        .tempfile()?;
    io::Write::write_all(&mut file, b"{}\n")?;
    Ok(file)
}

/// Reads all of the log, because cloudflared would block on a full pipe.
async fn read(log: impl AsyncRead + Unpin, news: mpsc::UnboundedSender<News>) {
    let mut lines = BufReader::new(log).split(b'\n');
    while let Ok(Some(line)) = lines.next_segment().await {
        if let Some(item) = interpret(&line) {
            let _ = news.send(item);
        }
    }
}

fn interpret(line: &[u8]) -> Option<News> {
    #[derive(Deserialize)]
    struct Entry {
        #[serde(default)]
        level: String,
        #[serde(default)]
        message: String,
        #[serde(default)]
        error: String,
    }
    let Ok(entry) = serde_json::from_slice::<Entry>(line) else {
        // Failures before the log is set up are plain text.
        let text = String::from_utf8_lossy(line);
        let text = text.trim();
        return (!text.is_empty()).then(|| News::Problem(shorten(text)));
    };
    if entry.message.starts_with("Registered tunnel connection") {
        return Some(News::Connected);
    }
    if let Some(url) = quick_url(&entry.message) {
        return Some(News::Url(url));
    }
    if matches!(entry.level.as_str(), "error" | "fatal") {
        let text = match entry.error.as_str() {
            "" => entry.message,
            error => format!("{}: {error}", entry.message),
        };
        return Some(News::Problem(shorten(&text)));
    }
    None
}

fn quick_url(message: &str) -> Option<PublicUrl> {
    message
        .split_whitespace()
        .filter(|word| word.starts_with("https://") && word.ends_with(".trycloudflare.com"))
        .find(|word| *word != "https://api.trycloudflare.com")
        .and_then(|word| PublicUrl::parse(word).ok())
}

fn shorten(text: &str) -> String {
    text.chars().take(MAX_REASON).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_is_understood() {
        let line = |message: &str| {
            interpret(format!(r#"{{"level":"info","message":"{message}"}}"#).as_bytes())
        };
        assert!(matches!(
            line("|  https://some-words-here.trycloudflare.com                 |"),
            Some(News::Url(url)) if url.as_str() == "https://some-words-here.trycloudflare.com"
        ));
        assert!(matches!(
            line("Registered tunnel connection"),
            Some(News::Connected)
        ));
        for other in [
            "Requesting new quick Tunnel on trycloudflare.com...",
            "Thank you (https://www.cloudflare.com/website-terms/)",
            "Post https://api.trycloudflare.com",
        ] {
            assert!(line(other).is_none(), "{other}");
        }
        let error = br#"{"level":"error","message":"Serve tunnel error","error":"timeout"}"#;
        assert!(matches!(
            interpret(error),
            Some(News::Problem(text)) if text == "Serve tunnel error: timeout"
        ));
        assert!(matches!(
            interpret(b"Incorrect Usage"),
            Some(News::Problem(_))
        ));
    }
}
