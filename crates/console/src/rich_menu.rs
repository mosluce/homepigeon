//! The page for the menu with the commands in the LINE chat.
//!
//! A page of its own, because it asks LINE each time. It must not have parts
//! marked with `data-live`, which are loaded again every few seconds.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use homepigeon_channel_line::rich_menu::{MenuState, Shown};
use homepigeon_engine::{ChannelId, Refused};
use serde::Deserialize;

use crate::{
    Shared,
    accounts::Which,
    actions::finish,
    auth::{Flash, SessionId},
    pages::{Failed, encode, show, take_flash},
};

#[derive(Template)]
#[template(path = "rich_menu.html")]
struct RichMenuPage {
    flash: Flash,
    /// The official account.
    id: String,
    name: String,
    menu: Option<MenuState>,
    /// Why the menu is not known.
    problem: String,
}

pub async fn page(
    State(shared): State<Arc<Shared>>,
    Extension(session): Extension<SessionId>,
    Query(which): Query<Which>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let id = ChannelId::new(which.id);
    let o = shared.engine.overview().await?;
    let Some(line) = o.account(&id) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let (menu, problem) = match shared.engine.rich_menu(&id).await {
        Ok(menu) => (Some(menu), String::new()),
        Err(error @ Refused::Store(_)) => return Err(error.into()),
        Err(error) => (None, error.to_string()),
    };
    Ok(show(&RichMenuPage {
        flash: take_flash(&shared, &session, &headers),
        id: line.id().into(),
        name: line.account.name.clone(),
        menu,
        problem,
    }))
}

#[derive(Deserialize)]
pub struct RichMenuForm {
    #[serde(default)]
    account: String,
    action: String,
    /// The other menu that was shown to the owner.
    #[serde(default)]
    replace: String,
    #[serde(default)]
    confirmed: Option<String>,
}

pub async fn change(
    State(shared): State<Arc<Shared>>,
    Extension(session): Extension<SessionId>,
    Form(form): Form<RichMenuForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let result = if form.action == "remove" {
        let removed = shared.engine.remove_rich_menu(&id).await;
        removed.map(|()| "已移除選單。重新開啟聊天室後就不會再看到。")
    } else {
        let replace = form.confirmed.is_some().then_some(form.replace.as_str());
        let installed = shared.engine.install_rich_menu(&id, replace).await;
        installed.map(|()| "選單已啟用。請在手機重新開啟聊天室，可能要等一分鐘才會看到。")
    };
    let page = if shared
        .engine
        .overview()
        .await
        .is_ok_and(|o| o.account(&id).is_some())
    {
        format!("rich-menu?id={}", encode(id.as_str()))
    } else {
        "settings".into()
    };
    finish(&shared, &session, result, String::new(), &page)
}
