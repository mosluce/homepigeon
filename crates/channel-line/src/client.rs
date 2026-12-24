//! The parts of the LINE Messaging API that the broker uses.

use std::time::Duration;

use homepigeon_core::{channel::SendError, sensitive::Sensitive};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

const BASE_URL: &str = "https://api.line.me";
/// For images.
const DATA_URL: &str = "https://api-data.line.me";
/// LINE may still accept a request after we stop waiting, so be patient.
const TIMEOUT: Duration = Duration::from_secs(15);
/// The longest LINE allows.
const LOADING_SECONDS: u8 = 60;
const CONNECT_ATTEMPTS: usize = 3;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ApiError {
    #[error("LINE did not accept the channel access token")]
    InvalidToken,
    #[error("LINE could not be reached")]
    Unreachable,
    #[error("the connection to LINE failed before it answered")]
    NoAnswer,
    #[error("LINE refused the request ({status}): {message}")]
    Refused { status: u16, message: String },
    #[error("LINE sent an unexpected answer")]
    BadAnswer,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotInfo {
    /// Equals `destination` in this account's webhooks.
    pub user_id: String,
    pub basic_id: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WebhookEndpoint {
    #[serde(rename = "endpoint")]
    pub url: String,
    /// The owner's "Use webhook" switch, which has no API to change it.
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebhookTest {
    pub success: bool,
    #[serde(default)]
    pub status_code: u16,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub detail: String,
}

pub struct Client {
    http: reqwest::Client,
    base_url: String,
    data_url: String,
    access_token: Sensitive<String>,
}

impl Client {
    pub fn new(access_token: Sensitive<String>) -> Result<Self, ApiError> {
        Self::with_urls(access_token, BASE_URL, DATA_URL)
    }

    /// For tests against a local server.
    pub fn with_base_url(
        access_token: Sensitive<String>,
        base_url: &str,
    ) -> Result<Self, ApiError> {
        Self::with_urls(access_token, base_url, base_url)
    }

    fn with_urls(
        access_token: Sensitive<String>,
        base_url: &str,
        data_url: &str,
    ) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .connect_timeout(Duration::from_secs(5))
            // The token must not follow a redirect to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ApiError::Unreachable)?;
        Ok(Self {
            http,
            base_url: base_url.to_string(),
            data_url: data_url.to_string(),
            access_token,
        })
    }

    /// Also the way to check whether the access token works.
    pub async fn bot_info(&self) -> Result<BotInfo, ApiError> {
        parse(self.send(self.request(Method::GET, "/v2/bot/info")).await?).await
    }

    /// `None` if the account has no webhook URL yet.
    pub async fn webhook_endpoint(&self) -> Result<Option<WebhookEndpoint>, ApiError> {
        let request = self.request(Method::GET, "/v2/bot/channel/webhook/endpoint");
        match self.send(request).await {
            Ok(response) => Ok(Some(parse(response).await?)),
            Err(ApiError::Refused { status: 404, .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Overwrites the current URL. LINE can take up to a minute to use it.
    pub async fn set_webhook_endpoint(&self, url: &str) -> Result<(), ApiError> {
        let request = self
            .request(Method::PUT, "/v2/bot/channel/webhook/endpoint")
            .json(&json!({ "endpoint": url }));
        self.send(request).await.map(drop)
    }

    /// Has LINE call `url`. Limited to 60 requests per hour.
    pub async fn test_webhook(&self, url: &str) -> Result<WebhookTest, ApiError> {
        let request = self
            .request(Method::POST, "/v2/bot/channel/webhook/test")
            .json(&json!({ "endpoint": url }));
        parse(self.send(request).await?).await
    }

    pub(crate) async fn reply(
        &self,
        token: &Sensitive<String>,
        messages: Vec<Value>,
    ) -> Result<(), SendError> {
        let request = self
            .request(Method::POST, "/v2/bot/message/reply")
            .json(&json!({ "replyToken": token.expose(), "messages": messages }));
        self.send(request).await.map(drop).map_err(send_error)
    }

    pub(crate) async fn push(&self, to: &str, messages: Vec<Value>) -> Result<(), SendError> {
        // With a retry key LINE accepts the message at most once, so unlike a
        // reply, a push can be repeated when the outcome is unknown.
        let retry_key = uuid::Uuid::new_v4().to_string();
        let request = || {
            self.request(Method::POST, "/v2/bot/message/push")
                .header("X-Line-Retry-Key", &retry_key)
                .json(&json!({ "to": to, "messages": messages }))
        };
        let mut result = self.send(request()).await;
        if result.as_ref().is_err_and(is_uncertain) {
            result = self.send(request()).await;
        }
        match result {
            // The first attempt had arrived after all.
            Ok(_) | Err(ApiError::Refused { status: 409, .. }) => Ok(()),
            Err(error) => Err(send_error(error)),
        }
    }

    pub(crate) async fn show_loading(&self, user: &str) -> Result<(), SendError> {
        let request = self
            .request(Method::POST, "/v2/bot/chat/loading/start")
            .json(&json!({ "chatId": user, "loadingSeconds": LOADING_SECONDS }));
        self.send(request).await.map(drop).map_err(send_error)
    }

    pub(crate) fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.request_to(&self.base_url, method, path)
    }

    pub(crate) fn data_request(&self, method: Method, path: &str) -> RequestBuilder {
        self.request_to(&self.data_url, method, path)
    }

    fn request_to(&self, host: &str, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{host}{path}"))
            .bearer_auth(self.access_token.expose())
    }

    /// Repeats only if no connection was made, which means LINE saw nothing.
    pub(crate) async fn send(&self, request: RequestBuilder) -> Result<Response, ApiError> {
        let mut attempt = 1;
        let response = loop {
            let request = request.try_clone().expect("bodies are in memory");
            match request.send().await {
                Ok(response) => break response,
                Err(error) if error.is_connect() && attempt < CONNECT_ATTEMPTS => {
                    tokio::time::sleep(Duration::from_millis(300) * attempt as u32).await;
                    attempt += 1;
                }
                Err(error) if error.is_connect() => return Err(ApiError::Unreachable),
                Err(_) => return Err(ApiError::NoAnswer),
            }
        };
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(ApiError::InvalidToken);
        }
        #[derive(Deserialize)]
        struct Failure {
            message: String,
        }
        let message = response
            .json::<Failure>()
            .await
            .map_or_else(|_| "no reason given".to_string(), |f| f.message);
        Err(ApiError::Refused {
            status: status.as_u16(),
            message,
        })
    }
}

pub(crate) async fn parse<T: DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    response.json().await.map_err(|_| ApiError::BadAnswer)
}

fn is_uncertain(error: &ApiError) -> bool {
    matches!(
        error,
        ApiError::NoAnswer
            | ApiError::Refused {
                status: 500..=599,
                ..
            }
    )
}

fn send_error(error: ApiError) -> SendError {
    match &error {
        _ if is_uncertain(&error) => SendError::Uncertain,
        ApiError::Refused {
            status: 400,
            message,
        } if message.eq_ignore_ascii_case("invalid reply token") => SendError::HandleRejected,
        ApiError::Refused {
            status: 429,
            message,
        } if message.contains("monthly limit") => SendError::QuotaExceeded,
        _ => SendError::Rejected(error.to_string()),
    }
}
