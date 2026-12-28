//! What an agent can see: its sandbox, and the folders that are shared with it.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::State,
    response::{IntoResponse, Response},
};
use homepigeon_broker::no_sandbox;
use homepigeon_core::agent::NoSandbox;
use homepigeon_engine::{Overview, Refused, ScopeChange};
use homepigeon_store::{AgentProfile, Choice};
use serde::Deserialize;

use crate::{
    Shared,
    actions::{Typed, finish},
    auth::SessionId,
    pages::{Console, Failed, Session, show},
};

/// The sandbox of an agent as shown.
pub struct SandboxView {
    pub on: bool,
    /// `ok` only after it was tried, or else `bad` or `off`.
    pub level: &'static str,
    pub text: &'static str,
    /// Why it cannot be used, or how to turn it on.
    pub hint: String,
    /// Turning it on would never work here.
    pub unsupported: bool,
}

impl SandboxView {
    pub fn new(o: &Overview, agent: &AgentProfile) -> Self {
        let mut platforms = o.platforms.iter();
        let platform = platforms.find(|p| p.kind.as_str() == agent.kind);
        let tried = platform.and_then(|p| p.sandbox);
        let problem = tried.and_then(Result::err);
        let (level, text) = match (agent.scope.sandbox, problem) {
            (true, None) if tried.is_none() => ("off", "已開啟沙箱，還沒確認能否使用"),
            (true, None) => ("ok", "使用沙箱"),
            (true, Some(_)) => ("bad", "沙箱無法使用，不會執行任何工作"),
            (false, _) => ("off", "沒有沙箱"),
        };
        Self {
            on: agent.scope.sandbox,
            level,
            text,
            hint: match problem {
                Some(why) => explain(why),
                None if agent.scope.sandbox => String::new(),
                None => "可能讀得到這台電腦上的其他檔案。可以在 agent 的頁面開啟沙箱。".into(),
            },
            unsupported: problem == Some(NoSandbox::Unsupported),
        }
    }
}

/// Why there is no sandbox, and what to do about it.
pub fn explain(why: NoSandbox) -> String {
    let help = match why {
        NoSandbox::NotInstalled => {
            "請用套件管理程式安裝，例如 sudo apt install bubblewrap，再到設定的「平台」重新檢查。"
        }
        NoSandbox::NotPermitted => "調整後，再到設定的「平台」重新檢查。",
        NoSandbox::Unsupported | NoSandbox::Broken => "",
    };
    format!("{}{help}", no_sandbox(why))
}

