//! Carries permission prompts from the CLI to the broker.
//!
//! The CLI asks an MCP tool, which is this program again, started by the CLI
//! as `mcp-approval`. That process forwards each question to a listener that
//! exists only during the run. The run's token lets it ask, and nothing else:
//! there is no message for approving, so an agent that finds the token cannot
//! approve anything either. Whatever goes wrong is a refusal.

use std::{
    env,
    io::{self, BufRead, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::Duration,
};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, Decision, RunHost},
    sensitive::Sensitive,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinSet,
    time::timeout,
};

/// The argument that makes the broker's own program run [`serve_approvals`].
pub const APPROVAL_COMMAND: &str = "mcp-approval";

const SERVER: &str = "homepigeon_approval";
const TOOL: &str = "approve";
/// Asks the user something. Allowing it gives no answer.
const QUESTION_TOOL: &str = "AskUserQuestion";
const ADDRESS: &str = "HOMEPIGEON_APPROVAL_ADDRESS";
const TOKEN: &str = "HOMEPIGEON_APPROVAL_TOKEN";
const MAX_QUESTION: u64 = 16 * 1024 * 1024;
const ASK_TIMEOUT: Duration = Duration::from_secs(10);
/// Keeps the CLI from giving up on a tool that seems stuck.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(20);

#[derive(Serialize, Deserialize)]
struct Question {
    token: String,
    tool: String,
    input: Value,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Allowed,
    Denied,
    TimedOut,
}

/// Answers the questions of one run. Dropping it ends that.
pub struct Desk {
    config: tempfile::NamedTempFile,
    _tasks: JoinSet<()>,
}

impl Desk {
    /// `approver` is the program that the CLI starts to ask. Something in
    /// `dir` tells it how.
    pub async fn open(approver: &Path, host: Arc<dyn RunHost>, dir: &Path) -> io::Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let address = listener.local_addr()?;
        let token = uuid::Uuid::new_v4().to_string();

        // In a file only this user can read, since arguments are visible to
        // everyone on the computer.
        let mut config = tempfile::Builder::new()
            .prefix("homepigeon-")
            .suffix(".json")
            .tempfile_in(dir)?;
        let servers = json!({ "mcpServers": { SERVER: {
            "command": approver,
            "args": [APPROVAL_COMMAND],
            "env": { ADDRESS: address.to_string(), TOKEN: token },
        }}});
        config.write_all(servers.to_string().as_bytes())?;
        config.flush()?;

        let mut tasks = JoinSet::new();
        tasks.spawn(listen(listener, token.into(), host));
        Ok(Self {
            config,
            _tasks: tasks,
        })
    }

    pub fn config(&self) -> &Path {
        self.config.path()
    }

    pub fn tool() -> String {
        format!("mcp__{SERVER}__{TOOL}")
    }
}

