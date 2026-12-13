//! Controller: verbindet die Zustandsmaschine mit Netz, Audio, System und Oberfläche.
//!
//! Alles läuft in einer Tokio-Schleife. Jede Eingabe geht durch [`Machine::handle`], die
//! [`Effect`]e führt der Controller aus, ohne die Schleife zu blockieren: REST-Aufrufe laufen
//! als eigene Tasks und melden ihr Ergebnis als Eingabe zurück, Klingelton und Audio-Pipeline
//! werden auf eigenen Threads gestartet und gestoppt.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use cc_audio::FakeBackend;
use cc_audio::{AudioBackend, CallPipeline, CpalBackend, Ringtone};
use cc_core::config::Config;
use cc_core::protocol::AudioServerMsg;
use cc_core::state::{AcceptOutcome, CallView, ConnState, Effect, Input, Machine, Snapshot};
use cc_net::NetError;
use cc_net::audio_ws::{AudioIn, AudioTx};
use cc_net::events::EventsMsg;
use cc_net::rest::{Rest, accept_outcome};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use url::Url;

use crate::dbus::ControlSink;
use crate::secrets::{StoreError, TokenStore, open_store, store_error_text};

pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Takt für `Input::Tick`.
const TICK: Duration = Duration::from_millis(100);
/// So oft wird ein gesperrter oder nicht erreichbarer Schlüsselbund erneut gefragt.
const STORE_RETRY: Duration = Duration::from_secs(30);
/// Opus-Frames zwischen Netz und Pipeline (je 20 ms, also gut 1 s).
const FRAME_QUEUE: usize = 64;

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

// ---------------------------------------------------------------------------
// Schnittstellen
// ---------------------------------------------------------------------------

/// Befehle von D-Bus, CLI und Oberfläche.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Accept {
        via_key: bool,
    },
    Decline,
    Hangup,
    ToggleMute,
    Show,
    #[allow(dead_code)] // Tray-Menü „Testanruf“ (Task 8)
    TestCall,
    Quit,
}

/// Die Oberfläche. Die Methoden laufen in der Controller-Schleife und dürfen nicht blockieren.
pub trait UiSink: Send {
    fn snapshot(&self, s: &Snapshot);
    fn show_overlay(&self);
    fn hide_overlay(&self);
    fn open_call_window(&self);
    fn notify_missed(&self, call_id: &str, reason: &str);
    /// Statuszeile für Tray und `claude-call status`, nur bei Änderung.
    fn status(&self, _text: &str) {}
    /// Zweiter Start oder D-Bus `Show()`: Fenster nach vorn holen.
    fn show(&self) {}
}

/// Sendeseite des Audio-WebSockets.
pub trait AudioSend: Send + Sync {
    fn send_frame(&self, opus: &[u8]) -> Result<(), NetError>;
    fn send_mute(&self, on: bool) -> Result<(), NetError>;
    fn send_hangup(&self) -> Result<(), NetError>;
}

impl AudioSend for AudioTx {
    fn send_frame(&self, opus: &[u8]) -> Result<(), NetError> {
        AudioTx::send_frame(self, opus)
    }
    fn send_mute(&self, on: bool) -> Result<(), NetError> {
        AudioTx::send_mute(self, on)
    }
    fn send_hangup(&self) -> Result<(), NetError> {
        AudioTx::send_hangup(self)
    }
}

/// Ein offener Audio-WebSocket. `rx` endet mit `AudioIn::Closed`.
pub struct AudioLink {
    pub tx: Arc<dyn AudioSend>,
    pub rx: mpsc::Receiver<AudioIn>,
}

/// Alles, was der Controller vom Server braucht (echt: [`HttpNet`], in Tests ein Fake).
pub trait Net: Send + Sync {
    /// Hält eine Event-Verbindung und kehrt danach zurück (wie `cc_net::events::run_events`).
    fn run_events(
        &self,
        presence: watch::Receiver<(bool, bool)>,
        out: mpsc::Sender<EventsMsg>,
    ) -> BoxFut<()>;
    fn accept(&self, call_id: &str) -> BoxFut<Result<(), NetError>>;
    fn decline(&self, call_id: &str) -> BoxFut<Result<(), NetError>>;
    fn hangup(&self, call_id: &str) -> BoxFut<Result<(), NetError>>;
    fn test_call(&self) -> BoxFut<Result<(), NetError>>;
    fn connect_audio(&self, call_id: &str) -> BoxFut<Result<AudioLink, NetError>>;
}

/// Liefert die Audiogeräte: eins für das Gespräch, eins für den Klingelton.
pub trait AudioFactory: Send + Sync {
    fn call_backend(&self) -> Box<dyn AudioBackend>;
    fn ringtone_backend(&self) -> Box<dyn AudioBackend>;
}

/// Die echten Standardgeräte über `cpal`.
pub struct CpalAudio;

impl AudioFactory for CpalAudio {
    fn call_backend(&self) -> Box<dyn AudioBackend> {
        Box::new(CpalBackend::new())
    }
    fn ringtone_backend(&self) -> Box<dyn AudioBackend> {
        Box::new(CpalBackend::new())
    }
}

/// Fake-Geräte (Tests, Ende-zu-Ende-Test).
#[cfg(test)]
pub struct FakeAudio {
    pub call: FakeBackend,
    pub ringtone: FakeBackend,
}

#[cfg(test)]
impl AudioFactory for FakeAudio {
    fn call_backend(&self) -> Box<dyn AudioBackend> {
        Box::new(self.call.clone())
    }
    fn ringtone_backend(&self) -> Box<dyn AudioBackend> {
        Box::new(self.ringtone.clone())
    }
}

/// Zugangsdaten beim Start.
pub enum Creds {
    /// Token und Server sind da.
    Ready(Arc<dyn Net>),
    /// Kein Server oder kein Token: „Nicht gekoppelt“.
    Missing,
    /// Das Token ist (noch) nicht lesbar, etwa weil der Schlüsselbund gesperrt ist.
    /// Der Controller fragt alle 30 s neu und verbindet, sobald es da ist.
    Pending {
        store: Arc<dyn TokenStore>,
        error: StoreError,
        make_net: Box<dyn Fn(String) -> Arc<dyn Net> + Send>,
    },
}

/// Einstellungen, die der Controller zur Laufzeit braucht.
#[derive(Debug, Clone)]
pub struct Settings {
    pub ringtone_volume: f32,
}

// ---------------------------------------------------------------------------
// Kanäle nach außen
// ---------------------------------------------------------------------------

/// Für D-Bus und Oberfläche: Befehle hinein, Status heraus. Blockiert nie.
#[derive(Clone)]
pub struct ControlHandle {
    cmd: mpsc::UnboundedSender<Command>,
    status: watch::Receiver<String>,
}

impl ControlHandle {
    pub fn send(&self, c: Command) {
        let _ = self.cmd.send(c);
    }

