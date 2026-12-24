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
use homepigeon_engine::{AgentKind, Field, PublicKind, Refused};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;

use crate::{
    Shared,
    auth::{Flash, SessionId},
    pages,
};

type Console = State<Arc<Shared>>;
type Session = Extension<SessionId>;

/// What was sent, to fill it in again. Never a secret.
#[derive(Default)]
pub struct Typed {
    input: String,
    /// The only input that can be wrong, if the form has just one.
    field: &'static str,
    kind: String,
    port: String,
}

impl From<String> for Typed {
    fn from(input: String) -> Self {
        Self {
            input,
            ..Self::default()
        }
    }
}

fn field_name(field: Field) -> &'static str {
    match field {
        Field::ChannelSecret => "channel_secret",
        Field::AccessToken => "access_token",
        Field::Url => "url",
        Field::TunnelToken => "token",
        Field::Port => "port",
    }
}

/// `item` is the setting where the result is shown.
pub fn finish(
    shared: &Shared,
    session: &SessionId,
    item: &'static str,
    result: Result<impl Into<String>, Refused>,
    typed: Typed,
    page: &str,
) -> Response {
    let flash = match result {
        Ok(text) => Flash {
            text: text.into(),
            item,
            ..Flash::default()
        },
        Err(error) => {
            if matches!(error, Refused::Store(_)) {
                tracing::error!(?error, "a change in the console failed");
            }
            Flash {
                error: true,
                text: error.to_string(),
                item,
                field: match error {
                    Refused::Field(field, _) => field_name(field),
                    Refused::Invalid(_) => typed.field,
                    Refused::NoKeychain | Refused::Store(_) => "",
                },
                input: typed.input,
                kind: typed.kind,
                port: typed.port,
            }
        }
    };
    if !flash.text.is_empty() {
        shared.access.set_flash(session, flash);
    }
    Redirect::to(page).into_response()
}

/// Goes back to the setup, or to the same setting when that is finished.
async fn finish_setting(
    shared: &Shared,
    session: &SessionId,
    item: &'static str,
    result: Result<impl Into<String>, Refused>,
    typed: impl Into<Typed>,
) -> Response {
    let unfinished = match shared.engine.overview().await {
        Ok(overview) => overview.in_setup(),
        Err(_) => false,
    };
    let result = result.map(Into::into);
    // The form is not needed any more once it did all there is to do.
    let is_done = item != "public" && result.as_ref().is_ok_and(|text| !text.is_empty());
    let page = match (unfinished, is_done) {
        (true, _) => "setup".to_string(),
        (false, true) => format!("settings#{item}"),
        (false, false) => format!("settings?open={item}#{item}"),
    };
    finish(shared, session, item, result, typed.into(), &page)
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
        "skip" => {
            shared.engine.skip_check();
            Ok(())
        }
        _ => {
            shared.engine.check_again();
            Ok(())
        }
    };
    finish_setting(
        &shared,
        &session,
        "agent",
        result.map(|()| ""),
        String::new(),
    )
    .await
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
    finish_setting(
        &shared,
        &session,
        "agent",
        result.map(|()| ""),
        String::new(),
    )
    .await
}

#[derive(Deserialize)]
pub struct SignInForm {
    action: String,
}

pub async fn sign_in(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<SignInForm>,
) -> Response {
    let result = if form.action == "start" {
        shared.engine.start_sign_in().await
    } else {
        shared.engine.cancel_sign_in();
        Ok(())
    };
    finish_setting(
        &shared,
        &session,
        "agent",
        result.map(|()| ""),
        String::new(),
    )
    .await
}

#[derive(Deserialize)]
pub struct AgentForm {
    /// Empty to check again.
    #[serde(default)]
    program: String,
}

pub async fn agent(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<AgentForm>,
) -> Response {
    let typed = Typed {
        input: form.program.clone(),
        field: "program",
        ..Typed::default()
    };
    let result = if form.program.trim().is_empty() {
        shared.engine.check_agent().await.map(|()| "")
    } else {
        let set = shared.engine.set_agent(&form.program).await;
        set.map(|()| "已改用這個程式。")
    };
    finish_setting(&shared, &session, "agent", result, typed).await
}

#[derive(Deserialize)]
pub struct WorkingDirForm {
    path: String,
    /// The risk was shown and accepted.
    #[serde(default)]
    confirmed: Option<String>,
}

pub async fn working_dir(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<WorkingDirForm>,
) -> Response {
    let result = if form.confirmed.is_some() {
        shared.engine.set_working_dir(&form.path).await
    } else {
        match shared.engine.inspect_dir(&form.path).await {
            Ok(report) => {
                // The page says what the agent may do there.
                let kind = shared
                    .engine
                    .overview()
                    .await
                    .ok()
                    .and_then(|o| o.agent_kind);
                return pages::confirm_working_dir(kind.unwrap_or(AgentKind::Claude), &report);
            }
            Err(error) => Err(error),
        }
    };
    let result = result.map(|()| "已設定工作目錄。");
    let typed = Typed {
        input: form.path,
        field: "path",
        ..Typed::default()
    };
    finish_setting(&shared, &session, "working-dir", result, typed).await
}

#[derive(Deserialize)]
pub struct NewFolderForm {
    parent: String,
    name: String,
}

pub async fn new_folder(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<NewFolderForm>,
) -> Response {
    let created = shared.engine.create_folder(&form.parent, &form.name).await;
    let show = created.as_ref().unwrap_or(&form.parent);
    let page = format!(
        "folders?path={}",
        utf8_percent_encode(show, NON_ALPHANUMERIC)
    );
    let result = created.map(|_| "已建立資料夾。");
    finish(&shared, &session, "", result, form.name.into(), &page)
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
    finish_setting(&shared, &session, "line", result, String::new()).await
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
    finish_setting(&shared, &session, "line", result, String::new()).await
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
        (_, Err(_)) => Err(Refused::Field(
            Field::Port,
            "連接埠應為 0 到 65535 的數字。".into(),
        )),
        (None, _) => Err(Refused::Invalid("請選擇公開網址的來源。".into())),
    };
    let result = result.map(|()| "已儲存，正在連線。");
    let typed = Typed {
        input: form.url,
        kind: form.kind,
        port: form.port,
        ..Typed::default()
    };
    finish_setting(&shared, &session, "public", result, typed).await
}

pub async fn cloudflared(State(shared): Console, Extension(session): Session) -> Response {
    let result = shared.engine.download_cloudflared().map(|()| "");
    finish_setting(&shared, &session, "public", result, String::new()).await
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
    finish_setting(&shared, &session, "public", result, String::new()).await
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
    finish_setting(&shared, &session, "pairing", result, String::new()).await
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
    finish_setting(&shared, &session, "pairing", result, String::new()).await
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
    finish_setting(&shared, &session, "push", result, String::new()).await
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
    finish(
        &shared,
        &session,
        "autostart",
        result,
        Typed::default(),
        "settings#autostart",
    )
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
    finish(&shared, &session, "", result, Typed::default(), "status")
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
    finish(&shared, &session, "", result, Typed::default(), "status")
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
    finish(&shared, &session, "", result, Typed::default(), "history")
}
