# Claude Call Desktop – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Ziel:** Eine Linux-Desktop-App, die bei einem Claude-Anruf oben rechts ein Overlay zeigt, Gespräche über Laptop-Mikrofon und -Lautsprecher mit Echo-Unterdrückung führt und im Tray lebt.

**Architektur:** Eigener Cargo-Workspace `desktop/` mit vier Crates:
- `cc-core`: Zustände, Protokoll und Regeln, ohne Ein- und Ausgabe.
- `cc-net`: REST, Event-WebSocket und Audio-WebSocket.
- `cc-audio`: Opus, Resampling, Echo-Unterdrückung, Jitter-Buffer und Geräte.
- `claude-call-desktop`: Binary mit Rune-Oberfläche, Tray, D-Bus, CLI und Systemintegration.

Die Oberfläche bekommt nur Schnappschüsse des Zustands. Die ganze Logik liegt in `cc-core` und einem Controller, der mit Tokio in einem eigenen Thread läuft.

**Technik:** Rust (Toolchain 1.99.1, Edition 2024), Rune `d538fd2b95c5a71a66e140573a128b0529ec21d1`, Tokio, `tokio-tungstenite` (rustls), `reqwest` (rustls), `serde`, `zbus` 5, `cpal`, `rubato`, `opus`, `webrtc-audio-processing` (gegen das Systempaket `webrtc-audio-processing-1` 1.3), `wayland-client`/`wayland-protocols`, `oo7` oder `secret-service` für den Schlüsselbund, `clap`, `tracing` + `tracing-journald`.

**Spec:** `docs/superpowers/specs/2026-12-13-desktop-app-design.md`. Wichtig sind die Abschnitte „Desktop-App“, „Vereinbarungen aus Schritt 2 für den Desktop-Client“ und der Ablauf in Schritt 3 bis 5. Die Rune-Muster stehen in `docs/superpowers/spikes/2026-12-13-rune/` (`FINDINGS.md`, `src/main.rs`, `src/idle.rs`, `Cargo.toml`).

## Globale Vorgaben

- Workspace `desktop/` mit eigener `Cargo.toml`, `rust-toolchain.toml` (`channel = "1.99.1"`) und festem `Cargo.lock`. Rune über Git mit `rev = "d538fd2b95c5a71a66e140573a128b0529ec21d1"`, die `[patch.crates-io]`-Liste aus `docs/superpowers/spikes/2026-12-13-rune/Cargo.toml` übernehmen.
- Bauen mit `CARGO_TARGET_DIR=/home/joni/.cache/claude-call-desktop-target`, dort liegen die Abhängigkeiten schon kompiliert.
- Die Binärdatei heißt `claude-call`. App-ID, D-Bus-Name und Name der `.desktop`-Datei: `dev.claudecall.Desktop`. Objektpfad `/dev/claudecall/Desktop`, Interface `dev.claudecall.Desktop1`. Der Name aus der Spec, `dev.claude-call.Desktop`, geht nicht als Interface-Name, weil D-Bus dort keine Bindestriche erlaubt.
- Server-Protokoll:
  - Geräteart `desktop`.
  - Event-WebSocket `GET /api/v1/devices/me/events`, nur mit `Authorization: Bearer`. Zuerst `{"t":"hello","protocol":1,"client_version":…}`, direkt danach `{"t":"presence","active":bool,"dnd":bool}`.
  - Events `call.ringing {call_id, reason, expires_at}` und `call.cancelled {call_id, why}`.
  - Close-Codes: `4000` (ersetzt, nicht neu verbinden), `4001` (Protokoll), `4003` (entfernt), `1008` (kein `hello`). `401` heißt „Nicht gekoppelt“, dann nicht neu verbinden.
  - Annehmen per `POST /api/v1/devices/me/calls/{id}/accept`: `200`, `409` (anderswo angenommen), `404`/`410` (vorbei).
  - Audio `GET /api/v1/devices/me/calls/{id}/audio`, erst nach `200`. Erstes Paket `{"t":"hello","codec":"opus"}`. Opus mit 48 kHz mono und 20-ms-Frames in beide Richtungen. Steuerung vom Client: `mute {on}`, `hangup`, `ping`. Vom Server: `hello`, `state {s}`, `utt_start {text}`, `utt_end`, `transcript {role,text,final,interrupted}`, `stop_playback`, `bye {reason}`, `pong`.
- Vereinbarungen aus Schritt 2:
  - `call.ringing` wird über `call_id` abgeglichen.
  - `call.cancelled` für einen Anruf, der hier nicht klingelt, wird ignoriert.
  - Beim Neuverbinden wird der lokale Klingelzustand verworfen.
  - `expires_at` gilt immer.
- Overlay:
  - Layer-Shell auf der Ebene `Top`, Kante oben und Ausrichtung rechts (`edge(Top).align(End)`), Rand 12.
  - Direkt nach `show()` folgt `request_keys()`.
  - Enter nimmt an, aber erst 500 ms nach dem Erscheinen. Esc lehnt ab.
  - Nach „anderswo angenommen“ steht „Auf anderem Gerät angenommen“ noch 2 s da.
- Aktivität:
  - Standard-Idle-Timeout 120 s, einstellbar, über `ext-idle-notify-v1` (`get_input_idle_notification`).
  - „Nicht stören“ ist die Property `Inhibited` von `org.freedesktop.Notifications`. Fehlt sie, gilt `dnd = false`.
  - Bei logind `PrepareForSleep(true)` wird die Verbindung bewusst getrennt.
