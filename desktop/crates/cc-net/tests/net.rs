use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message as WsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use cc_core::protocol::{AudioServerMsg, CancelWhy, ServerEvent, StopReason};
use cc_core::state::AcceptOutcome;
use cc_net::audio_ws::{AudioIn, connect_audio};
use cc_net::events::{EventsMsg, run_events};
use cc_net::rest::{NetError, Rest, accept_outcome};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use url::Url;

#[derive(Debug)]
enum Seen {
    Http {
        path: String,
        headers: HeaderMap,
        body: Value,
    },
    Text(String),
    Bin(Vec<u8>),
}

#[derive(Clone)]
struct Srv {
    seen: mpsc::UnboundedSender<Seen>,
}

fn bearer(h: &HeaderMap) -> String {
    h.get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_string()
}

async fn register(State(s): State<Srv>, h: HeaderMap, body: String) -> Response {
    let body: Value = serde_json::from_str(&body).unwrap();
    let _ = s.seen.send(Seen::Http {
        path: "register".into(),
        headers: h,
        body,
    });
    (
        StatusCode::CREATED,
        axum::Json(json!({"device_id":"d1","kind":"desktop","device_token":"tok123","name":"Laptop","vapid_public_key":"k","server_url":"http://x"})),
    )
        .into_response()
}

async fn unpair(State(s): State<Srv>, h: HeaderMap) -> Response {
    let _ = s.seen.send(Seen::Http {
        path: "unpair".into(),
        headers: h,
        body: Value::Null,
    });
    axum::Json(json!({"ok": true})).into_response()
}

async fn accept(State(s): State<Srv>, Path(id): Path<String>, h: HeaderMap) -> Response {
    let _ = s.seen.send(Seen::Http {
        path: format!("accept {id}"),
        headers: h,
        body: Value::Null,
    });
    match id.as_str() {
        "c409" => (
            StatusCode::CONFLICT,
            axum::Json(json!({"error":"anderswo"})),
        )
            .into_response(),
        "c410" => (StatusCode::GONE, axum::Json(json!({"error":"vorbei"}))).into_response(),
        _ => axum::Json(json!({"ok":true})).into_response(),
    }
}

async fn events(State(s): State<Srv>, h: HeaderMap, ws: WebSocketUpgrade) -> Response {
    let token = bearer(&h);
    if token == "bad" {
        return (StatusCode::UNAUTHORIZED, axum::Json(json!({"error":"x"}))).into_response();
    }
    ws.on_upgrade(move |mut sock: WebSocket| async move {
        if token == "close4003" {
            // Wie der echte Server: erst das hello abwarten, dann schließen.
            let _ = sock.recv().await;
            let _ = sock
                .send(WsMsg::Close(Some(CloseFrame {
                    code: 4003,
                    reason: "removed".into(),
                })))
                .await;
            return;
        }
        if token == "ringing" {
            let _ = sock
                .send(WsMsg::Text(
                    json!({"t":"call.ringing","call_id":"c1","reason":"Frage","expires_at":"2026-12-13T10:00:30Z"}).to_string(),
                ))
                .await;
            let _ = sock
                .send(WsMsg::Text(json!({"t":"surprise"}).to_string()))
                .await;
            let _ = sock
                .send(WsMsg::Text(
                    json!({"t":"call.cancelled","call_id":"c1","why":"answered_elsewhere"}).to_string(),
                ))
                .await;
        }
        while let Some(Ok(m)) = sock.recv().await {
            if let WsMsg::Text(t) = m {
                let _ = s.seen.send(Seen::Text(t));
            }
        }
    })
}

