//! What the owner can do. Each answers with a redirect, so that reloading a
//! page never repeats an action.

use std::sync::Arc;

use axum::{
    Extension, Form,
    extract::State,
    response::{IntoResponse, Redirect, Response},
};
use homepigeon_core::{agent::ApprovalId, sensitive::Sensitive};
use homepigeon_engine::{AgentKind, AgentReport, Field, PublicKind, Refused};
use serde::Deserialize;

use crate::{
    Shared,
    auth::{Flash, SessionId},
    pages::{self, Target, encode},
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

impl Typed {
    /// `field` is the only input that can be wrong.
    pub fn of(field: &'static str, input: String) -> Self {
        Self {
            field,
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

/// Whether there is something to say about what worked.
pub fn has_result(result: &Result<String, Refused>) -> bool {
    result.as_ref().is_ok_and(|text| !text.is_empty())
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
    let is_done = item != "public" && has_result(&result);
    let page = match (unfinished, is_done) {
        (true, _) => "setup".to_string(),
        _ if item.is_empty() => "settings".to_string(),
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
        "skip" => shared.engine.skip_check().await,
        _ => shared.engine.check_again().await,
    };
    finish_setting(&shared, &session, "", result.map(|()| ""), String::new()).await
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
    finish_setting(&shared, &session, "", result.map(|()| ""), String::new()).await
}

/// Goes back to the setup only if that is about the same program.
async fn finish_platform(
    shared: &Shared,
    session: &SessionId,
    kind: AgentKind,
    result: Result<&str, Refused>,
    program: String,
) -> Response {
    let in_setup = match shared.engine.overview().await {
        Ok(overview) => overview.in_setup() && overview.agent_kind == Some(kind),
        Err(_) => false,
    };
    let item = kind.as_str();
    let result = result.map(Into::into);
    let page = if in_setup {
        "setup".to_string()
    } else if has_result(&result) {
        format!("settings#{item}")
    } else {
        format!("settings?open={item}#{item}")
    };
    let typed = Typed {
        field: if program.is_empty() { "" } else { "program" },
        input: program,
        ..Typed::default()
    };
    finish(shared, session, item, result, typed, &page)
}

fn unknown_platform(shared: &Shared, session: &SessionId) -> Response {
    let result = Err::<&str, _>(Refused::Invalid("請選擇平台。".into()));
    finish(shared, session, "", result, Typed::default(), "settings")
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
    /// `on` or `off`, only for a new agent that can use it.
    #[serde(default)]
    sandbox: String,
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
    let sandbox = match form.sandbox.as_str() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    };
    let result = match which {
        Ok(which) => match engine.inspect_agent(which, &target.name, &form.path).await {
            Ok(AgentReport {
                kind,
                dir: Some(dir),
                sandbox,
            }) if form.confirmed.is_none() => {
                return pages::confirm_working_dir(kind, &dir, sandbox, form.target);
            }
            Ok(_) => {
                engine
                    .save_agent(which, &target.name, &form.path, sandbox)
                    .await
            }
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    if target.is_first() {
        let result = result.map(|()| "已設定工作目錄。");
        let typed = Typed::of("path", form.path);
        return finish_setting(&shared, &session, "working-dir", result, typed).await;
    }
    let page = match &result {
        Ok(()) => "settings#agents".to_string(),
        Err(_) => target.page(&form.path),
    };
    let result = result.map(|()| "已儲存 agent。");
    finish(&shared, &session, "agents", result, Typed::default(), &page)
}

#[derive(Deserialize)]
pub struct WhichAgent {
    #[serde(default)]
    agent: i64,
    #[serde(default)]
    confirmed: Option<String>,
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
    finish(
        &shared,
        &session,
        "agents",
        result,
        Typed::default(),
        "settings#agents",
    )
}

#[derive(Deserialize)]
pub struct YoloForm {
    #[serde(default)]
    agent: i64,
    /// A box that is not checked is not sent.
    #[serde(default)]
    yolo: Option<String>,
}

pub async fn yolo(
    State(shared): Console,
    Extension(session): Session,
    Form(form): Form<YoloForm>,
) -> Response {
    let on = form.yolo.is_some();
    let result = shared.engine.set_yolo(form.agent, on).await;
    let page = match result {
        Ok(()) => format!("agent?agent={}#yolo", form.agent),
        Err(_) => "settings".into(),
    };
    let item = if result.is_ok() { "yolo" } else { "" };
    let result = result.map(|()| {
        if on {
            "已開啟 yolo 模式，這個 agent 執行操作前不會再詢問。"
        } else {
            "已關閉 yolo 模式，之後的操作會先問你。"
        }
    });
    finish(&shared, &session, item, result, Typed::default(), &page)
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
    finish(&shared, &session, "", result, form.folder.into(), &page)
}

#[derive(Deserialize)]
pub struct Consent {
    #[serde(default)]
    pub confirmed: Option<String>,
}

impl Consent {
    pub fn check(&self) -> Result<(), Refused> {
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
    finish_setting(&shared, &session, "", result, String::new()).await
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
