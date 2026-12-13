use std::time::Duration;

use cc_core::protocol::{CloseAction, ServerEvent, StopReason, close_action, hello, presence};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use crate::{NetError, WS_CONNECT_TIMEOUT, connect_ws, ws_request};

#[derive(Debug, Clone, PartialEq)]
pub enum EventsMsg {
    Connected,
    Event(ServerEvent),
    Closed { stop: Option<StopReason> },
    Unauthorized,
}

/// Der Server pingt alle 20 s; kommt länger nichts an, gilt die Verbindung als tot.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Hält eine Verbindung und kehrt danach zurück; das Neuverbinden steuert der Aufrufer.
pub async fn run_events(
    base: Url,
    token: String,
    client_version: &str,
    mut presence_rx: watch::Receiver<(bool, bool)>,
    out: mpsc::Sender<EventsMsg>,
) {
    let closed = |stop| EventsMsg::Closed { stop };
    let req = match ws_request(&base, "/api/v1/devices/me/events", &token) {
        Ok(r) => r,
        Err(_) => {
            let _ = out.send(closed(None)).await;
            return;
        }
    };
    let mut ws = match connect_ws(req).await {
        Ok(ws) => ws,
        Err(e) => {
            let msg = match e {
                NetError::Unauthorized => EventsMsg::Unauthorized,
                _ => closed(None),
            };
            let _ = out.send(msg).await;
            return;
        }
    };

    let (active, dnd) = *presence_rx.borrow_and_update();
    let greeting = async {
        ws.send(Message::text(hello(client_version))).await?;
        ws.send(Message::text(presence(active, dnd))).await
    };
    let greeted = matches!(
        tokio::time::timeout(WS_CONNECT_TIMEOUT, greeting).await,
        Ok(Ok(()))
    );
    if !greeted {
        let _ = out.send(closed(None)).await;
        return;
    }
    if out.send(EventsMsg::Connected).await.is_err() {
        return;
    }

    // Die Frist läuft ab dem letzten empfangenen Frame, Presence-Sendungen setzen sie nicht zurück.
    let mut deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    let stop = loop {
        tokio::select! {
            changed = presence_rx.changed() => {
                if changed.is_err() {
                    // Der Aufrufer hat den Sender verworfen: sauber schließen.
                    let _ = ws.close(None).await;
                    return;
                }
                let (active, dnd) = *presence_rx.borrow_and_update();
                if ws.send(Message::text(presence(active, dnd))).await.is_err() {
                    break None;
                }
            }
            msg = tokio::time::timeout_at(deadline, ws.next()) => {
                deadline = tokio::time::Instant::now() + READ_TIMEOUT;
                match msg {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        let ev = ServerEvent::parse(&text);
                        if ev != ServerEvent::Unknown && out.send(EventsMsg::Event(ev)).await.is_err() {
                            return;
                        }
                    }
                    Ok(Some(Ok(Message::Close(frame)))) => {
                        break frame.and_then(|f| match close_action(u16::from(f.code)) {
                            CloseAction::Stop(r) => Some(r),
                            CloseAction::Reconnect => None,
                        });
                    }
                    // Ping, Pong und Binärdaten beantwortet bzw. ignoriert tungstenite.
                    Ok(Some(Ok(_))) => {}
                    Ok(Some(Err(_)) | None) | Err(_) => break None,
                }
            }
        }
    };
    let _ = out.send(closed(stop)).await;
}
