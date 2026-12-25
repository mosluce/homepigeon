//! The menu with the commands in the LINE chat.
//!
//! LINE is only asked when the owner opens the page or presses a button there,
//! so nothing here can get in the way of the messages.

use homepigeon_channel_line::{
    client::ApiError,
    rich_menu::{MenuError, MenuState, RichMenu},
};
use homepigeon_core::channel::ChannelId;
use homepigeon_store::secrets::SecretName;

use crate::{Engine, Refused};

impl Engine {
    pub async fn rich_menu(&self, id: &ChannelId) -> Result<MenuState, Refused> {
        self.open_rich_menu(id)
            .await?
            .state()
            .await
            .map_err(refused)
    }

    /// `replace` is the menu of someone else that the owner agreed to replace.
    pub async fn install_rich_menu(
        &self,
        id: &ChannelId,
        replace: Option<&str>,
    ) -> Result<(), Refused> {
        // A second click must not create a second menu.
        let account = self.account(id)?;
        let _one_at_a_time = account.rich_menu.lock().await;
        let menu = self.open_rich_menu(id).await?;
        menu.install(replace).await.map_err(refused)
    }

    pub async fn remove_rich_menu(&self, id: &ChannelId) -> Result<(), Refused> {
        let account = self.account(id)?;
        let _one_at_a_time = account.rich_menu.lock().await;
        self.open_rich_menu(id)
            .await?
            .remove()
            .await
            .map_err(refused)
    }

    async fn open_rich_menu(&self, id: &ChannelId) -> Result<RichMenu, Refused> {
        self.account(id)?;
        let name = SecretName::LineAccessToken(id.clone());
        let token = self
            .with_secrets(move |secrets| secrets.get(&name))
            .await?
            .ok_or_else(|| Refused::invalid("找不到 LINE 憑證，請重新設定。"))?;
        let client = self
            .line_client(token)
            .map_err(|error| refused(error.into()))?;
        Ok(RichMenu::new(client, self.store.clone(), id.clone()).await?)
    }
}

fn refused(error: MenuError) -> Refused {
    let error = match error {
        MenuError::NeedsConsent => {
            return Refused::invalid(
                "官方帳號正在使用另一個圖文選單，沒有變更。請看過說明後再確認一次。",
            );
        }
        MenuError::Store(error) => return Refused::Store(error),
        MenuError::Line(error) => error,
    };
    tracing::warn!(%error, "the rich menu request failed");
    Refused::invalid(match error {
        ApiError::InvalidToken => "LINE 不接受 channel access token，請重新設定。",
        ApiError::Unreachable | ApiError::NoAnswer => "連不上 LINE，請檢查網路後再試一次。",
        ApiError::Refused { status: 429, .. } => {
            "LINE 限制了每小時變更選單的次數，請一小時後再試。"
        }
        _ => "LINE 回報錯誤，請稍後再試一次。",
    })
}
