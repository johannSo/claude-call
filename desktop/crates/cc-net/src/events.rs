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
/// So lange darf das Senden einer Presence dauern; danach gilt die Verbindung als getrennt.
const PRESENCE_SEND_TIMEOUT: Duration = Duration::from_secs(10);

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

    if let Some(stop) = pump(&mut ws, &mut presence_rx, &out).await {
        let _ = out.send(closed(stop)).await;
    }
}

/// Liest Events und schickt Presence, bis die Verbindung endet. `Some(stop)`: getrennt (mit
/// Grund aus dem Close-Code); `None`: der Aufrufer ist weg, nichts mehr melden.
async fn pump<S, E1, E2>(
    ws: &mut S,
    presence_rx: &mut watch::Receiver<(bool, bool)>,
    out: &mpsc::Sender<EventsMsg>,
) -> Option<Option<StopReason>>
where
    S: futures_util::Sink<Message, Error = E1>
        + futures_util::Stream<Item = Result<Message, E2>>
        + Unpin,
{
    // Die Frist läuft ab dem letzten empfangenen Frame, Presence-Sendungen setzen sie nicht zurück.
    let mut deadline = tokio::time::Instant::now() + READ_TIMEOUT;
    let stop = loop {
        tokio::select! {
            changed = presence_rx.changed() => {
                if changed.is_err() {
                    // Der Aufrufer hat den Sender verworfen: sauber schließen.
                    let _ = tokio::time::timeout(PRESENCE_SEND_TIMEOUT, ws.close()).await;
                    return None;
                }
                let (active, dnd) = *presence_rx.borrow_and_update();
                // Liest die Gegenseite nicht mehr, hinge das Senden sonst für immer, und mit
                // ihm das Lesen der Events.
                let send = ws.send(Message::text(presence(active, dnd)));
                if !matches!(tokio::time::timeout(PRESENCE_SEND_TIMEOUT, send).await, Ok(Ok(()))) {
                    break None;
                }
            }
            msg = tokio::time::timeout_at(deadline, ws.next()) => {
                deadline = tokio::time::Instant::now() + READ_TIMEOUT;
                match msg {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        let ev = ServerEvent::parse(&text);
                        if ev != ServerEvent::Unknown && out.send(EventsMsg::Event(ev)).await.is_err() {
                            return None;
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
    Some(stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// Ein WebSocket, dessen Gegenseite nichts mehr liest: Senden hängt, Lesen auch.
    struct Stuck;

    impl futures_util::Sink<Message> for Stuck {
        type Error = ();
        fn poll_ready(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Pending
        }
        fn start_send(self: Pin<&mut Self>, _: Message) -> Result<(), ()> {
            Ok(())
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Pending
        }
        fn poll_close(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Result<(), ()>> {
            Poll::Pending
        }
    }

    impl futures_util::Stream for Stuck {
        type Item = Result<Message, ()>;
        fn poll_next(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Pending
        }
    }

    /// Hängt das Senden der Presence, gilt die Verbindung nach 10 s als getrennt (statt das
    /// Lesen und damit `call.ringing` für immer zu blockieren).
    #[tokio::test(start_paused = true)]
    async fn stuck_presence_send_closes_after_10s() {
        let (tx, mut rx) = watch::channel((true, false));
        rx.borrow_and_update();
        let (out, _out_rx) = mpsc::channel(4);
        let mut ws = Stuck;
        let t0 = tokio::time::Instant::now();
        let pumped = tokio::spawn(async move { pump(&mut ws, &mut rx, &out).await });
        tokio::task::yield_now().await;
        tx.send((false, false)).unwrap();
        let r = tokio::time::timeout(Duration::from_secs(30), pumped)
            .await
            .expect("Senden hängt ohne Zeitlimit")
            .unwrap();
        assert_eq!(r, Some(None));
        let waited = t0.elapsed();
        assert!(
            waited >= PRESENCE_SEND_TIMEOUT && waited < Duration::from_secs(11),
            "{waited:?}"
        );
    }
}