async fn audio(
    State(s): State<Srv>,
    Path(id): Path<String>,
    h: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    assert_eq!(bearer(&h), "tok");
    if id == "busy" {
        return (StatusCode::CONFLICT, "x").into_response();
    }
    if id == "stall" {
        return ws.on_upgrade(|sock: WebSocket| async move {
            // Liest nie: der Rückstau füllt die Warteschlange des Clients.
            let _keep = sock;
            tokio::time::sleep(Duration::from_secs(60)).await;
        });
    }
    if id == "gone" {
        return (StatusCode::GONE, "x").into_response();
    }
    ws.on_upgrade(move |mut sock: WebSocket| async move {
        let _ = sock
            .send(WsMsg::Text(
                json!({"t":"hello","codec":"opus","rate":48000}).to_string(),
            ))
            .await;
        let _ = sock.send(WsMsg::Binary(vec![9, 8, 7])).await;
        while let Some(Ok(m)) = sock.recv().await {
            match m {
                WsMsg::Text(t) => {
                    let _ = s.seen.send(Seen::Text(t));
                }
                WsMsg::Binary(b) => {
                    let _ = s.seen.send(Seen::Bin(b));
                }
                _ => {}
            }
        }
    })
}

async fn start() -> (Url, mpsc::UnboundedReceiver<Seen>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let app = Router::new()
        .route("/api/v1/devices/register", post(register))
        .route("/api/v1/devices/me", delete(unpair))
        .route("/api/v1/devices/me/calls/:id/accept", post(accept))
        .route("/api/v1/devices/me/events", get(events))
        .route("/api/v1/devices/me/calls/:id/audio", get(audio))
        .with_state(Srv { seen: tx });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (url, rx)
}

async fn next<T>(rx: &mut mpsc::Receiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("Zeitüberschreitung")
        .expect("Kanal zu")
}

async fn next_seen(rx: &mut mpsc::UnboundedReceiver<Seen>) -> Seen {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("Zeitüberschreitung")
        .expect("Kanal zu")
}

#[tokio::test]
async fn register_sends_kind_desktop() {
    let (base, mut seen) = start().await;
    let r = Rest::new(base, None)
        .register("ABC123", "Laptop")
        .await
        .unwrap();
    assert_eq!(r.device_id, "d1");
    assert_eq!(r.device_token, "tok123");
    let Seen::Http { body, headers, .. } = next_seen(&mut seen).await else {
        panic!()
    };
    assert_eq!(
        body,
        json!({"code":"ABC123","name":"Laptop","kind":"desktop"})
    );
    assert_eq!(headers["x-requested-with"], "claude-call");
}

#[tokio::test]
async fn unpair_deletes_me() {
    let (base, mut seen) = start().await;
    Rest::new(base, Some("tok".into())).unpair().await.unwrap();
    let Seen::Http { path, headers, .. } = next_seen(&mut seen).await else {
        panic!()
    };
    assert_eq!(path, "unpair");
    assert_eq!(headers["authorization"], "Bearer tok");
}

#[tokio::test]
async fn accept_409_maps_to_answered_elsewhere() {
    let (base, _seen) = start().await;
    let r = Rest::new(base, Some("t".into())).accept("c409").await;
    assert_eq!(r, Err(NetError::Conflict));
    assert_eq!(accept_outcome(r), AcceptOutcome::AnsweredElsewhere);
}

#[tokio::test]
async fn accept_410_maps_to_gone() {
    let (base, _seen) = start().await;
    let r = Rest::new(base, Some("t".into())).accept("c410").await;
    assert_eq!(r, Err(NetError::Gone));
    assert_eq!(accept_outcome(r), AcceptOutcome::Gone);
    assert_eq!(accept_outcome(Err(NetError::NotFound)), AcceptOutcome::Gone);
    assert_eq!(accept_outcome(Ok(())), AcceptOutcome::Ok);
}

#[tokio::test]
async fn rest_sends_bearer_header() {
    let (base, mut seen) = start().await;
    Rest::new(base, Some("secret".into()))
        .accept("c1")
        .await
        .unwrap();
    let Seen::Http { headers, path, .. } = next_seen(&mut seen).await else {
        panic!()
    };
    assert_eq!(path, "accept c1");
    assert_eq!(headers["authorization"], "Bearer secret");
    assert_eq!(headers["x-requested-with"], "claude-call");
}

