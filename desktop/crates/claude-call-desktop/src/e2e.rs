//! Ende-zu-Ende gegen den echten Go-Server. Läuft nur mit
//! `cargo test -p claude-call-desktop -- --ignored e2e_echo_bot --nocapture`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cc_audio::{FakeBackend, StreamInfo};
use cc_core::config::Config;
use cc_core::protocol::{Agent, Phase};
use cc_core::state::{CallView, Snapshot};
use serde_json::json;
use url::Url;

use crate::controller::{
    self, Command, ControlHandle, Controller, Creds, FakeAudio, HttpNet, Settings, UiSink,
};
use crate::dbus::ControlSink;
use crate::secrets::{FileStore, TokenStore};

const PASSWORD: &str = "devpassword123";
/// Das Testmaterial der STT: deutscher Satz, 22,05 kHz mono.
const WAV: &str = "data/models/sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8/test_wavs/de.wav";
const MIC_RATE: u32 = 22_050;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// Nimmt automatisch an und merkt sich die Schnappschüsse.
struct AutoAccept {
    ctl: ControlHandle,
    last: Arc<Mutex<Option<Snapshot>>>,
    /// Alle fertigen Zeilen der Mitschrift, auch nach dem Ende des Gesprächs.
    lines: Arc<Mutex<Vec<(String, String)>>>,
    /// Ein Wechsel zu `state listening` nach dem Gruß des Bots.
    listening_seen: Arc<AtomicBool>,
    phase: Mutex<Option<Phase>>,
}

impl UiSink for AutoAccept {
    fn snapshot(&self, s: &Snapshot) {
        if let CallView::InCall {
            transcript, phase, ..
        } = &s.call
        {
            let finals: Vec<_> = transcript
                .iter()
                .filter(|t| t.final_)
                .map(|t| (t.role.clone(), t.text.clone()))
                .collect();
            let mut lines = self.lines.lock().unwrap();
            if finals.len() > lines.len() {
                for l in &finals[lines.len()..] {
                    println!("Mitschrift {}: {}", l.0, l.1);
                }
                *lines = finals;
            }
            // Nur ein Wechsel zu „hört zu“ nach dem Gruß zählt; das Gespräch beginnt schon
            // mit `Listening`.
            let greeted = lines.iter().any(|(r, _)| r == "assistant");
            let prev = self.phase.lock().unwrap().replace(*phase);
            if greeted && *phase == Phase::Listening && prev.is_some_and(|p| p != Phase::Listening)
            {
                self.listening_seen.store(true, Ordering::SeqCst);
            }
        }
        *self.last.lock().unwrap() = Some(s.clone());
    }
    fn show_overlay(&self, _call_id: &str, _: &Agent, _reason: &str, _note: Option<&str>) {
        println!("Overlay: Anruf klingelt, nehme an");
        self.ctl.accept();
    }
    fn hide_overlay(&self) {}
    fn open_call_window(&self) {
        println!("Anruffenster offen");
    }
    fn notify_missed(&self, _: &str, _: &Agent, reason: &str) {
        println!("Verpasst: {reason}");
    }
    fn status(&self, text: &str) {
        println!("Status: {text}");
    }
}