    /// Folgt der Statuszeile.
    #[cfg(test)]
    pub fn status_watch(&self) -> watch::Receiver<String> {
        self.status.clone()
    }
}

impl ControlSink for ControlHandle {
    fn accept(&self) {
        self.send(Command::Accept { via_key: false });
    }
    fn decline(&self) {
        self.send(Command::Decline);
    }
    fn hangup(&self) {
        self.send(Command::Hangup);
    }
    fn toggle_mute(&self) {
        self.send(Command::ToggleMute);
    }
    fn status(&self) -> String {
        self.status.borrow().clone()
    }
    fn show(&self) {
        self.send(Command::Show);
    }
}

/// Die Eingänge des Controllers, die von außen gefüttert werden.
pub struct Inlets {
    pub control: Arc<ControlHandle>,
    /// `true` = Nutzer aktiv (nicht im Leerlauf).
    pub active: watch::Sender<bool>,
    /// „Nicht stören“.
    pub dnd: watch::Sender<bool>,
    /// `true` beim Einschlafen, `false` beim Aufwachen.
    pub sleep: mpsc::Sender<bool>,
}

/// Gegenstück zu [`Inlets`], gehört dem Controller.
pub struct Ports {
    cmd: mpsc::UnboundedReceiver<Command>,
    active: watch::Receiver<bool>,
    dnd: watch::Receiver<bool>,
    sleep: mpsc::Receiver<bool>,
    status: watch::Sender<String>,
}

pub fn channels() -> (Inlets, Ports) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(String::from("Startet …"));
    let (active_tx, active_rx) = watch::channel(true);
    let (dnd_tx, dnd_rx) = watch::channel(false);
    let (sleep_tx, sleep_rx) = mpsc::channel(8);
    (
        Inlets {
            control: Arc::new(ControlHandle {
                cmd: cmd_tx,
                status: status_rx,
            }),
            active: active_tx,
            dnd: dnd_tx,
            sleep: sleep_tx,
        },
        Ports {
            cmd: cmd_rx,
            active: active_rx,
            dnd: dnd_rx,
            sleep: sleep_rx,
            status: status_tx,
        },
    )
}

// ---------------------------------------------------------------------------
// Statustext
// ---------------------------------------------------------------------------

/// Deutsche Statuszeile aus dem Schnappschuss. `store_issue` ist ein Problem mit dem
/// Token-Speicher (etwa „Schlüsselbund gesperrt“).
pub fn status_text(s: &Snapshot, store_issue: Option<&str>) -> String {
    match &s.call {
        CallView::Ringing { note: Some(n), .. } => return (*n).to_string(),
        CallView::Ringing { reason, .. } => return format!("Klingelt: {reason}"),
        CallView::Connecting => return "Gespräch wird verbunden …".into(),
        CallView::InCall { muted: true, .. } => return "Im Gespräch (stumm)".into(),
        CallView::InCall { .. } => return "Im Gespräch".into(),
        CallView::Idle | CallView::Ended { .. } => {}
    }
    if let Some(issue) = store_issue {
        return issue.to_string();
    }
    match s.conn {
        ConnState::Unpaired | ConnState::Unauthorized => "Nicht gekoppelt".into(),
        ConnState::Connecting => "Verbinde …".into(),
        ConnState::Connected => "Verbunden".into(),
        ConnState::Backoff { retry_in } => format!(
            "Getrennt, neuer Versuch in {} s",
            retry_in.as_secs_f64().ceil() as u64
        ),
        ConnState::Outdated => "Client veraltet – bitte aktualisieren".into(),
        ConnState::Removed => "Gerät wurde auf dem Server entfernt".into(),
        ConnState::Replaced => "Von einer anderen Verbindung ersetzt".into(),
    }
}

// ---------------------------------------------------------------------------
// Controller
// ---------------------------------------------------------------------------

/// Rückmeldungen der Hilfs-Tasks an die Schleife.
enum Internal {
    Events {
        generation: u64,
        msg: EventsMsg,
    },
    AcceptDone {
        call_id: String,
        outcome: AcceptOutcome,
    },
    AudioReady {
        seq: u64,
        result: Result<AudioLink, NetError>,
    },
    Audio {
        seq: u64,
        msg: AudioServerMsg,
    },
    AudioClosed {
        seq: u64,
    },
    Token(Result<Option<String>, StoreError>),
}

/// Ein Gespräch mit Audio. `link` und `pipeline` kommen, sobald der WebSocket steht.
struct AudioSession {
    seq: u64,
    call_id: String,
    link: Option<Arc<dyn AudioSend>>,
    pipeline: Option<CallPipeline>,
    bridge: Vec<JoinHandle<()>>,
    failed: bool,
}

/// Wartet auf ein lesbares Token.
struct PendingStore {
    store: Arc<dyn TokenStore>,
    make_net: Box<dyn Fn(String) -> Arc<dyn Net> + Send>,
    retry_at: tokio::time::Instant,
    in_flight: bool,
}

pub struct Controller {
    machine: Machine,
    settings: Settings,
    ui: Box<dyn UiSink>,
    audio: Arc<dyn AudioFactory>,
    net: Option<Arc<dyn Net>>,
    pending: Option<PendingStore>,
    store_issue: Option<String>,
    /// Die Verbindung, die die Maschine haben will (aus `Effect::Connect`).
    want_gen: Option<u64>,
    events_task: Option<JoinHandle<()>>,
    presence_tx: watch::Sender<(bool, bool)>,
    session: Option<AudioSession>,
    audio_seq: u64,
    ringtone: RingtonePlayer,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal_rx: Option<mpsc::UnboundedReceiver<Internal>>,
    ports: Option<Ports>,
    last_snapshot: Option<Snapshot>,
    last_status: String,
    /// Pipelines, die gerade auf einem Blocking-Thread gestoppt werden.
    stopping: Vec<JoinHandle<()>>,
}

fn now() -> std::time::Instant {
    tokio::time::Instant::now().into_std()
}

impl Controller {
    pub fn new(
        settings: Settings,
        creds: Creds,
        audio: Arc<dyn AudioFactory>,
        ui: Box<dyn UiSink>,
        ports: Ports,
    ) -> Controller {
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let (machine, net, pending, store_issue) = match creds {
            Creds::Ready(net) => (Machine::new(), Some(net), None, None),
            Creds::Missing => (Machine::unpaired(), None, None, None),
            Creds::Pending {
                store,
                error,
                make_net,
            } => (
                Machine::unpaired(),
                None,
                Some(PendingStore {
                    store,
                    make_net,
                    retry_at: tokio::time::Instant::now() + STORE_RETRY,
                    in_flight: false,
                }),
                Some(store_error_text(&error)),
            ),
        };
        let want_gen = Some(machine.generation());
        Controller {
            machine,
            settings,
            ui,
            ringtone: RingtonePlayer::new(Arc::clone(&audio)),
            audio,
            net,
            pending,
            store_issue,
            want_gen,
            events_task: None,
            presence_tx: watch::channel((true, false)).0,
            session: None,
            audio_seq: 0,
            internal_tx,
            internal_rx: Some(internal_rx),
            ports: Some(ports),
            last_snapshot: None,
            last_status: String::new(),
            stopping: Vec::new(),
        }
    }