#[tokio::test]
async fn events_sends_hello_then_presence() {
    let (base, mut seen) = start().await;
    let (_ptx, prx) = watch::channel((true, false));
    let (tx, mut rx) = mpsc::channel(16);
    tokio::spawn(run_events(base, "tok".into(), "0.1.0", prx, tx));
    assert_eq!(next(&mut rx).await, EventsMsg::Connected);
    let Seen::Text(h) = next_seen(&mut seen).await else {
        panic!()
    };
    let Seen::Text(p) = next_seen(&mut seen).await else {
        panic!()
    };
    let h: Value = serde_json::from_str(&h).unwrap();
    let p: Value = serde_json::from_str(&p).unwrap();
    assert_eq!(
        h,
        json!({"t":"hello","protocol":1,"client_version":"0.1.0"})
    );
    assert_eq!(p, json!({"t":"presence","active":true,"dnd":false}));
}

#[tokio::test]
async fn events_presence_changes_are_sent() {
    let (base, mut seen) = start().await;
    let (ptx, prx) = watch::channel((false, false));
    let (tx, mut rx) = mpsc::channel(16);
    tokio::spawn(run_events(base, "tok".into(), "0.1.0", prx, tx));
    assert_eq!(next(&mut rx).await, EventsMsg::Connected);
    next_seen(&mut seen).await;
    next_seen(&mut seen).await;
    ptx.send((true, true)).unwrap();
    let Seen::Text(p) = next_seen(&mut seen).await else {
        panic!()
    };
    let p: Value = serde_json::from_str(&p).unwrap();
    assert_eq!(p, json!({"t":"presence","active":true,"dnd":true}));
}

#[tokio::test]
async fn events_parses_ringing_and_cancelled() {
    let (base, _seen) = start().await;
    let (_ptx, prx) = watch::channel((true, false));
    let (tx, mut rx) = mpsc::channel(16);
    tokio::spawn(run_events(base, "ringing".into(), "0.1.0", prx, tx));
    assert_eq!(next(&mut rx).await, EventsMsg::Connected);
    let EventsMsg::Event(ServerEvent::Ringing {
        call_id, reason, ..
    }) = next(&mut rx).await
    else {
        panic!()
    };
    assert_eq!((call_id.as_str(), reason.as_str()), ("c1", "Frage"));
    // Unbekannte Events werden übersprungen.
    assert_eq!(
        next(&mut rx).await,
        EventsMsg::Event(ServerEvent::Cancelled {
            call_id: "c1".into(),
            why: CancelWhy::AnsweredElsewhere
        })
    );
}

#[tokio::test]
async fn events_close_4003_reports_removed() {
    let (base, _seen) = start().await;
    let (_ptx, prx) = watch::channel((true, false));
    let (tx, mut rx) = mpsc::channel(16);
    tokio::spawn(run_events(base, "close4003".into(), "0.1.0", prx, tx));
    assert_eq!(next(&mut rx).await, EventsMsg::Connected);
    assert_eq!(
        next(&mut rx).await,
        EventsMsg::Closed {
            stop: Some(StopReason::Removed)
        }
    );
}

#[tokio::test]
async fn events_upgrade_401_reports_unauthorized() {
    let (base, _seen) = start().await;
    let (_ptx, prx) = watch::channel((true, false));
    let (tx, mut rx) = mpsc::channel(16);
    run_events(base, "bad".into(), "0.1.0", prx, tx).await;
    assert_eq!(next(&mut rx).await, EventsMsg::Unauthorized);
}

