//! Downloads cloudflared, for users who do not have it.

use std::{
    env::consts::{ARCH, EXE_SUFFIX, OS},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

const VERSION: &str = "2026.12.2";
const BASE: &str = "https://github.com/cloudflare/cloudflared/releases/download";
/// Longer than this without any data means it is stuck.
const STALLED: Duration = Duration::from_secs(30);

/// A fixed version, together with what its file must be.
#[derive(Debug, Clone)]
pub struct Release {
    pub version: &'static str,
    /// To show before asking for consent.
    pub url: String,
    /// In bytes.
    pub size: u64,
    file_sha256: String,
    /// Of the program itself, which macOS files hold in an archive.
    program_sha256: String,
    archive: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("cloudflared could not be downloaded: {0}")]
    Network(String),
    #[error("the downloaded file is not the expected one, so it was deleted")]
    WrongFile,
    #[error("cloudflared could not be saved")]
    Io(#[from] io::Error),
}

impl Release {
    /// `None` if there is no file for this platform.
    ///
    /// From GitHub on 2026-12-23. The release notes list the hash of the
    /// program; for macOS, where that differs from the file, both were checked
    /// against a download signed by Cloudflare (team 68WVV388M8).
    pub fn for_this_computer() -> Option<Self> {
        let (name, size, file, program) = match (OS, ARCH) {
            ("macos", "aarch64") => (
                "cloudflared-darwin-arm64.tgz",
                20_120_113,
                "9a01239dc2fbdb1af4b7ea7230db612069ae2e6a2ca4466ee70e18b04b7156e3",
                "fc141a98e7ea45a691b9c5b72fde614b1e5f17bf4ae3e499084a8da6d6595082",
            ),
            ("macos", "x86_64") => (
                "cloudflared-darwin-amd64.tgz",
                22_082_726,
                "f64432dc7b116f78f70853900cc2bb2fd8bc2d9b38acd704b23dcdce2cacfa97",
                "9baf2bba0c2d8e7cf4e78e7a452cd69a045d4c02d4b46e2267d2bb8e5230bbe7",
            ),
            ("linux", "x86_64") => (
                "cloudflared-linux-amd64",
                40_733_367,
                "758796d8fdea3c095a6899865e50a7a80b99d12d63a6e0e881ac14dcb1da51c2",
                "",
            ),
            ("linux", "aarch64") => (
                "cloudflared-linux-arm64",
                38_129_246,
                "4dcab96c353485a9b7f3919c2762f2875560553469460c821a696b6f16e2d947",
                "",
            ),
            // Windows on ARM can run it too.
            ("windows", "x86_64" | "aarch64") => (
                "cloudflared-windows-amd64.exe",
                56_006_800,
                "6957105acaf646bd45a85f651057bde93738a7124dc41d6324f8abfe530a7264",
                "",
            ),
            _ => return None,
        };
        let archive = !program.is_empty();
        Some(Self {
            version: VERSION,
            url: format!("{BASE}/{VERSION}/{name}"),
            size,
            file_sha256: file.into(),
            program_sha256: if archive { program } else { file }.into(),
            archive,
        })
    }

    /// For tests.
    #[doc(hidden)]
    pub fn for_test(url: String, file: &[u8], program: &[u8], archive: bool) -> Self {
        let hash = |bytes| hex(&Sha256::digest(bytes));
        Self {
            version: "test",
            url,
            size: file.len() as u64,
            file_sha256: hash(file),
            program_sha256: hash(program),
            archive,
        }
    }

    fn path(&self, dir: &Path) -> PathBuf {
        dir.join(format!("cloudflared-{}{EXE_SUFFIX}", self.version))
    }

    /// The program from an earlier download, if it still is what it was.
    /// Call this before every start. Blocks for as long as reading it takes.
    pub fn installed(&self, dir: &Path) -> Option<PathBuf> {
        let path = self.path(dir);
        let mut file = File::open(&path).ok()?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 1024 * 1024];
        while let n @ 1.. = file.read(&mut buffer).ok()? {
            hash.update(&buffer[..n]);
        }
        (hex(&hash.finalize()) == self.program_sha256).then_some(path)
    }

    /// Downloads into `dir`. Only call this after the user agreed. `progress`
    /// gets the number of bytes so far.
    pub async fn download(
        &self,
        dir: &Path,
        progress: impl Fn(u64) + Send,
    ) -> Result<PathBuf, DownloadError> {
        let network = |error: reqwest::Error| {
            // Without the address, which can hold a signature.
            DownloadError::Network(error.without_url().to_string())
        };
        fs::create_dir_all(dir)?;
        let client = reqwest::Client::builder()
            .https_only(self.url.starts_with("https:"))
            .read_timeout(STALLED)
            .connect_timeout(STALLED)
            .build()
            .map_err(network)?;
        let mut response = client
            .get(&self.url)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(network)?;

        // Deletes itself unless it is kept at the end.
        let mut file = NamedTempFile::new_in(dir)?;
        let mut hash = Sha256::new();
        let mut received = 0;
        while let Some(part) = response.chunk().await.map_err(network)? {
            received += part.len() as u64;
            if received > self.size {
                return Err(DownloadError::WrongFile);
            }
            hash.update(&part);
            file.write_all(&part)?;
            progress(received);
        }
        if hex(&hash.finalize()) != self.file_sha256 {
            return Err(DownloadError::WrongFile);
        }

        let release = self.clone();
        let dir = dir.to_path_buf();
        tokio::task::spawn_blocking(move || release.install(file, &dir))
            .await
            .expect("installing does not panic")
    }

    /// Puts a verified download in its place.
    fn install(&self, file: NamedTempFile, dir: &Path) -> Result<PathBuf, DownloadError> {
        let program = if self.archive {
            unpack(file.reopen()?, dir)?.ok_or(DownloadError::WrongFile)?
        } else {
            file
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let only_owner = fs::Permissions::from_mode(0o700);
            program.as_file().set_permissions(only_owner)?;
        }
        program.as_file().sync_all()?;
        program.persist(self.path(dir)).map_err(|e| e.error)?;
        self.installed(dir).ok_or_else(|| {
            let _ = fs::remove_file(self.path(dir));
            DownloadError::WrongFile
        })
    }
}

/// Takes the one file out of the archive, whatever paths it claims to have.
fn unpack(archive: File, dir: &Path) -> io::Result<Option<NamedTempFile>> {
    const MAX: u64 = 500 * 1024 * 1024;
    let mut archive = tar::Archive::new(GzDecoder::new(archive));
    for entry in archive.entries()? {
        let entry = entry?;
        if entry.header().entry_type().is_file() && &*entry.path()? == Path::new("cloudflared") {
            let mut program = NamedTempFile::new_in(dir)?;
            io::copy(&mut entry.take(MAX), &mut program)?;
            return Ok(Some(program));
        }
    }
    Ok(None)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
