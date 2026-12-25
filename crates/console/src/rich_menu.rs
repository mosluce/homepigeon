//! The menu with the commands in the LINE chat.
//!
//! It asks LINE each time. So the settings load their row once, after the rest,
//! and nothing here is marked with `data-live`, which is loaded again every few
//! seconds. The page has the same for when there is no script.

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
    actions::{Typed, finish},
    auth::{Flash, SessionId},
    pages::{Failed, encode, show, take_flash},
    parts::account_link,
};

#[derive(Template)]
#[template(path = "rich_menu.html")]
struct RichMenuPage {
    flash: Flash,
    /// Where the other settings of the account are.
    back: String,
    /// The official account.
    id: String,
    name: String,
    menu: Option<MenuState>,
    /// Why the menu is not known.
    problem: String,
}

#[derive(Template)]
#[template(path = "rich_menu_row.html")]
struct RichMenuRow {
    id: String,
    menu: Option<MenuState>,
    problem: String,
}

async fn ask(shared: &Shared, id: &ChannelId) -> Result<(Option<MenuState>, String), Failed> {
    match shared.engine.rich_menu(id).await {
        Ok(menu) => Ok((Some(menu), String::new())),
        Err(error @ Refused::Store(_)) => Err(error.into()),
        Err(error) => Ok((None, error.to_string())),
    }
}

/// Only the row in the settings of an account.
pub async fn row(
    State(shared): State<Arc<Shared>>,
    Query(which): Query<Which>,
) -> Result<Response, Failed> {
    let id = ChannelId::new(which.id);
    if shared.engine.overview().await?.account(&id).is_none() {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let (menu, problem) = ask(&shared, &id).await?;
    Ok(show(&RichMenuRow {
        id: id.as_str().into(),
        menu,
        problem,
    }))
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
    let (menu, problem) = ask(&shared, &id).await?;
    Ok(show(&RichMenuPage {
        flash: take_flash(&shared, &session, &headers),
        back: account_link(&o, line.id(), "rich-menu", false),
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
    /// Where it was sent from.
    #[serde(default)]
    from: String,
}

pub async fn change(
    State(shared): State<Arc<Shared>>,
    Extension(session): Extension<SessionId>,
    Form(form): Form<RichMenuForm>,
) -> Response {
    let id = ChannelId::new(form.account);
    let result = if form.action == "remove" {
        let removed = shared.engine.remove_rich_menu(&id).await;
        removed.map(|()| "已關閉圖文選單。重新開啟聊天室後就不會再看到。")
    } else {
        let replace = form.confirmed.is_some().then_some(form.replace.as_str());
        let installed = shared.engine.install_rich_menu(&id, replace).await;
        installed.map(|()| "圖文選單已啟用。請在手機重新開啟聊天室，可能要等一分鐘才會看到。")
    };
    let page = match shared.engine.overview().await {
        Ok(o) if o.account(&id).is_some() => {
            if form.from == "settings" {
                account_link(&o, id.as_str(), "rich-menu", false)
            } else {
                format!("rich-menu?id={}", encode(id.as_str()))
            }
        }
        _ => "settings".into(),
    };
    let typed = Typed::default();
    finish(&shared, &session, "rich-menu", result, typed, &page)
}