    /// Läuft bis `Command::Quit` (oder bis alle `ControlHandle`s weg sind).
    pub async fn run(mut self) {
        let Ports {
            mut cmd,
            mut active,
            mut dnd,
            mut sleep,
            status,
        } = self.ports.take().expect("run nur einmal");
        let mut internal = self.internal_rx.take().expect("run nur einmal");
        let (mut active_open, mut dnd_open, mut sleep_open) = (true, true, true);

        let presence = (*active.borrow_and_update(), *dnd.borrow_and_update());
        self.presence(presence);
        if let Some(g) = self.want_gen {
            self.connect(g);
        }
        self.publish(&status);

        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                c = cmd.recv() => match c {
                    Some(Command::Quit) | None => break,
                    Some(c) => self.command(c),
                },
                Some(m) = internal.recv() => self.internal(m),
                r = active.changed(), if active_open => {
                    if r.is_err() {
                        active_open = false;
                    }
                    self.presence((*active.borrow_and_update(), *dnd.borrow()));
                }
                r = dnd.changed(), if dnd_open => {
                    if r.is_err() {
                        dnd_open = false;
                    }
                    self.presence((*active.borrow(), *dnd.borrow_and_update()));
                }
                s = sleep.recv(), if sleep_open => match s {
                    Some(true) => {
                        tracing::info!("Ruhezustand: Verbindung wird getrennt");
                        self.input(Input::Sleep);
                    }
                    Some(false) => {
                        tracing::info!("Aufgewacht: verbinde neu");
                        self.input(Input::Wake);
                    }
                    None => sleep_open = false,
                },
                _ = tick.tick() => self.tick(),
            }
            self.publish(&status);
        }
        self.shutdown().await;
    }

    fn input(&mut self, input: Input) {
        for e in self.machine.handle(input, now()) {
            self.effect(e);
        }
    }

    fn presence(&mut self, (active, dnd): (bool, bool)) {
        self.input(Input::Presence { active, dnd });
    }

    fn command(&mut self, c: Command) {
        match c {
            Command::Accept { via_key } => self.input(Input::UserAccept { via_key }),
            Command::Decline => self.input(Input::UserDecline),
            Command::Hangup => self.input(Input::UserHangup),
            Command::ToggleMute => {
                if let CallView::InCall { muted, .. } = self.machine.snapshot().call {
                    self.input(Input::UserMute(!muted));
                }
            }
            Command::Show => self.ui.show(),
            Command::TestCall => match &self.net {
                Some(net) => {
                    let fut = net.test_call();
                    tokio::spawn(async move {
                        if let Err(e) = fut.await {
                            tracing::warn!("Testanruf: {e}");
                        }
                    });
                }
                None => tracing::warn!("Testanruf: nicht gekoppelt"),
            },
            Command::Quit => {}
        }
    }

    fn tick(&mut self) {
        self.input(Input::Tick {
            now_utc: chrono::Utc::now(),
        });
        if let Some(p) = &mut self.pending
            && !p.in_flight
            && tokio::time::Instant::now() >= p.retry_at
        {
            p.in_flight = true;
            let store = Arc::clone(&p.store);
            let tx = self.internal_tx.clone();
            tokio::task::spawn_blocking(move || {
                let _ = tx.send(Internal::Token(store.get()));
            });
        }
        if let Some(s) = &mut self.session
            && let Some(p) = &s.pipeline
        {
            let failed = p.is_failed();
            if failed != s.failed {
                s.failed = failed;
                if failed {
                    tracing::warn!("Audiogerät fehlt, warte auf ein neues");
                } else {
                    tracing::info!("Audiogerät wieder da");
                }
            }
        }
    }

    /// Gibt Schnappschuss und Statuszeile weiter, wenn sie sich geändert haben.
    fn publish(&mut self, status: &watch::Sender<String>) {
        let snap = self.machine.snapshot();
        // Ohne Token hilft auch ein Verbindungsversuch nach dem Aufwachen nichts.
        let issue = match (&self.net, &self.store_issue) {
            (Some(_), _) => None,
            (None, Some(i)) => Some(i.as_str()),
            (None, None) => Some("Nicht gekoppelt"),
        };
        let text = status_text(&snap, issue);
        if self.last_snapshot.as_ref() != Some(&snap) {
            self.ui.snapshot(&snap);
            self.last_snapshot = Some(snap);
        }
        if text != self.last_status {
            self.ui.status(&text);
            status.send_replace(text.clone());
            self.last_status = text;
        }
    }

    fn internal(&mut self, m: Internal) {
        match m {
            Internal::Events { generation, msg } => {
                let current = generation == self.machine.generation();
                match msg {
                    EventsMsg::Connected => {
                        tracing::info!("Mit dem Server verbunden");
                        self.input(Input::Connected { generation });
                    }
                    EventsMsg::Closed { stop } => {
                        if current {
                            tracing::info!("Verbindung zum Server getrennt ({stop:?})");
                        }
                        self.input(Input::Disconnected { generation, stop });
                    }
                    EventsMsg::Unauthorized if current => {
                        tracing::warn!("Der Server kennt das Token nicht: bitte neu koppeln");
                        self.input(Input::Unauthorized);
                    }
                    EventsMsg::Event(ev) if current => self.input(Input::Event {
                        ev,
                        now_utc: chrono::Utc::now(),
                    }),
                    EventsMsg::Unauthorized | EventsMsg::Event(_) => {}
                }
            }
            Internal::AcceptDone { call_id, outcome } => {
                tracing::info!("Annehmen von {call_id}: {outcome:?}");
                self.input(Input::AcceptResult { call_id, outcome });
            }
            Internal::AudioReady { seq, result } => self.audio_ready(seq, result),
            Internal::Audio { seq, msg } => {
                let Some(s) = self.session.as_ref().filter(|s| s.seq == seq) else {
                    return;
                };
                if msg == AudioServerMsg::StopPlayback
                    && let Some(p) = &s.pipeline
                {
                    p.stop_playback();
                }
                self.input(Input::AudioMsg(msg));
            }
            Internal::AudioClosed { seq } => {
                if self.session.as_ref().is_some_and(|s| s.seq == seq) {
                    tracing::warn!("Audio-Verbindung unerwartet beendet");
                    if let Some(s) = self.stop_audio() {
                        self.rest_hangup(s);
                    }
                    self.input(Input::AudioClosed);
                }
            }
            Internal::Token(r) => self.token_loaded(r),
        }
    }

    fn token_loaded(&mut self, r: Result<Option<String>, StoreError>) {
        let Some(p) = &mut self.pending else { return };
        p.in_flight = false;
        match r {
            Ok(Some(token)) => {
                tracing::info!("Token gelesen");
                self.net = Some((p.make_net)(token));
                self.pending = None;
                self.store_issue = None;
                if let Some(g) = self.want_gen {
                    self.connect(g);
                }
            }
            Ok(None) => {
                tracing::info!("Kein Token gespeichert: nicht gekoppelt");
                self.pending = None;
                self.store_issue = None;
            }
            Err(e) => {
                tracing::debug!("Token weiter nicht lesbar: {e:?}");
                p.retry_at = tokio::time::Instant::now() + STORE_RETRY;
                self.store_issue = Some(store_error_text(&e));
            }
        }
    }

    fn effect(&mut self, e: Effect) {
        tracing::debug!("Effekt: {e:?}");
        match e {
            Effect::ShowOverlay => self.ui.show_overlay(),
            Effect::HideOverlay => self.ui.hide_overlay(),
            Effect::OpenCallWindow => self.ui.open_call_window(),
            Effect::NotifyMissed { call_id, reason } => self.ui.notify_missed(&call_id, &reason),
            Effect::StartRingtone => self.ringtone.start(self.settings.ringtone_volume),
            Effect::StopRingtone => self.ringtone.stop(),
            Effect::SendAccept(call_id) => {
                let tx = self.internal_tx.clone();
                let Some(net) = &self.net else {
                    let outcome = AcceptOutcome::Failed("nicht gekoppelt".into());
                    let _ = tx.send(Internal::AcceptDone { call_id, outcome });
                    return;
                };
                let fut = net.accept(&call_id);
                tokio::spawn(async move {
                    let outcome = accept_outcome(fut.await);
                    let _ = tx.send(Internal::AcceptDone { call_id, outcome });
                });
            }
            Effect::SendDecline(call_id) => {
                if let Some(net) = &self.net {
                    let fut = net.decline(&call_id);
                    tokio::spawn(async move {
                        if let Err(e) = fut.await {
                            tracing::warn!("Ablehnen von {call_id}: {e}");
                        }
                    });
                }
            }
            Effect::SendHangupRest(call_id) => self.rest_hangup(call_id),
            Effect::StartAudio(call_id) => self.start_audio(call_id),
            Effect::StopAudio => {
                self.stop_audio();
            }
            Effect::SendHangup => {
                let Some(s) = &self.session else { return };
                let sent = s.link.as_ref().is_some_and(|l| l.send_hangup().is_ok());
                if !sent {
                    // Ohne Audio-WebSocket legt REST auf.
                    let id = s.call_id.clone();
                    self.rest_hangup(id);
                }
            }
            Effect::SendMute(on) => {
                if let Some(s) = &self.session {
                    if let Some(p) = &s.pipeline {
                        p.set_muted(on);
                    }
                    if let Some(l) = &s.link
                        && let Err(e) = l.send_mute(on)
                    {
                        tracing::warn!("Stummschalten nicht gesendet: {e}");
                    }
                }
            }
            Effect::SendPresence { active, dnd } => {
                self.presence_tx.send_if_modified(|p| {
                    let changed = *p != (active, dnd);
                    *p = (active, dnd);
                    changed
                });
            }
            Effect::Connect { generation } => {
                self.want_gen = Some(generation);
                self.connect(generation);
            }
            Effect::Disconnect => {
                self.want_gen = None;
                if let Some(t) = self.events_task.take() {
                    t.abort();
                }
            }
        }
    }

    /// Öffnet die Event-Verbindung `generation`; eine alte wird vorher getrennt.
    fn connect(&mut self, generation: u64) {
        if let Some(t) = self.events_task.take() {
            t.abort();
        }
        let Some(net) = &self.net else {
            tracing::debug!("Kein Token: Verbindung {generation} wartet");
            return;
        };
        let p = self.machine.snapshot().presence;
        self.presence_tx.send_replace((p.active, p.dnd));
        let (tx, mut rx) = mpsc::channel(32);
        let run = net.run_events(self.presence_tx.subscribe(), tx);
        let internal = self.internal_tx.clone();
        tracing::debug!("Verbinde (Generation {generation})");
        self.events_task = Some(tokio::spawn(async move {
            let forward = async {
                while let Some(msg) = rx.recv().await {
                    if internal.send(Internal::Events { generation, msg }).is_err() {
                        break;
                    }
                }
            };
            tokio::join!(run, forward);
        }));
    }

    fn rest_hangup(&self, call_id: String) {
        let Some(net) = &self.net else { return };
        let fut = net.hangup(&call_id);
        tokio::spawn(async move {
            match fut.await {
                Ok(()) | Err(NetError::NotFound | NetError::Gone) => {}
                Err(e) => tracing::warn!("Auflegen von {call_id} per REST: {e}"),
            }
        });
    }

    fn start_audio(&mut self, call_id: String) {
        self.stop_audio();
        self.audio_seq += 1;
        let seq = self.audio_seq;
        self.session = Some(AudioSession {
            seq,
            call_id: call_id.clone(),
            link: None,
            pipeline: None,
            bridge: Vec::new(),
            failed: false,
        });
        let tx = self.internal_tx.clone();
        let Some(net) = &self.net else {
            let _ = tx.send(Internal::AudioReady {
                seq,
                result: Err(NetError::Unauthorized),
            });
            return;
        };
        let fut = net.connect_audio(&call_id);
        tokio::spawn(async move {
            let result = fut.await;
            let _ = tx.send(Internal::AudioReady { seq, result });
        });
    }

    fn audio_ready(&mut self, seq: u64, result: Result<AudioLink, NetError>) {
        let Some(s) = self.session.as_mut().filter(|s| s.seq == seq) else {
            // Das Gespräch ist schon vorbei; der WebSocket wird mit `result` verworfen.
            return;
        };
        let link = match result {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!("Audio-Verbindung fehlgeschlagen: {e}");
                if let Some(s) = self.stop_audio() {
                    self.rest_hangup(s);
                }
                self.input(Input::AudioClosed);
                return;
            }
        };
        tracing::info!("Audio verbunden");
        let AudioLink { tx: link_tx, rx } = link;
        let (up_tx, mut up_rx) = mpsc::channel::<Vec<u8>>(FRAME_QUEUE);
        let (down_tx, down_rx) = mpsc::channel::<Vec<u8>>(FRAME_QUEUE);
        let pipeline = CallPipeline::start(self.audio.call_backend(), up_tx, down_rx);
        if let CallView::InCall { muted: true, .. } = self.machine.snapshot().call {
            pipeline.set_muted(true);
            let _ = link_tx.send_mute(true);
        }

        let up_link = Arc::clone(&link_tx);
        let uplink = tokio::spawn(async move {
            while let Some(frame) = up_rx.recv().await {
                // Ist die Warteschlange voll, geht der Frame verloren.
                let _ = up_link.send_frame(&frame);
            }
        });
        let internal = self.internal_tx.clone();
        let downlink = tokio::spawn(async move {
            let mut rx = rx;
            loop {
                match rx.recv().await {
                    Some(AudioIn::Frame(f)) => {
                        let _ = down_tx.try_send(f);
                    }
                    Some(AudioIn::Msg(msg)) => {
                        if internal.send(Internal::Audio { seq, msg }).is_err() {
                            return;
                        }
                    }
                    Some(AudioIn::Closed) | None => {
                        let _ = internal.send(Internal::AudioClosed { seq });
                        return;
                    }
                }
            }
        });
        s.link = Some(link_tx);
        s.pipeline = Some(pipeline);
        s.bridge = vec![uplink, downlink];
    }

    /// Beendet das Audio des laufenden Gesprächs. Die Pipeline wird auf einem
    /// Blocking-Thread gestoppt. Gibt die Anruf-ID zurück, falls ein Gespräch lief.
    fn stop_audio(&mut self) -> Option<String> {
        let s = self.session.take()?;
        for t in &s.bridge {
            t.abort();
        }
        self.stopping.retain(|t| !t.is_finished());
        if let Some(p) = s.pipeline {
            self.stopping
                .push(tokio::task::spawn_blocking(move || drop(p)));
        }
        Some(s.call_id)
    }

    /// Beim Beenden: Gespräch auflegen, Klingeln aus, Geräte schließen.
    async fn shutdown(&mut self) {
        self.input(Input::UserHangup);
        self.ringtone.stop();
        self.stop_audio();
        if let Some(t) = self.events_task.take() {
            t.abort();
        }
        for t in std::mem::take(&mut self.stopping) {
            let _ = t.await;
        }
    }
}

