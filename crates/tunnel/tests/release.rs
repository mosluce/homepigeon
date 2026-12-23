use std::{fs, path::Path, process::Command, sync::Mutex};

use axum::{Router, routing::get};
use flate2::{Compression, write::GzEncoder};
use homepigeon_tunnel::{DownloadError, Release};
use tokio::net::TcpListener;

async fn serve(file: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/file", listener.local_addr().unwrap());
    let app = Router::new().route("/file", get(async move || file));
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

fn archive(name: &str, program: &[u8]) -> Vec<u8> {
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, content) in [("README", &b"hello"[..]), (name, program)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(0o755);
        archive.append_data(&mut header, name, content).unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

fn files(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

#[tokio::test]
async fn the_expected_file_is_installed() {
    let program = b"the program".repeat(10_000);
    for (file, packed) in [
        (program.clone(), false),
        (archive("cloudflared", &program), true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("tools");
        let release = Release::for_test(serve(file.clone()).await, &file, &program, packed);
        assert_eq!(release.installed(&tools), None);
        let progress = Mutex::new(0);
        let path = release
            .download(&tools, |bytes| *progress.lock().unwrap() = bytes)
            .await
            .unwrap();
        assert_eq!(fs::read(&path).unwrap(), program);
        assert_eq!(*progress.lock().unwrap(), file.len() as u64);
        assert_eq!(release.installed(&tools), Some(path.clone()));
        assert_eq!(files(&tools), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }

        // Changed afterwards: not used any more, and replaced on request.
        fs::write(&path, "something else").unwrap();
        assert_eq!(release.installed(&tools), None);
        release.download(&tools, |_| ()).await.unwrap();
        assert!(release.installed(&tools).is_some());
    }
}

#[tokio::test]
async fn any_other_file_is_deleted() {
    let good = b"good".repeat(1000);
    let mut changed = good.clone();
    changed[7] ^= 1;
    let longer = [&good[..], b"x"].concat();
    for served in [changed, longer, good[1..].to_vec(), vec![]] {
        let dir = tempfile::tempdir().unwrap();
        let release = Release::for_test(serve(served).await, &good, &good, false);
        let result = release.download(dir.path(), |_| ()).await;
        assert!(matches!(result, Err(DownloadError::WrongFile)));
        assert_eq!(files(dir.path()), 0);
    }

    // An archive that is as expected, but not what is in it.
    for file in [
        archive("cloudflared", b"bad"),
        archive("other/cloudflared", &good),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let release = Release::for_test(serve(file.clone()).await, &file, &good, true);
        let result = release.download(dir.path(), |_| ()).await;
        assert!(matches!(result, Err(DownloadError::WrongFile)));
        assert_eq!(files(dir.path()), 0);
    }
}

#[tokio::test]
async fn a_failed_download_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let missing = serve(vec![]).await + "/missing";
    for url in [missing, "http://127.0.0.1:1/file".into()] {
        let release = Release::for_test(url, b"x", b"x", false);
        let result = release.download(dir.path(), |_| ()).await;
        assert!(matches!(result, Err(DownloadError::Network(_))));
    }
    assert_eq!(files(dir.path()), 0);
}

#[tokio::test]
#[ignore = "downloads tens of megabytes"]
async fn the_real_release_matches_and_runs() {
    let dir = tempfile::tempdir().unwrap();
    let release = Release::for_this_computer().expect("no file for this platform");
    let path = release.download(dir.path(), |_| ()).await.unwrap();
    let output = Command::new(path).arg("--version").output().unwrap();
    let output = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(output.contains(release.version), "{output}");
}