async fn listen(listener: TcpListener, token: Arc<str>, host: Arc<dyn RunHost>) {
    let mut questions = JoinSet::new();
    loop {
        tokio::select! {
            connection = listener.accept() => match connection {
                Ok((stream, _)) => {
                    questions.spawn(answer(stream, token.clone(), host.clone()));
                }
                // For example too many open files.
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = questions.join_next() => {}
        }
    }
}

/// Closing the connection without an answer means no.
async fn answer(mut stream: tokio::net::TcpStream, token: Arc<str>, host: Arc<dyn RunHost>) {
    let (reader, mut writer) = stream.split();
    let mut reader = tokio::io::BufReader::new(reader.take(MAX_QUESTION));
    let mut line = Vec::new();
    let read = timeout(ASK_TIMEOUT, reader.read_until(b'\n', &mut line)).await;
    if !matches!(read, Ok(Ok(_))) || !line.ends_with(b"\n") {
        return;
    }
    let Ok(question) = serde_json::from_slice::<Question>(&line) else {
        return;
    };
    if question.token != *token {
        tracing::warn!("a permission request with a wrong token was ignored");
        return;
    }
    let request = ApprovalRequest {
        id: ApprovalId::new(uuid::Uuid::new_v4().to_string()),
        tool: question.tool,
        input: Sensitive::new(question.input.to_string()),
    };
    let decision = if request.tool == QUESTION_TOOL {
        host.consult(request).await
    } else {
        host.decide(request).await
    };
    let answer = match decision {
        Decision::Allow => Answer::Allowed,
        Decision::Deny => Answer::Denied,
        Decision::TimedOut => Answer::TimedOut,
    };
    let mut answer = serde_json::to_vec(&answer).expect("plain data");
    answer.push(b'\n');
    let _ = writer.write_all(&answer).await;
}

/// Runs the MCP server that the CLI asks, on standard input and output, until
/// the CLI closes them.
pub fn serve_approvals() -> io::Result<()> {
    let missing = |_| io::Error::other("this command is only for use by the broker");
    let broker = Broker {
        address: env::var(ADDRESS)
            .map_err(missing)?
            .parse()
            .map_err(io::Error::other)?,
        token: env::var(TOKEN).map_err(missing)?,
    };
    let broker = Arc::new(broker);
    let output = Arc::new(Mutex::new(io::stdout()));
    for line in io::stdin().lock().lines() {
        let Ok(message) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        // Notifications have no id and need no answer.
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let params = &message["params"];
        let result = match message["method"].as_str() {
            Some("initialize") => json!({
                "protocolVersion": params["protocolVersion"],
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
            }),
            Some("ping") => json!({}),
            Some("tools/list") => json!({ "tools": [{
                "name": TOOL,
                "description": "Asks the owner for permission. Only for use by Claude Code itself.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "tool_name": { "type": "string" },
                        "input": { "type": "object" },
                        "tool_use_id": { "type": "string" },
                    },
                    "required": ["tool_name", "input"],
                },
            }]}),
            Some("tools/call") if params["name"] == TOOL => {
                let (broker, output) = (broker.clone(), output.clone());
                let params = params.clone();
                // Several questions can be open at once.
                thread::spawn(move || {
                    let verdict = broker.verdict(&params, &output);
                    let content = [json!({ "type": "text", "text": verdict.to_string() })];
                    say(
                        &output,
                        json!({ "id": id, "result": { "content": content } }),
                    );
                });
                continue;
            }
            _ => {
                let error = json!({ "code": -32601, "message": "not supported" });
                say(&output, json!({ "id": id, "error": error }));
                continue;
            }
        };
        say(&output, json!({ "id": id, "result": result }));
    }
    Ok(())
}

fn say(output: &Mutex<io::Stdout>, mut message: Value) {
    message["jsonrpc"] = "2.0".into();
    let mut output = output.lock().unwrap_or_else(PoisonError::into_inner);
    // If the CLI is gone, there is nobody to tell.
    let _ = writeln!(output, "{message}").and_then(|()| output.flush());
}

struct Broker {
    address: SocketAddr,
    token: String,
}

impl Broker {
    /// What the CLI expects to read in the tool's result.
    fn verdict(&self, params: &Value, output: &Mutex<io::Stdout>) -> Value {
        let arguments = &params["arguments"];
        let progress = || {
            let token = &params["_meta"]["progressToken"];
            if !token.is_null() {
                let params = json!({ "progressToken": token, "progress": 0 });
                say(
                    output,
                    json!({ "method": "notifications/progress", "params": params }),
                );
            }
        };
        let reason = match self.ask(arguments, progress) {
            Ok(Answer::Allowed) => {
                return json!({ "behavior": "allow", "updatedInput": arguments["input"] });
            }
            Ok(Answer::Denied) => "The owner denied this request.",
            Ok(Answer::TimedOut) => {
                "The owner did not answer in time, so this was not done. Say so in your reply."
            }
            Err(_) => "The owner could not be asked, so this was not done.",
        };
        json!({ "behavior": "deny", "message": reason })
    }

    fn ask(&self, arguments: &Value, waiting: impl Fn()) -> io::Result<Answer> {
        let tool = arguments["tool_name"].as_str();
        let input = Some(&arguments["input"]).filter(|input| input.is_object());
        let (Some(tool), Some(input)) = (tool, input) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let mut question = serde_json::to_vec(&Question {
            token: self.token.clone(),
            tool: tool.to_string(),
            input: input.clone(),
        })?;
        question.push(b'\n');
        let mut stream = TcpStream::connect_timeout(&self.address, ASK_TIMEOUT)?;
        stream.set_read_timeout(Some(PROGRESS_INTERVAL))?;
        stream.write_all(&question)?;

        let mut reader = io::BufReader::new(stream);
        let mut line = Vec::new();
        // The broker decides how long to wait.
        while let Err(error) = reader.read_until(b'\n', &mut line) {
            match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => waiting(),
                _ => return Err(error),
            }
        }
        Ok(serde_json::from_slice(&line)?)
    }
}
