//! Behaves like the parts of `codex app-server` that the adapter relies on, as
//! seen with version 0.180.0. `FAKE_MODE` picks a behaviour.

use std::{
    env, fs,
    io::{Write, stdin, stdout},
    process::{Command, exit},
    thread::sleep,
    time::Duration,
};

use serde_json::{Value, json};

const THREAD: &str = "new-thread";

fn say(message: &Value) {
    println!("{message}");
}

fn notify(method: &str, params: &Value) {
    say(&json!({ "method": method, "params": params }));
}

fn read() -> Option<Value> {
    let mut line = String::new();
    let read = stdin().read_line(&mut line).unwrap();
    (read > 0).then(|| serde_json::from_str(&line).unwrap())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = env::var("FAKE_MODE").unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!(
                "{}",
                env::var("FAKE_VERSION").unwrap_or("codex-cli 9.0.0".into())
            );
        }
        Some("login") => {
            println!("https://example.com/secret-link");
            if mode == "hang" {
                sleep(Duration::from_secs(600));
            }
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
        Some("app-server" | "-c") => serve(&mode),
        other => panic!("unknown command {other:?}"),
    }
}

fn serve(mode: &str) {
    let mut seen = Vec::new();
    let mut thread = THREAD.to_string();
    let mut off = Value::Null;
    while let Some(message) = read() {
        let Some(id) = message.get("id").cloned() else {
            assert_eq!(message["method"], "initialized");
            continue;
        };
        let method = message["method"].as_str().unwrap();
        let params = &message["params"];
        let answer = |result: Value| say(&json!({ "id": id, "result": result }));
        match method {
            "initialize" => {
                println!("not json");
                notify("brand/new", &json!({ "threadId": 5 }));
                // A line can arrive in pieces.
                let line = json!({ "id": id, "result": { "userAgent": "x" } }).to_string();
                let (first, second) = line.split_at(5);
                print!("{first}");
                stdout().flush().unwrap();
                sleep(Duration::from_millis(100));
                println!("{second}");
            }
            "account/read" => {
                let account = match mode {
                    "signed-out" => Value::Null,
                    _ => json!({ "type": "chatgpt", "email": "someone@example.com" }),
                };
                answer(json!({ "account": account, "requiresOpenaiAuth": true }));
            }
            "config/read" => {
                let servers = json!({ "good": { "command": "x" }, "mail": { "url": "x" } });
                answer(json!({ "config": { "mcp_servers": servers } }));
            }
            // Without any sandbox in this mode.
            "command/exec" if mode == "open" => {
                let command = params["command"].as_array().unwrap();
                let mut args = command.iter().map(|arg| arg.as_str().unwrap());
                let mut run = Command::new(args.next().unwrap());
                let output = run.args(args).output().unwrap();
                let text = String::from_utf8(output.stdout).unwrap();
                answer(json!({ "exitCode": 1, "stdout": text, "stderr": "" }));
            }
            "command/exec" => answer(json!({ "exitCode": 0, "stdout": "ok\n", "stderr": "" })),
            "thread/start" | "thread/resume" => {
                off = params["config"]["mcp_servers"].clone();
                seen.push(message.clone());
                if mode == "no-session" {
                    let error =
                        json!({ "code": -32600, "message": "no rollout found for thread id x" });
                    say(&json!({ "id": id, "error": error }));
                    continue;
                }
                if let Some(resumed) = params["threadId"].as_str() {
                    thread = resumed.into();
                }
                answer(json!({ "thread": { "id": thread } }));
            }
            "turn/start" => {
                assert_eq!(params["threadId"], *thread);
                let nested: Vec<_> = env::vars()
                    .map(|v| v.0)
                    .filter(|k| k.starts_with("CODEX_"))
                    .collect();
                let args: Vec<_> = env::args().collect();
                let seen = json!({ "threads": seen, "nested": nested, "args": args });
                fs::write("seen.json", seen.to_string()).unwrap();
                answer(json!({ "turn": { "id": "turn", "status": "inProgress" } }));
                for (name, status) in [("good", "ready"), ("mail", "failed"), ("new", "ready")] {
                    let listed = name != "new" || mode == "new-server";
                    if !listed || off[name]["enabled"] == false {
                        continue;
                    }
                    let status = json!({ "name": name, "status": status });
                    notify("mcpServer/startupStatus/updated", &status);
                }
                turn(mode, &thread, params["input"][0]["text"].as_str().unwrap());
            }
            other => panic!("unknown method {other}"),
        }
    }
    // Its input was closed, but something keeps it busy.
    if mode == "linger" {
        sleep(Duration::from_secs(600));
    }
}

