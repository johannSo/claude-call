//! REST, Event-WebSocket und Audio-WebSocket des Desktop-Clients.

pub mod audio_ws;
pub mod events;
pub mod rest;

pub use rest::NetError;

use std::time::Duration;

use url::Url;

/// Zeitlimit für den Verbindungsaufbau eines WebSockets.
pub(crate) const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Verbindet mit Zeitlimit; ein Ablauf wird zu `NetError::Io("timeout")`.
pub(crate) async fn connect_ws(
    req: tokio_tungstenite::tungstenite::handshake::client::Request,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    NetError,
> {
    match tokio::time::timeout(WS_CONNECT_TIMEOUT, tokio_tungstenite::connect_async(req)).await {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(e)) => Err(map_ws_error(e)),
        Err(_) => Err(NetError::Io("timeout".into())),
    }
}

/// Hängt `path` (mit führendem `/`) an die Basis-URL, auch wenn diese unter einem Unterpfad liegt.
pub(crate) fn join(base: &Url, path: &str) -> String {
    format!("{}{}", base.as_str().trim_end_matches('/'), path)
}

/// `http` wird zu `ws`, `https` zu `wss`.
pub(crate) fn ws_url(base: &Url, path: &str) -> String {
    let full = join(base, path);
    if let Some(rest) = full.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = full.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        full
    }
}

/// Baut die Upgrade-Anfrage mit `Authorization: Bearer`.
pub(crate) fn ws_request(
    base: &Url,
    path: &str,
    token: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, NetError> {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = ws_url(base, path)
        .into_client_request()
        .map_err(|e| NetError::Io(e.to_string()))?;
    let value = format!("Bearer {token}")
        .parse()
        .map_err(|_| NetError::Io("ungültiges Token".into()))?;
    req.headers_mut().insert("Authorization", value);
    Ok(req)
}

/// Übersetzt einen Fehler beim WebSocket-Upgrade.
pub(crate) fn map_ws_error(e: tokio_tungstenite::tungstenite::Error) -> NetError {
    use tokio_tungstenite::tungstenite::Error;
    match e {
        Error::Http(resp) => {
            let body = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            NetError::from_status(resp.status().as_u16(), body)
        }
        other => NetError::Io(other.to_string()),
    }
}
