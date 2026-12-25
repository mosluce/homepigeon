//! The LINE official accounts: their page, and what the owner can do there.

use std::time::SystemTime;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use homepigeon_broker::Push;
use homepigeon_channel_line::link::LinkState;
use homepigeon_core::sensitive::Sensitive;
use homepigeon_engine::{ChannelId, LineOverview, Overview, Refused};
use homepigeon_store::{AgentProfile, Choice, PairingStatus};
use serde::Deserialize;

use crate::{
    Shared,
    actions::{Consent, Typed, finish, has_result},
    auth::SessionId,
    pages::{Console, Failed, Forms, Session, kind_name, show, take_flash},
    parts::{Part, Value, account_link, account_parts, same_dir_warning, webhook_part},
};

/// One account in the forms.
pub struct AccountForm<'a> {
    pub o: &'a Overview,
    pub line: &'a LineOverview,
}

impl AccountForm<'_> {
    pub fn parts(&self) -> Vec<Part> {
        account_parts(self.o, self.line)
    }

    /// What a setting is now, in one line.
    pub fn value(&self, item: &str) -> Value {
        let line = self.line;
        let fine = match (item, &line.agent) {
            ("answer", Some(agent)) => {
                format!("「{}」，在 {}", agent.name, agent.working_dir.display())
            }
            ("webhook", _) => "LINE 可以把訊息送到這台電腦".into(),
            ("line", _) => format!(
                "已連結「{}」（{}）",
                line.account.name, line.account.basic_id
            ),
            ("pairing", _) => "已配對一個 LINE 帳號".into(),
            _ => String::new(),
        };
        Value::new(&self.parts(), item, fine)
    }

    pub fn webhook(&self) -> Part {
        webhook_part(self.o, self.line)
    }

    /// The webhook of another service that is still set at LINE.
    pub fn foreign_webhook(&self) -> Option<&str> {
        match &self.line.webhook {
            LinkState::NeedsConsent { current } => Some(current),
            _ => None,
        }
    }

    pub fn pairing_code(&self) -> &str {
        self.line.pairing_code.as_ref().map_or("", |c| c.expose())
    }

    pub fn pairing_note(&self) -> &'static str {
        match self.line.pairing {
            PairingStatus::Expired => "配對碼已過期，請重新產生。",
            PairingStatus::Locked => "錯誤嘗試太多次，配對碼已失效，請重新產生。",
            PairingStatus::Idle | PairingStatus::Waiting { .. } => "",
        }
    }

    pub fn pairing_minutes(&self) -> u64 {
        match self.line.pairing {
            PairingStatus::Waiting { expires_at } => expires_at
                .duration_since(SystemTime::now())
                .unwrap_or_default()
                .as_secs()
                .div_ceil(60),
            _ => 0,
        }
    }

    pub fn push_is(&self, push: &str) -> bool {
        self.line.push == Push::from_setting(Some(push))
    }
}

/// An agent that could answer.
pub struct AgentChoice {
    pub agent: AgentProfile,
    pub checked: bool,
    /// Other accounts that work with the same files.
    pub same_dir: Vec<String>,
}

impl AgentChoice {
    pub fn kind_name(&self) -> &str {
        kind_name(&self.agent.kind)
    }

    pub fn warning(&self) -> String {
        same_dir_warning(&self.same_dir)
    }
}

/// `typed` is the id of the one that was chosen before a mistake elsewhere.
pub async fn agent_choices(
    shared: &Shared,
    o: &Overview,
    account: Option<&ChannelId>,
    typed: &str,
) -> Result<Vec<AgentChoice>, Refused> {
    let line = account.and_then(|id| o.account(id));
    let answers = line.and_then(|line| line.agent.as_ref()).map(|a| a.id);
    let only = match &*o.agents {
        [only] => Some(only.id),
        _ => None,
    };
    let chosen = answers.or(typed.parse().ok()).or(only);
    let mut choices = Vec::new();
    for agent in &o.agents {
        choices.push(AgentChoice {
            checked: Some(agent.id) == chosen,
            same_dir: shared.engine.same_dir(account, agent.id).await?,
            agent: agent.clone(),
        });
    }
    Ok(choices)
}

/// The accounts that the agent answers, as text.
pub fn answers(o: &Overview, agent: i64) -> String {
    let lines = o.accounts.iter();
    let lines = lines.filter(|line| line.agent.as_ref().is_some_and(|a| a.id == agent));
    quoted(&lines.map(|l| l.account.name.clone()).collect::<Vec<_>>())
}

pub fn quoted(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("「{name}」")).collect();
    names.join("、")
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountPage {
    f: Forms,
    /// The setting that is unfolded.
    open: String,
}

#[derive(Template)]
#[template(path = "add_account.html")]
struct AddAccountPage {
    f: Forms,
}

