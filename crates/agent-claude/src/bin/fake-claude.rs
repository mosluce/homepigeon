//! Behaves like the parts of the Claude Code CLI that the adapter relies on,
//! as recorded in `spikes/claude-cli`. `FAKE_MODE` picks a behaviour.

use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write, stdin, stdout},
    process::{Command, Stdio, exit},
    thread::sleep,
    time::Duration,
};

use homepigeon_agent_claude::{APPROVAL_COMMAND, serve_approvals};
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
        Some(APPROVAL_COMMAND) => {
            serve_approvals().unwrap();
            return;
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
        // Does what a tool, a hook or a tool server could do.
        "shell" => {
            let mut shell = Command::new("/bin/sh");
            let output = shell.args(["-c", &prompt]).output().unwrap();
            result(false, &String::from_utf8_lossy(&output.stdout));
        }
        // Takes the prompt as a shell command that needs permission.
        "ask" | "question" => {
            let tool = if mode == "ask" {
                "Bash"
            } else {
                "AskUserQuestion"
            };
            let verdict = ask(&args, tool, &prompt);
            if verdict["behavior"] == "allow" {
                fs::write("ran", verdict["updatedInput"]["command"].as_str().unwrap()).unwrap();
            }
            result(false, &verdict.to_string());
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

/// Uses the tool server the way the real CLI does.
fn ask(args: &[String], asks_for: &str, command: &str) -> Value {
    let value = |name: &str| {
        let at = args.iter().position(|a| a == name).unwrap();
        args[at + 1].clone()
    };
    let config = fs::read(value("--mcp-config")).unwrap();
    let config: Value = serde_json::from_slice(&config).unwrap();
    let tool = value("--permission-prompt-tool");
    let (server, tool) = tool
        .strip_prefix("mcp__")
        .unwrap()
        .split_once("__")
        .unwrap();
    let server = &config["mcpServers"][server];
    let env = server["env"].as_object().unwrap();
    // For a test that plays a dishonest agent.
    fs::write("env.json", server["env"].to_string()).unwrap();
    let mut child = Command::new(server["command"].as_str().unwrap())
        .args(
            server["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap()),
        )
        .envs(env.iter().map(|(k, v)| (k, v.as_str().unwrap())))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = child.stdin.take().unwrap();
    let mut from = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut call = |method: &str, params: Value| -> Value {
        let id = 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(to, "{request}").unwrap();
        let answer: Value = serde_json::from_str(&from.next().unwrap().unwrap()).unwrap();
        assert_eq!(answer["id"], id);
        answer["result"].clone()
    };
    let hello = call("initialize", json!({ "protocolVersion": "2025-06-18" }));
    assert_eq!(hello["protocolVersion"], "2025-06-18");
    let tools = call("tools/list", json!({}));
    assert_eq!(tools["tools"][0]["name"], tool);
    let arguments = json!({
        "tool_name": asks_for, "input": { "command": command }, "tool_use_id": "t",
    });
    let answer = call(
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    );
    drop(to);
    child.wait().unwrap();
    serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap()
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
