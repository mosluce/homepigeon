//! The part of LINE that keeps rich menus. Also used by the console's tests.

use std::sync::{Arc, Mutex, MutexGuard};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Request, State},
    http::{Method, StatusCode},
};
use serde_json::{Value, json};

pub struct Menu {
    pub id: String,
    pub definition: Value,
    pub image: Option<Vec<u8>>,
}

#[derive(Default)]
pub struct Menus {
    pub menus: Vec<Menu>,
    pub default: Option<String>,
    /// Another tool's menu is shown, which this API does not reveal.
    pub other_tool: bool,
    /// Method and path of everything except for reading.
    pub changes: Vec<String>,
    /// Requests starting like this are refused with the status.
    pub refuse: Option<(&'static str, u16)>,
    created: u32,
}

#[derive(Clone, Default)]
pub struct FakeMenus(Arc<Mutex<Menus>>);

impl FakeMenus {
    pub fn lock(&self) -> MutexGuard<'_, Menus> {
        self.0.lock().unwrap()
    }

    /// Another service creates a menu and shows it.
    pub fn add_foreign(&self, id: &str, name: &str) {
        let mut line = self.lock();
        line.menus.push(Menu {
            id: id.into(),
            definition: json!({ "name": name }),
            image: Some(vec![]),
        });
        line.default = Some(id.into());
    }

    /// The ids of all menus.
    pub fn ids(&self) -> Vec<String> {
        self.lock().menus.iter().map(|m| m.id.clone()).collect()
    }

    pub fn router(&self) -> Router {
        Router::new().fallback(answer).with_state(self.clone())
    }
}

type Answer = (StatusCode, Json<Value>);

fn refusal(status: u16, message: &str) -> Answer {
    let status = StatusCode::from_u16(status).unwrap();
    (status, Json(json!({ "message": message })))
}

async fn answer(State(line): State<FakeMenus>, request: Request) -> Answer {
    let (head, body) = request.into_parts();
    let body = axum::body::to_bytes(body, 2_000_000).await.unwrap();
    // Servers may insist on it, even if there is no body.
    if head.method == Method::POST && !head.headers.contains_key("content-length") {
        return refusal(411, "Length Required");
    }
    let kind = head.headers.get("content-type");
    let is_png = kind.is_some_and(|kind| kind == "image/png");
    line.lock()
        .answer(&head.method, head.uri.path(), is_png, &body)
}

impl Menus {
    fn answer(&mut self, method: &Method, path: &str, is_png: bool, body: &Bytes) -> Answer {
        const DEFAULT: &str = "/v2/bot/user/all/richmenu";
        const MENU: &str = "/v2/bot/richmenu";
        let request = format!("{method} {path}");
        if *method != Method::GET {
            self.changes.push(request.clone());
        }
        if let Some((start, status)) = self.refuse
            && request.starts_with(start)
        {
            return refusal(status, "refused");
        }
        let fine = |body| (StatusCode::OK, Json(body));
        let place = |menus: &[Menu], id: &str| menus.iter().position(|menu| menu.id == id);

        if path == DEFAULT {
            return match (method.as_str(), &self.default) {
                ("DELETE", _) => {
                    self.default = None;
                    fine(json!({}))
                }
                ("GET", Some(id)) => fine(json!({ "richMenuId": id })),
                ("GET", None) if self.other_tool => {
                    refusal(403, "the richmenu is owned by another channel")
                }
                ("GET", None) => refusal(404, "no default richmenu"),
                _ => refusal(405, "no"),
            };
        }
        if let Some(id) = path.strip_prefix(&format!("{DEFAULT}/")) {
            let Some(at) = place(&self.menus, id) else {
                return refusal(404, "richmenu not found");
            };
            if self.menus[at].image.is_none() {
                return refusal(400, "must upload richmenu image before applying it to user");
            }
            self.default = Some(id.into());
            return fine(json!({}));
        }
        if path == MENU && *method == Method::POST {
            self.created += 1;
            let id = format!("richmenu-{}", self.created);
            self.menus.push(Menu {
                id: id.clone(),
                definition: serde_json::from_slice(body).unwrap(),
                image: None,
            });
            return fine(json!({ "richMenuId": id }));
        }
        if request == format!("GET {MENU}/list") {
            let menus = self.menus.iter().map(|menu| {
                let mut listed = menu.definition.clone();
                listed["richMenuId"] = json!(menu.id);
                listed
            });
            return fine(json!({ "richmenus": menus.collect::<Vec<_>>() }));
        }
        let Some(rest) = path.strip_prefix(&format!("{MENU}/")) else {
            return refusal(404, "Not found");
        };
        let (id, is_image) = match rest.strip_suffix("/content") {
            Some(id) => (id, true),
            None => (rest, false),
        };
        let Some(at) = place(&self.menus, id) else {
            return refusal(404, "richmenu not found");
        };
        match (method.as_str(), is_image) {
            ("POST", true) if !is_png => refusal(415, "Unsupported Media Type"),
            ("POST", true) if self.menus[at].image.is_some() => {
                refusal(400, "An image has already been uploaded to the richmenu")
            }
            ("POST", true) => {
                self.menus[at].image = Some(body.to_vec());
                fine(json!({}))
            }
            ("DELETE", false) => {
                self.menus.remove(at);
                fine(json!({}))
            }
            _ => refusal(405, "no"),
        }
    }
}
