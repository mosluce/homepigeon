//! The menu below the chat, whose buttons send the commands.
//!
//! LINE keeps the menus. Ours are found by their name, which users never see,
//! so a lost answer or a crash leaves nothing behind that we do not know.

use std::sync::Arc;

use homepigeon_core::channel::ChannelId;
use homepigeon_store::{Note, Store, StoreError};
use reqwest::{
    Method,
    header::{CONTENT_LENGTH, CONTENT_TYPE},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::client::{ApiError, Client, parse};

/// Made by `assets/rich-menu.py`.
const IMAGE: &[u8] = include_bytes!("../assets/rich-menu.png");
const WIDTH: usize = 2400;
const HEIGHT: usize = 600;
/// From left to right, as in the image: what is read aloud, and what is sent.
const BUTTONS: [(&str, &str); 3] = [("新對話", "/new"), ("停止", "/stop"), ("狀態", "/status")];

const DEFAULT: &str = "/v2/bot/user/all/richmenu";

/// What everyone sees who has no menu of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    /// As far as the API tells, which does not know about menus made with LINE
    /// Official Account Manager.
    Nothing,
    Ours {
        outdated: bool,
    },
    /// Made with the Messaging API, but not by us.
    Foreign {
        id: String,
        name: String,
    },
    /// Made with another tool. LINE does not say which menu.
    OtherTool,
}