// ---------------------------------------------------------------------------
// Echte Anbindung
// ---------------------------------------------------------------------------

/// Der Server über `cc-net`.
pub struct HttpNet {
    rest: Rest,
    token: String,
}

impl HttpNet {
    pub fn new(base: Url, token: String) -> HttpNet {
        HttpNet {
            rest: Rest::new(base, Some(token.clone())),
            token,
        }
    }
}

impl Net for HttpNet {
    fn run_events(
        &self,
        presence: watch::Receiver<(bool, bool)>,
        out: mpsc::Sender<EventsMsg>,
    ) -> BoxFut<()> {
        Box::pin(cc_net::events::run_events(
            self.rest.base.clone(),
            self.token.clone(),
            CLIENT_VERSION,
            presence,
            out,
        ))
    }

    fn accept(&self, call_id: &str) -> BoxFut<Result<(), NetError>> {
        let (rest, id) = (self.rest.clone(), call_id.to_string());
        Box::pin(async move { rest.accept(&id).await })
    }

    fn decline(&self, call_id: &str) -> BoxFut<Result<(), NetError>> {
        let (rest, id) = (self.rest.clone(), call_id.to_string());
        Box::pin(async move { rest.decline(&id).await })
    }

    fn hangup(&self, call_id: &str) -> BoxFut<Result<(), NetError>> {
        let (rest, id) = (self.rest.clone(), call_id.to_string());
        Box::pin(async move { rest.hangup(&id).await })
    }

