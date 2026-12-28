//! Local web console, bound to loopback only.
//!
//! Whoever gets in can control the agent, so every request has to carry a
//! session, and a session only starts with a one-time link that the
//! `homepigeon open` command asks for with a key from the data directory.

mod accounts;
mod actions;
mod auth;
mod pages;
mod parts;
mod rich_menu;
mod scope;

use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{StatusCode, header},
    middleware,
    routing::{get, post},
};
use homepigeon_core::sensitive::Sensitive;
use homepigeon_engine::Engine;
use tokio::{net::TcpListener, time::timeout};
use tokio_util::sync::CancellationToken;

use crate::auth::Access;

const STYLE: &str = include_str!("../assets/style.css");
const SCRIPT: &str = include_str!("../assets/live.js");
/// For connections that do not end on their own.
const CLOSING: Duration = Duration::from_secs(2);
const MAX_FORM: usize = 64 * 1024;

struct Shared {
    engine: Arc<Engine>,
    access: Access,
}

pub struct Console {
    listener: TcpListener,
    shared: Arc<Shared>,
}

impl Console {
    pub async fn bind(engine: Arc<Engine>) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let access = Access::new(listener.local_addr()?);
        Ok(Self {
            listener,
            shared: Arc::new(Shared { engine, access }),
        })
    }

    pub fn address(&self) -> SocketAddr {
        self.shared.access.address
    }

    /// The console's own address, with a slash at the end.
    pub fn url(&self) -> String {
        self.shared.access.url()
    }

    /// Lets its holder ask for one-time links at `login-links` below the URL,
    /// for a summary at `state`, and end the broker at `end`.
    pub fn key(&self) -> &Sensitive<String> {
        &self.shared.access.key
    }

    /// Works until `shutdown`, and cancels it when asked to end.
    pub async fn serve(self, shutdown: CancellationToken) -> io::Result<()> {
        let served = axum::serve(self.listener, router(self.shared, shutdown.clone()))
            .with_graceful_shutdown(shutdown.clone().cancelled_owned())
            .into_future();
        tokio::pin!(served);
        tokio::select! {
            result = &mut served => result,
            () = shutdown.cancelled() => timeout(CLOSING, served).await.unwrap_or(Ok(())),
        }
    }
}

fn router(shared: Arc<Shared>, shutdown: CancellationToken) -> Router {
    let css = [(header::CONTENT_TYPE, "text/css; charset=utf-8")];
    let js = [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")];
    let pages = Router::new()
        .route("/setup", get(pages::setup))
        .route("/status", get(pages::status))
        .route("/history", get(pages::history))
        .route("/run", get(pages::run))
        .route("/settings", get(pages::settings))
        .route("/folders", get(pages::folders))
        .route("/agent", get(pages::agent))
        .route("/account", get(accounts::page))
        .route("/add-account", get(accounts::add))
        .route("/rich-menu", get(rich_menu::page).post(rich_menu::change))
        .route("/rich-menu-row", get(rich_menu::row))
        .route("/style.css", get(async move || (css, STYLE)))
        .route("/live.js", get(async move || (js, SCRIPT)))
        .route("/login", get(auth::login))
        .route("/state", post(pages::app))
        .route("/login-links", post(auth::login_link))
        .route(
            "/end",
            post(async move || {
                shutdown.cancel();
                StatusCode::ACCEPTED
            }),
        )
        .route("/environment", post(actions::environment))
        .route("/choose-agent", post(actions::choose_agent))
        .route("/sign-in", post(actions::sign_in))
        .route("/platform", post(actions::platform))
        .route("/answer", post(accounts::answer))
        .route("/remove-agent", post(actions::remove_agent))
        .route("/working-dir", post(actions::working_dir))
        .route("/new-folder", post(actions::new_folder))
        .route("/line", post(accounts::line))
        .route("/secrets-file", post(actions::secrets_file))
        .route("/public", post(actions::public))
        .route("/cloudflared", post(actions::cloudflared))
        .route("/replace-webhook", post(accounts::replace_webhook))
        .route("/pairing", post(accounts::pairing))
        .route("/unpair", post(accounts::unpair))
        .route("/push", post(accounts::push))
        .route("/remove-account", post(accounts::remove))
        .route("/autostart", post(actions::autostart))
        .route("/decide", post(actions::decide))
        .route("/yolo", post(actions::yolo))
        .route("/sandbox", post(scope::sandbox))
        .route("/folder", post(scope::folder))
        .route("/ask-again", post(accounts::ask_again))
        .route("/stop", post(actions::stop))
        .route("/erase-history", post(actions::erase_history));
    // `nest` does not cover the address with nothing after the slash.
    let home = format!("{}/", shared.access.prefix);
    Router::new()
        .route(&home, get(pages::home))
        // Cookies are shared between all ports of this computer, but not
        // between paths. Under a random one, the browser does not hand the
        // session to other local servers, such as one the agent started.
        .nest(&shared.access.prefix, pages)
        .layer(DefaultBodyLimit::max(MAX_FORM))
        // Around everything, so that nothing can be reached without it.
        .layer(middleware::from_fn_with_state(shared.clone(), auth::guard))
        .with_state(shared)
}
