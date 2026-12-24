//! What the owner can do. Each answers with a redirect, so that reloading a
//! page never repeats an action.

use std::sync::Arc;

use axum::{
    Extension, Form,
    extract::State,
    response::{IntoResponse, Redirect, Response},
};
use homepigeon_broker::Push;
use homepigeon_core::{agent::ApprovalId, sensitive::Sensitive};
use homepigeon_engine::{AgentKind, PublicKind, Refused};
use homepigeon_store::Choice;
use serde::Deserialize;

use crate::{
    Shared,
    auth::{Flash, SessionId},
    pages::{self, Target, encode},
};

type Console = State<Arc<Shared>>;
type Session = Extension<SessionId>;

pub fn finish(
    shared: &Shared,
    session: &SessionId,
    result: Result<impl Into<String>, Refused>,
    input: String,
    page: &str,
) -> Response {
    let flash = match result {
        Ok(text) => Flash {
            error: false,
            text: text.into(),
            ..Flash::default()
        },
        Err(error) => {
            if matches!(error, Refused::Store(_)) {
                tracing::error!(?error, "a change in the console failed");
            }
            Flash {
                error: true,
                text: error.to_string(),
                input,
                about: "",
            }
        }
    };
    if !flash.text.is_empty() {
        shared.access.set_flash(session, flash);
    }
    Redirect::to(page).into_response()
}

/// Goes back to the setup, or to the settings when that is finished.
async fn finish_setting(
    shared: &Shared,
    session: &SessionId,
    result: Result<impl Into<String>, Refused>,
    input: String,
) -> Response {
    let unfinished = match shared.engine.overview().await {
        Ok(overview) => overview.next_step().is_some(),
        Err(_) => false,
    };
    let page = if unfinished { "setup" } else { "settings" };
    finish(shared, session, result, input, page)
}

#[derive(Deserialize)]
pub struct EnvironmentForm {
    action: String,
}

pub async fn environment(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<EnvironmentForm>,
) -> Response {
    // The page shows how it goes.
    let result = match form.action.as_str() {
        "continue" => shared.engine.confirm_environment().await,
        "skip" => shared.engine.skip_check().await,
        _ => shared.engine.check_again().await,
    };
    finish_setting(&shared, &session, result.map(|()| ""), String::new()).await
}

#[derive(Deserialize)]
pub struct ChooseAgentForm {
    /// Empty to choose again.
    #[serde(default)]
    kind: String,
}

pub async fn choose_agent(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<ChooseAgentForm>,
) -> Response {
    let kind = AgentKind::parse(&form.kind);
    let result = shared.engine.choose_agent(kind).await;
    finish_setting(&shared, &session, result.map(|()| ""), String::new()).await
}

/// Goes back to the setup only if that is about the same program.
async fn finish_platform(
    shared: &Shared,
    session: &SessionId,
    kind: AgentKind,
    result: Result<&str, Refused>,
    input: String,
) -> Response {
    let in_setup = match shared.engine.overview().await {
        Ok(overview) => overview.next_step().is_some() && overview.agent_kind == Some(kind),
        Err(_) => false,
    };
    let page = if in_setup { "setup" } else { "settings" };
    match result {
        Err(error) if !input.is_empty() => {
            let flash = Flash {
                error: true,
                text: error.to_string(),
                input,
                about: kind.as_str(),
            };
            shared.access.set_flash(session, flash);
            Redirect::to(page).into_response()
        }
        result => finish(shared, session, result, input, page),
    }
}

fn unknown_platform(shared: &Shared, session: &SessionId) -> Response {
    let result = Err::<&str, _>(Refused::Invalid("請選擇平台。".into()));
    finish(shared, session, result, String::new(), "settings")
}

#[derive(Deserialize)]
pub struct SignInForm {
    #[serde(default)]
    kind: String,
    action: String,
}

pub async fn sign_in(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<SignInForm>,
) -> Response {
    let Some(kind) = AgentKind::parse(&form.kind) else {
        return unknown_platform(&shared, &session);
    };
    let result = if form.action == "start" {
        shared.engine.start_sign_in(kind).await
    } else {
        shared.engine.cancel_sign_in(kind);
        Ok(())
    };
    finish_platform(&shared, &session, kind, result.map(|()| ""), String::new()).await
}

#[derive(Deserialize)]
pub struct PlatformForm {
    #[serde(default)]
    kind: String,
    /// Empty to look for it, also for the first time.
    #[serde(default)]
    program: String,
}

