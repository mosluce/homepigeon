//! Who may use the console, and from where.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use axum::{
    extract::{Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Redirect, Response},
};
use homepigeon_core::sensitive::Sensitive;
use serde::Deserialize;

use crate::Shared;

const COOKIE: &str = "homepigeon_session";
/// Sent by the script that keeps a page up to date.
const LIVE: &str = "x-live";
const LINK_VALID_FOR: Duration = Duration::from_secs(60);
/// Without the owner doing anything.
const SESSION_VALID_FOR: Duration = Duration::from_secs(12 * 60 * 60);

const SIGNED_OUT: &str = "<!doctype html><html lang=\"zh-Hant\"><meta charset=\"utf-8\">\
    <title>homepigeon</title><h1>尚未登入</h1>\
    <p>請從 homepigeon 的圖示重新開啟主控台。從終端機啟動時，請執行 <code>homepigeon open</code>。</p>";

/// The result of the last action, shown once.
#[derive(Debug, Clone, Default)]
pub struct Flash {
    pub error: bool,
    pub text: String,
    /// What was typed, to correct it. Never a secret.
    pub input: String,
    /// The setting it is about, or empty.
    pub item: &'static str,
    /// The name of the input that has to change, or empty.
    pub field: &'static str,
    /// What was chosen for the public URL.
    pub kind: String,
    pub port: String,
}

impl Flash {
    /// Whether it belongs to this setting as a whole.
    pub fn is_on(&self, item: &str) -> bool {
        !self.text.is_empty() && self.item == item && self.field.is_empty()
    }

    /// What is wrong with this input.
    pub fn wrong(&self, field: &str) -> Option<&str> {
        (self.error && self.field == field).then_some(self.text.as_str())
    }

    /// What was typed for this setting and refused.
    pub fn typed(&self, item: &str) -> Option<&str> {
        (self.error && self.item == item && !self.input.is_empty()).then_some(self.input.as_str())
    }
}

struct Session {
    last_used: Instant,
    flash: Option<Flash>,
}

pub struct Access {
    pub address: SocketAddr,
    /// A random path that everything is below.
    pub prefix: String,
    pub key: Sensitive<String>,
    links: Mutex<HashMap<String, Instant>>,
    sessions: Mutex<HashMap<String, Session>>,
}

/// The session of the current request.
#[derive(Clone)]
pub struct SessionId(String);

impl Access {
    pub fn new(address: SocketAddr) -> Self {
        Self {
            address,
            prefix: format!("/{}", random()),
            key: Sensitive::new(random()),
            links: Mutex::default(),
            sessions: Mutex::default(),
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}{}/", self.address, self.prefix)
    }

    fn new_link(&self, now: Instant) -> String {
        let link = random();
        let mut links = lock(&self.links);
        links.retain(|_, created| now.duration_since(*created) < LINK_VALID_FOR);
        links.insert(link.clone(), now);
        link
    }

    fn redeem(&self, link: &str, now: Instant) -> Option<String> {
        let created = lock(&self.links).remove(link)?;
        if now.duration_since(created) >= LINK_VALID_FOR {
            return None;
        }
        let id = random();
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, session| is_fresh(session, now));
        let session = Session {
            last_used: now,
            flash: None,
        };
        sessions.insert(id.clone(), session);
        Some(id)
    }

    fn find_session(&self, headers: &HeaderMap, now: Instant) -> Option<SessionId> {
        let mut sessions = lock(&self.sessions);
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|cookies| cookies.to_str().ok())
            .flat_map(|cookies| cookies.split(';'))
            .filter_map(|cookie| cookie.trim().strip_prefix(COOKIE)?.strip_prefix('='))
            .find_map(|id| {
                let session = sessions.get_mut(id).filter(|s| is_fresh(s, now))?;
                if !headers.contains_key(LIVE) {
                    session.last_used = now;
                }
                Some(SessionId(id.to_string()))
            })
    }

    pub fn set_flash(&self, session: &SessionId, flash: Flash) {
        if let Some(session) = lock(&self.sessions).get_mut(&session.0) {
            session.flash = Some(flash);
        }
    }

    pub fn take_flash(&self, session: &SessionId) -> Flash {
        let mut sessions = lock(&self.sessions);
        let flash = sessions.get_mut(&session.0).and_then(|s| s.flash.take());
        flash.unwrap_or_default()
    }
}

fn is_fresh(session: &Session, now: Instant) -> bool {
    now.duration_since(session.last_used) < SESSION_VALID_FOR
}