#[derive(Template)]
#[template(path = "answer.html")]
struct AnswerPage {
    account: String,
    name: String,
    agent: AgentProfile,
    before: String,
    runs: u32,
}

#[derive(Template)]
#[template(path = "remove_account.html")]
struct RemovePage {
    account: String,
    name: String,
    runs: u32,
}

#[derive(Deserialize)]
pub struct Which {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub open: String,
}

pub async fn page(
    State(shared): Console,
    Extension(session): Session,
    Query(which): Query<Which>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let o = shared.engine.overview().await?;
    let id = ChannelId::new(which.id);
    if o.account(&id).is_none() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let flash = take_flash(&shared, &session, &headers);
    Ok(show(&AccountPage {
        open: which.open,
        f: Forms {
            choices: agent_choices(&shared, &o, Some(&id), "").await?,
            account: Some(id),
            o,
            flash,
        },
    }))
}

pub async fn add(
    State(shared): Console,
    Extension(session): Session,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let o = shared.engine.overview().await?;
    if o.accounts.is_empty() {
        // The setup leads there, and may have to do something else first.
        return Ok(Redirect::to("setup").into_response());
    }
    let flash = take_flash(&shared, &session, &headers);
    Ok(show(&AddAccountPage {
        f: Forms {
            choices: agent_choices(&shared, &o, None, &flash.input).await?,
            account: None,
            o,
            flash,
        },
    }))
}

/// Goes back to the setup if that is about this account, or else to the same
/// setting.
async fn finish_account(
    shared: &Shared,
    session: &SessionId,
    item: &'static str,
    result: Result<impl Into<String>, Refused>,
    id: &ChannelId,
) -> Response {
    let result = result.map(Into::into);
    let page = match shared.engine.overview().await {
        Ok(o) if o.account(id).is_some() => {
            let is_first = o.setup_account().is_some_and(|l| l.account.channel == *id);
            if o.in_setup() && is_first {
                "setup".into()
            } else {
                // The form is not needed any more once it did all there is to do.
                account_link(&o, id.as_str(), item, !has_result(&result))
            }
        }
        _ => "settings".to_string(),
    };
    finish(shared, session, item, result, Typed::default(), &page)
}

#[derive(Deserialize)]
pub struct LineForm {
    /// Empty to add one.
    #[serde(default)]
    account: String,
    /// The one that answers in a new account.
    #[serde(default)]
    agent: String,
    channel_secret: String,
    access_token: String,
}

pub async fn line(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<LineForm>,
) -> Response {
    let engine = &shared.engine;
    let secret = Sensitive::new(form.channel_secret);
    let token = Sensitive::new(form.access_token);
    if !form.account.is_empty() {
        let id = ChannelId::new(form.account);
        let result = engine.update_line(&id, secret, token).await;
        let result = result.map(|()| "已更新憑證。");
        return finish_account(&shared, &session, "line", result, &id).await;
    }
    match engine
        .add_line(secret, token, form.agent.parse().ok())
        .await
    {
        Ok(account) => {
            let text = format!("已連結官方帳號「{}」。", account.name);
            // The next thing to do.
            let result = Ok::<_, Refused>(text);
            finish_linked(&shared, &session, result, &account.channel).await
        }
        Err(error) => {
            let first = engine.overview().await.is_ok_and(|o| o.accounts.is_empty());
            let page = if first { "setup" } else { "add-account" };
            let result = Err::<&str, _>(error);
            finish(&shared, &session, "line", result, form.agent.into(), page)
        }
    }
}

/// A new account has to be paired, so that is unfolded.
async fn finish_linked(
    shared: &Shared,
    session: &SessionId,
    result: Result<String, Refused>,
    id: &ChannelId,
) -> Response {
    let page = match shared.engine.overview().await {
        Ok(o) if !o.in_setup() => account_link(&o, id.as_str(), "pairing", true),
        _ => "setup".into(),
    };
    finish(shared, session, "", result, Typed::default(), &page)
}

#[derive(Deserialize)]
pub struct AnswerForm {
    #[serde(default)]
    account: String,
    #[serde(default)]
    agent: i64,
    #[serde(default)]
    confirmed: Option<String>,
}

/// Chooses the agent that answers in an account.
pub async fn answer(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<AnswerForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let consent = form.confirmed.is_some();
    let result = match shared.engine.answer_with(&id, form.agent, consent).await {
        Ok(Choice::WouldStop(runs)) => {
            return confirm_answer(&shared, &id, form.agent, runs).await;
        }
        Ok(Choice::Same) => Ok("原本就由這個 agent 回覆，沒有變更。".to_string()),
        Ok(Choice::Changed(0)) => Ok("已更換回覆的 agent，下一則訊息會開始新的對話。".into()),
        Ok(Choice::Changed(runs)) => Ok(format!(
            "已更換回覆的 agent，並停止 {runs} 個工作。下一則訊息會開始新的對話。"
        )),
        Ok(Choice::Gone) => Err(Refused::Invalid("這個 agent 已經不存在。".into())),
        Err(error) => Err(error),
    };
    finish_account(&shared, &session, "answer", result, &id).await
}