impl Shown {
    /// What the owner has to agree to replace.
    pub fn foreign(&self) -> Option<&str> {
        match self {
            Self::Foreign { id, .. } => Some(id),
            Self::OtherTool => Some("other-tool"),
            Self::Nothing | Self::Ours { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuState {
    pub shown: Shown,
    /// LINE has at least one menu made by us, shown or not.
    pub created: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MenuError {
    /// Another menu is shown than the one that the owner agreed to replace.
    #[error("another rich menu is in use")]
    NeedsConsent,
    #[error(transparent)]
    Line(#[from] ApiError),
    #[error(transparent)]
    Store(#[from] StoreError),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    rich_menu_id: String,
    #[serde(default)]
    name: String,
}

/// What LINE has, sorted by who made it.
struct Found {
    shown: Shown,
    default: Option<String>,
    ours: Vec<Listed>,
    foreign: Vec<Listed>,
}

pub struct RichMenu {
    client: Client,
    store: Arc<Store>,
    account: ChannelId,
    /// How the names of our menus start.
    prefix: String,
    /// The name of the menu that this version makes.
    name: String,
}

impl RichMenu {
    pub async fn new(
        client: Client,
        store: Arc<Store>,
        account: ChannelId,
    ) -> Result<Self, StoreError> {
        let id = db(&store, Store::installation_id).await?;
        let prefix = format!("homepigeon {id} ");
        let name = format!("{prefix}{}", fingerprint());
        Ok(Self {
            client,
            store,
            account,
            prefix,
            name,
        })
    }

    pub async fn state(&self) -> Result<MenuState, MenuError> {
        let found = self.look().await?;
        Ok(MenuState {
            shown: found.shown,
            created: !found.ours.is_empty(),
        })
    }

    /// Shows the menu of this version to everyone, and deletes our earlier
    /// ones. Another menu is only replaced if `replace` is its
    /// [`Shown::foreign`], and is never deleted. Can be repeated after a
    /// failure, and then goes on with what is already there.
    pub async fn install(&self, replace: Option<&str>) -> Result<(), MenuError> {
        let found = self.look().await?;
        let foreign = found.shown.foreign();
        if foreign.is_some() && foreign != replace {
            return Err(MenuError::NeedsConsent);
        }
        if !matches!(found.shown, Shown::Ours { .. }) {
            // Before the change, so that it is known even after a crash.
            let replaced = match &found.shown {
                Shown::Foreign { id, .. } => id.clone(),
                _ => String::new(),
            };
            self.note_replaced(replaced).await?;
        }

        let existing = found.ours.iter().find(|menu| menu.name == self.name);
        let id = if let Some(menu) = existing {
            let id = &menu.rich_menu_id;
            if found.default.as_ref() != Some(id) {
                match self.client.set_default_rich_menu(id).await {
                    // It has no image, because an earlier attempt failed.
                    Err(ApiError::Refused { status: 400, .. }) => self.complete(id).await?,
                    result => result?,
                }
            }
            id.clone()
        } else {
            let id = self
                .client
                .create_rich_menu(&definition(&self.name))
                .await?;
            self.complete(&id).await?;
            id
        };
        tracing::info!("the rich menu is in use");

        for old in found.ours.iter().filter(|menu| menu.rich_menu_id != id) {
            // Nobody sees it any more, and the next change tries again.
            if let Err(error) = self.client.delete_rich_menu(&old.rich_menu_id).await {
                tracing::warn!(%error, "an old rich menu could not be deleted");
            }
        }
        Ok(())
    }

    /// Deletes our menus. If one of them is shown, the menu that it replaced
    /// comes back.
    pub async fn remove(&self) -> Result<(), MenuError> {
        let found = self.look().await?;
        if matches!(found.shown, Shown::Ours { .. }) {
            let account = self.account.clone();
            let replaced = db(&self.store, move |store| {
                store.note(&account, Note::MenuReplaced)
            })
            .await?;
            let before = found
                .foreign
                .iter()
                .find(|menu| replaced.as_ref() == Some(&menu.rich_menu_id));
            let restored = match before {
                Some(menu) => match self.client.set_default_rich_menu(&menu.rich_menu_id).await {
                    // It cannot be shown any more.
                    Err(ApiError::Refused {
                        status: 400 | 404, ..
                    }) => false,
                    result => result.map(|()| true)?,
                },
                None => false,
            };
            if !restored {
                self.client.clear_default_rich_menu().await?;
            }
        }
        for menu in &found.ours {
            self.client.delete_rich_menu(&menu.rich_menu_id).await?;
        }
        self.note_replaced(String::new()).await?;
        tracing::info!("the rich menu was removed");
        Ok(())
    }

    async fn note_replaced(&self, menu: String) -> Result<(), StoreError> {
        let account = self.account.clone();
        db(&self.store, move |store| {
            store.set_note(&account, Note::MenuReplaced, &menu)
        })
        .await
    }

    async fn complete(&self, id: &str) -> Result<(), ApiError> {
        self.client.upload_rich_menu_image(id).await?;
        self.client.set_default_rich_menu(id).await
    }

    async fn look(&self) -> Result<Found, ApiError> {
        let (ours, foreign): (Vec<_>, Vec<_>) = self
            .client
            .rich_menus()
            .await?
            .into_iter()
            .partition(|menu| menu.name.starts_with(&self.prefix));
        let (shown, default) = match self.client.default_rich_menu().await {
            Ok(id) => {
                let is_default = |menu: &&Listed| menu.rich_menu_id == id;
                let shown = match ours.iter().find(is_default) {
                    Some(menu) => Shown::Ours {
                        outdated: menu.name != self.name,
                    },
                    None => Shown::Foreign {
                        id: id.clone(),
                        name: foreign
                            .iter()
                            .find(is_default)
                            .map(|menu| menu.name.clone())
                            .unwrap_or_default(),
                    },
                };
                (shown, Some(id))
            }
            Err(ApiError::Refused { status: 404, .. }) => (Shown::Nothing, None),
            // The token is fine, or the list would have been refused.
            Err(ApiError::Refused { status: 403, .. }) => (Shown::OtherTool, None),
            Err(error) => return Err(error),
        };
        Ok(Found {
            shown,
            default,
            ours,
            foreign,
        })
    }
}

impl Client {
    /// Without those made with LINE Official Account Manager.
    async fn rich_menus(&self) -> Result<Vec<Listed>, ApiError> {
        #[derive(Deserialize)]
        struct List {
            richmenus: Vec<Listed>,
        }
        let request = self.request(Method::GET, "/v2/bot/richmenu/list");
        let list: List = parse(self.send(request).await?).await?;
        Ok(list.richmenus)
    }

    async fn default_rich_menu(&self) -> Result<String, ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Default {
            rich_menu_id: String,
        }
        let default: Default = parse(self.send(self.request(Method::GET, DEFAULT)).await?).await?;
        Ok(default.rich_menu_id)
    }

    /// Limited to 100 requests per hour, like deleting.
    async fn create_rich_menu(&self, definition: &Value) -> Result<String, ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Created {
            rich_menu_id: String,
        }
        let request = self
            .request(Method::POST, "/v2/bot/richmenu")
            .json(definition);
        let created: Created = parse(self.send(request).await?).await?;
        Ok(created.rich_menu_id)
    }

    async fn upload_rich_menu_image(&self, id: &str) -> Result<(), ApiError> {
        let path = format!("/v2/bot/richmenu/{id}/content");
        let request = self
            .data_request(Method::POST, &path)
            .header(CONTENT_TYPE, "image/png")
            .body(IMAGE);
        self.send(request).await.map(drop)
    }

    async fn set_default_rich_menu(&self, id: &str) -> Result<(), ApiError> {
        let request = self
            .request(Method::POST, &format!("{DEFAULT}/{id}"))
            // Not sent on its own without a body, and servers may insist on it.
            .header(CONTENT_LENGTH, 0);
        self.send(request).await.map(drop)
    }

    async fn clear_default_rich_menu(&self) -> Result<(), ApiError> {
        let request = self.request(Method::DELETE, DEFAULT);
        self.send(request).await.map(drop)
    }

    async fn delete_rich_menu(&self, id: &str) -> Result<(), ApiError> {
        let request = self.request(Method::DELETE, &format!("/v2/bot/richmenu/{id}"));
        match self.send(request).await {
            Ok(_) | Err(ApiError::Refused { status: 404, .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn definition(name: &str) -> Value {
    let width = WIDTH / BUTTONS.len();
    let areas: Vec<_> = BUTTONS
        .iter()
        .enumerate()
        .map(|(index, (label, command))| {
            json!({
                "bounds": { "x": width * index, "y": 0, "width": width, "height": HEIGHT },
                "action": { "type": "message", "label": label, "text": command },
            })
        })
        .collect();
    json!({
        "size": { "width": WIDTH, "height": HEIGHT },
        "selected": true,
        "name": name,
        "chatBarText": "指令選單",
        "areas": areas,
    })
}

/// Changes with the image and the layout, which LINE cannot change in place.
fn fingerprint() -> String {
    let hash = Sha256::new()
        .chain_update(definition("").to_string())
        .chain_update(IMAGE)
        .finalize();
    hash[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn db<T: Send + 'static>(
    store: &Arc<Store>,
    work: impl FnOnce(&Store) -> Result<T, StoreError> + Send + 'static,
) -> Result<T, StoreError> {
    let store = store.clone();
    tokio::task::spawn_blocking(move || work(&store))
        .await
        .expect("the store does not panic")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From "Requirements for rich menu image" and "Rich menu object" in
    /// LINE's reference.
    #[test]
    fn the_image_and_the_layout_are_what_line_accepts() {
        assert_eq!(&IMAGE[..8], b"\x89PNG\r\n\x1a\n");
        assert!(IMAGE.len() <= 1_000_000);
        let number = |at: usize| u32::from_be_bytes(IMAGE[at..at + 4].try_into().unwrap());
        assert_eq!((number(16), number(20)), (WIDTH as u32, HEIGHT as u32));
        assert!((800..=2500).contains(&WIDTH) && HEIGHT >= 250);
        assert!(WIDTH as f64 / HEIGHT as f64 >= 1.45);
        // The buttons cover the image without a gap.
        assert_eq!(WIDTH % BUTTONS.len(), 0);

        let definition = definition("x");
        let bar = definition["chatBarText"].as_str().unwrap();
        assert!(bar.encode_utf16().count() <= 14);
        assert!(BUTTONS.iter().all(|(label, _)| label.chars().count() <= 20));
    }
}
