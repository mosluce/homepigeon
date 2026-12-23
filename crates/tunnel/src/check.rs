//! Finds out where a public URL leads.

use std::{net::SocketAddr, time::Duration};

use homepigeon_core::tunnel::TunnelError;
use tokio::net::lookup_host;

use crate::PublicUrl;

const PATH: &str = "/healthz";
const TIMEOUT: Duration = Duration::from_secs(5);
/// The answer is a short id. Anything longer is not ours.
const MAX_ANSWER: usize = 200;

const QUICK_DOMAIN: &str = ".trycloudflare.com";
/// A name that always exists, at the servers that also serve quick tunnels.
const QUICK_SERVERS: &str = "api.trycloudflare.com:443";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Seen {
    /// It leads to this process.
    Here,
    /// Something else answered, with this HTTP status.
    Elsewhere(u16),
    /// Nothing answered.
    Nothing,
}

#[derive(Default)]
pub struct Checker {
    /// Asked in place of the public URL.
    test_edge: Option<String>,
}

impl Checker {
    pub fn for_test(edge: &str) -> Self {
        Self {
            test_edge: Some(edge.to_string()),
        }
    }

    /// What the webhook listener says about itself.
    pub async fn instance(&self, target: SocketAddr) -> Result<String, TunnelError> {
        match fetch(&format!("http://{target}{PATH}"), None).await {
            Some((200, answer)) => Ok(answer),
            _ => Err(TunnelError("the webhook listener does not answer".into())),
        }
    }

    pub async fn look(&self, url: &PublicUrl, instance: &str) -> Seen {
        let address = match &self.test_edge {
            Some(edge) => format!("{edge}{PATH}"),
            None => format!("{}{PATH}", url.as_str()),
        };
        // Asking DNS for a quick tunnel before its name exists makes resolvers
        // remember for minutes that it does not. So find its servers under
        // another name.
        let host = url.as_str().trim_start_matches("https://");
        let server = if self.test_edge.is_none() && host.ends_with(QUICK_DOMAIN) {
            let found = lookup_host(QUICK_SERVERS).await;
            let Some(server) = found.ok().and_then(|mut all| all.next()) else {
                return Seen::Nothing;
            };
            Some((host, server))
        } else {
            None
        };
        match fetch(&address, server).await {
            Some((200, answer)) if answer == instance => Seen::Here,
            Some((status, _)) => Seen::Elsewhere(status),
            None => Seen::Nothing,
        }
    }
}

/// Uses a new connection every time, since an old one could lead to a tunnel
/// that is gone.
async fn fetch(address: &str, server: Option<(&str, SocketAddr)>) -> Option<(u16, String)> {
    let mut client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    if let Some((host, server)) = server {
        client = client.resolve(host, server);
    }
    if address.starts_with("http://") {
        // On this computer, where a proxy would not find it.
        client = client.no_proxy();
    }
    let mut response = client.build().ok()?.get(address).send().await.ok()?;
    let status = response.status().as_u16();
    let mut answer = Vec::new();
    while let Ok(Some(part)) = response.chunk().await {
        answer.extend_from_slice(&part);
        if answer.len() > MAX_ANSWER {
            break;
        }
    }
    Some((status, String::from_utf8_lossy(&answer).into_owned()))
}
