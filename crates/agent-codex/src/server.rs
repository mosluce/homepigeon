//! One `codex app-server` process, which is spoken to with a line of JSON for
//! each message.

use std::{process::Stdio, sync::Arc, time::Duration};

use homepigeon_core::agent::{AgentError, RunHost};
use homepigeon_process::{ProcessTree, read_tail};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdout, Command},
    sync::mpsc,
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep_until, timeout},
};

use crate::{failed, question, spawn_error, turn::Turn};

/// To save the conversation and end what still runs in the background.
const EXIT_GRACE: Duration = Duration::from_secs(5);
/// After it exited, for output that is still in the pipe.
const DRAIN: Duration = Duration::from_secs(2);

pub struct Server {
    process: ProcessTree,
    /// Dropping it closes the input, which asks the program to end.
    input: Option<mpsc::UnboundedSender<String>>,
    output: BufReader<ChildStdout>,
    /// What was read of the next message.
    line: Vec<u8>,
    errors: Option<JoinHandle<String>>,
    /// Once it exited, when to stop waiting for the rest of its output.
    give_up: Option<Instant>,
    last_id: u64,
    host: Option<Arc<dyn RunHost>>,
    /// Several questions can be open at once.
    questions: JoinSet<Value>,
    pub turn: Turn,
    /// Needed for permissions of our own.
    pub experimental: bool,
}

impl Server {
    /// Without a host, every question is answered with a refusal.
    pub fn start(mut command: Command, host: Option<Arc<dyn RunHost>>) -> Result<Self, AgentError> {
        command
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = ProcessTree::spawn(command).map_err(|error| spawn_error(&error))?;
        // Written from its own task, because a long prompt fills the pipe
        // while the program may be waiting for us to read.
        let (input, mut messages) = mpsc::unbounded_channel::<String>();
        let mut stdin = process.stdin();
        tokio::spawn(async move {
            while let Some(message) = messages.recv().await {
                if stdin.write_all(message.as_bytes()).await.is_err()
                    || stdin.flush().await.is_err()
                {
                    return;
                }
            }
        });
        Ok(Self {
            input: Some(input),
            output: BufReader::new(process.stdout()),
            line: Vec::new(),
            errors: Some(tokio::spawn(read_tail(process.stderr()))),
            process,
            give_up: None,
            last_id: 0,
            host,
            questions: JoinSet::new(),
            turn: Turn::default(),
            experimental: false,
        })
    }

    fn send(&self, message: &Value) {
        if let Some(input) = &self.input {
            // If the program is gone, reading from it tells.
            let _ = input.send(format!("{message}\n"));
        }
    }

    /// Introduces the broker, which has to come first.
    pub async fn hello(&mut self) -> Result<(), AgentError> {
        let client = json!({
            "name": "homepigeon",
            "title": "homepigeon",
            "version": env!("CARGO_PKG_VERSION"),
        });
        let capabilities = json!({ "experimentalApi": self.experimental });
        let hello = json!({ "clientInfo": client, "capabilities": capabilities });
        self.call("initialize", hello)
            .await?
            .map_err(|reason| failed(&reason))?;
        self.send(&json!({ "method": "initialized" }));
        Ok(())
    }

    /// Introduces the broker and checks that the user is signed in.
    pub async fn greet(&mut self) -> Result<(), AgentError> {
        self.hello().await?;
        let account = self
            .call("account/read", json!({}))
            .await?
            .map_err(|reason| failed(&reason))?;
        // The answer also names the account, so it must not be logged. Other
        // providers than OpenAI may need no account.
        if account["requiresOpenaiAuth"] == true && account["account"].is_null() {
            return Err(AgentError::NotSignedIn);
        }
        Ok(())
    }

    /// Waits for the answer, which can be an error with a reason. The outer
    /// error means that the program ended.
    pub async fn call(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Result<Value, String>, AgentError> {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&json!({ "id": id, "method": method, "params": params }));
        loop {
            let Some(mut answer) = self.step().await? else {
                continue;
            };
            if answer["id"] != id {
                continue;
            }
            return Ok(match answer.get("error") {
                Some(error) => Err(error["message"].as_str().unwrap_or("unknown").to_string()),
                None => Ok(answer["result"].take()),
            });
        }
    }

    /// Handles the next message. Returns it if it answers a call.
    pub async fn step(&mut self) -> Result<Option<Value>, AgentError> {
        let deadline = self.give_up.unwrap_or_else(Instant::now);
        tokio::select! {
            Some(answer) = self.questions.join_next() => {
                // A question that crashed stays open, which runs nothing.
                if let Ok(answer) = answer {
                    self.send(&answer);
                }
                Ok(None)
            }
            // Dropping this future keeps what was read in `line`.
            read = self.output.read_until(b'\n', &mut self.line) => {
                if !matches!(read, Ok(n) if n > 0) {
                    return Err(self.ended().await);
                }
                let message = serde_json::from_slice::<Value>(&self.line);
                self.line.clear();
                Ok(message.ok().and_then(|message| self.receive(message)))
            }
            () = self.process.wait(), if self.give_up.is_none() => {
                // A process it left behind can keep the pipe open.
                self.give_up = Some(Instant::now() + DRAIN);
                Ok(None)
            }
            () = sleep_until(deadline), if self.give_up.is_some() => Err(self.ended().await),
        }
    }

    fn receive(&mut self, message: Value) -> Option<Value> {
        let Some(method) = message["method"].as_str() else {
            return Some(message);
        };
        let params = &message["params"];
        let Some(id) = message.get("id").cloned() else {
            self.turn.notice(method, params);
            return None;
        };
        let asked = question::read(method, params, &self.turn);
        match (asked, self.host.clone()) {
            (Some(question), Some(host)) => {
                self.questions.spawn(async move {
                    let result = question.put(&*host).await;
                    json!({ "id": id, "result": result })
                });
            }
            (Some(question), None) => {
                self.send(&json!({ "id": id, "result": question.answer(false) }));
            }
            (None, _) => match question::refusal(method) {
                Some(result) => self.send(&json!({ "id": id, "result": result })),
                None => {
                    let error = json!({ "code": -32601, "message": "not supported" });
                    self.send(&json!({ "id": id, "error": error }));
                }
            },
        }
        None
    }

    /// Why the program ended before it was done.
    async fn ended(&mut self) -> AgentError {
        let errors = match self.errors.take() {
            Some(errors) => timeout(DRAIN, errors).await.ok().and_then(Result::ok),
            None => None,
        };
        let errors = errors.unwrap_or_default();
        let last = errors.lines().rev().find(|line| !line.trim().is_empty());
        failed(last.unwrap_or("the program ended unexpectedly").trim())
    }

    /// Lets the program finish on its own, but not for long.
    pub async fn end(mut self) {
        self.input = None;
        self.questions.abort_all();
        let output = &mut self.output;
        let finished = async {
            // It must not block on a full pipe.
            let mut rest = Vec::new();
            while matches!(output.read_until(b'\n', &mut rest).await, Ok(n) if n > 0) {
                rest.clear();
            }
        };
        let process = &mut self.process;
        let exited = timeout(EXIT_GRACE, async {
            tokio::select! {
                () = process.wait() => {}
                () = async { finished.await; std::future::pending().await } => {}
            }
        })
        .await;
        if exited.is_err() {
            self.process.stop().await;
        }
    }

    /// Ends the program and everything it started.
    pub async fn stop(&mut self) {
        self.process.stop().await;
    }
}