    fn test_call(&self) -> BoxFut<Result<(), NetError>> {
        let rest = self.rest.clone();
        Box::pin(async move { rest.test_call().await })
    }

    fn connect_audio(&self, call_id: &str) -> BoxFut<Result<AudioLink, NetError>> {
        let (base, token, id) = (
            self.rest.base.clone(),
            self.token.clone(),
            call_id.to_string(),
        );
        Box::pin(async move {
            let (tx, mut rx) = cc_net::audio_ws::connect_audio(base, token, &id).await?;
            let (fwd, fwd_rx) = mpsc::channel(FRAME_QUEUE);
            tokio::spawn(async move {
                loop {
                    let m = rx.recv().await;
                    let closed = matches!(m, AudioIn::Closed);
                    if fwd.send(m).await.is_err() || closed {
                        return;
                    }
                }
            });
            Ok(AudioLink {
                tx: Arc::new(tx),
                rx: fwd_rx,
            })
        })
    }
}

/// Oberfläche für `--headless`: schreibt nur ins Log.
#[derive(Default)]
pub struct HeadlessUi {
    /// Wie viele Zeilen der Mitschrift schon im Log stehen.
    logged_lines: std::sync::atomic::AtomicUsize,
}

impl UiSink for HeadlessUi {
    fn snapshot(&self, s: &Snapshot) {
        use std::sync::atomic::Ordering;
        match &s.call {
            CallView::InCall { transcript, .. } => {
                let done = self.logged_lines.load(Ordering::Relaxed);
                let finals: Vec<_> = transcript.iter().filter(|t| t.final_).collect();
                for t in finals.iter().skip(done) {
                    let who = if t.role == "assistant" {
                        "Claude"
                    } else {
                        "Du"
                    };
                    let cut = if t.interrupted { " (unterbrochen)" } else { "" };
                    tracing::info!("{who}: {}{cut}", t.text);
                }
                self.logged_lines
                    .store(finals.len().max(done), Ordering::Relaxed);
            }
            CallView::Ended { .. } | CallView::Idle => {
                self.logged_lines.store(0, Ordering::Relaxed);
            }
            _ => {}
        }
    }
    fn show_overlay(&self) {
        tracing::info!("Claude ruft an – annehmen mit `claude-call accept`");
    }
    fn hide_overlay(&self) {
        tracing::debug!("Overlay aus");
    }
    fn open_call_window(&self) {
        tracing::info!("Gespräch angenommen");
    }
    fn notify_missed(&self, _call_id: &str, reason: &str) {
        tracing::info!("Verpasster Anruf: {reason}");
    }
    fn status(&self, text: &str) {
        // Der Countdown beim Neuverbinden soll das Log nicht fluten.
        if !text.starts_with("Getrennt, neuer Versuch") {
            tracing::info!("Status: {text}");
        }
    }
    fn show(&self) {
        tracing::info!("Ohne Oberfläche gibt es kein Fenster");
    }
}

