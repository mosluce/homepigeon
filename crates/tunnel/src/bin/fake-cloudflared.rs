//! Behaves like cloudflared as far as the tunnel relies on it. Tests put a
//! copy into a directory of its own, where it finds orders and leaves notes.

use std::{env, fs, io::Write, path::Path, process::exit, thread::sleep, time::Duration};

use serde_json::{Value, json};

fn append(path: &Path, text: &str) {
    let mut file = fs::File::options()
        .append(true)
        .create(true)
        .open(path)
        .unwrap();
    writeln!(file, "{text}").unwrap();
}

fn log(level: &str, message: &str) {
    eprintln!("{}", json!({ "level": level, "message": message }));
}

fn main() {
    let program = env::current_exe().unwrap();
    let dir = program.parent().unwrap();
    let args: Vec<String> = env::args().skip(1).collect();
    let config = args.iter().position(|a| a == "--config").unwrap();
    let config = fs::read_to_string(&args[config + 1]).unwrap();
    let variables: Vec<_> = env::vars().filter(|v| v.0.starts_with("TUNNEL_")).collect();
    let note: Value = json!({ "args": args, "config": config, "env": variables });
    append(&dir.join("starts"), &note.to_string());
    let starts = fs::read_to_string(dir.join("starts")).unwrap();
    let number = starts.lines().count();

    let mode = fs::read_to_string(dir.join("mode")).unwrap_or_default();
    match mode.as_str() {
        "refuse" => {
            log(
                "error",
                "failed to request quick Tunnel: 429 Too Many Requests",
            );
            exit(1);
        }
        "silent" => sleep(Duration::from_secs(600)),
        _ => {}
    }
    // More than a pipe holds, to notice if nobody reads it.
    for _ in 0..200 {
        log("info", &"x".repeat(1000));
    }
    if !args.contains(&"run".to_string()) {
        log(
            "info",
            &format!("|  https://fake-{number}.trycloudflare.com       |"),
        );
    }
    log("info", "Registered tunnel connection");
    while !dir.join(format!("die-{number}")).exists() {
        append(&dir.join("alive"), "");
        sleep(Duration::from_millis(20));
    }
    log("error", "no more connections active and exiting");
    exit(1);
}