async fn wait_until(what: &str, secs: u64, f: impl Fn() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while tokio::time::Instant::now() < deadline {
        if f() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    println!("Nicht erreicht: {what}");
    false
}

/// 16-Bit-PCM aus einer WAV-Datei, als f32.
fn read_wav(path: &Path) -> Vec<f32> {
    let b = std::fs::read(path).unwrap();
    let mut i = 12;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        if id == b"data" {
            return b[i + 8..(i + 8 + len).min(b.len())]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| f32::from(i16::from_le_bytes(*c)) / 32768.0)
                .collect();
        }
        i += 8 + len + (len & 1);
    }
    panic!("kein data-Block in {}", path.display());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn e2e_echo_bot() {
    let root = repo_root();
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("claude-call-server");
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
    let data = tmp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut cmd = tokio::process::Command::new(&bin);
    cmd.env("CLAUDE_CALL_ADDR", format!("127.0.0.1:{port}"))
        .env(
            "CLAUDE_CALL_PUBLIC_URL",
            base.as_str().trim_end_matches('/'),
        )
        .env("CLAUDE_CALL_DATA_DIR", &data)
        .env("CLAUDE_CALL_ADMIN_PASSWORD", PASSWORD)
        .env("CLAUDE_CALL_AUTO_DOWNLOAD", "false")
        .env("CLAUDE_CALL_MODELS_DIR", root.join("data/models"))
        .current_dir(&root)
        .kill_on_drop(true);
    let _server = cmd.spawn().expect("Server startet nicht");

    let http = reqwest::Client::new();
    let mut up = false;
    for _ in 0..200 {
        if let Ok(r) = http.get(format!("{base}api/v1/health")).send().await
            && r.status().is_success()
        {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(up, "Server wird nicht gesund");

    // Admin: Login und Kopplungscode.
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
    let code = pairing["code"].as_str().expect("Kopplungscode");

    // Koppeln wie `claude-call pair`, mit Token-Datei statt Schlüsselbund.
    let cfg_dir = tmp.path().join("config");
    let cfg_path = cfg_dir.join("config.toml");
    let store: Arc<dyn TokenStore> = Arc::new(FileStore::new(&cfg_dir));
    controller::pair(
        base.as_str(),
        code,
        "E2E-Desktop",
        Arc::clone(&store),
        &cfg_path,
    )
    .await
    .expect("pair");
    let cfg = Config::load(&cfg_path).unwrap();
    assert_eq!(
        cfg.server_url.as_deref(),
        Some(base.as_str().trim_end_matches('/'))
    );
    let token = store.get().unwrap().expect("Token gespeichert");

    // Controller mit Fake-Geräten.
    let (inlets, ports) = controller::channels();
    let last = Arc::new(Mutex::new(None));
    let lines = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let transcript = || lines.lock().unwrap().clone();
    let listening_seen = Arc::new(AtomicBool::new(false));
    let ui = AutoAccept {
        ctl: (*inlets.control).clone(),
        last: Arc::clone(&last),
        lines: Arc::clone(&lines),
        listening_seen: Arc::clone(&listening_seen),
        phase: Mutex::new(None),
    };
    let mic = StreamInfo {
        rate: MIC_RATE,
        channels: 1,
    };
    let speaker = StreamInfo {
        rate: 48_000,
        channels: 1,
    };
    let dev = FakeBackend::new(mic, speaker);
    let audio = Arc::new(FakeAudio {
        call: dev.clone(),
        ringtone: FakeBackend::new(speaker, speaker),
    });
    let net = Arc::new(HttpNet::new(base.clone(), token));
    let ctl = Controller::new(
        Settings {
            ringtone_volume: 0.5,
            ..Settings::default()
        },
        Creds::Ready(net),
        audio,
        Box::new(ui),
        ports,
    );
    let control = Arc::clone(&inlets.control);
    let task = tokio::spawn(ctl.run());
    let mut status = control.status_watch();
    tokio::time::timeout(
        Duration::from_secs(20),
        status.wait_for(|s| s == "Verbunden"),
    )
    .await
    .expect("nicht verbunden")
    .unwrap();
    // Dem Server einen Moment für die Presence geben.
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Lautsprecher und Mikrofon im Takt von 20 ms: Stille, bis `speak` gesetzt wird.
    let speech = read_wav(&root.join(WAV));
    let speak = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let feeder = {
        let (dev, speak, stop) = (dev.clone(), Arc::clone(&speak), Arc::clone(&stop));
        std::thread::spawn(move || {
            let chunk = MIC_RATE as usize / 50;
            let silence = vec![0.0f32; chunk];
            let mut pos = 0usize;
            while !stop.load(Ordering::SeqCst) {
                dev.pull_output(960);
                if speak.load(Ordering::SeqCst) && pos < speech.len() {
                    let end = (pos + chunk).min(speech.len());
                    dev.feed_input(&speech[pos..end]);
                    pos = end;
                } else {
                    dev.feed_input(&silence);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        })
    };

    control.send(Command::TestCall);
    assert!(
        wait_until("Gespräch", 30, || matches!(
            &*last.lock().unwrap(),
            Some(Snapshot {
                call: CallView::InCall { .. },
                ..
            })
        ))
        .await,
        "Gespräch kam nicht zustande"
    );
    let greeted = wait_until("Gruß des Echo-Bots", 90, || {
        transcript().iter().any(|(r, _)| r == "assistant")
    })
    .await;
    println!("Mitschrift nach dem Gruß: {:?}", transcript());
    assert!(greeted, "kein transcript mit der Rolle assistant");

    // Sprache ins Fake-Mikrofon.
    speak.store(true, Ordering::SeqCst);
    // Der Bot wiederholt den Satz („Du hast gesagt …“) oder legt auf, wenn darin ein
    // Abschiedswort vorkommt. Beides heißt: die Sprache kam an und wurde verstanden.
    let understood = wait_until("Antwort auf die Sprache", 45, || {
        transcript().iter().any(|(r, _)| r == "user") && transcript().len() >= 3
    })
    .await;
    println!("Mitschrift: {:?}", transcript());
    println!(
        "state listening nach dem Gruß: {}",
        listening_seen.load(Ordering::SeqCst)
    );
    if !understood {
        assert!(
            listening_seen.load(Ordering::SeqCst),
            "weder Antwort noch state listening"
        );
    }

    control.hangup();
    tokio::time::timeout(
        Duration::from_secs(10),
        status.wait_for(|s| s == "Verbunden"),
    )
    .await
    .expect("Gespräch endet nicht")
    .unwrap();
    assert!(
        wait_until("Geräte zu", 5, || !dev.is_input_open()).await,
        "Pipeline läuft noch"
    );
    stop.store(true, Ordering::SeqCst);
    feeder.join().unwrap();
    control.send(Command::Quit);
    tokio::time::timeout(Duration::from_secs(5), task)
        .await
        .expect("Controller hält nicht an")
        .unwrap();
    println!("verstanden: {understood}");
}
