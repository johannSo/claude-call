//! Gegenprobe mit dem echten Go-Server. Läuft nur mit
//! `cargo test -p cc-net -- --ignored live_against_go_server`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use cc_core::protocol::{AudioServerMsg, ServerEvent};
use cc_net::audio_ws::{AudioIn, connect_audio};
use cc_net::events::{EventsMsg, run_events};
use cc_net::rest::Rest;
use serde_json::json;
use tokio::sync::{mpsc, watch};
use url::Url;

const PASSWORD: &str = "devpassword123";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

async fn next<T>(rx: &mut mpsc::Receiver<T>, what: &str) -> T {
    tokio::time::timeout(Duration::from_secs(20), rx.recv())
        .await
        .unwrap_or_else(|_| panic!("Zeitüberschreitung: {what}"))
        .unwrap_or_else(|| panic!("Kanal zu: {what}"))
}

#[tokio::test]
#[ignore]
async fn live_against_go_server() {
    let root = repo_root();
    let tmp =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("live-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let bin = tmp.join("claude-call");
    let st = tokio::process::Command::new("go")
        .args(["build", "-o"])
        .arg(&bin)
        .arg("./cmd/claude-call")
        .current_dir(&root)
        .status()
        .await
        .expect("go build startet nicht");
    assert!(st.success(), "go build fehlgeschlagen");

    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let base = Url::parse(&format!("http://127.0.0.1:{port}")).unwrap();
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.env("CLAUDE_CALL_ADDR", format!("127.0.0.1:{port}"))
        .env(
            "CLAUDE_CALL_PUBLIC_URL",
            base.as_str().trim_end_matches('/'),
        )
        .env("CLAUDE_CALL_DATA_DIR", &tmp)
        .env("CLAUDE_CALL_ADMIN_PASSWORD", PASSWORD)
        .env("CLAUDE_CALL_AUTO_DOWNLOAD", "false")
        .current_dir(&root)
        .kill_on_drop(true);
    let models = root.join("data/models");
    if models.exists() {
        cmd.env("CLAUDE_CALL_MODELS_DIR", &models);
    }
    let _server = cmd.spawn().expect("Server startet nicht");

    let http = reqwest::Client::new();
    let mut up = false;
    for _ in 0..100 {
        if let Ok(r) = http.get(format!("{base}api/v1/health")).send().await
            && r.status().is_success()
        {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(up, "Server wird nicht gesund");

    // Admin: Login, Kopplungscode.
    let login = http
        .post(format!("{base}api/v1/auth/login"))
        .header("X-Requested-With", "claude-call")
        .json(&json!({"password": PASSWORD}))
        .send()
        .await
        .unwrap();
    assert!(login.status().is_success(), "Login: {}", login.status());
    let cookie = login
        .headers()
        .get("set-cookie")
        .expect("Session-Cookie")
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let pairing: serde_json::Value = http
        .post(format!("{base}api/v1/pairing"))
        .header("X-Requested-With", "claude-call")
        .header("Cookie", &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let code = pairing["code"].as_str().expect("Kopplungscode").to_string();

    // Kopplung und Geräteabfrage.
    let reg = Rest::new(base.clone(), None)
        .register(&code, "Live-Test-Desktop")
        .await
        .expect("register");
    let rest = Rest::new(base.clone(), Some(reg.device_token.clone()));
    let me = rest.me().await.expect("me");
    assert_eq!(
        (me.id.as_str(), me.kind.as_str()),
        (reg.device_id.as_str(), "desktop")
    );
    assert!(rest.calls(10).await.expect("calls").is_empty());

    // Event-WebSocket, aktiv.
    let (_ptx, prx) = watch::channel((true, false));
    let (tx, mut rx) = mpsc::channel(32);
    tokio::spawn(run_events(
        base.clone(),
        reg.device_token.clone(),
        "0.1.0-test",
        prx,
        tx,
    ));
    assert_eq!(next(&mut rx, "Connected").await, EventsMsg::Connected);
    // Dem Server einen Moment geben, die presence zu verarbeiten.
    tokio::time::sleep(Duration::from_millis(300)).await;

    rest.test_call().await.expect("test_call");
    let call_id = loop {
        match next(&mut rx, "call.ringing").await {
            EventsMsg::Event(ServerEvent::Ringing { call_id, .. }) => break call_id,
            EventsMsg::Event(_) => continue,
            other => panic!("unerwartet: {other:?}"),
        }
    };

    rest.accept(&call_id).await.expect("accept");
    let (_atx, mut arx) = connect_audio(base.clone(), reg.device_token.clone(), &call_id)
        .await
        .expect("connect_audio");
    let hello = loop {
        let m = tokio::time::timeout(Duration::from_secs(20), arx.recv())
            .await
            .expect("Zeitüberschreitung: Audio-hello");
        match m {
            AudioIn::Msg(AudioServerMsg::Hello { codec, rate }) => break (codec, rate),
            AudioIn::Closed => panic!("Audio vor hello geschlossen"),
            _ => continue,
        }
    };
    assert_eq!(hello.0, "opus");
    println!("Server-hello: {hello:?}");

    rest.hangup(&call_id).await.ok();
    let _ = std::fs::remove_dir_all(&tmp);
}