fn message(thread: &str, phase: &str, text: &str) {
    let item = json!({ "type": "agentMessage", "id": "m", "phase": phase, "text": text });
    notify(
        "item/completed",
        &json!({ "threadId": thread, "item": item }),
    );
}

fn finish(thread: &str, error: &Value) {
    let status = if error.is_null() {
        "completed"
    } else {
        "failed"
    };
    let turn = json!({ "id": "turn", "status": status, "error": error });
    notify(
        "turn/completed",
        &json!({ "threadId": thread, "turn": turn }),
    );
}

fn turn(mode: &str, thread: &str, prompt: &str) {
    match mode {
        "" | "linger" | "new-server" => {
            message(thread, "commentary", "Let me see.");
            message("a-helper", "final_answer", "not for the owner");
            finish("a-helper", &Value::Null);
            message(thread, "final_answer", prompt);
        }
        "command" => {
            let params = json!({
                "threadId": thread, "itemId": "c", "command": prompt, "cwd": "/here",
                "reason": "to try", "proposedExecpolicyAmendment": ["touch"],
            });
            let answer = ask("item/commandExecution/requestApproval", &params);
            reply_and_run(thread, &answer, answer["result"]["decision"] == "accept");
        }
        "file" => {
            let change = json!({ "path": "/here/a", "kind": { "type": "add" }, "diff": prompt });
            let item = json!({ "type": "fileChange", "id": "f", "changes": [change] });
            notify("item/started", &json!({ "threadId": thread, "item": item }));
            let params = json!({ "threadId": thread, "itemId": "f" });
            let answer = ask("item/fileChange/requestApproval", &params);
            reply_and_run(thread, &answer, answer["result"]["decision"] == "accept");
        }
        "tool" => {
            let meta = json!({
                "codex_approval_kind": "mcp_tool_call", "tool_name": "send",
                "tool_params": { "text": prompt }, "persist": ["session", "always"],
            });
            let params = json!({
                "threadId": thread, "serverName": "mail", "message": "Allow?", "_meta": meta,
            });
            let answer = ask("mcpServer/elicitation/request", &params);
            reply_and_run(thread, &answer, answer["result"]["action"] == "accept");
        }
        // Things that nobody could judge from what they show.
        "strange" => {
            let command = ask(
                "item/commandExecution/requestApproval",
                &json!({ "itemId": "x" }),
            );
            assert_eq!(command["result"]["decision"], "decline");
            let form = ask(
                "mcpServer/elicitation/request",
                &json!({ "serverName": "mail", "message": "Your password?" }),
            );
            assert_eq!(form["result"]["action"], "decline");
            let unknown = ask("brand/newQuestion", &json!({}));
            assert!(unknown["error"].is_object() && unknown["result"].is_null());
            message(thread, "final_answer", "refused");
        }
        "crash" => {
            eprintln!("boom sk-proj-SECRET");
            exit(3);
        }
        "limit" => {
            let error = json!({
                "message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded",
            });
            return finish(thread, &error);
        }
        "expired" => {
            let info = json!({ "httpConnectionFailed": { "httpStatusCode": 401 } });
            return finish(thread, &json!({ "message": "no", "codexErrorInfo": info }));
        }
        "hang" => {
            start_heartbeat();
            sleep(Duration::from_secs(600));
        }
        // Dies while something it started still holds the output open.
        "orphan" => {
            start_heartbeat();
            exit(3);
        }
        other => panic!("unknown mode {other}"),
    }
    finish(thread, &Value::Null);
}

fn ask(method: &str, params: &Value) -> Value {
    say(&json!({ "id": 0, "method": method, "params": params }));
    let answer = read().unwrap();
    assert_eq!(answer["id"], 0);
    answer
}

fn reply_and_run(thread: &str, answer: &Value, allowed: bool) {
    if allowed {
        fs::write("ran", "").unwrap();
    }
    message(thread, "final_answer", &answer["result"].to_string());
}

fn start_heartbeat() {
    let mut command = Command::new(env::current_exe().unwrap());
    command.args(["heartbeat", "heartbeat"]);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // The real program does this too.
        command.process_group(0);
    }
    #[allow(clippy::zombie_processes)]
    command.spawn().unwrap();
    while !fs::exists("heartbeat").unwrap() {
        sleep(Duration::from_millis(10));
    }
}