- Konfiguration in `~/.config/claude-call/config.toml`: `server_url`, `idle_timeout_secs = 120`, `ringtone_volume = 0.8` (0..1), `device_name`.
- Das Token liegt im Secret Service unter den Attributen `{"application": "claude-call", "server": <server_url>}`.
  - Ist der Schlüsselbund gesperrt, zeigt der Tray „Schlüsselbund gesperrt“, und die App versucht es alle 30 s wieder.
  - Fehlt der Secret Service, liegt das Token in `~/.config/claude-call/token` mit Rechten `0600`, und das Log bekommt eine Warnung.
- Texte in der Oberfläche auf Deutsch, Beispiele: „Claude ruft an“, „Annehmen“, „Ablehnen“, „Auf anderem Gerät angenommen“, „Verpasster Anruf“, „Verlauf öffnen“, „Nicht gekoppelt“, „Schlüsselbund gesperrt“, „Testanruf“, „Letzte Anrufe“, „Einstellungen“, „Beenden“, „Stumm“, „Auflegen“.
- Commits auf Deutsch, ohne KI-Hinweis. Gebaut wird auf dem Branch `desktop-app`.
- Prüfung vor jedem Commit:
  - `cargo fmt --check`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo test --workspace` (in `desktop/`)

## Review-Fokus

1. **Enter, das gerade getippt wird.** Ein Enter innerhalb von 500 ms nach dem Erscheinen des Overlays darf den Anruf nicht annehmen. Test: `enter_guard_blocks_early_enter` in Task 1.
2. **Annehmen und Absage kreuzen sich.** Kommt beim Annehmen `409` oder vorher ein `call.cancelled`, darf kein Audio starten, und das Overlay zeigt „Auf anderem Gerät angenommen“. Test: `accept_conflict_shows_elsewhere` in Task 1 und `accept_409_maps_to_answered_elsewhere` in Task 2.
3. **Neuverbinden nach dem Ruhezustand.** Nach dem Aufwachen verbindet sich die App innerhalb von 5 s neu, und ein alter Klingelzustand verschwindet. Test: `wake_reconnects_immediately` in Task 1 und `reconnect_drops_ringing` in Task 1.
4. **Audiogerät verschwindet mitten im Gespräch** (Bluetooth trennt). Der Stream wird mit dem neuen Standardgerät geöffnet, das Gespräch läuft weiter. Test: `stream_error_triggers_reopen` in Task 5.
5. **Ohne Secret Service oder mit gesperrtem Schlüsselbund.** Die App startet trotzdem, die Token-Datei hat `0600`, und der Status lautet „Schlüsselbund gesperrt“. Tests: `file_store_has_0600` und `locked_keyring_status` in Task 6.

---

### Task 1: Workspace und `cc-core` – Protokoll, Zustände, Regeln

**Dateien:**
- Neu: `desktop/Cargo.toml` (Workspace mit allen vier Crates; nur `cc-core` wird hier angelegt, die anderen erst in ihren Tasks), `desktop/rust-toolchain.toml`, `desktop/.gitignore` (`target/`), `desktop/crates/cc-core/{Cargo.toml,src/lib.rs,src/protocol.rs,src/state.rs,src/backoff.rs,src/config.rs}`

**Schnittstellen (erzeugt):**
- `protocol.rs`:
  - `enum ServerEvent { Ringing { call_id: String, reason: String, expires_at: DateTime<Utc> }, Cancelled { call_id: String, why: CancelWhy }, Unknown }`, serde mit `tag = "t"`, `rename = "call.ringing"` usw.
  - `enum CancelWhy { AnsweredElsewhere, Declined, CallerHungUp, Timeout, Other(String) }`
  - `fn hello(client_version: &str) -> String` und `fn presence(active: bool, dnd: bool) -> String`
  - `enum AudioServerMsg { Hello{codec, rate}, State(Phase), UttStart(String), UttEnd, Transcript{role, text, final_, interrupted}, StopPlayback, Bye(String), Pong, Unknown }`
  - `enum Phase { Speaking, Listening, Thinking }`
  - `fn audio_hello() -> String`, `fn audio_mute(on: bool) -> String`, `AUDIO_HANGUP`, `AUDIO_PING`
  - `enum CloseAction { Reconnect, Stop(StopReason) }` mit `StopReason { Replaced, BadProtocol, Removed }`
  - `fn close_action(code: u16) -> CloseAction`: 4000 → `Replaced`, 4001 → `BadProtocol`, 4003 → `Removed`, alles andere → `Reconnect`.
  - REST-Typen `CallRecord` und `CallDetail` mit `TranscriptLine` wie im Server: `id, source, client_name?, reason, status, end_reason?, created_at, answered_at?, ended_at?, answered_by?, answered_by_name?, device_name?`.
- `state.rs`: eine reine Zustandsmaschine `Machine` mit `fn handle(&mut self, input: Input, now: Instant) -> Vec<Effect>`.
  - `Input`:
    - `Connected`, `Disconnected { stop: Option<StopReason> }`, `Unauthorized`
    - `Event(ServerEvent)`, `Presence { active: bool, dnd: bool }`
    - `UserAccept { via_key: bool }`, `UserDecline`, `UserHangup`, `UserMute(bool)`
    - `AcceptResult(AcceptOutcome)`, `AudioMsg(AudioServerMsg)`, `AudioClosed`
    - `Tick`, `Sleep`, `Wake`
  - `AcceptOutcome { Ok, AnsweredElsewhere, Gone, Failed(String) }`
  - `Effect`:
    - `ShowOverlay`, `HideOverlay`, `StartRingtone`, `StopRingtone`
    - `SendAccept(call_id)`, `SendDecline(call_id)`, `StartAudio(call_id)`, `StopAudio`, `SendHangup`, `SendMute(bool)`, `SendPresence { active, dnd }`
    - `NotifyMissed { call_id, reason }`, `OpenCallWindow`, `Connect`, `Disconnect`
  - `Machine::snapshot() -> Snapshot`. `Snapshot` enthält:
    - `conn: ConnState` mit `Unpaired | Connecting | Connected | Backoff { retry_in } | Unauthorized | Removed | Replaced`
    - `call: CallView` mit `Idle | Ringing { call_id, reason, note: Option<&'static str> } | Connecting | InCall { phase, transcript, started, muted } | Ended { text }`
    - `presence`
- `backoff.rs`: `struct Backoff`. `next(&mut self, rng: f64) -> Duration` beginnt bei 1 s, verdoppelt bis 60 s und streut ±20 %. `reset()`.
- `config.rs`: `struct Config { server_url: Option<String>, idle_timeout_secs: u64, ringtone_volume: f32, device_name: String }` mit Standardwerten aus den Globalen Vorgaben. Dazu `load(path)` und `save(path)` (TOML) und `default_path()` (`$XDG_CONFIG_HOME/claude-call/config.toml`).

**Regeln der Zustandsmaschine (durch die Tests festgelegt):**
- `Ringing`-Event in `Idle`: Effekte `ShowOverlay` und `StartRingtone`, Zeitpunkt des Anzeigens wird gemerkt.
- Dieselbe `call_id` noch einmal: keine Effekte.
- Eine andere `call_id` während `InCall`: wird ignoriert.
- Ist `expires_at` vorbei (`Tick`): `HideOverlay`, `StopRingtone`, `NotifyMissed`.
- `Cancelled` für den klingelnden Anruf:
  - `why = AnsweredElsewhere`: `StopRingtone`, Hinweis „Auf anderem Gerät angenommen“, `HideOverlay` nach 2 s (über `Tick`), keine Verpasst-Meldung.
  - `Timeout`: `NotifyMissed`.
  - `Declined` oder `CallerHungUp`: sofort `HideOverlay`, keine Verpasst-Meldung.
- `Cancelled` für einen anderen Anruf: wird ignoriert.
- `UserAccept { via_key: true }` weniger als 500 ms nach dem Anzeigen: wird ignoriert.
- `UserAccept` sonst: `SendAccept`, `StopRingtone`, Zustand `Connecting`.
  - `AcceptResult(Ok)` → `StartAudio`, `HideOverlay`, `OpenCallWindow`.
  - `AnsweredElsewhere` → Hinweis wie oben.
  - `Gone` → `HideOverlay`.
- `UserDecline` beim Klingeln: `SendDecline`, `HideOverlay`, `StopRingtone`.
- Im Gespräch:
  - `UserHangup` → `SendHangup`, `StopAudio`.
  - `AudioMsg(Bye)` oder `AudioClosed` → `Ended` mit Text aus dem Grund.
  - `State` und `Transcript` aktualisieren `InCall`.
- `Disconnected` beim Klingeln: Klingelzustand verwerfen (`HideOverlay`, `StopRingtone`).
- `Disconnected` ohne `stop`: `Backoff`. Mit `stop`: `Removed`, `Replaced` oder `Unauthorized`, ohne `Connect`.
- `Connected`: `SendPresence` mit dem letzten Stand, Backoff zurücksetzen.
- `Presence` geändert und verbunden: `SendPresence`.
- `Sleep`: `Disconnect`.
- `Wake`: sofort `Connect`, ohne Backoff.

- [ ] **Schritt 1: Fehlschlagende Tests** in den Modulen:
  - `protocol`: Parsen der beiden Events aus den echten JSON-Beispielen in den Globalen Vorgaben; `close_action` für 4000/4001/4003/1006; Parsen aller `AudioServerMsg`.
  - `state`, je eine Regel pro Test:
    - `ringing_shows_overlay_once`, `duplicate_ringing_no_effects`, `expiry_notifies_missed`
    - `cancel_elsewhere_shows_note_then_hides`, `cancel_other_call_ignored`
    - `enter_guard_blocks_early_enter`, `click_accept_allowed_early`
    - `accept_ok_starts_audio`, `accept_conflict_shows_elsewhere`, `decline_sends_and_hides`, `hangup_stops_audio`
    - `reconnect_drops_ringing`, `stop_codes_do_not_reconnect`, `connected_sends_presence`, `wake_reconnects_immediately`, `ringing_ignored_in_call`
  - `backoff`: wächst 1→2→4…→60, bleibt bei 60, streut höchstens ±20 %, `reset` beginnt wieder bei 1 s.
  - `config`: Standardwerte, Hin- und Rückweg über TOML.
- [ ] **Schritt 2:** `cd desktop && cargo test -p cc-core` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4:** `cargo test -p cc-core`, `cargo clippy` und `cargo fmt --check` → grün.
- [ ] **Schritt 5: Commit** `Desktop: Workspace und Kern mit Protokoll und Zuständen`

### Task 2: `cc-net` – REST, Event-WebSocket, Audio-WebSocket

**Dateien:** Neu `desktop/crates/cc-net/{Cargo.toml,src/lib.rs,src/rest.rs,src/events.rs,src/audio_ws.rs}` und Tests in `desktop/crates/cc-net/tests/`

**Schnittstellen (erzeugt):**
- `rest.rs`:
  - `struct Rest { base: Url, token: Option<String> }`
  - `async fn register(&self, code: &str, name: &str) -> Result<Registered, NetError>`, sendet `kind: "desktop"` und liefert `device_id` und `device_token`.
  - `async fn me(&self) -> Result<Device, NetError>`
  - `async fn accept(&self, id) -> Result<(), NetError>`, `decline(id)`, `hangup(id)`, `test_call()`
  - `async fn calls(&self, limit: u32) -> Result<Vec<CallRecord>, NetError>`, `call(id) -> CallDetail`
  - `enum NetError { Unauthorized, Conflict, Gone, NotFound, Http(u16, String), Io(String) }`
  - `fn accept_outcome(r: Result<(), NetError>) -> AcceptOutcome`: `Conflict` → `AnsweredElsewhere`, `Gone`/`NotFound` → `Gone`.
- `events.rs`:
  - `async fn run_events(base: Url, token: String, client_version: &str, presence: watch::Receiver<(bool, bool)>, out: mpsc::Sender<EventsMsg>)` hält eine Verbindung: Header-Auth, `hello`, sofort `presence`, jede Änderung von `presence` verschicken, Events lesen.
  - `enum EventsMsg { Connected, Event(ServerEvent), Closed { stop: Option<StopReason> }, Unauthorized }`. `401` beim Upgrade wird zu `Unauthorized`.
  - Das Neuverbinden steuert der Controller (Task 7) mit `Backoff`. Diese Funktion kehrt nach einer Verbindung zurück.
- `audio_ws.rs`:
  - `async fn connect_audio(base, token, call_id) -> Result<(AudioTx, AudioRx), NetError>` schickt `hello` und liefert Opus-Frames und Steuernachrichten getrennt.
  - `AudioTx::send_frame(&[u8])`, `send_mute(bool)`, `send_hangup()`
  - `AudioRx` gibt `enum AudioIn { Frame(Vec<u8>), Msg(AudioServerMsg), Closed }` aus.
  - Ein Upgrade mit `409`/`410`/`404` ergibt `NetError::Conflict`/`Gone`/`NotFound`.
- TLS über rustls mit den nativen Zertifikaten (`rustls-native-certs`). `http://` und `ws://` müssen funktionieren, weil der Server im Heimnetz über `http://192.168.x.y:8080` läuft.

- [ ] **Schritt 1: Fehlschlagende Tests** gegen einen kleinen Testserver in `tests/` (`axum` oder `tokio-tungstenite` als Dev-Abhängigkeit):
  - `register_sends_kind_desktop`
  - `accept_409_maps_to_answered_elsewhere`
  - `accept_410_maps_to_gone`
  - `rest_sends_bearer_header`
  - `events_sends_hello_then_presence` (Reihenfolge und JSON-Felder)
  - `events_presence_changes_are_sent`
  - `events_parses_ringing_and_cancelled`
  - `events_close_4003_reports_removed`
  - `events_upgrade_401_reports_unauthorized`
  - `audio_sends_hello_opus_and_frames`
  - `audio_upgrade_409_is_conflict`
- [ ] **Schritt 2:** `cargo test -p cc-net` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4: Gegenprobe mit dem echten Go-Server**, als Test mit `#[ignore]` und dem Namen `live_against_go_server`.
  - Den Server in `../` mit `go build ./cmd/claude-call` bauen und auf einem freien Port starten. Dazu `CLAUDE_CALL_ADMIN_PASSWORD=devpassword123`, `CLAUDE_CALL_AUTO_DOWNLOAD=false`, Datenverzeichnis im Temp-Ordner und `CLAUDE_CALL_MODELS_DIR` auf `../data/models`, wenn vorhanden.
  - Per Admin-API einen Kopplungscode holen, `register`, Event-WebSocket, `presence active=true`.
  - Ein Testanruf über `POST /api/v1/devices/me/test-call` → `call.ringing` kommt an.
  - `accept` → `200`, dann `connect_audio` → `hello` vom Server.
  - Ausführen mit `cargo test -p cc-net -- --ignored live_against_go_server`.
- [ ] **Schritt 5:** `cargo test -p cc-net`, `cargo clippy` und `cargo fmt --check` → grün.
- [ ] **Schritt 6: Commit** `Desktop: Netzwerk – REST, Event- und Audio-WebSocket`

### Task 3: `cc-audio` – Opus, Resampling, Jitter-Buffer

**Dateien:** Neu `desktop/crates/cc-audio/{Cargo.toml,src/lib.rs,src/codec.rs,src/resample.rs,src/jitter.rs}`

**Schnittstellen (erzeugt):**
- `codec.rs`:
  - `const RATE: u32 = 48_000`, `const FRAME: usize = 960` (20 ms)
  - `struct Encoder` mit `encode(&mut self, pcm: &[f32; FRAME]) -> Vec<u8>`, Anwendung VoIP, 24 kbit/s
  - `struct Decoder` mit `decode(&mut self, pkt: &[u8]) -> Vec<f32>` und `conceal(&mut self) -> Vec<f32>` (Opus-PLC, 960 Samples)
- `resample.rs`: `struct Resampler::new(from: u32, to: u32, channels_in: usize)` mischt auf Mono herunter. `process(&mut self, input: &[f32]) -> Vec<f32>` arbeitet mit Daten beliebiger Länge und puffert intern (rubato, FFT- oder Sinc-Variante).
- `jitter.rs`: `struct JitterBuffer::new(target_ms: u32 = 60, max_ms: u32 = 120)`
  - `push(seq: u64, pkt: Vec<u8>)`: Sequenznummern vergibt der Empfang fortlaufend, weil das Protokoll keine hat. TCP liefert in Reihenfolge, Lücken entstehen also nur, wenn der Puffer leerläuft.
  - `pop(&mut self) -> Popped` mit `Popped { Packet(Vec<u8>) | Conceal | Silence }`
  - Verhalten: Vor dem ersten Abspielen wird bis `target_ms` gefüllt, das ist das Vorpuffern. Läuft der Puffer leer, kommt bis zu 3-mal `Conceal`, danach `Silence`, und das Vorpuffern beginnt neu. Steigt der Füllstand über `max_ms`, werden die ältesten Pakete verworfen.
  - `stop_playback()` leert den Puffer. Das gehört zur Server-Nachricht `stop_playback`.

- [ ] **Schritt 1: Fehlschlagende Tests:**
  - `opus_roundtrip_keeps_tone`: ein 440-Hz-Ton geht durch Encoder und Decoder, danach hat er mehr als 50 % der Energie, und die dominante Frequenz liegt bei 440 Hz ± 20 Hz.
  - `conceal_returns_full_frame`
  - `resample_44100_stereo_to_48000_mono_length`: Länge stimmt auf ±1 % über eine Sekunde.
  - `jitter_prebuffers_to_target`, `jitter_conceals_then_silence`, `jitter_drops_oldest_over_max`, `jitter_stop_playback_clears`
- [ ] **Schritt 2:** `cargo test -p cc-audio` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.** `opus` (oder `audiopus`) gegen das System-`libopus` linken.
- [ ] **Schritt 4:** grün, dazu `cargo clippy` und `cargo fmt --check`.
- [ ] **Schritt 5: Commit** `Desktop: Audio-Grundlagen – Opus, Resampling, Jitter-Buffer`

### Task 4: `cc-audio` – Echo-Unterdrückung

**Dateien:** Neu `desktop/crates/cc-audio/src/apm.rs`

**Schnittstellen (erzeugt):**
- `struct Apm::new(rate: u32 = 48_000) -> Result<Apm, AudioError>` mit Echo-Unterdrückung, Rauschunterdrückung (mittel), automatischer Lautstärkeregelung und Hochpassfilter.
- `fn process_render(&mut self, frame10ms: &mut [f32; 480])`: Claudes Stimme, bevor sie zum Lautsprecher geht.
- `fn process_capture(&mut self, frame10ms: &mut [f32; 480])`: Mikrofon, wird in-place bereinigt.
- `fn set_delay_ms(&mut self, ms: i32)` als Hinweis auf die Latenz zwischen Ausgabe und Aufnahme.
- Gelinkt wird dynamisch gegen `webrtc-audio-processing-1` (pkg-config, Systempaket 1.3).
  - Passt das Crate `webrtc-audio-processing` nicht zu dieser Version, wird ein eigenes, schlankes FFI-Binding (`build.rs` mit pkg-config und `cc` für einen C++-Shim) gebaut. Es kapselt nur `AudioProcessing::Create`, `ApplyConfig`, `ProcessStream` und `ProcessReverseStream`.
  - Die Entscheidung kommt mit Begründung in den Bericht.

- [ ] **Schritt 1: Fehlschlagender Test** `aec_reduces_synthetic_echo`:
  - Render ist 3 s Rauschen oder Sprache (aus einer festen Pseudo-Zufallsfolge).
  - Capture ist dasselbe Signal 40 ms verzögert und mit 0,5 gedämpft, plus leises Rauschen.
  - Nach der Einschwingzeit (ab Sekunde 1,5) liegt die Energie der bereinigten Aufnahme mindestens 10 dB unter der unbereinigten.
  - Zweiter Test `near_end_speech_survives`: Capture ist Echo plus ein 300-Hz-Ton. Der Ton bleibt mit mindestens −6 dB erhalten.
- [ ] **Schritt 2:** schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4:** grün, dazu `cargo clippy` und `cargo fmt --check`.
- [ ] **Schritt 5: Commit** `Desktop: Echo-Unterdrückung mit WebRTC-APM`

### Task 5: `cc-audio` – Geräte und Gesprächs-Pipeline

**Dateien:** Neu `desktop/crates/cc-audio/src/{device.rs,pipeline.rs,ringtone.rs}`

**Schnittstellen (erzeugt):**
- `trait AudioBackend: Send` mit
  - `fn open_input(&mut self, cb: Box<dyn FnMut(&[f32]) + Send>, on_err: Box<dyn Fn() + Send>) -> Result<StreamInfo, AudioError>`
  - `fn open_output(&mut self, fill: Box<dyn FnMut(&mut [f32]) + Send>, on_err: …) -> Result<StreamInfo, AudioError>`
  - `StreamInfo { rate, channels }`
- `CpalBackend` verwendet das Standardgerät. `FakeBackend` ist für Tests da: Die Eingabe liefert ein vorgegebenes Signal, die Ausgabe zeichnet auf, und Fehler lassen sich auslösen.
- `struct CallPipeline::start(backend, tx: mpsc::Sender<Vec<u8>>, rx: mpsc::Receiver<Vec<u8>>) -> CallPipeline`
  - Aufnahmeweg: Mikrofon → Mono/48 kHz → 10-ms-Blöcke → `Apm::process_capture` → 20-ms-Frames → Opus → `tx`. Ist `muted`, gehen Stille-Frames raus.
  - Wiedergabeweg: `rx` → JitterBuffer → Decoder oder PLC → `Apm::process_render` → Resampling auf die Geräterate → Ausgabe.
  - Methoden: `set_muted(bool)`, `stop_playback()`, `stop()`
  - Meldet ein Stream einen Fehler, öffnet die Pipeline beide Streams nach 300 ms mit dem dann aktuellen Standardgerät neu, höchstens 5-mal pro Minute. Das Gespräch läuft dabei weiter.
- `ringtone.rs`: `struct Ringtone::start(backend, volume: f32) -> Ringtone` spielt ein synthetisches Zweiton-Klingeln (480 Hz und 620 Hz, 1 s an, 2 s aus) in Schleife. `stop()`.

- [ ] **Schritt 1: Fehlschlagende Tests** mit `FakeBackend`:
  - `capture_produces_opus_frames_every_20ms`: 1 s Eingabe ergibt 50 ± 1 Frames.
  - `muted_sends_silence`
  - `playback_decodes_into_output`
  - `stream_error_triggers_reopen`: Der Fake meldet einen Fehler, danach wird neu geöffnet, und Frames fließen weiter.
  - `reopen_rate_limited`
  - `ringtone_has_energy_then_pause`
- [ ] **Schritt 2:** schlägt fehl.
- [ ] **Schritt 3: Umsetzen.** Die Callbacks von `cpal` dürfen nicht blockieren: Ringpuffer (`ringbuf`) zwischen dem Echtzeit-Thread und einem Verarbeitungs-Thread.
- [ ] **Schritt 4:** grün. Dazu `cargo build -p cc-audio` mit `CpalBackend` und ein kurzer Smoke-Test als Example `examples/loopback.rs`: 3 s Mikrofon → APM → Lautsprecher mit −20 dB. Nur bauen, nicht automatisch abspielen.
- [ ] **Schritt 5: Commit** `Desktop: Audio-Pipeline mit Geräten, Neuöffnen und Klingelton`

### Task 6: Systemintegration – Schlüsselbund, Aktivität, „Nicht stören“, Ruhezustand, D-Bus

**Dateien:** Neu `desktop/crates/claude-call-desktop/{Cargo.toml,src/main.rs (vorerst nur cli),src/secrets.rs,src/idle.rs,src/dnd.rs,src/sleep.rs,src/dbus.rs,src/cli.rs}`

**Schnittstellen (erzeugt):**
- `secrets.rs`:
  - `trait TokenStore { fn get(&self) -> Result<Option<String>, StoreError>; fn set(&self, t: &str) -> Result<(), StoreError>; fn clear(&self) -> Result<(), StoreError>; }`
  - `enum StoreError { Locked, Unavailable, Io(String) }`
  - `SecretServiceStore` mit den Attributen aus den Globalen Vorgaben und `FileStore` (Datei mit `0600`).
  - `fn open_store(config_dir, server_url) -> (Box<dyn TokenStore>, StoreKind)`. Ist kein Secret Service erreichbar, wird es `FileStore`, und das Log bekommt eine Warnung.
- `idle.rs`: Muster aus `docs/superpowers/spikes/2026-12-13-rune/src/idle.rs`. `fn spawn(timeout_ms: u32, cb: impl Fn(bool) + Send + 'static) -> IdleHandle`, und `IdleHandle::set_timeout(ms)` legt die Benachrichtigung neu an.
- `dnd.rs`: `async fn watch_dnd(tx: watch::Sender<bool>)` liest die Property `Inhibited` von `org.freedesktop.Notifications` und hört auf `PropertiesChanged`. Fehlt sie, bleibt der Wert `false`.
- `sleep.rs`: `async fn watch_sleep(tx: mpsc::Sender<bool>)` hört auf logind `PrepareForSleep` auf dem System-Bus.
- `dbus.rs`:
  - `async fn claim_or_forward(cmd: Option<CliCommand>) -> Claim` mit `Claim { Primary(Connection) | Forwarded(String) }`. Der Name `dev.claudecall.Desktop` wird mit `DoNotQueue` angefordert. Ist er belegt, geht der Befehl an die laufende Instanz: ohne Befehl `Show()`, sonst die passende Methode. Die Antwort wird ausgegeben.
  - Das Interface `dev.claudecall.Desktop1` hat die Methoden `Accept()`, `Decline()`, `Hangup()`, `Mute()` (umschalten), `Status() -> String` und `Show()`. Sie rufen eine `ControlSink`-Schnittstelle auf, die der Controller in Task 7 umsetzt.
- `cli.rs`: `clap` mit `claude-call [accept|decline|hangup|mute|status]`. Ohne Unterbefehl startet die App oder holt das Fenster der laufenden Instanz nach vorn.

- [ ] **Schritt 1: Fehlschlagende Tests:**
  - `file_store_has_0600`, `file_store_roundtrip`
  - `locked_keyring_status`: Ein Fake-`TokenStore` gibt `Locked` zurück, und die Statusformatierung `store_status_text` liefert „Schlüsselbund gesperrt“.
  - `cli_parses_commands`
  - `dbus_forwarding`: läuft auf einem eigenen Session-Bus mit `dbus-daemon --session --print-address` als Test-Fixture. Die erste Instanz bekommt den Namen, die zweite leitet `status` weiter und erhält den Text. Ist kein `dbus-daemon` installiert, wird der Test mit einer klaren Meldung übersprungen, nicht als bestanden gezählt.
- [ ] **Schritt 2:** schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4:** grün, dazu `cargo clippy` und `cargo fmt --check`.
- [ ] **Schritt 5: Commit** `Desktop: Schlüsselbund, Aktivität, Nicht stören, Ruhezustand und D-Bus`

### Task 7: Controller – alles ohne Oberfläche verbunden

**Dateien:** Neu `desktop/crates/claude-call-desktop/src/controller.rs`. Ändern: `src/main.rs`, mit der Option `--headless` für den Betrieb ohne Oberfläche.

**Schnittstellen (erzeugt):**
- `struct Controller` läuft in einem Tokio-Runtime-Thread.
  - Eingänge: `EventsMsg` (Task 2), Aktivität (`idle` + `dnd`), Ruhezustand, Befehle über D-Bus und Oberfläche (`ControlSink`), Audio-Nachrichten und ein Tick alle 100 ms.
  - Alles geht durch `cc_core::Machine::handle`. Die `Effect`s führt der Controller aus: REST-Aufrufe, Audio-Pipeline, Klingelton, Neuverbindung mit `Backoff`.
- `trait UiSink: Send { fn snapshot(&self, s: &Snapshot); fn show_overlay(&self); fn hide_overlay(&self); fn open_call_window(&self); fn notify_missed(&self, call_id: &str, reason: &str); }` mit einer Variante für die Konsole (`--headless`, schreibt nur Logs) und später einer für Rune.
- `fn pair(server_url, code, name) -> Result<(), String>` registriert das Gerät, speichert das Token im `TokenStore` und `server_url` in der Konfiguration.
- CLI-Zusatz `claude-call pair <server_url> <code>` für die Kopplung ohne Oberfläche.
- Logs über `tracing`. Läuft die App unter systemd (`JOURNAL_STREAM` gesetzt), gehen sie mit `tracing-journald` ins Journal, sonst nach stderr.

- [ ] **Schritt 1: Fehlschlagende Tests** mit Fakes für Netz, Audio und UI:
  - `controller_accept_flow`: Klingeln, `ControlSink::accept`, Fake-REST `Ok`, `StartAudio` startet die Pipeline mit `FakeBackend`.
  - `controller_409_no_audio`
  - `controller_sleep_disconnects_wake_reconnects_fast`: Nach `Wake` steht die Verbindung in weniger als 5 s, gemessen mit `tokio::time::pause`.
  - `controller_unauthorized_stops`
- [ ] **Schritt 2:** schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4: Ende-zu-Ende gegen den echten Go-Server**, Test mit `#[ignore]` namens `e2e_echo_bot`. Wie in Task 2, Schritt 4: Server starten (mit den Modellen aus `../data/models`), koppeln, Controller mit `FakeBackend` und automatischem Annehmen starten, Testanruf auslösen.
  - Der Echo-Bot-Gruß kommt als `transcript` mit der Rolle `assistant` an.
  - Ins Fake-Mikrofon geht ein Sprachsignal (TTS-WAV aus dem Server-Testmaterial oder ein synthetischer Satz, falls die STT ihn versteht), und eine Antwort kommt zurück. Versteht die STT das synthetische Signal nicht, reicht es, dass `state listening` und danach das Auflegen ankommen.
  - Ausführen mit `cargo test -p claude-call-desktop -- --ignored e2e_echo_bot`.
- [ ] **Schritt 5:** `--headless` von Hand einmal gegen den laufenden Server starten (Adresse aus der Konfiguration) und mit `claude-call status` über D-Bus prüfen. Mit einem eigenen, wieder entfernten Testgerät, nicht mit dem Handy des Nutzers.
- [ ] **Schritt 6: Commit** `Desktop: Controller verbindet Kern, Netz, Audio und System`

### Task 8: Oberfläche mit Rune

**Dateien:** Neu `desktop/crates/claude-call-desktop/src/ui/{mod.rs,overlay.rs,call_window.rs,history.rs,settings.rs,tray.rs,theme.rs}`. Ändern: `src/main.rs`.

**Was gebaut wird** (Muster im Prototyp, `FINDINGS.md` beachten):
- **Tray:** Icons für verbunden (grün), getrennt (grau), klingelt (blau), im Gespräch (blau mit Punkt) und stumm (rot), jeweils als RGBA-Bild.
  - Menü: Status (deaktiviert, mit Text aus `Snapshot`), Testanruf, Letzte Anrufe, Einstellungen…, Beenden.
  - Ein Klick auf das Icon öffnet das Anruffenster, wenn ein Gespräch läuft, sonst den Verlauf.
- **Overlay** `OverlaySpec::new("claude-call-incoming", (380, 168), …)` auf der Ebene `Top`, oben rechts, mit Rand und Abstand 12 und `KeyPolicy::Exclusive`.
  - Inhalt: „Claude ruft an“, der Grund, die Knöpfe „Ablehnen“ (rot) und „Annehmen“ (grün) und die Zeile „Enter = annehmen · Esc = ablehnen“.
  - Hinweiszustand: „Auf anderem Gerät angenommen“.
  - `request_keys()` direkt nach `show()`.
- **Anruffenster:** Zustand (spricht / hört zu / denkt nach / verbinde…), Dauer, Live-Mitschrift (Claude und Du, unterbrochene Zeilen markiert), „Stumm“ und „Auflegen“. Strg+W schließt das Fenster, das Gespräch läuft weiter.
- **Verlauf:** Liste aus `GET /api/v1/devices/me/calls?limit=20` mit Zeit, Grund, Dauer, Ergebnis (`end_reason` als deutscher Text wie in Android `endReasonText`) und „Angenommen auf“. Ein Klick zeigt die Mitschrift.
- **Einstellungen/Koppeln:** Serveradresse, Kopplungscode und Knopf „Koppeln“, Idle-Timeout in Minuten, Lautstärke des Klingeltons, Gerätename und „Entkoppeln“.
- **Verpasster Anruf:** `rune_notify` mit der Aktion „Verlauf öffnen“. `rune_notify::available()` wird beim Start aufgerufen.
- Headless-Szenen für jeden Bildschirm und Zustand:
  - `overlay`: `ringing`, `elsewhere`
  - `call`: `connecting`, `speaking`, `listening`, `thinking`, `muted`, `ended`
  - `history`: `empty`, `list`, `detail`
  - `settings`: `unpaired`, `paired`, `locked`
- Skript `desktop/scripts/render-screens.sh` schreibt alle PNGs nach `desktop/screens/`. Die PNGs kommen mit ins Repo.

- [ ] **Schritt 1:** Die Ansichten sind reine Funktionen eines Ansichtsmodells. Die Tests prüfen den Elementbaum über Rune-Headless (`--tree` oder die Test-API von Rune):
  - `overlay_has_accept_decline_keys`
  - `call_window_shows_transcript_lines`
  - `history_maps_end_reasons`, zum Beispiel `answered_elsewhere` → „Auf anderem Gerät angenommen“, `timeout`/`no_answer` → „Nicht angenommen“
- [ ] **Schritt 2:** schlägt fehl.
- [ ] **Schritt 3: Umsetzen** und die `UiSink`-Variante für Rune an den Controller hängen.
- [ ] **Schritt 4:** `desktop/scripts/render-screens.sh` erzeugt alle PNGs. Jedes PNG ansehen (mit dem Read-Tool) und Fehler wie abgeschnittenen Text oder Überlappungen beheben.
- [ ] **Schritt 5: Rauchtest in einer verschachtelten KWin-Sitzung** (Muster `nested-session.sh` aus dem Prototyp, nicht auf dem echten Bildschirm):
  - Die App starten und einen Testanruf auslösen.
  - Das Overlay erscheint, Enter nach 600 ms nimmt an.
  - Das Anruffenster öffnet sich, Auflegen funktioniert.
  - Die Screenshots kommen nach `desktop/screens/nested-*.png`.
- [ ] **Schritt 6: Commit** `Desktop: Oberfläche mit Tray, Overlay, Anruffenster, Verlauf und Einstellungen`

### Task 9: Verpacken – systemd, `.desktop`, Icons, PKGBUILD, AppImage, CI, README

**Dateien:** Neu `desktop/packaging/{claude-call.service,dev.claudecall.Desktop.desktop,icons/hicolor/scalable/apps/dev.claudecall.Desktop.svg,PKGBUILD,build-appimage.sh}`, `LICENSE` (MIT, „Copyright 2026 johannSo“). Ändern: `.github/workflows/ci.yml` (Job `desktop`), `README.md` (Abschnitt „Desktop-App“).

**Inhalt:**
- **systemd-Unit:** `Type=simple`, `ExecStart=/usr/bin/claude-call`, `Restart=on-failure`, `WantedBy=graphical-session.target`, `After=graphical-session.target`, `PartOf=graphical-session.target`.
- **`.desktop`-Datei:** `Exec=claude-call`, `Icon=dev.claudecall.Desktop`, `Categories=Network;Telephony;` und `X-GNOME-UsesNotifications=true`. Rune setzt die App-ID `dev.claudecall.Desktop`, damit KWin das richtige Icon zeigt.
- **PKGBUILD:** `pkgname=claude-call-desktop`, Bau aus dem Quellcode (`cargo build --release --locked`), `depends=(opus webrtc-audio-processing-1 alsa-lib dbus)`, `makedepends=(rust cargo pkgconf)`, `license=('MIT')`. Installiert werden die Binärdatei, die `.desktop`-Datei, das Icon und die User-Unit.
- **AppImage:** `build-appimage.sh` baut den Release, legt ein AppDir mit Binärdatei, `.desktop`, Icon und `AppRun` an und packt es mit `appimagetool`. Ist `appimagetool` nicht installiert, wird es in einen Cache-Ordner geladen (feste Version, Prüfsumme kontrollieren).
  - `libopus` und `libwebrtc-audio-processing-1` kommen mit ins AppImage, weil sie auf anderen Systemen oft fehlen. glibc, Wayland, Vulkan/GL, D-Bus und ALSA kommen vom System.
  - Ergebnis: `desktop/dist/Claude_Call-x86_64.AppImage`.
- **CI:** Job `desktop` auf `ubuntu-latest`:
  - Systempakete `libopus-dev`, `libasound2-dev`, `libdbus-1-dev`, `libwebrtc-audio-processing-dev`, `pkg-config`, `libwayland-dev`, `libxkbcommon-dev`. Kein v1-Paket in Ubuntu: dann einen Arch-Container (`archlinux:latest`) mit `pacman -S`.
  - Rust 1.99.1, Cache über `Swatinem/rust-cache` für `desktop/`.
  - `cargo fmt --check`, `cargo clippy -- -D warnings` und `cargo test --workspace --locked`.
- **README:** Installation über PKGBUILD oder AppImage, Koppeln, Autostart (`systemctl --user enable --now claude-call`), Tastenkürzel.
  - Hyprland: `bind = SUPER, F9, exec, claude-call accept` usw.
  - KDE: Systemeinstellungen → Kurzbefehle → Befehl hinzufügen.

- [ ] **Schritt 1:** Dateien anlegen.
- [ ] **Schritt 2:** `desktop/packaging/build-appimage.sh` läuft durch, und das AppImage startet mit `--help`.
- [ ] **Schritt 3:** `makepkg -f` in einer Kopie von `desktop/packaging/` (im Scratch-Ordner) baut das Paket. Installiert wird es nicht. `namcap` wird ausgeführt, falls vorhanden.
- [ ] **Schritt 4:** Die YAML-Syntax der CI wird geprüft (`python -c 'import yaml…'` oder `actionlint`, falls vorhanden).
- [ ] **Schritt 5: Commit** `Desktop: Verpackung als PKGBUILD und AppImage, Autostart, CI und README`

### Task 10: Abnahme

- [ ] **Schritt 1:** `cargo test --workspace`, `cargo test -- --ignored live_against_go_server e2e_echo_bot`, `go test -race ./...` → grün.
- [ ] **Schritt 2: Dauertest.** `desktop/scripts/soak.sh` startet den Server lokal auf einem freien Port, koppelt einen Headless-Client und löst zwei Stunden lang alle 5 Minuten einen Testanruf aus. Jeder Anruf muss als `call.ringing` ankommen. Das Ergebnis wird protokolliert. Die 24 Stunden aus der Spec sind ein Handtest für den Nutzer, das Skript nimmt dafür `--hours 24`.
- [ ] **Schritt 3: Handtests**, die nur der Nutzer machen kann, in die README unter „Abnahme von Hand“: Echo-Gespräch über die Laptop-Lautsprecher, Aufwachen aus dem Ruhezustand, Annehmen auf dem Handy stoppt das Klingeln am Desktop.
- [ ] **Schritt 4:** Das AppImage nach `~/Downloads/` kopieren.
