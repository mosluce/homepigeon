//! `homepigeon open`: signs the user's browser in to the running console.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use anyhow::{Context, bail};
use homepigeon_core::sensitive::Sensitive;
use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "console.json";
const NOT_RUNNING: &str = "the broker is not running; start it with `homepigeon run`";

#[derive(Serialize, Deserialize)]
struct Contents {
    url: String,
    key: String,
}

/// Tells `homepigeon open` where the console is and lets it ask for a link.
/// The data directory keeps other users out. Deleted when dropped.
pub struct AccessFile(PathBuf);

impl AccessFile {
    pub fn write(dir: &Path, url: String, key: &Sensitive<String>) -> anyhow::Result<Self> {
        let path = dir.join(FILE_NAME);
        let contents = Contents {
            url,
            key: key.expose().clone(),
        };
        let write = || -> io::Result<()> {
            // Created with mode 0600 and moved into place in one step.
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(&serde_json::to_vec(&contents)?)?;
            file.persist(&path).map_err(|error| error.error)?;
            Ok(())
        };
        write().with_context(|| format!("could not write {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for AccessFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// What the console says about the broker, for the desktop app.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct State {
    pub level: String,
    pub text: String,
}

/// Reaches the broker that runs with a data directory.
pub struct Remote {
    dir: PathBuf,
    runtime: tokio::runtime::Runtime,
    client: reqwest::Client,
}

impl Remote {
    pub fn new(dir: &Path) -> anyhow::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("could not start the async runtime")?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(5))
            .build()
            .context("could not prepare the request")?;
        Ok(Self {
            dir: dir.to_path_buf(),
            runtime,
            client,
        })
    }

    /// Asks the broker to end, which takes a moment.
    pub fn end(&self) -> anyhow::Result<()> {
        self.ask(&self.access()?, "end").map(drop)
    }

    pub fn state(&self) -> anyhow::Result<State> {
        let state = self.ask(&self.access()?, "state")?;
        serde_json::from_str(&state).context("the broker sent an unexpected answer")
    }

    /// Whether a broker is running, or crashed.
    pub fn has_access_file(&self) -> bool {
        self.dir.join(FILE_NAME).exists()
    }

    pub fn open_console(&self) -> anyhow::Result<()> {
        start_browser(&self.link(&self.access()?)?)
    }

    fn access(&self) -> anyhow::Result<Contents> {
        const PROBLEM: &str = "could not read how to reach the console";
        match fs::read(self.dir.join(FILE_NAME)) {
            Ok(contents) => serde_json::from_slice(&contents).context(PROBLEM),
            Err(error) if error.kind() == io::ErrorKind::NotFound => bail!(NOT_RUNNING),
            Err(error) => Err(error).context(PROBLEM),
        }
    }

    fn link(&self, access: &Contents) -> anyhow::Result<String> {
        let link = self.ask(access, "login-links")?;
        let ours = link
            .strip_prefix(&access.url)
            .and_then(|rest| rest.strip_prefix("login?link="))
            .is_some_and(|id| id.bytes().all(|b| b.is_ascii_hexdigit()));
        if !ours {
            bail!(NOT_RUNNING);
        }
        Ok(link)
    }

    /// Sends what only a holder of the key may ask for.
    fn ask(&self, access: &Contents, what: &str) -> anyhow::Result<String> {
        self.runtime.block_on(async {
            let response = self
                .client
                .post(format!("{}{what}", access.url))
                .bearer_auth(&access.key)
                .send()
                .await;
            // After a crash the file is still there, and something else may
            // have the port by now.
            match response.and_then(reqwest::Response::error_for_status) {
                Ok(response) => Ok(response.text().await.unwrap_or_default()),
                Err(_) => bail!(NOT_RUNNING),
            }
        })
    }
}

pub fn open(dir: &Path, only_print: bool) -> anyhow::Result<()> {
    let remote = Remote::new(dir)?;
    let access = remote.access()?;
    let link = remote.link(&access)?;
    if !only_print && has_browser() && start_browser(&link).is_ok() {
        println!("已在瀏覽器開啟主控台。");
        return Ok(());
    }
    let port = access.url.split(['/', ':']).nth(4).unwrap_or_default();
    println!(
        "請在這台電腦的瀏覽器開啟以下連結。它只能使用一次，60 秒後失效：\n\n{link}\n\n\
         如果這是遠端主機，請先在你的電腦執行以下指令，再開啟連結：\n\n\
         ssh -L {port}:127.0.0.1:{port} <這台主機>"
    );
    Ok(())
}

fn has_browser() -> bool {
    !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

fn start_browser(link: &str) -> anyhow::Result<()> {
    show(link.as_ref())
}

/// Opens a link or a directory with the program that the user has for it.
pub fn show(target: &std::ffi::OsStr) -> anyhow::Result<()> {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("/usr/bin/open")
    } else if cfg!(windows) {
        // Not through `cmd`, which would interpret the link.
        let mut command = Command::new("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else {
        Command::new("xdg-open")
    };
    let status = command
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        bail!("nothing was opened");
    }
    Ok(())
}