/// Before runs are stopped to let another agent answer.
async fn confirm_answer(shared: &Shared, id: &ChannelId, agent: i64, runs: u32) -> Response {
    let o = match shared.engine.overview().await {
        Ok(o) => o,
        Err(error) => return Failed::from(error).into_response(),
    };
    let agent = o.agents.iter().find(|a| a.id == agent);
    let (Some(line), Some(agent)) = (o.account(id), agent) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    show(&AnswerPage {
        account: line.id().into(),
        name: line.account.name.clone(),
        agent: agent.clone(),
        before: line.agent.as_ref().map_or("", |a| &a.name).into(),
        runs,
    })
}

#[derive(Deserialize)]
pub struct AccountConsent {
    #[serde(default)]
    account: String,
    #[serde(flatten)]
    consent: Consent,
}

/// Shows what removing does until the owner agreed.
pub async fn remove(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<AccountConsent>,
) -> Response {
    let id = ChannelId::new(form.account);
    if form.consent.confirmed.is_none() {
        let o = match shared.engine.overview().await {
            Ok(o) => o,
            Err(error) => return Failed::from(error).into_response(),
        };
        if let Some(line) = o.account(&id) {
            let running = o.running.iter().filter(|run| run.channel == id).count();
            return show(&RemovePage {
                account: line.id().into(),
                name: line.account.name.clone(),
                runs: line.queued + running as u32,
            });
        }
    }
    let result = shared.engine.remove_line(&id).await;
    let result = result.map(|()| "已移除官方帳號，過去的紀錄仍然保留。");
    finish(
        &shared,
        &session,
        "accounts",
        result,
        Typed::default(),
        "settings#accounts",
    )
}

#[derive(Deserialize)]
pub struct ReplaceWebhook {
    #[serde(default)]
    account: String,
    current: String,
}

pub async fn replace_webhook(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<ReplaceWebhook>,
) -> Response {
    let id = ChannelId::new(form.account);
    let result = shared.engine.replace_webhook(&id, form.current).await;
    let result = result.map(|()| "會改為使用這台電腦的網址。");
    finish_account(&shared, &session, "webhook", result, &id).await
}

#[derive(Deserialize)]
pub struct PairingForm {
    #[serde(default)]
    account: String,
    action: String,
    #[serde(default)]
    confirmed: Option<String>,
}

pub async fn pairing(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<PairingForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let result = if form.action == "cancel" {
        shared.engine.cancel_pairing(&id)
    } else {
        let replace = form.confirmed.is_some();
        shared.engine.start_pairing(&id, replace).await
    };
    finish_account(&shared, &session, "pairing", result.map(|()| ""), &id).await
}

pub async fn unpair(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<AccountConsent>,
) -> Response {
    let id = ChannelId::new(form.account);
    let result = match form.consent.check() {
        Ok(()) => shared.engine.unpair(&id).await,
        Err(error) => Err(error),
    };
    let result = result.map(|()| "已解除配對，並停止對方的工作。");
    finish_account(&shared, &session, "pairing", result, &id).await
}

#[derive(Deserialize)]
pub struct PushForm {
    #[serde(default)]
    account: String,
    push: String,
}

pub async fn push(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<PushForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let push = Push::from_setting(Some(&form.push));
    let result = shared.engine.set_push(&id, push).await;
    let result = result.map(|()| "已儲存通知設定。");
    finish_account(&shared, &session, "push", result, &id).await
}

#[derive(Deserialize)]
pub struct YoloForm {
    #[serde(default)]
    account: String,
    /// A box that is not checked is not sent.
    #[serde(default)]
    yolo: Option<String>,
}

pub async fn yolo(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<YoloForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let on = form.yolo.is_some();
    let result = shared.engine.set_yolo(&id, on).await.map(|()| {
        if on {
            "已開啟 yolo 模式，agent 執行操作前不會再詢問。"
        } else {
            "已關閉 yolo 模式，之後的操作會先問你。"
        }
    });
    finish_account(&shared, &session, "yolo", result, &id).await
}

#[derive(Deserialize)]
pub struct AskAgainForm {
    #[serde(default)]
    account: String,
}

pub async fn ask_again(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<AskAgainForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let result = shared.engine.ask_again(&id).await.map(|ended| {
        if ended {
            "已恢復詢問。執行中的工作會繼續，下一個操作會先問你。"
        } else {
            "目前沒有自動允許的操作。"
        }
    });
    finish(&shared, &session, "", result, Typed::default(), "status")
}
