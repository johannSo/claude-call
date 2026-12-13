use cc_core::protocol::{CallDetail, CallRecord};
use cc_core::state::AcceptOutcome;
use std::time::Duration;

use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    Unauthorized,
    Conflict,
    Gone,
    NotFound,
    Http(u16, String),
    Io(String),
}

impl NetError {
    pub(crate) fn from_status(status: u16, body: String) -> NetError {
        match status {
            401 => NetError::Unauthorized,
            404 => NetError::NotFound,
            409 => NetError::Conflict,
            410 => NetError::Gone,
            _ => NetError::Http(status, body),
        }
    }
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NetError::Unauthorized => write!(f, "nicht gekoppelt"),
            NetError::Conflict => write!(f, "Konflikt"),
            NetError::Gone => write!(f, "Anruf vorbei"),
            NetError::NotFound => write!(f, "nicht gefunden"),
            NetError::Http(code, msg) => write!(f, "HTTP {code}: {msg}"),
            NetError::Io(msg) => write!(f, "Netzwerkfehler: {msg}"),
        }
    }
}

impl std::error::Error for NetError {}

impl From<reqwest::Error> for NetError {
    fn from(e: reqwest::Error) -> Self {
        if e.is_timeout() {
            NetError::Io("timeout".into())
        } else {
            NetError::Io(e.to_string())
        }
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Registered {
    pub device_id: String,
    pub device_token: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub server_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone)]
pub struct Rest {
    pub base: Url,
    pub token: Option<String>,
    client: reqwest::Client,
}

/// Steht für ein Token in `Debug`-Ausgaben (Logs, Panics).
const HIDDEN: &str = "<verborgen>";

impl std::fmt::Debug for Rest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rest")
            .field("base", &self.base.as_str())
            .field("token", &self.token.as_ref().map(|_| HIDDEN))
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Registered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Registered")
            .field("device_id", &self.device_id)
            .field("device_token", &HIDDEN)
            .field("name", &self.name)
            .field("server_url", &self.server_url)
            .finish()
    }
}

#[derive(Deserialize)]
struct CallList {
    #[serde(default)]
    calls: Option<Vec<CallRecord>>,
}

/// `Conflict` heißt „anderswo angenommen“, `Gone` und `NotFound` heißen „vorbei“.
pub fn accept_outcome(r: Result<(), NetError>) -> AcceptOutcome {
    match r {
        Ok(()) => AcceptOutcome::Ok,
        Err(NetError::Conflict) => AcceptOutcome::AnsweredElsewhere,
        Err(NetError::Gone | NetError::NotFound) => AcceptOutcome::Gone,
        Err(e) => AcceptOutcome::Failed(e.to_string()),
    }
}

impl Rest {
    pub fn new(base: Url, token: Option<String>) -> Rest {
        Rest::with_timeouts(
            base,
            token,
            Duration::from_secs(10),
            Duration::from_secs(30),
        )
    }

    /// Wie `new`, mit eigenen Zeitlimits für Verbindungsaufbau und ganze Anfrage.
    pub fn with_timeouts(
        base: Url,
        token: Option<String>,
        connect: Duration,
        request: Duration,
    ) -> Rest {
        Rest {
            base,
            token,
            client: reqwest::Client::builder()
                .connect_timeout(connect)
                .timeout(request)
                .build()
                .expect("HTTP-Client"),
        }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<reqwest::Response, NetError> {
        let mut req = self
            .client
            .request(method.clone(), crate::join(&self.base, path));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        if method != Method::GET {
            req = req.header("X-Requested-With", "claude-call");
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        let text = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
            .unwrap_or(text);
        Err(NetError::from_status(status.as_u16(), msg))
    }

    pub async fn register(&self, code: &str, name: &str) -> Result<Registered, NetError> {
        let body = json!({"code": code, "name": name, "kind": "desktop"});
        let resp = self
            .send(Method::POST, "/api/v1/devices/register", Some(body))
            .await?;
        Ok(resp.json().await?)
    }

    /// Entkoppelt dieses Gerät auf dem Server (`DELETE /api/v1/devices/me`).
    pub async fn unpair(&self) -> Result<(), NetError> {
        self.send(Method::DELETE, "/api/v1/devices/me", None)
            .await
            .map(|_| ())
    }

    pub async fn me(&self) -> Result<Device, NetError> {
        Ok(self
            .send(Method::GET, "/api/v1/devices/me", None)
            .await?
            .json()
            .await?)
    }

    async fn call_action(&self, id: &str, action: &str) -> Result<(), NetError> {
        let path = format!("/api/v1/devices/me/calls/{id}/{action}");
        self.send(Method::POST, &path, None).await.map(|_| ())
    }

    pub async fn accept(&self, id: &str) -> Result<(), NetError> {
        self.call_action(id, "accept").await
    }

    pub async fn decline(&self, id: &str) -> Result<(), NetError> {
        self.call_action(id, "decline").await
    }

    pub async fn hangup(&self, id: &str) -> Result<(), NetError> {
        self.call_action(id, "hangup").await
    }

    pub async fn test_call(&self) -> Result<(), NetError> {
        self.send(Method::POST, "/api/v1/devices/me/test-call", None)
            .await
            .map(|_| ())
    }

    pub async fn calls(&self, limit: u32) -> Result<Vec<CallRecord>, NetError> {
        let path = format!("/api/v1/devices/me/calls?limit={limit}");
        let list: CallList = self.send(Method::GET, &path, None).await?.json().await?;
        Ok(list.calls.unwrap_or_default())
    }

    pub async fn call(&self, id: &str) -> Result<CallDetail, NetError> {
        let path = format!("/api/v1/devices/me/calls/{id}");
        Ok(self.send(Method::GET, &path, None).await?.json().await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rest_debug_hides_token() {
        let rest = Rest::new(
            Url::parse("https://call.example.org").unwrap(),
            Some("geheimes-token-123".into()),
        );
        let text = format!("{rest:?}");
        assert!(!text.contains("geheimes-token-123"), "{text}");
        assert!(text.contains("call.example.org"), "{text}");
        assert!(text.contains("<verborgen>"), "{text}");
        let none = format!(
            "{:?}",
            Rest::new(Url::parse("https://x.example").unwrap(), None)
        );
        assert!(none.contains("None"), "{none}");
    }

    #[test]
    fn registered_debug_hides_token() {
        let reg = Registered {
            device_id: "d1".into(),
            device_token: "geheimes-token-123".into(),
            name: "Laptop".into(),
            server_url: String::new(),
        };
        let text = format!("{reg:?}");
        assert!(!text.contains("geheimes-token-123"), "{text}");
        assert!(text.contains("d1"), "{text}");
    }
}
