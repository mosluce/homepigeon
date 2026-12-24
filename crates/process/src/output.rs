//! What programs print, and how they end.

use std::{io, process::Stdio};

use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};
use tokio_util::sync::CancellationToken;

use crate::ProcessTree;

const TAIL_LIMIT: usize = 8 * 1024;

/// Keeps the last part of a stream, reading all of it so that the writer
/// never blocks.
pub async fn read_tail(mut stream: impl AsyncRead + Unpin) -> String {
    let mut tail = Vec::new();
    let mut buffer = [0; 4096];
    while let Ok(n @ 1..) = stream.read(&mut buffer).await {
        tail.extend_from_slice(&buffer[..n]);
        let excess = tail.len().saturating_sub(TAIL_LIMIT);
        tail.drain(..excess);
    }
    String::from_utf8_lossy(&tail).into_owned()
}

/// Reads `1.2.3`, with or without something after it.
pub fn parse_version(text: &str) -> Option<[u32; 3]> {
    let mut numbers = text.splitn(3, '.');
    let mut next = || {
        let part = numbers.next()?;
        let digits = part.find(|c: char| !c.is_ascii_digit());
        part[..digits.unwrap_or(part.len())].parse().ok()
    };
    Some([next()?, next()?, next()?])
}

/// Runs a program whose output is nobody's business, and returns whether it
/// succeeded, or `None` if it was cancelled together with all it started.
pub async fn succeeds(
    mut command: Command,
    cancel: &CancellationToken,
) -> io::Result<Option<bool>> {
    command
        // Kept open, because an end of the input can count as giving up.
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut process = ProcessTree::spawn(command)?;
    let _input = process.stdin();
    tokio::select! {
        success = process.success() => Ok(Some(success)),
        () = cancel.cancelled() => {
            process.stop().await;
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read() {
        assert_eq!(parse_version("2.1.357"), Some([2, 1, 357]));
        assert_eq!(parse_version("3.0.0-beta.1"), Some([3, 0, 0]));
        for other in ["", "claude", "2.1", "v2.1.0"] {
            assert_eq!(parse_version(other), None, "{other}");
        }
    }
}
