//! Behaves like the parts of the Claude Code CLI that the adapter relies on,
//! as recorded in `spikes/claude-cli`. `FAKE_MODE` picks a behaviour.

use std::{
    env, fs,
    io::{Read, Write, stdin, stdout},
    process::{Command, exit},
    thread::sleep,
    time::Duration,
};

use serde_json::{Value, json};

fn say(event: &Value) {
    println!("{event}");
}

fn result(is_error: bool, text: &str) {
    say(&json!({ "type": "result", "is_error": is_error, "result": text, "new_field": 1 }));
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("FAKE_MODE").unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("--version") => {
            let version = env::var("FAKE_VERSION").unwrap_or("9.0.0 (Claude Code)".into());
            println!("{version}");
            return;
        }
        Some("auth") => {
            say(&json!({ "loggedIn": mode != "signed-out" }));
            exit(i32::from(mode == "signed-out"));
        }
        // Proves that it is alive by writing to a file, and ends when a test
        // removes the directory.
        Some("heartbeat") => loop {
            let mut file = fs::File::options()
                .append(true)
                .create(true)
                .open(&args[1])
                .unwrap();
            file.write_all(b".").unwrap();
            sleep(Duration::from_millis(50));
        },
        _ => {}
    }

    let mut prompt = Vec::new();
    stdin().read_to_end(&mut prompt).unwrap();
    let prompt = String::from_utf8(prompt).unwrap();
    let nested: Vec<_> = env::vars()
        .map(|v| v.0)
        .filter(|k| k == "CLAUDECODE")
        .collect();
    let seen = json!({
        "args": args,
        "nested": nested,
        "blocking": env::var("MCP_CONNECTION_NONBLOCKING").ok(),
    });
    fs::write("seen.json", seen.to_string()).unwrap();

    let resumed = args
        .iter()
        .position(|a| a == "--resume")
        .map(|i| &args[i + 1]);
    if mode == "no-session" {
        eprintln!("No conversation found with session ID: x");
        say(&json!({
            "type": "result", "is_error": true,
            "errors": ["No conversation found with session ID: x"],
        }));
        exit(1);
    }

    println!("not json");
    say(&json!({ "type": "system", "subtype": "hook_started", "session_id": "hook" }));
    say(&json!({ "type": "brand_new_event", "session_id": 5 }));
    let init = json!({
        "type": "system", "subtype": "init",
        "session_id": resumed.map_or("new-session", |s| s.as_str()),
        "mcp_servers": [
            { "name": "good", "status": "connected" },
            { "name": "mail", "status": "needs-auth" },
        ],
    })
    .to_string();
    // A line can arrive in pieces.
    let (first, second) = init.split_at(20);
    print!("{first}");
    stdout().flush().unwrap();
    sleep(Duration::from_millis(100));
    println!("{second}");

    match mode.as_str() {
        "" => {
            say(&json!({ "type": "assistant", "message": {} }));
            result(false, &prompt);
        }
        "crash" => {
            eprintln!("boom sk-ant-SECRET");
            exit(3);
        }
        "limit" => {
            result(true, "You've hit your limit");
            exit(1);
        }
        "signed-out" => {
            result(true, "Not logged in · Please run /login");
            exit(1);
        }
        "hang" => {
            start_heartbeat();
            sleep(Duration::from_secs(600));
        }
        // Answers, but a hook never ends.
        "linger" => {
            result(false, "done");
            sleep(Duration::from_secs(600));
        }
        // Dies while something it started still holds the output open.
        "orphan" => {
            start_heartbeat();
            exit(3);
        }
        other => panic!("unknown mode {other}"),
    }
}

fn start_heartbeat() {
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(["heartbeat", "heartbeat"]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The real CLI does this too.
        command.process_group(0);
    }
    #[allow(clippy::zombie_processes)]
    command.spawn().unwrap();
    while !fs::exists("heartbeat").unwrap() {
        sleep(Duration::from_millis(10));
    }
}