/// Asks before less is allowed than the owner may expect, or work is stopped.
#[derive(Template)]
#[template(path = "scope.html")]
struct ConfirmPage {
    agent: AgentProfile,
    /// The sandbox is turned off.
    off: bool,
    /// How many are stopped.
    runs: u32,
    /// Where the form goes, and what it says again.
    action: &'static str,
    fields: Vec<(&'static str, String)>,
}

#[derive(Deserialize)]
pub struct SandboxForm {
    #[serde(default)]
    agent: i64,
    sandbox: String,
    #[serde(default)]
    confirmed: Option<String>,
}

pub async fn sandbox(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<SandboxForm>,
) -> Response {
    let on = match form.sandbox.as_str() {
        "on" => true,
        "off" => false,
        _ => {
            let error = Refused::Invalid("請選擇開啟或關閉。".into());
            return back(&shared, &session, form.agent, Err(error), String::new());
        }
    };
    let request = Request {
        agent: form.agent,
        change: ScopeChange::Sandbox(on),
        consent: form.confirmed.is_some(),
        action: "sandbox",
        fields: vec![("sandbox", form.sandbox)],
        done: if on {
            "已開啟沙箱"
        } else {
            "已關閉沙箱"
        },
        typed: String::new(),
    };
    request.answer(&shared, &session).await
}

#[derive(Deserialize)]
pub struct FolderForm {
    #[serde(default)]
    agent: i64,
    path: String,
    action: String,
    #[serde(default)]
    confirmed: Option<String>,
}

pub async fn folder(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<FolderForm>,
) -> Response {
    let path = form.path.clone();
    let mut typed = String::new();
    let (change, done) = match form.action.as_str() {
        "add" => {
            typed.clone_from(&path);
            (ScopeChange::Share(path), "已新增共享資料夾，目前是唯讀")
        }
        "open" => (ScopeChange::Writable(path, true), "已開放寫入"),
        "close" => (ScopeChange::Writable(path, false), "已改為唯讀"),
        "remove" => (ScopeChange::Unshare(path), "已移除共享資料夾，檔案都保留"),
        _ => {
            let error = Refused::Invalid("無法辨識這個操作。".into());
            return back(&shared, &session, form.agent, Err(error), typed);
        }
    };
    let request = Request {
        agent: form.agent,
        change,
        consent: form.confirmed.is_some(),
        action: "folder",
        fields: vec![("path", form.path), ("action", form.action)],
        done,
        typed,
    };
    request.answer(&shared, &session).await
}

struct Request {
    agent: i64,
    change: ScopeChange,
    consent: bool,
    action: &'static str,
    fields: Vec<(&'static str, String)>,
    done: &'static str,
    typed: String,
}

impl Request {
    async fn answer(self, shared: &Arc<Shared>, session: &SessionId) -> Response {
        let o = match shared.engine.overview().await {
            Ok(o) => o,
            Err(error) => return Failed::from(error).into_response(),
        };
        // With the yolo mode, nothing is asked after this either.
        let ends_hour = o.accounts.iter().any(|line| {
            let answers = |agent: &AgentProfile| agent.id == self.agent && !agent.yolo;
            line.agent.as_ref().is_some_and(answers) && line.allowed.hour.is_some()
        });
        let agent = o.agents.into_iter().find(|agent| agent.id == self.agent);
        let Some(agent) = agent else {
            let error = Refused::Invalid("這個 agent 已經不存在。".into());
            return finish(
                shared,
                session,
                "agents",
                Err::<&str, _>(error),
                Typed::default(),
                "settings#agents",
            );
        };
        let off = matches!(self.change, ScopeChange::Sandbox(false));
        let confirm = |agent, runs| {
            show(&ConfirmPage {
                agent,
                off,
                runs,
                action: self.action,
                fields: self.fields,
            })
        };
        if off && agent.scope.sandbox && !self.consent {
            return confirm(agent, 0);
        }
        // Otherwise the change is only noted for when there is a sandbox.
        let sandboxed = agent.scope.sandbox || matches!(self.change, ScopeChange::Sandbox(true));
        let narrows = matches!(
            self.change,
            ScopeChange::Sandbox(true) | ScopeChange::Writable(_, false) | ScopeChange::Unshare(_)
        );
        let changed = shared
            .engine
            .change_scope(self.agent, self.change, self.consent)
            .await;
        let done = self.done;
        let is_changed = matches!(changed, Ok(Choice::Changed(_)));
        let result = match changed {
            Ok(Choice::WouldStop(runs)) => return confirm(agent, runs),
            Ok(Choice::Gone) => Err(Refused::Invalid("這個 agent 已經不存在。".into())),
            Ok(Choice::Same) => Ok("原本就是這樣，沒有變更。".into()),
            Ok(Choice::Changed(_)) if !sandboxed => {
                Ok(format!("{done}。這個 agent 目前沒有沙箱。"))
            }
            Ok(Choice::Changed(_)) if !narrows => Ok(format!("{done}。從下一個工作開始生效。")),
            Ok(Choice::Changed(0)) => Ok(format!("{done}。下一則訊息會開始新的對話。")),
            Ok(Choice::Changed(runs)) => Ok(format!(
                "{done}，並停止 {runs} 個工作。下一則訊息會開始新的對話。"
            )),
            Err(error) => Err(error),
        };
        let result = result.map(|text| {
            if is_changed && ends_hour {
                format!("{text}先前的「1 小時內都允許」已結束，之後的操作會再詢問你。")
            } else {
                text
            }
        });
        back(shared, session, self.agent, result, self.typed)
    }
}

/// To the same place on the page of the agent.
fn back(
    shared: &Shared,
    session: &SessionId,
    agent: i64,
    result: Result<String, Refused>,
    typed: String,
) -> Response {
    let typed = if typed.is_empty() {
        Typed::default()
    } else {
        Typed::of("folder-path", typed)
    };
    let page = format!("agent?agent={agent}#sandbox");
    finish(shared, session, "sandbox", result, typed, &page)
}