#[tokio::test]
async fn audio_sends_hello_opus_and_frames() {
    let (base, mut seen) = start().await;
    let (tx, mut rx) = connect_audio(base, "tok".into(), "c1").await.unwrap();
    tx.send_frame(&[1, 2, 3]).unwrap();
    tx.send_mute(true).unwrap();
    tx.send_hangup().unwrap();
    let Seen::Text(h) = next_seen(&mut seen).await else {
        panic!()
    };
    assert_eq!(
        serde_json::from_str::<Value>(&h).unwrap(),
        json!({"t":"hello","codec":"opus"})
    );
    // Steuerung hat Vorrang vor Frames, die Reihenfolge der drei ist daher nicht fest.
    let mut texts = Vec::new();
    let mut bins = Vec::new();
    for _ in 0..3 {
        match next_seen(&mut seen).await {
            Seen::Text(t) => texts.push(serde_json::from_str::<Value>(&t).unwrap()),
            Seen::Bin(b) => bins.push(b),
            other => panic!("unerwartet: {other:?}"),
        }
    }
    assert_eq!(bins, vec![vec![1, 2, 3]]);
    assert!(texts.contains(&json!({"t":"mute","on":true})));
    assert!(texts.contains(&json!({"t":"hangup"})));
    assert_eq!(
        rx.recv().await,
        AudioIn::Msg(AudioServerMsg::Hello {
            codec: "opus".into(),
            rate: 48000
        })
    );
    assert_eq!(rx.recv().await, AudioIn::Frame(vec![9, 8, 7]));
}

#[tokio::test]
async fn audio_upgrade_409_is_conflict() {
    let (base, _seen) = start().await;
    let e = connect_audio(base.clone(), "tok".into(), "busy")
        .await
        .err();
    assert_eq!(e, Some(NetError::Conflict));
    let e = connect_audio(base, "tok".into(), "gone").await.err();
    assert_eq!(e, Some(NetError::Gone));
}

#[tokio::test(start_paused = true)]
async fn events_connect_timeout_reports_closed() {
    // Nimmt die Verbindung an, antwortet aber nie.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
    tokio::spawn(async move {
        let _held = l.accept().await;
        std::future::pending::<()>().await;
    });
    let (_ptx, prx) = watch::channel((true, false));
    let (tx, mut rx) = mpsc::channel(16);
    run_events(base, "tok".into(), "0.1.0", prx, tx).await;
    assert_eq!(rx.recv().await, Some(EventsMsg::Closed { stop: None }));
}

#[tokio::test(start_paused = true)]
async fn audio_connect_timeout_is_io_timeout() {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
    tokio::spawn(async move {
        let _held = l.accept().await;
        std::future::pending::<()>().await;
    });
    let e = connect_audio(base, "tok".into(), "c1").await.err();
    assert_eq!(e, Some(NetError::Io("timeout".into())));
}

#[tokio::test]
async fn hangup_not_dropped_when_frame_queue_full() {
    let (base, _seen) = start().await;
    let (tx, _rx) = connect_audio(base, "tok".into(), "stall").await.unwrap();
    let big = vec![0u8; 64 * 1024];
    let mut full = false;
    for _ in 0..20_000 {
        if tx.send_frame(&big).is_err() {
            full = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(full, "Warteschlange wurde nie voll");
    assert_eq!(tx.send_mute(true), Ok(()));
    assert_eq!(tx.send_hangup(), Ok(()));
}

#[tokio::test]
async fn rest_request_timeout_is_io_timeout() {
    // Nimmt die Anfrage an, antwortet aber nie.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = Url::parse(&format!("http://{}", l.local_addr().unwrap())).unwrap();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok(conn) = l.accept().await {
            held.push(conn);
        }
    });
    let rest = Rest::with_timeouts(
        base,
        Some("t".into()),
        Duration::from_millis(200),
        Duration::from_millis(200),
    );
    assert_eq!(rest.accept("c1").await, Err(NetError::Io("timeout".into())));
}

#[tokio::test(start_paused = true)]
async fn audio_reader_times_out_when_silent() {
    let (base, _seen) = start().await;
    // "stall" schickt nichts und liest nichts.
    let (_tx, mut rx) = connect_audio(base, "tok".into(), "stall").await.unwrap();
    assert_eq!(rx.recv().await, AudioIn::Closed);
}
