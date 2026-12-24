//! The menu with the commands in the LINE chat.
//!
//! It asks LINE each time. So the settings load their row once, after the rest,
//! and nothing here is marked with `data-live`, which is loaded again every few
//! seconds. The page has the same for when there is no script.

use std::sync::Arc;

use askama::Template;
use axum::{Extension, Form, extract::State, http::HeaderMap, response::Response};
use homepigeon_channel_line::rich_menu::{MenuState, Shown};
use homepigeon_engine::Refused;
use serde::Deserialize;

use crate::{
    Shared,
    actions::{Typed, finish},
    auth::{Flash, SessionId},
    pages::{Failed, show, take_flash},
};

#[derive(Template)]
#[template(path = "rich_menu.html")]
struct RichMenuPage {
    flash: Flash,
    menu: Option<MenuState>,
    /// Why the menu is not known.
    problem: String,
}

#[derive(Template)]
#[template(path = "rich_menu_row.html")]
struct RichMenuRow {
    menu: Option<MenuState>,
    problem: String,
}

async fn ask(shared: &Shared) -> Result<(Option<MenuState>, String), Failed> {
    match shared.engine.rich_menu().await {
        Ok(menu) => Ok((Some(menu), String::new())),
        Err(error @ Refused::Store(_)) => Err(error.into()),
        Err(error) => Ok((None, error.to_string())),
    }
}

/// Only the row in the settings.
pub async fn row(State(shared): State<Arc<Shared>>) -> Result<Response, Failed> {
    let (menu, problem) = ask(&shared).await?;
    Ok(show(&RichMenuRow { menu, problem }))
}

pub async fn page(
    State(shared): State<Arc<Shared>>,
    Extension(session): Extension<SessionId>,
    headers: HeaderMap,
) -> Result<Response, Failed> {
    let (menu, problem) = ask(&shared).await?;
    Ok(show(&RichMenuPage {
        flash: take_flash(&shared, &session, &headers),
        menu,
        problem,
    }))
}

#[derive(Deserialize)]
pub struct RichMenuForm {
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
    let result = if form.action == "remove" {
        let removed = shared.engine.remove_rich_menu().await;
        removed.map(|()| "已關閉圖文選單。重新開啟聊天室後就不會再看到。")
    } else {
        let replace = form.confirmed.is_some().then_some(form.replace.as_str());
        let installed = shared.engine.install_rich_menu(replace).await;
        installed.map(|()| "圖文選單已啟用。請在手機重新開啟聊天室，可能要等一分鐘才會看到。")
    };
    let page = if form.from == "settings" {
        "settings#rich-menu"
    } else {
        "rich-menu"
    };
    let typed = Typed::default();
    finish(&shared, &session, "rich-menu", result, typed, page)
}