/// Prüft und vereinheitlicht die Serveradresse (`http`/`https`, ohne `/` am Ende).
pub fn normalize_server_url(s: &str) -> Result<String, String> {
    let url = Url::parse(s.trim()).map_err(|e| format!("Ungültige Serveradresse {s:?}: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!(
            "Serveradresse muss mit http:// oder https:// beginnen: {s}"
        ));
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// Liest Serveradresse und Token für den Start. Blockierende Teile laufen auf einem
/// Blocking-Thread.
pub async fn load_creds(config_dir: PathBuf, server_url: Option<String>) -> Creds {
    let Some(server) = server_url else {
        tracing::info!("Keine Serveradresse in der Konfiguration: nicht gekoppelt");
        return Creds::Missing;
    };
    let base = match normalize_server_url(&server)
        .and_then(|s| Url::parse(&s).map(|u| (s, u)).map_err(|e| e.to_string()))
    {
        Ok(b) => b,
        Err(e) => {
            tracing::error!("{e}");
            return Creds::Missing;
        }
    };
    let (server, url) = base;
    let opened = tokio::task::spawn_blocking(move || {
        let (store, _) = open_store(&config_dir, &server);
        let store: Arc<dyn TokenStore> = Arc::from(store);
        let first = store.get();
        (store, first)
    })
    .await;
    let (store, first) = match opened {
        Ok(v) => v,
        Err(e) => {
            tracing::error!("Token-Speicher: {e}");
            return Creds::Missing;
        }
    };
    let make_net =
        move |token: String| -> Arc<dyn Net> { Arc::new(HttpNet::new(url.clone(), token)) };
    match first {
        Ok(Some(token)) => Creds::Ready(make_net(token)),
        Ok(None) => {
            tracing::info!("Kein Token gespeichert: nicht gekoppelt");
            Creds::Missing
        }
        Err(error) => {
            tracing::warn!("Token nicht lesbar ({error:?}), neuer Versuch alle 30 s");
            Creds::Pending {
                store,
                error,
                make_net: Box::new(make_net),
            }
        }
    }
}

/// Koppelt dieses Gerät: registriert es mit dem Kopplungscode, legt das Token in `store`
/// und die Serveradresse in die Konfiguration unter `config_path`.
pub async fn pair(
    server_url: &str,
    code: &str,
    name: &str,
    store: Arc<dyn TokenStore>,
    config_path: &Path,
) -> Result<(), String> {
    let server = normalize_server_url(server_url)?;
    let base = Url::parse(&server).map_err(|e| e.to_string())?;
    let reg = Rest::new(base, None)
        .register(code.trim(), name)
        .await
        .map_err(|e| match e {
            NetError::NotFound | NetError::Gone | NetError::Http(400, _) => {
                format!("Kopplungscode ungültig oder abgelaufen ({e})")
            }
            e => format!("Kopplung fehlgeschlagen: {e}"),
        })?;
    let token = reg.device_token;
    tokio::task::spawn_blocking(move || store.set(&token))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Token nicht gespeichert: {}", store_error_text(&e)))?;
    let mut cfg = Config::load(config_path).map_err(|e| e.to_string())?;
    cfg.server_url = Some(server);
    cfg.save(config_path).map_err(|e| e.to_string())?;
    tracing::info!("Gekoppelt als {:?} (Gerät {})", reg.name, reg.device_id);
    Ok(())
}

/// Spielt den Klingelton auf einem eigenen Thread, damit Öffnen und Schließen des Geräts
/// die Schleife nicht aufhalten. Befehle werden der Reihe nach abgearbeitet.
struct RingtonePlayer {
    tx: std::sync::mpsc::Sender<Option<f32>>,
}

impl RingtonePlayer {
    fn new(audio: Arc<dyn AudioFactory>) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Option<f32>>();
        let spawned = std::thread::Builder::new()
            .name("ringtone".into())
            .spawn(move || {
                let mut current: Option<Ringtone> = None;
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        Some(volume) if current.is_none() => {
                            match Ringtone::start(audio.ringtone_backend(), volume) {
                                Ok(r) => current = Some(r),
                                Err(e) => tracing::warn!("Klingelton: {e}"),
                            }
                        }
                        Some(_) => {}
                        None => current = None,
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::warn!("Klingelton-Thread nicht gestartet: {e}");
        }
        RingtonePlayer { tx }
    }

    fn start(&self, volume: f32) {
        let _ = self.tx.send(Some(volume));
    }

    fn stop(&self) {
        let _ = self.tx.send(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_audio::StreamInfo;
    use cc_core::protocol::ServerEvent;
    use std::sync::Mutex;

    const WAIT: Duration = Duration::from_secs(10);
    const MONO48: StreamInfo = StreamInfo {
        rate: 48_000,
        channels: 1,
    };

    /// Eine Event-Verbindung des Fakes: der Test spielt den Server.
    struct FakeConn {
        out: mpsc::Sender<EventsMsg>,
    }

    /// Ein Audio-WebSocket des Fakes.
    struct FakeAudioConn {
        to_client: mpsc::Sender<AudioIn>,
        sent: Arc<Mutex<Vec<String>>>,
    }

    struct FakeTx(Arc<Mutex<Vec<String>>>);

    impl AudioSend for FakeTx {
        fn send_frame(&self, _: &[u8]) -> Result<(), NetError> {
            self.0.lock().unwrap().push("frame".into());
            Ok(())
        }
        fn send_mute(&self, on: bool) -> Result<(), NetError> {
            self.0.lock().unwrap().push(format!("mute:{on}"));
            Ok(())
        }
        fn send_hangup(&self) -> Result<(), NetError> {
            self.0.lock().unwrap().push("hangup".into());
            Ok(())
        }
    }

    #[derive(Default, Debug)]
    struct Calls {
        events: usize,
        accept: Vec<String>,
        decline: Vec<String>,
        hangup: Vec<String>,
        audio: Vec<String>,
    }

    struct FakeNet {
        calls: Arc<Mutex<Calls>>,
        accept_result: Result<(), NetError>,
        conns: mpsc::UnboundedSender<FakeConn>,
        audios: mpsc::UnboundedSender<FakeAudioConn>,
    }

    impl Net for FakeNet {
        fn run_events(
            &self,
            _presence: watch::Receiver<(bool, bool)>,
            out: mpsc::Sender<EventsMsg>,
        ) -> BoxFut<()> {
            self.calls.lock().unwrap().events += 1;
            let _ = self.conns.send(FakeConn { out });
            Box::pin(async {})
        }
        fn accept(&self, call_id: &str) -> BoxFut<Result<(), NetError>> {
            self.calls.lock().unwrap().accept.push(call_id.into());
            let r = self.accept_result.clone();
            Box::pin(async move { r })
        }
        fn decline(&self, call_id: &str) -> BoxFut<Result<(), NetError>> {
            self.calls.lock().unwrap().decline.push(call_id.into());
            Box::pin(async { Ok(()) })
        }
        fn hangup(&self, call_id: &str) -> BoxFut<Result<(), NetError>> {
            self.calls.lock().unwrap().hangup.push(call_id.into());
            Box::pin(async { Ok(()) })
        }
        fn test_call(&self) -> BoxFut<Result<(), NetError>> {
            Box::pin(async { Ok(()) })
        }
        fn connect_audio(&self, call_id: &str) -> BoxFut<Result<AudioLink, NetError>> {
            self.calls.lock().unwrap().audio.push(call_id.into());
            let (to_client, rx) = mpsc::channel(64);
            let sent = Arc::new(Mutex::new(Vec::new()));
            let _ = self.audios.send(FakeAudioConn {
                to_client,
                sent: Arc::clone(&sent),
            });
            Box::pin(async move {
                Ok(AudioLink {
                    tx: Arc::new(FakeTx(sent)),
                    rx,
                })
            })
        }
    }

    #[derive(Clone, Default)]
    struct FakeUi {
        log: Arc<Mutex<Vec<String>>>,
        last: Arc<Mutex<Option<Snapshot>>>,
    }

    impl UiSink for FakeUi {
        fn snapshot(&self, s: &Snapshot) {
            *self.last.lock().unwrap() = Some(s.clone());
        }
        fn show_overlay(&self) {
            self.log.lock().unwrap().push("show_overlay".into());
        }
        fn hide_overlay(&self) {
            self.log.lock().unwrap().push("hide_overlay".into());
        }
        fn open_call_window(&self) {
            self.log.lock().unwrap().push("open_call_window".into());
        }
        fn notify_missed(&self, call_id: &str, _: &str) {
            self.log.lock().unwrap().push(format!("missed:{call_id}"));
        }
    }

    struct Rig {
        inlets: Inlets,
        conns: mpsc::UnboundedReceiver<FakeConn>,
        audios: mpsc::UnboundedReceiver<FakeAudioConn>,
        calls: Arc<Mutex<Calls>>,
        ui: FakeUi,
        call_dev: FakeBackend,
        ring_dev: FakeBackend,
        _task: JoinHandle<()>,
    }

    fn fake_net(
        accept_result: Result<(), NetError>,
    ) -> (
        Arc<FakeNet>,
        Arc<Mutex<Calls>>,
        mpsc::UnboundedReceiver<FakeConn>,
        mpsc::UnboundedReceiver<FakeAudioConn>,
    ) {
        let calls = Arc::new(Mutex::new(Calls::default()));
        let (conns_tx, conns) = mpsc::unbounded_channel();
        let (audios_tx, audios) = mpsc::unbounded_channel();
        let net = Arc::new(FakeNet {
            calls: Arc::clone(&calls),
            accept_result,
            conns: conns_tx,
            audios: audios_tx,
        });
        (net, calls, conns, audios)
    }

    fn rig_with(
        creds: Creds,
        calls: Arc<Mutex<Calls>>,
        conns: mpsc::UnboundedReceiver<FakeConn>,
        audios: mpsc::UnboundedReceiver<FakeAudioConn>,
    ) -> Rig {
        let (inlets, ports) = channels();
        let ui = FakeUi::default();
        let call_dev = FakeBackend::new(MONO48, MONO48);
        let ring_dev = FakeBackend::new(MONO48, MONO48);
        let audio = Arc::new(FakeAudio {
            call: call_dev.clone(),
            ringtone: ring_dev.clone(),
        });
        let ctl = Controller::new(
            Settings {
                ringtone_volume: 0.5,
            },
            creds,
            audio,
            Box::new(ui.clone()),
            ports,
        );
        Rig {
            inlets,
            conns,
            audios,
            calls,
            ui,
            call_dev,
            ring_dev,
            _task: tokio::spawn(ctl.run()),
        }
    }

    fn rig(accept_result: Result<(), NetError>) -> Rig {
        let (net, calls, conns, audios) = fake_net(accept_result);
        rig_with(Creds::Ready(net), calls, conns, audios)
    }

    impl Rig {
        fn ctl(&self) -> &ControlHandle {
            &self.inlets.control
        }

        async fn status(&self, want: &str) {
            let mut rx = self.ctl().status_watch();
            let ok = tokio::time::timeout(WAIT, rx.wait_for(|s| s == want))
                .await
                .is_ok_and(|r| r.is_ok());
            assert!(ok, "Status {want:?} kam nicht, zuletzt {:?}", *rx.borrow());
        }

        async fn next_conn(&mut self) -> FakeConn {
            tokio::time::timeout(WAIT, self.conns.recv())
                .await
                .expect("keine Event-Verbindung")
                .expect("Fake weg")
        }

        async fn connected(&mut self) -> FakeConn {
            let conn = self.next_conn().await;
            conn.out.send(EventsMsg::Connected).await.unwrap();
            self.status("Verbunden").await;
            conn
        }

        fn logged(&self, what: &str) -> bool {
            self.ui.log.lock().unwrap().iter().any(|l| l == what)
        }
    }

    fn ringing(id: &str) -> EventsMsg {
        EventsMsg::Event(ServerEvent::Ringing {
            call_id: id.into(),
            reason: "Build fertig".into(),
            expires_at: chrono::Utc::now() + chrono::Duration::seconds(60),
        })
    }

    /// Wartet in echter Zeit, bis `f` stimmt (für Threads außerhalb von Tokio).
    async fn until(what: &str, f: impl Fn() -> bool) {
        for _ in 0..1000 {
            if f() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("Zeitüberschreitung: {what}");
    }

    #[tokio::test]
    async fn controller_accept_flow() {
        let mut r = rig(Ok(()));
        let conn = r.connected().await;
        conn.out.send(ringing("c1")).await.unwrap();
        r.status("Klingelt: Build fertig").await;
        assert!(r.logged("show_overlay"));
        let ring = r.ring_dev.clone();
        until("Klingelton läuft", || ring.is_output_open()).await;

        r.ctl().accept();
        let audio = tokio::time::timeout(WAIT, r.audios.recv())
            .await
            .expect("kein Audio-WebSocket")
            .unwrap();
        r.status("Im Gespräch").await;
        assert_eq!(r.calls.lock().unwrap().accept, vec!["c1".to_string()]);
        assert_eq!(r.calls.lock().unwrap().audio, vec!["c1".to_string()]);
        assert!(r.logged("hide_overlay") && r.logged("open_call_window"));
        until("Klingelton aus", || !ring.is_output_open()).await;

        // Die Pipeline läuft mit dem Fake-Gerät: Mikrofon-Frames gehen zum Server.
        let dev = r.call_dev.clone();
        until("Geräte offen", || {
            dev.is_input_open() && dev.is_output_open()
        })
        .await;
        let sent = Arc::clone(&audio.sent);
        for _ in 0..100 {
            dev.feed_input(&[0.0; 480]);
            if sent.lock().unwrap().iter().any(|m| m == "frame") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(sent.lock().unwrap().iter().any(|m| m == "frame"));

        // Mitschrift vom Server landet im Schnappschuss.
        audio
            .to_client
            .send(AudioIn::Msg(AudioServerMsg::Transcript {
                role: "assistant".into(),
                text: "Hallo".into(),
                final_: true,
                interrupted: false,
            }))
            .await
            .unwrap();
        let last = Arc::clone(&r.ui.last);
        until("Mitschrift", || {
            matches!(&*last.lock().unwrap(),
                Some(Snapshot { call: CallView::InCall { transcript, .. }, .. }) if transcript.len() == 1)
        })
        .await;

        r.ctl().toggle_mute();
        r.status("Im Gespräch (stumm)").await;
        assert!(sent.lock().unwrap().iter().any(|m| m == "mute:true"));

        r.ctl().hangup();
        until("hangup gesendet", || {
            sent.lock().unwrap().iter().any(|m| m == "hangup")
        })
        .await;
        until("Geräte zu", || {
            !dev.is_input_open() && !dev.is_output_open()
        })
        .await;
        r.status("Verbunden").await;
        // Das Auflegen ging über den Audio-WebSocket, nicht per REST.
        assert!(r.calls.lock().unwrap().hangup.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn controller_409_no_audio() {
        let mut r = rig(Err(NetError::Conflict));
        let conn = r.connected().await;
        conn.out.send(ringing("c1")).await.unwrap();
        r.status("Klingelt: Build fertig").await;
        r.ctl().accept();
        r.status("Auf anderem Gerät angenommen").await;
        // Der Hinweis bleibt 2 s, dann ist das Overlay weg; Audio startet nie.
        r.status("Verbunden").await;
        assert!(r.logged("hide_overlay"));
        assert!(r.calls.lock().unwrap().audio.is_empty());
        assert!(r.audios.try_recv().is_err());
        assert_eq!(r.call_dev.input_opens(), 0);
        assert!(!r.logged("open_call_window"));
    }

    #[tokio::test(start_paused = true)]
    async fn controller_sleep_disconnects_wake_reconnects_fast() {
        let mut r = rig(Ok(()));
        let conn = r.connected().await;
        conn.out.send(ringing("c1")).await.unwrap();
        r.status("Klingelt: Build fertig").await;

        r.inlets.sleep.send(true).await.unwrap();
        tokio::time::timeout(WAIT, conn.out.closed())
            .await
            .expect("Verbindung nicht getrennt");
        // Langer Schlaf: keine neuen Versuche.
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(r.conns.try_recv().is_err());

        let woke = tokio::time::Instant::now();
        r.inlets.sleep.send(false).await.unwrap();
        let conn = r.next_conn().await;
        conn.out.send(EventsMsg::Connected).await.unwrap();
        r.status("Verbunden").await;
        assert!(
            woke.elapsed() < Duration::from_secs(5),
            "{:?}",
            woke.elapsed()
        );
        // Der alte Klingelzustand ist weg.
        assert!(r.logged("hide_overlay"));
        assert_eq!(r.calls.lock().unwrap().events, 2);
    }

    #[tokio::test(start_paused = true)]
    async fn controller_unauthorized_stops() {
        let mut r = rig(Ok(()));
        let conn = r.next_conn().await;
        conn.out.send(EventsMsg::Unauthorized).await.unwrap();
        drop(conn);
        r.status("Nicht gekoppelt").await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        // Auch Aufwachen verbindet nicht neu.
        r.inlets.sleep.send(true).await.unwrap();
        r.inlets.sleep.send(false).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(r.conns.try_recv().is_err());
        assert_eq!(r.calls.lock().unwrap().events, 1);
        r.status("Nicht gekoppelt").await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_unpaired_stays_unpaired_after_wake() {
        let (_, calls, conns, audios) = fake_net(Ok(()));
        let r = rig_with(Creds::Missing, calls, conns, audios);
        r.status("Nicht gekoppelt").await;
        r.inlets.sleep.send(true).await.unwrap();
        r.inlets.sleep.send(false).await.unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
        r.status("Nicht gekoppelt").await;
        assert_eq!(r.calls.lock().unwrap().events, 0);
    }

    /// Token-Speicher, der der Reihe nach vorgegebene Antworten gibt.
    struct ScriptedStore(Mutex<Vec<Result<Option<String>, StoreError>>>);

    impl TokenStore for ScriptedStore {
        fn get(&self) -> Result<Option<String>, StoreError> {
            let mut v = self.0.lock().unwrap();
            if v.len() > 1 {
                v.remove(0)
            } else {
                v[0].clone()
            }
        }
        fn set(&self, _: &str) -> Result<(), StoreError> {
            Ok(())
        }
        fn clear(&self) -> Result<(), StoreError> {
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn controller_locked_keyring_retries() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        let store = Arc::new(ScriptedStore(Mutex::new(vec![
            Err(StoreError::Locked),
            Ok(Some("tok".into())),
        ])));
        let creds = Creds::Pending {
            store,
            error: StoreError::Locked,
            make_net: Box::new(move |t| {
                assert_eq!(t, "tok");
                net.clone() as Arc<dyn Net>
            }),
        };
        let mut r = rig_with(creds, calls, conns, audios);
        r.status("Schlüsselbund gesperrt").await;
        // Erster Versuch nach 30 s: noch gesperrt.
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert!(r.conns.try_recv().is_err());
        assert_eq!(*r.ctl().status_watch().borrow(), "Schlüsselbund gesperrt");
        // Zweiter Versuch 30 s später: Token da, es wird verbunden.
        tokio::time::sleep(Duration::from_secs(30)).await;
        r.connected().await;
    }

    #[test]
    fn status_texts() {
        use cc_core::state::PresenceState;
        let snap = |conn, call| Snapshot {
            conn,
            call,
            presence: PresenceState {
                active: true,
                dnd: false,
            },
        };
        let idle = |c| status_text(&snap(c, CallView::Idle), None);
        assert_eq!(idle(ConnState::Connected), "Verbunden");
        assert_eq!(idle(ConnState::Unpaired), "Nicht gekoppelt");
        assert_eq!(idle(ConnState::Unauthorized), "Nicht gekoppelt");
        assert_eq!(
            idle(ConnState::Outdated),
            "Client veraltet – bitte aktualisieren"
        );
        assert_eq!(
            idle(ConnState::Backoff {
                retry_in: Duration::from_millis(3200)
            }),
            "Getrennt, neuer Versuch in 4 s"
        );
        assert_eq!(
            status_text(
                &snap(ConnState::Unpaired, CallView::Idle),
                Some("Schlüsselbund gesperrt")
            ),
            "Schlüsselbund gesperrt"
        );
        let ringing = CallView::Ringing {
            call_id: "c".into(),
            reason: "Frage".into(),
            note: None,
        };
        assert_eq!(
            status_text(&snap(ConnState::Connected, ringing), None),
            "Klingelt: Frage"
        );
        let in_call = CallView::InCall {
            phase: cc_core::protocol::Phase::Listening,
            transcript: vec![],
            started: std::time::Instant::now(),
            muted: true,
        };
        assert_eq!(
            status_text(&snap(ConnState::Connected, in_call), None),
            "Im Gespräch (stumm)"
        );
    }
}