/// Every request goes through here first.
pub async fn guard(
    State(shared): State<Arc<Shared>>,
    mut request: Request,
    next: Next,
) -> Response {
    let mut response = match check(&shared.access, &mut request) {
        Ok(()) => next.run(request).await,
        Err(refusal) => refusal,
    };
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; \
             form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
        ),
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // Not `no-referrer`, with which forms are sent without their origin.
        (header::REFERRER_POLICY, "same-origin"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

fn check(access: &Access, request: &mut Request) -> Result<(), Response> {
    let refuse = |status: StatusCode| Err(status.into_response());
    let headers = request.headers();
    // With DNS rebinding, another site's name leads here.
    let host = access.address.to_string();
    let mut hosts = headers.get_all(header::HOST).iter();
    if hosts.next().map(HeaderValue::as_bytes) != Some(host.as_bytes()) || hosts.next().is_some() {
        return refuse(StatusCode::FORBIDDEN);
    }
    let path = request.uri().path();
    let Some(path) = path
        .strip_prefix(&access.prefix)
        .and_then(|path| path.strip_prefix('/'))
    else {
        return refuse(StatusCode::NOT_FOUND);
    };
    if matches!(path, "login-links" | "state" | "end") {
        // For our own programs, never for a browser.
        let given = headers.get(header::AUTHORIZATION);
        let expected = format!("Bearer {}", access.key.expose());
        let known = given.is_some_and(|given| same(given.as_bytes(), expected.as_bytes()));
        if !known || headers.contains_key(header::ORIGIN) {
            return refuse(StatusCode::UNAUTHORIZED);
        }
        return Ok(());
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        // Other sites can send forms here, but they cannot hide who they are.
        let origin = headers.get(header::ORIGIN).map(HeaderValue::as_bytes);
        if origin != Some(format!("http://{host}").as_bytes()) {
            return refuse(StatusCode::FORBIDDEN);
        }
    }
    if path == "login" {
        return Ok(());
    }
    let Some(session) = access.find_session(headers, Instant::now()) else {
        return Err((StatusCode::UNAUTHORIZED, Html(SIGNED_OUT)).into_response());
    };
    request.extensions_mut().insert(session);
    Ok(())
}

pub async fn login_link(State(shared): State<Arc<Shared>>) -> String {
    let link = shared.access.new_link(Instant::now());
    format!("{}login?link={link}", shared.access.url())
}

#[derive(Deserialize)]
pub struct Login {
    #[serde(default)]
    link: String,
}

pub async fn login(State(shared): State<Arc<Shared>>, Query(login): Query<Login>) -> Response {
    let Some(session) = shared.access.redeem(&login.link, Instant::now()) else {
        return (StatusCode::UNAUTHORIZED, Html(SIGNED_OUT)).into_response();
    };
    let cookie = format!(
        "{COOKIE}={session}; Path={}/; HttpOnly; SameSite=Strict",
        shared.access.prefix
    );
    ([(header::SET_COOKIE, cookie)], Redirect::to("./")).into_response()
}

/// Whether the request came from the script and not from the owner.
pub fn is_live(headers: &HeaderMap) -> bool {
    headers.contains_key(LIVE)
}

/// 256 unguessable bits.
fn random() -> String {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the OS random number generator failed");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Looks at every byte, so timing does not tell how many matched.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookies(id: &str) -> HeaderMap {
        let value = format!("other=1; {COOKIE}={id}");
        HeaderMap::from_iter([(header::COOKIE, value.parse().unwrap())])
    }

    #[test]
    fn links_work_once_and_not_for_long() {
        let access = Access::new("127.0.0.1:1".parse().unwrap());
        let now = Instant::now();
        let link = access.new_link(now);
        assert!(access.redeem("", now).is_none());
        assert!(access.redeem(&link, now).is_some());
        assert!(access.redeem(&link, now).is_none());
        let late = access.new_link(now);
        assert!(access.redeem(&late, now + LINK_VALID_FOR).is_none());
    }

    #[test]
    fn a_session_ends_when_the_owner_is_away() {
        let access = Access::new("127.0.0.1:1".parse().unwrap());
        let start = Instant::now();
        let id = access.redeem(&access.new_link(start), start).unwrap();
        let half = SESSION_VALID_FOR / 2;
        assert!(access.find_session(&cookies(&id), start + half).is_some());
        // An open page asks all the time, which does not count.
        let mut live = cookies(&id);
        live.insert(LIVE, HeaderValue::from_static("1"));
        assert!(access.find_session(&live, start + half * 2).is_some());
        assert!(
            access
                .find_session(&cookies(&id), start + half * 3)
                .is_none()
        );
        assert!(access.find_session(&cookies("x"), start).is_none());
    }
}