pub async fn platform(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<PlatformForm>,
) -> Response {
    let Some(kind) = AgentKind::parse(&form.kind) else {
        return unknown_platform(&shared, &session);
    };
    let result = if form.program.trim().is_empty() {
        shared.engine.check_platform(kind);
        Ok("")
    } else {
        let set = shared.engine.set_program(kind, &form.program).await;
        set.map(|()| "已改用這個程式。")
    };
    finish_platform(&shared, &session, kind, result, form.program).await
}

#[derive(Deserialize)]
pub struct WorkingDirForm {
    path: String,
    #[serde(flatten)]
    target: Target,
    /// The risk was shown and accepted.
    #[serde(default)]
    confirmed: Option<String>,
}

/// Saves an agent. The directory is what the owner has to agree to.
pub async fn working_dir(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<WorkingDirForm>,
) -> Response {
    let (engine, target) = (&shared.engine, &form.target);
    let which = target.which();
    let result = match which {
        Ok(which) => match engine.inspect_agent(which, &target.name, &form.path).await {
            Ok((kind, Some(report))) if form.confirmed.is_none() => {
                return pages::confirm_working_dir(kind, &report, form.target);
            }
            Ok(_) => engine.save_agent(which, &target.name, &form.path).await,
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    if target.is_first() {
        let result = result.map(|()| "已設定工作目錄。");
        return finish_setting(&shared, &session, result, form.path).await;
    }
    let page = match &result {
        Ok(()) => "settings".to_string(),
        Err(_) => target.page(&form.path),
    };
    let result = result.map(|()| "已儲存 agent。");
    finish(&shared, &session, result, String::new(), &page)
}

#[derive(Deserialize)]
pub struct WhichAgent {
    #[serde(default)]
    agent: i64,
    #[serde(default)]
    confirmed: Option<String>,
}

/// Chooses the agent that answers the official account.
pub async fn answer(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<WhichAgent>,
) -> Response {
    let consent = form.confirmed.is_some();
    let result = match shared.engine.answer_with(form.agent, consent).await {
        Ok(Choice::WouldStop(runs)) => {
            return pages::confirm_answer(&shared, form.agent, runs).await;
        }
        Ok(Choice::Same) => Ok("原本就由這個 agent 回覆，沒有變更。".to_string()),
        Ok(Choice::Changed(0)) => Ok("已更換回覆的 agent，下一則訊息會開始新的對話。".into()),
        Ok(Choice::Changed(runs)) => Ok(format!(
            "已更換回覆的 agent，並停止 {runs} 個工作。下一則訊息會開始新的對話。"
        )),
        Ok(Choice::Gone) => Err(Refused::Invalid("這個 agent 已經不存在。".into())),
        Err(error) => Err(error),
    };
    finish_setting(&shared, &session, result, String::new()).await
}

pub async fn remove_agent(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<WhichAgent>,
) -> Response {
    let result = match form.confirmed {
        Some(_) => shared.engine.remove_agent(form.agent).await,
        None => Err(Refused::Invalid("請先勾選確認。".into())),
    };
    let result = result.map(|()| "已移除 agent，它的檔案與紀錄都保留。");
    finish(&shared, &session, result, String::new(), "settings")
}

#[derive(Deserialize)]
pub struct NewFolderForm {
    parent: String,
    folder: String,
    #[serde(flatten)]
    target: Target,
}

pub async fn new_folder(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<NewFolderForm>,
) -> Response {
    let created = shared
        .engine
        .create_folder(&form.parent, &form.folder)
        .await;
    let show = created.as_ref().unwrap_or(&form.parent);
    let page = format!("folders?path={}{}", encode(show), form.target.query());
    let result = created.map(|_| "已建立資料夾。");
    finish(&shared, &session, result, form.folder, &page)
}

#[derive(Deserialize)]
pub struct LineForm {
    channel_secret: String,
    access_token: String,
}

pub async fn line(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<LineForm>,
) -> Response {
    let (secret, token) = (
        Sensitive::new(form.channel_secret),
        Sensitive::new(form.access_token),
    );
    let result = shared.engine.set_line(secret, token).await;
    let result = result.map(|account| format!("已連結官方帳號「{}」。", account.name));
    finish_setting(&shared, &session, result, String::new()).await
}

#[derive(Deserialize)]
pub struct Consent {
    #[serde(default)]
    confirmed: Option<String>,
}

impl Consent {
    fn check(&self) -> Result<(), Refused> {
        match self.confirmed {
            Some(_) => Ok(()),
            None => Err(Refused::Invalid("請先勾選確認。".into())),
        }
    }
}

pub async fn secrets_file(
    State(shared): Console,
    Extension(session): Session,
    Form(consent): Form<Consent>,
) -> Response {
    let result = match consent.check() {
        Ok(()) => shared.engine.allow_secrets_file().await,
        Err(error) => Err(error),
    };
    let result = result.map(|()| "憑證會存放在檔案中。請再填入一次 LINE 憑證。");
    finish_setting(&shared, &session, result, String::new()).await
}

#[derive(Deserialize)]
pub struct PublicForm {
    kind: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    token: String,
    port: String,
}

pub async fn public(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<PublicForm>,
) -> Response {
    let token = Sensitive::new(form.token);
    let result = match (
        PublicKind::parse(&form.kind),
        form.port.trim().parse::<u16>(),
    ) {
        (Some(kind), Ok(port)) => shared.engine.set_public(kind, &form.url, token, port).await,
        (_, Err(_)) => Err(Refused::Invalid("連接埠應為 0 到 65535 的數字。".into())),
        (None, _) => Err(Refused::Invalid("請選擇公開網址的來源。".into())),
    };
    let result = result.map(|()| "已儲存，正在連線。");
    finish_setting(&shared, &session, result, form.url).await
}

pub async fn cloudflared(State(shared): Console, Extension(session): Session) -> Response {
    let result = shared.engine.download_cloudflared().map(|()| "");
    finish_setting(&shared, &session, result, String::new()).await
}

#[derive(Deserialize)]
pub struct ReplaceWebhook {
    current: String,
}

pub async fn replace_webhook(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<ReplaceWebhook>,
) -> Response {
    let result = shared.engine.replace_webhook(form.current).await;
    let result = result.map(|()| "會改為使用這台電腦的網址。");
    finish_setting(&shared, &session, result, String::new()).await
}

#[derive(Deserialize)]
pub struct PairingForm {
    action: String,
    #[serde(default)]
    confirmed: Option<String>,
}

pub async fn pairing(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<PairingForm>,
) -> Response {
    let result = if form.action == "cancel" {
        shared.engine.cancel_pairing();
        Ok("")
    } else {
        let started = shared.engine.start_pairing(form.confirmed.is_some()).await;
        started.map(|()| "")
    };
    finish_setting(&shared, &session, result, String::new()).await
}

pub async fn unpair(
    State(shared): Console,
    Extension(session): Session,
    Form(consent): Form<Consent>,
) -> Response {
    let result = match consent.check() {
        Ok(()) => shared.engine.unpair().await,
        Err(error) => Err(error),
    };
    let result = result.map(|()| "已解除配對，並停止對方的工作。");
    finish_setting(&shared, &session, result, String::new()).await
}

#[derive(Deserialize)]
pub struct PushForm {
    push: String,
}

pub async fn push(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<PushForm>,
) -> Response {
    let push = Push::from_setting(Some(&form.push));
    let result = shared.engine.set_push(push).await;
    let result = result.map(|()| "已儲存通知設定。");
    finish_setting(&shared, &session, result, String::new()).await
}

#[derive(Deserialize)]
pub struct AutostartForm {
    autostart: String,
}

pub async fn autostart(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<AutostartForm>,
) -> Response {
    let on = form.autostart == "on";
    let result = shared.engine.set_autostart(on).await.map(|()| {
        if on {
            "下次登入電腦時會自動啟動。"
        } else {
            "已關閉自動啟動。目前的 homepigeon 會繼續執行。"
        }
    });
    finish(&shared, &session, result, String::new(), "settings")
}

#[derive(Deserialize)]
pub struct DecideForm {
    id: String,
    decision: String,
}

pub async fn decide(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<DecideForm>,
) -> Response {
    let allow = form.decision == "allow";
    let decided = shared.engine.decide(ApprovalId::new(form.id), allow).await;
    let result = match decided {
        Ok(true) if allow => Ok("已允許。"),
        Ok(true) => Ok("已拒絕。"),
        Ok(false) => Err(Refused::Invalid(
            "這個請求已經決定或失效，沒有改變任何結果。".into(),
        )),
        Err(error) => Err(error),
    };
    finish(&shared, &session, result, String::new(), "status")
}

#[derive(Deserialize)]
pub struct StopForm {
    run: i64,
}

pub async fn stop(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<StopForm>,
) -> Response {
    let result = match shared.engine.stop(form.run).await {
        Ok(true) => Ok("正在停止工作。"),
        Ok(false) => Ok("這個工作已經結束。"),
        Err(error) => Err(error),
    };
    finish(&shared, &session, result, String::new(), "status")
}

pub async fn erase_history(
    State(shared): Console,
    Extension(session): Session,
    Form(consent): Form<Consent>,
) -> Response {
    let result = match consent.check() {
        Ok(()) => shared.engine.erase_history().await,
        Err(error) => Err(error),
    };
    let result = result.map(|()| "已刪除 homepigeon 保存的紀錄。");
    finish(&shared, &session, result, String::new(), "history")
}
