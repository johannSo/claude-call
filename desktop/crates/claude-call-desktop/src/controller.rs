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

use cc_audio::{AudioBackend, CallPipeline, CpalBackend, FakeBackend, Ringtone, StreamInfo};
use cc_core::config::Config;
use cc_core::protocol::{Agent, AudioServerMsg, CallDetail, CallRecord};
use cc_core::state::{AcceptOutcome, CallView, ConnState, Effect, Input, Machine, Snapshot};
use cc_net::NetError;
use cc_net::audio_ws::{AudioIn, AudioTx};
use cc_net::events::EventsMsg;
use cc_net::rest::{Rest, accept_outcome};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use url::Url;

use crate::dbus::ControlSink;
use crate::secrets::{
    FileStore, SecretServiceStore, StoreError, TokenStore, secret_service_available,
    store_error_text,
};

pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Takt für `Input::Tick`.
const TICK: Duration = Duration::from_millis(100);
/// So oft wird ein gesperrter oder nicht erreichbarer Schlüsselbund erneut gefragt.
const STORE_RETRY: Duration = Duration::from_secs(30);
/// So lange wird beim Start auf den Secret Service gewartet, bevor die Token-Datei gilt.
const SECRET_SERVICE_GIVE_UP: Duration = Duration::from_secs(120);
/// Höchstens so lange wartet das Beenden auf ein Auflegen per REST.
const SHUTDOWN_HANGUP: Duration = Duration::from_secs(2);
/// Höchstens so lange hält das Einschlafen auf, bis aufgelegt ist.
pub const SLEEP_HANGUP: Duration = Duration::from_secs(2);
const WAIT_KEYRING: &str = "Warte auf Schlüsselbund …";
/// So viele Anrufe zeigt der Verlauf.
const HISTORY_LIMIT: u32 = 20;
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
    /// Die Oberfläche hat das Overlay für diesen Anruf gezeigt; ab jetzt läuft die Enter-Sperre.
    OverlayShown(String),
    TestCall,
    /// Die letzten Anrufe laden (Antwort: [`Reply::History`]).
    LoadHistory,
    /// Einen Anruf mit Mitschrift laden (Antwort: [`Reply::CallDetail`]).
    LoadCall(String),
    /// Koppeln, ohne Neustart (Antwort: [`Reply::Paired`]).
    Pair {
        server_url: String,
        code: String,
    },
    /// Entkoppeln: Gerät auf dem Server entfernen, Token löschen (Antwort: [`Reply::Unpaired`]).
    Unpair,
    /// Einstellungen übernehmen und speichern (Antwort: [`Reply::SettingsSaved`]).
    SaveSettings(UserSettings),
    Quit,
}

/// Was „Speichern“ in den Einstellungen ändert. `None` heißt: unverändert lassen (so wird ein
/// Wert aus `config.toml`, den das Formular nur gerundet zeigt, nicht überschrieben).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct UserSettings {
    pub idle_timeout_secs: Option<u64>,
    pub ringtone_volume: Option<f32>,
    pub device_name: Option<String>,
}

/// Koppeln geht nicht, solange der Schlüsselbund gesperrt ist.
pub const PAIR_KEYRING_LOCKED: &str =
    "Schlüsselbund gesperrt – bitte entsperren und erneut koppeln";

/// Hinweis, wenn der Gerätename leer ist.
pub const EMPTY_DEVICE_NAME: &str = "Gerätename darf nicht leer sein";

/// Kopplung aus Sicht der Oberfläche.
#[derive(Debug, Clone, PartialEq)]
pub enum Account {
    Unpaired,
    Paired {
        server: String,
    },
    /// Ein Token ist (vielleicht) da, aber nicht lesbar, etwa „Schlüsselbund gesperrt“.
    Blocked {
        server: String,
        issue: String,
    },
    /// Der Server hat das Token abgewiesen (401) oder das Gerät entfernt (4003): nicht mehr
    /// gekoppelt, neu koppeln nötig. `reason` sagt, was passiert ist.
    Revoked {
        server: String,
        reason: String,
    },
}

pub const REVOKED_UNAUTHORIZED: &str = "Der Server kennt dieses Gerät nicht mehr.";
pub const REVOKED_REMOVED: &str = "Das Gerät wurde auf dem Server entfernt.";

/// Antworten auf Befehle der Oberfläche.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    History(Result<Vec<CallRecord>, String>),
    /// Geboxt, weil die Mitschrift die Aufzählung sonst groß macht.
    CallDetail(Result<Box<CallDetail>, String>),
    /// `Ok` mit der Serveradresse.
    Paired(Result<String, String>),
    Unpaired,
    SettingsSaved(Result<(), String>),
    TestCall(Result<(), String>),
}

/// Die Oberfläche. Die Methoden laufen in der Controller-Schleife und dürfen nicht blockieren.
pub trait UiSink: Send {
    fn snapshot(&self, s: &Snapshot);
    /// Overlay für `call_id` zeigen; `agent`, `reason` und `note` gehören zu diesem Anruf (nicht zum
    /// vorigen). Ist es auf dem Schirm, meldet die Oberfläche [`Command::OverlayShown`].
    fn show_overlay(&self, call_id: &str, agent: &Agent, reason: &str, note: Option<&str>);
    fn hide_overlay(&self);
    fn open_call_window(&self);
    fn notify_missed(&self, call_id: &str, agent: &Agent, reason: &str);
    /// Statuszeile für Tray und `claude-call status`, nur bei Änderung.
    fn status(&self, _text: &str) {}
    /// Zweiter Start oder D-Bus `Show()`: Fenster nach vorn holen.
    fn show(&self) {}
    /// Kopplung, nur bei Änderung.
    fn account(&self, _account: &Account) {}
    /// Antwort auf einen Befehl der Oberfläche.
    fn reply(&self, _reply: Reply) {}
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
    /// Die letzten `limit` Anrufe dieses Geräts.
    fn calls(&self, _limit: u32) -> BoxFut<Result<Vec<CallRecord>, NetError>> {
        Box::pin(async { Err(NetError::Io("nicht unterstützt".into())) })
    }
    /// Ein Anruf mit Mitschrift.
    fn call(&self, _id: &str) -> BoxFut<Result<CallDetail, NetError>> {
        Box::pin(async { Err(NetError::Io("nicht unterstützt".into())) })
    }
    /// Entfernt dieses Gerät auf dem Server.
    fn unpair(&self) -> BoxFut<Result<(), NetError>> {
        Box::pin(async { Ok(()) })
    }
}

/// Ergebnis von [`Accounts::pair`]: vereinheitlichte Serveradresse und Anbindung.
pub type PairResult = Result<(String, Arc<dyn Net>), String>;

/// Koppeln, Token löschen, Einstellungen speichern (echt: [`SystemAccounts`]).
pub trait Accounts: Send + Sync {
    /// Koppelt mit dem Kopplungscode. `Ok` mit vereinheitlichter Serveradresse und Anbindung.
    fn pair(&self, server_url: &str, code: &str, device_name: &str) -> BoxFut<PairResult>;
    /// Löscht das Token für `server`.
    fn forget(&self, server: &str) -> BoxFut<Result<(), String>>;
    /// Schreibt die Einstellungen in die Konfiguration.
    fn save(&self, settings: UserSettings) -> BoxFut<Result<(), String>>;
}

/// Token im Schlüsselbund (oder in der Token-Datei), Einstellungen in `config.toml`.
pub struct SystemAccounts {
    pub config_dir: PathBuf,
    pub config_path: PathBuf,
}

impl Accounts for SystemAccounts {
    fn pair(&self, server_url: &str, code: &str, device_name: &str) -> BoxFut<PairResult> {
        let (dir, path) = (self.config_dir.clone(), self.config_path.clone());
        let (server_url, code, name) = (
            server_url.to_string(),
            code.to_string(),
            device_name.to_string(),
        );
        Box::pin(async move {
            let server = normalize_server_url(&server_url)?;
            let base = Url::parse(&server).map_err(|e| e.to_string())?;
            let s = server.clone();
            let store: Arc<dyn TokenStore> =
                tokio::task::spawn_blocking(move || crate::secrets::open_store(&dir, &s).0)
                    .await
                    .map_err(|e| e.to_string())?
                    .into();
            pair(&server, &code, &name, Arc::clone(&store), &path).await?;
            let token = tokio::task::spawn_blocking(move || store.get())
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| store_error_text(&e))?
                .ok_or("Token nach dem Koppeln nicht lesbar")?;
            Ok((server, Arc::new(HttpNet::new(base, token)) as Arc<dyn Net>))
        })
    }

    fn forget(&self, server: &str) -> BoxFut<Result<(), String>> {
        let (dir, server) = (self.config_dir.clone(), server.to_string());
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                crate::secrets::open_store(&dir, &server)
                    .0
                    .clear()
                    .map_err(|e| store_error_text(&e))
            })
            .await
            .map_err(|e| e.to_string())?
        })
    }

    fn save(&self, s: UserSettings) -> BoxFut<Result<(), String>> {
        let path = self.config_path.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let mut cfg = Config::load(&path).map_err(|e| e.to_string())?;
                if let Some(secs) = s.idle_timeout_secs {
                    cfg.idle_timeout_secs = secs;
                }
                if let Some(v) = s.ringtone_volume {
                    cfg.ringtone_volume = v.clamp(0.0, 1.0);
                }
                if let Some(name) = s.device_name {
                    cfg.device_name = name;
                }
                cfg.save(&path).map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?
        })
    }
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

/// Fake-Geräte (Tests, Ende-zu-Ende-Test, `CLAUDE_CALL_FAKE_AUDIO=1`): nichts wird gespielt
/// oder aufgenommen.
pub struct FakeAudio {
    pub call: FakeBackend,
    pub ringtone: FakeBackend,
}

impl FakeAudio {
    /// Stumme Geräte mit 48 kHz mono.
    pub fn silent() -> FakeAudio {
        let mono = StreamInfo {
            rate: 48_000,
            channels: 1,
        };
        FakeAudio {
            call: FakeBackend::new(mono, mono),
            ringtone: FakeBackend::new(mono, mono),
        }
    }
}

impl AudioFactory for FakeAudio {
    fn call_backend(&self) -> Box<dyn AudioBackend> {
        Box::new(self.call.clone())
    }
    fn ringtone_backend(&self) -> Box<dyn AudioBackend> {
        Box::new(self.ringtone.clone())
    }
}

/// Baut aus einem Token die Anbindung an den Server.
pub type MakeNet = Box<dyn Fn(String) -> Arc<dyn Net> + Send>;

/// Zugangsdaten beim Start.
pub enum Creds {
    /// Token und Server sind da.
    Ready(Arc<dyn Net>),
    /// Kein Server oder kein Token: „Nicht gekoppelt“.
    Missing,
    /// Das Token ist (noch) nicht lesbar. Der Controller fragt alle 30 s neu und verbindet,
    /// sobald es da ist.
    Pending {
        source: PendingSource,
        make_net: MakeNet,
    },
}

/// Warum das Token noch fehlt.
pub enum PendingSource {
    /// Der Speicher antwortet, gibt das Token aber nicht her (etwa gesperrt).
    Locked {
        store: Arc<dyn TokenStore>,
        error: StoreError,
    },
    /// Der Secret Service antwortet (noch) nicht, etwa direkt nach dem Login. Es gibt
    /// auch keine Token-Datei. Nach 2 min ohne Antwort gilt die Token-Datei.
    WaitSecretService(Arc<dyn StoreFactory>),
}

/// Öffnet die Token-Speicher. Beide Methoden dürfen blockieren.
pub trait StoreFactory: Send + Sync {
    /// Der Secret Service, wenn er antwortet.
    fn secret_service(&self) -> Option<Arc<dyn TokenStore>>;
    /// Die Token-Datei mit Rechten 0600.
    fn file(&self) -> Arc<dyn TokenStore>;
}

/// Die echten Speicher für `server_url`.
pub struct SystemStores {
    pub config_dir: PathBuf,
    pub server_url: String,
}

impl StoreFactory for SystemStores {
    fn secret_service(&self) -> Option<Arc<dyn TokenStore>> {
        secret_service_available()
            .then(|| Arc::new(SecretServiceStore::new(&self.server_url)) as Arc<dyn TokenStore>)
    }
    fn file(&self) -> Arc<dyn TokenStore> {
        Arc::new(FileStore::new(&self.config_dir))
    }
}

/// Entscheidet beim Start, woher das Token kommt. Blockiert (D-Bus, Datei).
pub fn initial_creds(factory: Arc<dyn StoreFactory>, make_net: MakeNet) -> Creds {
    if let Some(store) = factory.secret_service() {
        let first = store.get();
        return creds_from(store, first, make_net);
    }
    let file = factory.file();
    match file.get() {
        Ok(Some(token)) => {
            tracing::warn!("Secret Service nicht erreichbar; das Token kommt aus der Token-Datei");
            Creds::Ready(make_net(token))
        }
        _ => {
            tracing::info!("Secret Service antwortet noch nicht, neuer Versuch alle 30 s");
            Creds::Pending {
                source: PendingSource::WaitSecretService(factory),
                make_net,
            }
        }
    }
}

fn creds_from(
    store: Arc<dyn TokenStore>,
    first: Result<Option<String>, StoreError>,
    make_net: MakeNet,
) -> Creds {
    match first {
        Ok(Some(token)) => Creds::Ready(make_net(token)),
        Ok(None) => {
            tracing::info!("Kein Token gespeichert: nicht gekoppelt");
            Creds::Missing
        }
        Err(error) => {
            tracing::warn!("Token nicht lesbar ({error:?}), neuer Versuch alle 30 s");
            Creds::Pending {
                source: PendingSource::Locked { store, error },
                make_net,
            }
        }
    }
}

/// Einstellungen, die der Controller zur Laufzeit braucht.
#[derive(Debug, Clone)]
pub struct Settings {
    pub ringtone_volume: f32,
    /// Die Serveradresse aus der Konfiguration (für Kopplung und Entkoppeln).
    pub server_url: Option<String>,
    /// Name beim Koppeln.
    pub device_name: String,
}

impl Default for Settings {
    fn default() -> Self {
        let c = Config::default();
        Settings {
            ringtone_volume: c.ringtone_volume,
            server_url: None,
            device_name: c.device_name,
        }
    }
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
    /// `true` = Bildschirm gesperrt; zählt als inaktiv.
    pub locked: watch::Sender<bool>,
    /// „Nicht stören“.
    pub dnd: watch::Sender<bool>,
    /// Einschlafen und Aufwachen.
    pub sleep: mpsc::Sender<SleepMsg>,
}

/// Meldung von logind: `start` beim Einschlafen, sonst Aufwachen. `done` meldet der
/// Controller, wenn er fürs Einschlafen fertig ist (aufgelegt, Verbindung zu), höchstens
/// nach [`SLEEP_HANGUP`]; dann darf die Verzögerungssperre gehen.
#[derive(Debug)]
pub struct SleepMsg {
    pub start: bool,
    pub done: Option<tokio::sync::oneshot::Sender<()>>,
}

impl From<bool> for SleepMsg {
    fn from(start: bool) -> SleepMsg {
        SleepMsg { start, done: None }
    }
}

/// Gegenstück zu [`Inlets`], gehört dem Controller.
pub struct Ports {
    cmd: mpsc::UnboundedReceiver<Command>,
    active: watch::Receiver<bool>,
    locked: watch::Receiver<bool>,
    dnd: watch::Receiver<bool>,
    sleep: mpsc::Receiver<SleepMsg>,
    status: watch::Sender<String>,
}

pub fn channels() -> (Inlets, Ports) {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (status_tx, status_rx) = watch::channel(String::from("Startet …"));
    let (active_tx, active_rx) = watch::channel(true);
    let (locked_tx, locked_rx) = watch::channel(false);
    let (dnd_tx, dnd_rx) = watch::channel(false);
    let (sleep_tx, sleep_rx) = mpsc::channel(8);
    (
        Inlets {
            control: Arc::new(ControlHandle {
                cmd: cmd_tx,
                status: status_rx,
            }),
            active: active_tx,
            locked: locked_tx,
            dnd: dnd_tx,
            sleep: sleep_tx,
        },
        Ports {
            cmd: cmd_rx,
            active: active_rx,
            locked: locked_rx,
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
        ConnState::Sleeping => "Ruhezustand".into(),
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
    Paired(PairResult),
    Reply(Reply),
    /// Ergebnis einer Anfrage an den Secret Service: der Speicher und sein erstes `get`,
    /// oder `None`, wenn er (noch) nicht antwortet.
    Probe(Option<(Arc<dyn TokenStore>, TokenResult)>),
}

type TokenResult = Result<Option<String>, StoreError>;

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
    kind: PendingKind,
    make_net: MakeNet,
    retry_at: tokio::time::Instant,
    in_flight: bool,
}

enum PendingKind {
    Store(Arc<dyn TokenStore>),
    Probe {
        factory: Arc<dyn StoreFactory>,
        since: tokio::time::Instant,
    },
}

pub struct Controller {
    machine: Machine,
    settings: Settings,
    ui: Box<dyn UiSink>,
    accounts: Option<Arc<dyn Accounts>>,
    idle_hook: Option<Box<dyn Fn(u64) + Send>>,
    last_account: Option<Account>,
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
    /// Laufende Auflegen per REST; beim Beenden wird kurz auf sie gewartet.
    hangups: Vec<JoinHandle<()>>,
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
            Creds::Pending { source, make_net } => {
                let (kind, issue) = match source {
                    PendingSource::Locked { store, error } => {
                        (PendingKind::Store(store), store_error_text(&error))
                    }
                    PendingSource::WaitSecretService(factory) => (
                        PendingKind::Probe {
                            factory,
                            since: tokio::time::Instant::now(),
                        },
                        WAIT_KEYRING.to_string(),
                    ),
                };
                (
                    Machine::unpaired(),
                    None,
                    Some(PendingStore {
                        kind,
                        make_net,
                        retry_at: tokio::time::Instant::now() + STORE_RETRY,
                        in_flight: false,
                    }),
                    Some(issue),
                )
            }
        };
        let want_gen = Some(machine.generation());
        Controller {
            machine,
            settings,
            ui,
            accounts: None,
            idle_hook: None,
            last_account: None,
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
            hangups: Vec::new(),
        }
    }

    /// Koppeln, Entkoppeln und Speichern der Einstellungen über `accounts`.
    pub fn with_accounts(mut self, accounts: Arc<dyn Accounts>) -> Self {
        self.accounts = Some(accounts);
        self
    }

    /// Wird mit dem neuen Idle-Timeout (in Sekunden) gerufen, wenn die Einstellungen sich ändern.
    pub fn on_idle_timeout(mut self, f: impl Fn(u64) + Send + 'static) -> Self {
        self.idle_hook = Some(Box::new(f));
        self
    }

    /// Läuft bis `Command::Quit` (oder bis alle `ControlHandle`s weg sind).
    pub async fn run(mut self) {
        let Ports {
            mut cmd,
            mut active,
            mut locked,
            mut dnd,
            mut sleep,
            status,
        } = self.ports.take().expect("run nur einmal");
        let mut internal = self.internal_rx.take().expect("run nur einmal");
        let (mut active_open, mut locked_open, mut dnd_open, mut sleep_open) =
            (true, true, true, true);
        // Aktiv heißt: nicht im Leerlauf und Bildschirm nicht gesperrt.
        let is_active = |a: &mut watch::Receiver<bool>, l: &mut watch::Receiver<bool>| {
            *a.borrow_and_update() && !*l.borrow_and_update()
        };

        let presence = (
            is_active(&mut active, &mut locked),
            *dnd.borrow_and_update(),
        );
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
                    self.presence((is_active(&mut active, &mut locked), *dnd.borrow()));
                }
                r = locked.changed(), if locked_open => {
                    if r.is_err() {
                        locked_open = false;
                    }
                    self.presence((is_active(&mut active, &mut locked), *dnd.borrow()));
                }
                r = dnd.changed(), if dnd_open => {
                    if r.is_err() {
                        dnd_open = false;
                    }
                    self.presence((is_active(&mut active, &mut locked), *dnd.borrow_and_update()));
                }
                s = sleep.recv(), if sleep_open => match s {
                    Some(SleepMsg { start: true, done }) => {
                        tracing::info!("Ruhezustand: Verbindung wird getrennt");
                        self.prepare_sleep(done);
                    }
                    Some(SleepMsg { start: false, .. }) => {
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
            Command::OverlayShown(call_id) => self.input(Input::OverlayShown { call_id }),
            Command::TestCall => {
                let fut = self.net.as_ref().map(|n| n.test_call());
                self.answer(async move {
                    let r = match fut {
                        Some(f) => f.await.map_err(|e| e.to_string()),
                        None => Err("Nicht gekoppelt".to_string()),
                    };
                    if let Err(e) = &r {
                        tracing::warn!("Testanruf: {e}");
                    }
                    Reply::TestCall(r)
                });
            }
            Command::LoadHistory => {
                let fut = self.net.as_ref().map(|n| n.calls(HISTORY_LIMIT));
                self.answer(async move {
                    Reply::History(match fut {
                        Some(f) => f.await.map_err(|e| e.to_string()),
                        None => Err("Nicht gekoppelt".into()),
                    })
                });
            }
            Command::LoadCall(id) => {
                let fut = self.net.as_ref().map(|n| n.call(&id));
                self.answer(async move {
                    Reply::CallDetail(match fut {
                        Some(f) => f.await.map(Box::new).map_err(|e| e.to_string()),
                        None => Err("Nicht gekoppelt".into()),
                    })
                });
            }
            Command::Pair { server_url, code } => {
                let Some(acc) = &self.accounts else {
                    self.ui
                        .reply(Reply::Paired(Err("Koppeln ist hier nicht möglich".into())));
                    return;
                };
                let fut = acc.pair(&server_url, &code, &self.settings.device_name);
                let tx = self.internal_tx.clone();
                tokio::spawn(async move {
                    let _ = tx.send(Internal::Paired(fut.await));
                });
            }
            Command::Unpair => self.unpair(),
            Command::SaveSettings(mut s) => {
                if let Some(name) = &mut s.device_name {
                    *name = name.trim().to_string();
                    if name.is_empty() {
                        self.ui
                            .reply(Reply::SettingsSaved(Err(EMPTY_DEVICE_NAME.into())));
                        return;
                    }
                    self.settings.device_name = name.clone();
                }
                if let Some(v) = s.ringtone_volume {
                    self.settings.ringtone_volume = v.clamp(0.0, 1.0);
                }
                if let (Some(f), Some(secs)) = (&self.idle_hook, s.idle_timeout_secs) {
                    f(secs);
                }
                let fut = self.accounts.as_ref().map(|a| a.save(s));
                self.answer(async move {
                    Reply::SettingsSaved(match fut {
                        Some(f) => f.await,
                        None => Ok(()),
                    })
                });
            }
            Command::Quit => {}
        }
    }

    /// Führt `fut` als eigenen Task aus und gibt die Antwort an die Oberfläche.
    fn answer(&self, fut: impl Future<Output = Reply> + Send + 'static) {
        let tx = self.internal_tx.clone();
        tokio::spawn(async move {
            let _ = tx.send(Internal::Reply(fut.await));
        });
    }

    fn paired(&mut self, r: PairResult) {
        match r {
            Ok((server, net)) => {
                tracing::info!("Gekoppelt mit {server}");
                self.pending = None;
                self.store_issue = None;
                self.net = Some(net);
                self.settings.server_url = Some(server.clone());
                self.input(Input::Paired);
                self.ui.reply(Reply::Paired(Ok(server)));
            }
            Err(e) => {
                tracing::warn!("Koppeln: {e}");
                self.ui.reply(Reply::Paired(Err(e)));
            }
        }
    }

    fn unpair(&mut self) {
        tracing::info!("Entkoppeln");
        // Zuerst die Maschine: ein laufendes Gespräch legt noch mit dem alten Token auf.
        // Über den Audio-WebSocket steht das Auflegen dann schon in dessen Sendewarteschlange;
        // REST-Hangups laufen als Tasks. Das Gerät wird erst gelöscht, wenn sie fertig sind,
        // sonst käme das Auflegen mit einem schon ungültigen Token an.
        self.input(Input::Unpaired);
        if let Some(net) = self.net.take() {
            let hangups = std::mem::take(&mut self.hangups);
            let fut = net.unpair();
            // Steht wieder in `hangups`, damit auch ein Beenden darauf wartet.
            self.hangups.push(tokio::spawn(async move {
                futures_util::future::join_all(hangups).await;
                if let Err(e) = fut.await {
                    tracing::warn!("Entkoppeln auf dem Server: {e}");
                }
            }));
        }
        self.pending = None;
        self.store_issue = None;
        let forget = match (&self.accounts, &self.settings.server_url) {
            (Some(a), Some(server)) => Some(a.forget(server)),
            _ => None,
        };
        self.answer(async move {
            if let Some(f) = forget
                && let Err(e) = f.await
            {
                tracing::warn!("Token nicht gelöscht: {e}");
            }
            Reply::Unpaired
        });
    }

    fn account(&self) -> Account {
        let server = self.settings.server_url.clone().unwrap_or_default();
        match (&self.net, &self.store_issue) {
            (Some(_), _) => match self.machine.snapshot().conn {
                ConnState::Unauthorized => Account::Revoked {
                    server,
                    reason: REVOKED_UNAUTHORIZED.into(),
                },
                ConnState::Removed => Account::Revoked {
                    server,
                    reason: REVOKED_REMOVED.into(),
                },
                _ => Account::Paired { server },
            },
            (None, Some(issue)) => Account::Blocked {
                server,
                issue: issue.clone(),
            },
            (None, None) => Account::Unpaired,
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
            let tx = self.internal_tx.clone();
            match &p.kind {
                PendingKind::Store(store) => {
                    let store = Arc::clone(store);
                    tokio::task::spawn_blocking(move || {
                        let _ = tx.send(Internal::Token(store.get()));
                    });
                }
                PendingKind::Probe { factory, since } => {
                    let factory = Arc::clone(factory);
                    let give_up = since.elapsed() >= SECRET_SERVICE_GIVE_UP;
                    tokio::task::spawn_blocking(move || {
                        let store = factory.secret_service().or_else(|| {
                            give_up.then(|| {
                                tracing::warn!(
                                    "Secret Service antwortet nicht; das Token liegt in der \
                                     Token-Datei mit Rechten 0600"
                                );
                                factory.file()
                            })
                        });
                        let found = store.map(|s| {
                            let first = s.get();
                            (s, first)
                        });
                        let _ = tx.send(Internal::Probe(found));
                    });
                }
            }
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
        let account = self.account();
        if self.last_account.as_ref() != Some(&account) {
            self.ui.account(&account);
            self.last_account = Some(account);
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
            Internal::Paired(r) => self.paired(r),
            Internal::Reply(r) => self.ui.reply(r),
            Internal::Probe(found) => {
                let Some(p) = &mut self.pending else { return };
                match found {
                    Some((store, first)) => {
                        p.kind = PendingKind::Store(store);
                        self.token_loaded(first);
                    }
                    None => {
                        p.in_flight = false;
                        p.retry_at = tokio::time::Instant::now() + STORE_RETRY;
                    }
                }
            }
        }
    }

    fn token_loaded(&mut self, r: Result<Option<String>, StoreError>) {
        let Some(p) = &mut self.pending else { return };
        p.in_flight = false;
        match r {
            Ok(Some(token)) => {
                tracing::info!("Token gelesen");
                self.net = Some((p.make_net)(token));
                self.machine.set_paired();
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
            Effect::ShowOverlay => {
                let s = self.machine.snapshot();
                match s.call {
                    CallView::Ringing {
                        call_id,
                        reason,
                        note,
                    } => self.ui.show_overlay(&call_id, &s.agent, &reason, note),
                    _ => self.ui.show_overlay("", &s.agent, "", None),
                }
            }
            Effect::HideOverlay => self.ui.hide_overlay(),
            Effect::OpenCallWindow => self.ui.open_call_window(),
            Effect::NotifyMissed {
                call_id,
                agent,
                reason,
            } => self.ui.notify_missed(&call_id, &agent, &reason),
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

    fn rest_hangup(&mut self, call_id: String) {
        let Some(net) = &self.net else { return };
        let fut = net.hangup(&call_id);
        self.hangups.retain(|t| !t.is_finished());
        self.hangups.push(tokio::spawn(async move {
            match fut.await {
                Ok(()) | Err(NetError::NotFound | NetError::Gone) => {}
                Err(e) => tracing::warn!("Auflegen von {call_id} per REST: {e}"),
            }
        }));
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

    /// Führt `input` aus, das ein laufendes Gespräch beendet (Ruhezustand, Beenden). Ging das
    /// Auflegen über den Audio-WebSocket, wird zusätzlich per REST aufgelegt: dessen Schreiber
    /// kommt vor dem Einschlafen oder beim Abbau der Laufzeit vielleicht nicht mehr dazu.
    /// Ein doppeltes Auflegen schadet nicht (der Server antwortet mit 404).
    fn end_call_hard(&mut self, input: Input) {
        let over_ws = self
            .session
            .as_ref()
            .filter(|s| s.link.is_some())
            .map(|s| s.call_id.clone());
        self.input(input);
        if let Some(id) = over_ws
            && self.session.is_none()
        {
            self.rest_hangup(id);
        }
    }

    /// Vor dem Ruhezustand: auflegen, Verbindung trennen, dann `done` melden, sobald das
    /// Auflegen per REST durch ist, höchstens nach [`SLEEP_HANGUP`].
    fn prepare_sleep(&mut self, done: Option<tokio::sync::oneshot::Sender<()>>) {
        self.end_call_hard(Input::Sleep);
        let pending = futures_util::future::join_all(std::mem::take(&mut self.hangups));
        // Steht wieder in `hangups`, damit auch ein Beenden darauf wartet.
        self.hangups.push(tokio::spawn(async move {
            if tokio::time::timeout(SLEEP_HANGUP, pending).await.is_err() {
                tracing::warn!("Auflegen vor dem Ruhezustand nicht fertig geworden");
            }
            if let Some(done) = done {
                let _ = done.send(());
            }
        }));
    }

    /// Beim Beenden: Gespräch auflegen, Klingeln aus, Geräte schließen.
    async fn shutdown(&mut self) {
        self.end_call_hard(Input::UserHangup);
        self.ringtone.stop();
        self.stop_audio();
        if let Some(t) = self.events_task.take() {
            t.abort();
        }
        for t in std::mem::take(&mut self.stopping) {
            let _ = t.await;
        }
        // Ging das Auflegen nicht über den WebSocket, soll das REST-Auflegen noch ankommen.
        let hangups = futures_util::future::join_all(std::mem::take(&mut self.hangups));
        if tokio::time::timeout(SHUTDOWN_HANGUP, hangups)
            .await
            .is_err()
        {
            tracing::warn!("Auflegen per REST beim Beenden nicht fertig geworden");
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

    fn calls(&self, limit: u32) -> BoxFut<Result<Vec<CallRecord>, NetError>> {
        let rest = self.rest.clone();
        Box::pin(async move { rest.calls(limit).await })
    }

    fn call(&self, id: &str) -> BoxFut<Result<CallDetail, NetError>> {
        let (rest, id) = (self.rest.clone(), id.to_string());
        Box::pin(async move { rest.call(&id).await })
    }

    fn unpair(&self) -> BoxFut<Result<(), NetError>> {
        let rest = self.rest.clone();
        Box::pin(async move { rest.unpair().await })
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
                        s.agent.name.as_str()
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
    fn show_overlay(&self, _call_id: &str, agent: &Agent, reason: &str, _note: Option<&str>) {
        tracing::info!(
            "{} ruft an ({reason}) – annehmen mit `claude-call accept`",
            agent.name
        );
    }
    fn hide_overlay(&self) {
        tracing::debug!("Overlay aus");
    }
    fn open_call_window(&self) {
        tracing::info!("Gespräch angenommen");
    }
    fn notify_missed(&self, _call_id: &str, agent: &Agent, reason: &str) {
        tracing::info!("Verpasster Anruf von {}: {reason}", agent.name);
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
    let (server, url) = match normalize_server_url(&server)
        .and_then(|s| Url::parse(&s).map(|u| (s, u)).map_err(|e| e.to_string()))
    {
        Ok(b) => b,
        Err(e) => {
            tracing::error!("{e}");
            return Creds::Missing;
        }
    };
    let factory = Arc::new(SystemStores {
        config_dir,
        server_url: server,
    });
    let make_net: MakeNet =
        Box::new(move |token: String| Arc::new(HttpNet::new(url.clone(), token)) as Arc<dyn Net>);
    match tokio::task::spawn_blocking(move || initial_creds(factory, make_net)).await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("Token-Speicher: {e}");
            Creds::Missing
        }
    }
}

/// Höchstens so lange darf das Löschen eines halb gekoppelten Geräts dauern.
const PAIR_CLEANUP: Duration = Duration::from_secs(10);

/// Fehlertext, wenn der Token-Speicher beim Koppeln nicht mitspielt.
fn pair_store_error(e: &StoreError) -> String {
    match e {
        StoreError::Locked => PAIR_KEYRING_LOCKED.into(),
        e => format!("Token nicht gespeichert: {}", store_error_text(e)),
    }
}

/// Koppelt dieses Gerät: prüft den Token-Speicher, registriert das Gerät mit dem
/// Kopplungscode, legt das Token in `store` und die Serveradresse in die Konfiguration unter
/// `config_path`. Lässt sich das Token nicht speichern, wird das neue Gerät auf dem Server
/// wieder gelöscht.
pub async fn pair(
    server_url: &str,
    code: &str,
    name: &str,
    store: Arc<dyn TokenStore>,
    config_path: &Path,
) -> Result<(), String> {
    let server = normalize_server_url(server_url)?;
    let base = Url::parse(&server).map_err(|e| e.to_string())?;
    // Erst prüfen, ob das Token überhaupt gespeichert werden kann: das Registrieren verbraucht
    // den Kopplungscode und legt auf dem Server ein Gerät an.
    let probe = Arc::clone(&store);
    tokio::task::spawn_blocking(move || probe.writable())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| pair_store_error(&e))?;
    let reg = Rest::new(base.clone(), None)
        .register(code.trim(), name)
        .await
        .map_err(|e| match e {
            NetError::NotFound | NetError::Gone | NetError::Http(400, _) => {
                format!("Kopplungscode ungültig oder abgelaufen ({e})")
            }
            e => format!("Kopplung fehlgeschlagen: {e}"),
        })?;
    let token = reg.device_token.clone();
    let saved = tokio::task::spawn_blocking(move || store.set(&token))
        .await
        .map_err(|e| StoreError::Io(e.to_string()))
        .and_then(|r| r);
    if let Err(e) = saved {
        // Sonst bliebe auf dem Server ein Gerät zurück, dessen Token niemand kennt.
        let rest = Rest::new(base, Some(reg.device_token.clone()));
        match tokio::time::timeout(PAIR_CLEANUP, rest.unpair()).await {
            Ok(Ok(())) => tracing::info!(
                "Token nicht gespeichert, Gerät {} wieder gelöscht",
                reg.device_id
            ),
            Ok(Err(err)) => tracing::warn!("Gerät {} nicht wieder gelöscht: {err}", reg.device_id),
            Err(_) => tracing::warn!(
                "Gerät {} nicht wieder gelöscht: Zeitüberschreitung",
                reg.device_id
            ),
        }
        return Err(pair_store_error(&e));
    }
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
        /// Gibt `connect_audio` frei, wenn `FakeNet::hold_audio` gesetzt ist.
        release: Option<tokio::sync::oneshot::Sender<()>>,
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
        /// REST-Hangups, die fertig geworden sind.
        hangup_done: Vec<String>,
        audio: Vec<String>,
        /// Werte, die `run_events` im Presence-Watch gesehen hat.
        presence: Vec<(bool, bool)>,
        unpair: usize,
        /// Wie viele REST-Hangups fertig waren, als `DELETE /devices/me` lief.
        unpair_after_hangups: Vec<usize>,
    }

    struct FakeNet {
        calls: Arc<Mutex<Calls>>,
        accept_result: Result<(), NetError>,
        conns: mpsc::UnboundedSender<FakeConn>,
        audios: mpsc::UnboundedSender<FakeAudioConn>,
        hold_audio: std::sync::atomic::AtomicBool,
        hangup_delay: Mutex<Duration>,
    }

    impl Net for FakeNet {
        fn run_events(
            &self,
            mut presence: watch::Receiver<(bool, bool)>,
            out: mpsc::Sender<EventsMsg>,
        ) -> BoxFut<()> {
            self.calls.lock().unwrap().events += 1;
            let _ = self.conns.send(FakeConn { out });
            let calls = Arc::clone(&self.calls);
            tokio::spawn(async move {
                loop {
                    let v = *presence.borrow_and_update();
                    calls.lock().unwrap().presence.push(v);
                    if presence.changed().await.is_err() {
                        return;
                    }
                }
            });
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
            let (calls, id) = (Arc::clone(&self.calls), call_id.to_string());
            let delay = *self.hangup_delay.lock().unwrap();
            Box::pin(async move {
                tokio::time::sleep(delay).await;
                calls.lock().unwrap().hangup_done.push(id);
                Ok(())
            })
        }
        fn test_call(&self) -> BoxFut<Result<(), NetError>> {
            Box::pin(async { Ok(()) })
        }
        fn calls(&self, limit: u32) -> BoxFut<Result<Vec<CallRecord>, NetError>> {
            let rec: CallRecord = serde_json::from_value(serde_json::json!({
                "id": format!("c-{limit}"), "source": "mcp", "reason": "Build fertig",
                "status": "ended", "end_reason": "user_hung_up",
                "created_at": "2026-12-13T10:00:00Z"
            }))
            .unwrap();
            Box::pin(async move { Ok(vec![rec]) })
        }
        fn unpair(&self) -> BoxFut<Result<(), NetError>> {
            let calls = Arc::clone(&self.calls);
            Box::pin(async move {
                let mut c = calls.lock().unwrap();
                c.unpair += 1;
                let done = c.hangup_done.len();
                c.unpair_after_hangups.push(done);
                Ok(())
            })
        }
        fn connect_audio(&self, call_id: &str) -> BoxFut<Result<AudioLink, NetError>> {
            self.calls.lock().unwrap().audio.push(call_id.into());
            let (to_client, rx) = mpsc::channel(64);
            let sent = Arc::new(Mutex::new(Vec::new()));
            let (release, gate) = tokio::sync::oneshot::channel();
            let hold = self.hold_audio.load(std::sync::atomic::Ordering::SeqCst);
            let _ = self.audios.send(FakeAudioConn {
                to_client,
                sent: Arc::clone(&sent),
                release: Some(release),
            });
            Box::pin(async move {
                if hold {
                    let _ = gate.await;
                }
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
        fn show_overlay(&self, _call_id: &str, agent: &Agent, reason: &str, note: Option<&str>) {
            let mut log = self.log.lock().unwrap();
            log.push("show_overlay".into());
            log.push(format!("overlay:{}:{reason}:{note:?}", agent.name));
        }
        fn hide_overlay(&self) {
            self.log.lock().unwrap().push("hide_overlay".into());
        }
        fn open_call_window(&self) {
            self.log.lock().unwrap().push("open_call_window".into());
        }
        fn notify_missed(&self, call_id: &str, _: &Agent, _: &str) {
            self.log.lock().unwrap().push(format!("missed:{call_id}"));
        }
        fn status(&self, text: &str) {
            self.log.lock().unwrap().push(format!("status:{text}"));
        }
        fn account(&self, a: &Account) {
            self.log.lock().unwrap().push(format!("account:{a:?}"));
        }
        fn reply(&self, r: Reply) {
            let line = match r {
                Reply::History(Ok(c)) => format!("history:{}", c.len()),
                Reply::Paired(Ok(s)) => format!("paired:{s}"),
                Reply::SettingsSaved(r) => format!("saved:{r:?}"),
                other => format!("{other:?}"),
            };
            self.log.lock().unwrap().push(line);
        }
    }

    /// Koppelt immer mit `net`; merkt sich, was gelöscht und gespeichert wurde.
    struct FakeAccounts {
        net: Arc<FakeNet>,
        log: Arc<Mutex<Vec<String>>>,
    }

    impl Accounts for FakeAccounts {
        fn pair(&self, server_url: &str, code: &str, name: &str) -> BoxFut<PairResult> {
            self.log
                .lock()
                .unwrap()
                .push(format!("pair:{server_url}:{code}:{name}"));
            let net = Arc::clone(&self.net) as Arc<dyn Net>;
            let server = server_url.trim_end_matches('/').to_string();
            Box::pin(async move { Ok((server, net)) })
        }
        fn forget(&self, server: &str) -> BoxFut<Result<(), String>> {
            self.log.lock().unwrap().push(format!("forget:{server}"));
            Box::pin(async { Ok(()) })
        }
        fn save(&self, s: UserSettings) -> BoxFut<Result<(), String>> {
            self.log.lock().unwrap().push(format!(
                "save:{:?}:{:?}:{:?}",
                s.idle_timeout_secs, s.ringtone_volume, s.device_name
            ));
            Box::pin(async { Ok(()) })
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
        task: JoinHandle<()>,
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
            hold_audio: false.into(),
            hangup_delay: Mutex::new(Duration::ZERO),
        });
        (net, calls, conns, audios)
    }

    fn rig_with(
        creds: Creds,
        calls: Arc<Mutex<Calls>>,
        conns: mpsc::UnboundedReceiver<FakeConn>,
        audios: mpsc::UnboundedReceiver<FakeAudioConn>,
    ) -> Rig {
        rig_full(creds, calls, conns, audios, None)
    }

    fn rig_full(
        creds: Creds,
        calls: Arc<Mutex<Calls>>,
        conns: mpsc::UnboundedReceiver<FakeConn>,
        audios: mpsc::UnboundedReceiver<FakeAudioConn>,
        accounts: Option<Arc<FakeAccounts>>,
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
                server_url: Some("http://srv".into()),
                device_name: "Testgerät".into(),
            },
            creds,
            audio,
            Box::new(ui.clone()),
            ports,
        );
        let ctl = match accounts {
            Some(a) => ctl.with_accounts(a),
            None => ctl,
        };
        Rig {
            inlets,
            conns,
            audios,
            calls,
            ui,
            call_dev,
            ring_dev,
            task: tokio::spawn(ctl.run()),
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

        /// Verbinden, Klingeln, Annehmen; wartet auf den Audio-WebSocket. Mit `open` auch
        /// darauf, dass die Pipeline die Geräte geöffnet hat.
        async fn start_call(&mut self, open: bool) -> (FakeConn, FakeAudioConn) {
            let conn = self.connected().await;
            conn.out.send(ringing("c1")).await.unwrap();
            self.status("Klingelt: Build fertig").await;
            self.ctl().accept();
            let audio = tokio::time::timeout(WAIT, self.audios.recv())
                .await
                .expect("kein Audio-WebSocket")
                .unwrap();
            self.status("Im Gespräch").await;
            if open {
                let dev = self.call_dev.clone();
                until("Geräte offen", || {
                    dev.is_input_open() && dev.is_output_open()
                })
                .await;
            }
            (conn, audio)
        }

        fn hangups(&self) -> Vec<String> {
            self.calls.lock().unwrap().hangup.clone()
        }
    }

    fn ringing(id: &str) -> EventsMsg {
        EventsMsg::Event(ServerEvent::Ringing {
            call_id: id.into(),
            agent: Agent::new("codex", "Codex"),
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

    /// Enter aus dem Overlay zählt erst 500 ms, nachdem die Oberfläche das Overlay gezeigt hat.
    #[tokio::test(start_paused = true)]
    async fn controller_enter_guard_counts_from_overlay_shown() {
        let mut r = rig(Ok(()));
        let conn = r.connected().await;
        conn.out.send(ringing("c1")).await.unwrap();
        r.status("Klingelt: Build fertig").await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        r.ctl().send(Command::Accept { via_key: true });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(r.calls.lock().unwrap().accept.is_empty(), "vor dem Zeigen");
        r.ctl().send(Command::OverlayShown("c1".into()));
        tokio::time::sleep(Duration::from_millis(300)).await;
        r.ctl().send(Command::Accept { via_key: true });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            r.calls.lock().unwrap().accept.is_empty(),
            "innerhalb der Sperre"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        r.ctl().send(Command::Accept { via_key: true });
        until("angenommen", || r.calls.lock().unwrap().accept == ["c1"]).await;
    }

    #[tokio::test(start_paused = true)]
    async fn controller_sleep_disconnects_wake_reconnects_fast() {
        let mut r = rig(Ok(()));
        let conn = r.connected().await;
        conn.out.send(ringing("c1")).await.unwrap();
        r.status("Klingelt: Build fertig").await;

        r.inlets.sleep.send(true.into()).await.unwrap();
        tokio::time::timeout(WAIT, conn.out.closed())
            .await
            .expect("Verbindung nicht getrennt");
        // Langer Schlaf: keine neuen Versuche.
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert!(r.conns.try_recv().is_err());

        let woke = tokio::time::Instant::now();
        r.inlets.sleep.send(false.into()).await.unwrap();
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
        r.inlets.sleep.send(true.into()).await.unwrap();
        r.inlets.sleep.send(false.into()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(r.conns.try_recv().is_err());
        assert_eq!(r.calls.lock().unwrap().events, 1);
        r.status("Nicht gekoppelt").await;
    }

    fn last_account(r: &Rig) -> String {
        r.ui.log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|l| l.starts_with("account:"))
            .cloned()
            .unwrap_or_default()
    }

    /// Nach 401 oder 4003 zeigen die Einstellungen nicht mehr „gekoppelt“, sondern wieder die
    /// Felder zum Koppeln.
    #[tokio::test(start_paused = true)]
    async fn controller_unauthorized_or_removed_is_not_paired() {
        let removed = EventsMsg::Closed {
            stop: Some(cc_core::protocol::StopReason::Removed),
        };
        for msg in [EventsMsg::Unauthorized, removed] {
            let mut r = rig(Ok(()));
            let conn = r.connected().await;
            let a = last_account(&r);
            assert!(a.starts_with("account:Paired"), "{a}");
            conn.out.send(msg).await.unwrap();
            until("Konto nicht mehr gekoppelt", || {
                !last_account(&r).starts_with("account:Paired")
            })
            .await;
            let a = last_account(&r);
            assert!(a.starts_with("account:Revoked"), "{a}");
            assert!(a.contains("http://srv"), "{a}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn controller_unpaired_stays_unpaired_after_wake() {
        let (_, calls, conns, audios) = fake_net(Ok(()));
        let r = rig_with(Creds::Missing, calls, conns, audios);
        r.status("Nicht gekoppelt").await;
        r.inlets.sleep.send(true.into()).await.unwrap();
        r.inlets.sleep.send(false.into()).await.unwrap();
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
        let net: Arc<dyn Net> = net;
        let store = Arc::new(ScriptedStore(Mutex::new(vec![
            Err(StoreError::Locked),
            Ok(Some("tok".into())),
        ])));
        let creds = Creds::Pending {
            source: PendingSource::Locked {
                store,
                error: StoreError::Locked,
            },
            make_net: Box::new(move |t| {
                assert_eq!(t, "tok");
                Arc::clone(&net)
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
        let conn = r.next_conn().await;
        r.status("Verbinde …").await;
        // Abbruch vor `Connected`: Backoff, dann der nächste Versuch.
        conn.out
            .send(EventsMsg::Closed { stop: None })
            .await
            .unwrap();
        drop(conn);
        r.connected().await;
        let log = r.ui.log.lock().unwrap().clone();
        assert!(
            log.iter().any(|l| l.starts_with("status:Getrennt")),
            "{log:?}"
        );
        assert!(
            !log.iter().any(|l| l == "status:Nicht gekoppelt"),
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn controller_hangup_before_audio_ready_uses_rest() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        net.hold_audio
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let mut r = rig_with(Creds::Ready(net), calls, conns, audios);
        let (_conn, mut audio) = r.start_call(false).await;
        r.ctl().hangup();
        until("REST-Hangup", || r.hangups() == ["c1"]).await;
        r.status("Verbunden").await;
        // Der WebSocket kommt zu spät und wird verworfen; die Geräte bleiben zu.
        audio.release.take().unwrap().send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(r.call_dev.input_opens(), 0);
        assert!(audio.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn controller_unexpected_audio_close_hangs_up_rest() {
        let mut r = rig(Ok(()));
        let (_conn, audio) = r.start_call(true).await;
        audio.to_client.send(AudioIn::Closed).await.unwrap();
        until("REST-Hangup", || r.hangups() == ["c1"]).await;
        let dev = r.call_dev.clone();
        until("Geräte zu", || {
            !dev.is_input_open() && !dev.is_output_open()
        })
        .await;
        r.status("Verbunden").await;
    }

    #[tokio::test]
    async fn controller_bye_stops_pipeline_without_rest() {
        let mut r = rig(Ok(()));
        let (_conn, audio) = r.start_call(true).await;
        audio
            .to_client
            .send(AudioIn::Msg(AudioServerMsg::Bye(
                "assistant_hung_up".into(),
            )))
            .await
            .unwrap();
        let dev = r.call_dev.clone();
        until("Geräte zu", || {
            !dev.is_input_open() && !dev.is_output_open()
        })
        .await;
        r.status("Verbunden").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(r.hangups().is_empty());
        assert!(!audio.sent.lock().unwrap().iter().any(|m| m == "hangup"));
    }

    #[tokio::test]
    async fn controller_presence_reaches_events() {
        let mut r = rig(Ok(()));
        r.connected().await;
        let calls = Arc::clone(&r.calls);
        let last = move || calls.lock().unwrap().presence.last().copied();
        until("aktiv", || last() == Some((true, false))).await;
        r.inlets.active.send(false).unwrap();
        until("Leerlauf", || last() == Some((false, false))).await;
        r.inlets.dnd.send(true).unwrap();
        until("Nicht stören", || last() == Some((false, true))).await;
        r.inlets.active.send(true).unwrap();
        until("wieder aktiv", || last() == Some((true, true))).await;
    }

    /// Gesperrter Bildschirm zählt als inaktiv, auch wenn der Leerlauf noch nicht erreicht ist.
    #[tokio::test]
    async fn controller_locked_screen_counts_as_inactive() {
        let mut r = rig(Ok(()));
        r.connected().await;
        let calls = Arc::clone(&r.calls);
        let last = move || calls.lock().unwrap().presence.last().copied();
        until("aktiv", || last() == Some((true, false))).await;
        r.inlets.locked.send(true).unwrap();
        until("gesperrt = inaktiv", || last() == Some((false, false))).await;
        r.inlets.dnd.send(true).unwrap();
        until("gesperrt, Nicht stören", || last() == Some((false, true))).await;
        r.inlets.locked.send(false).unwrap();
        until("entsperrt = wieder aktiv", || last() == Some((true, true))).await;
        // Entsperrt, aber im Leerlauf: inaktiv.
        r.inlets.active.send(false).unwrap();
        r.inlets.locked.send(true).unwrap();
        r.inlets.locked.send(false).unwrap();
        until("Leerlauf", || last() == Some((false, true))).await;
    }

    #[tokio::test]
    async fn controller_sleep_during_call_hangs_up() {
        let mut r = rig(Ok(()));
        let (_conn, audio) = r.start_call(true).await;
        let (done, ack) = tokio::sync::oneshot::channel();
        r.inlets
            .sleep
            .send(SleepMsg {
                start: true,
                done: Some(done),
            })
            .await
            .unwrap();
        tokio::time::timeout(WAIT, ack)
            .await
            .expect("keine Rückmeldung")
            .expect("Rückmeldung verworfen");
        // Fertig heißt: über den WebSocket und per REST aufgelegt (der WebSocket-Schreiber
        // könnte vor dem Einschlafen nicht mehr dazu kommen).
        assert!(audio.sent.lock().unwrap().iter().any(|m| m == "hangup"));
        assert_eq!(r.calls.lock().unwrap().hangup_done, ["c1"]);
        let dev = r.call_dev.clone();
        until("Geräte zu", || {
            !dev.is_input_open() && !dev.is_output_open()
        })
        .await;
        r.status("Ruhezustand").await;
        r.inlets.sleep.send(false.into()).await.unwrap();
        r.connected().await;
    }

    /// Hängt das Auflegen per REST, kommt die Rückmeldung trotzdem nach höchstens 2 s.
    #[tokio::test(start_paused = true)]
    async fn controller_sleep_ack_after_at_most_2s() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        *net.hangup_delay.lock().unwrap() = Duration::from_secs(30);
        let mut r = rig_with(Creds::Ready(net), calls, conns, audios);
        let (_conn, _audio) = r.start_call(true).await;
        let (done, ack) = tokio::sync::oneshot::channel();
        let t0 = tokio::time::Instant::now();
        r.inlets
            .sleep
            .send(SleepMsg {
                start: true,
                done: Some(done),
            })
            .await
            .unwrap();
        tokio::time::timeout(WAIT, ack).await.unwrap().unwrap();
        let waited = t0.elapsed();
        assert!(
            waited >= SLEEP_HANGUP && waited < SLEEP_HANGUP + Duration::from_millis(500),
            "{waited:?}"
        );
        assert_eq!(r.hangups(), ["c1"]);
    }

    /// Ohne Gespräch kommt die Rückmeldung sofort.
    #[tokio::test]
    async fn controller_sleep_ack_without_call() {
        let mut r = rig(Ok(()));
        r.connected().await;
        let (done, ack) = tokio::sync::oneshot::channel();
        r.inlets
            .sleep
            .send(SleepMsg {
                start: true,
                done: Some(done),
            })
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(1), ack)
            .await
            .unwrap()
            .unwrap();
        assert!(r.hangups().is_empty());
    }

    /// Beenden mitten im Gespräch: zusätzlich zum Auflegen über den WebSocket (dessen
    /// Schreiber beim Abbau der Laufzeit verloren gehen kann) auch per REST, abgewartet.
    #[tokio::test]
    async fn controller_quit_during_call_also_hangs_up_rest() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        *net.hangup_delay.lock().unwrap() = Duration::from_millis(300);
        let mut r = rig_with(Creds::Ready(net), calls, conns, audios);
        let (_conn, audio) = r.start_call(true).await;
        r.ctl().send(Command::Quit);
        let task = r.task;
        tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        assert!(audio.sent.lock().unwrap().iter().any(|m| m == "hangup"));
        assert_eq!(r.calls.lock().unwrap().hangup_done, vec!["c1".to_string()]);
    }

    #[tokio::test(start_paused = true)]
    async fn controller_shutdown_waits_for_rest_hangup() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        net.hold_audio
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *net.hangup_delay.lock().unwrap() = Duration::from_millis(500);
        let mut r = rig_with(Creds::Ready(net), calls, conns, audios);
        let (_conn, _audio) = r.start_call(false).await;
        r.ctl().send(Command::Quit);
        let task = r.task;
        tokio::time::timeout(WAIT, task).await.unwrap().unwrap();
        assert_eq!(r.calls.lock().unwrap().hangup_done, vec!["c1".to_string()]);
    }

    /// Token-Speicher mit festen Antworten für `get` und `set`.
    struct PairStore {
        get: Result<Option<String>, StoreError>,
        set: Result<(), StoreError>,
        sets: Mutex<Vec<String>>,
    }

    impl TokenStore for PairStore {
        fn get(&self) -> Result<Option<String>, StoreError> {
            self.get.clone()
        }
        fn set(&self, t: &str) -> Result<(), StoreError> {
            self.sets.lock().unwrap().push(t.into());
            self.set.clone()
        }
        fn clear(&self) -> Result<(), StoreError> {
            Ok(())
        }
    }

    /// Ein HTTP-Server, der nur Koppeln und Entkoppeln kann und mitschreibt, was ankam
    /// (`METHODE PFAD TOKEN`).
    async fn pairing_server() -> (String, Arc<Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&log);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let head_end = loop {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break i + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let header = |name: &str| {
                        head.lines().find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case(name).then(|| v.trim().to_string())
                        })
                    };
                    let len: usize = header("content-length")
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    while buf.len() < head_end + len {
                        let n = sock.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                    let mut first = head.lines().next().unwrap_or("").split(' ');
                    let (method, path) = (first.next().unwrap_or(""), first.next().unwrap_or(""));
                    let token = header("authorization")
                        .and_then(|v| v.strip_prefix("Bearer ").map(str::to_string))
                        .unwrap_or_else(|| "-".into());
                    seen.lock()
                        .unwrap()
                        .push(format!("{method} {path} {token}"));
                    let (status, body) = match (method, path) {
                        ("POST", "/api/v1/devices/register") => (
                            "200 OK",
                            r#"{"device_id":"d9","device_token":"tok-neu","name":"Laptop"}"#,
                        ),
                        ("DELETE", "/api/v1/devices/me") => ("200 OK", r#"{"ok":true}"#),
                        _ => ("404 Not Found", r#"{"error":"nicht gefunden"}"#),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (base, log)
    }

    /// Gesperrter Schlüsselbund: gar nicht erst registrieren (der Code bliebe sonst verbraucht
    /// und auf dem Server ein Gerät ohne Token zurück).
    #[tokio::test]
    async fn pair_with_locked_store_does_not_register() {
        let (base, log) = pairing_server().await;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(PairStore {
            get: Err(StoreError::Locked),
            set: Ok(()),
            sets: Mutex::default(),
        });
        let r = pair(
            &base,
            "ABC123",
            "Laptop",
            store.clone(),
            &dir.path().join("c.toml"),
        )
        .await;
        assert_eq!(r, Err(PAIR_KEYRING_LOCKED.to_string()));
        assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
        assert!(store.sets.lock().unwrap().is_empty());
    }

    /// Schlägt das Speichern nach dem Registrieren fehl, wird das neue Gerät mit seinem Token
    /// wieder gelöscht, und die Konfiguration bleibt unverändert.
    #[tokio::test]
    async fn pair_store_failure_deletes_new_device() {
        let (base, log) = pairing_server().await;
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("c.toml");
        let store = Arc::new(PairStore {
            get: Ok(None),
            set: Err(StoreError::Locked),
            sets: Mutex::default(),
        });
        let r = pair(&base, "ABC123", "Laptop", store.clone(), &cfg).await;
        assert_eq!(r, Err(PAIR_KEYRING_LOCKED.to_string()));
        assert_eq!(
            *log.lock().unwrap(),
            [
                "POST /api/v1/devices/register -",
                "DELETE /api/v1/devices/me tok-neu"
            ]
        );
        assert_eq!(*store.sets.lock().unwrap(), ["tok-neu"]);
        assert_eq!(Config::load(&cfg).unwrap().server_url, None);
    }

    #[tokio::test]
    async fn pair_happy_path_stores_token_and_server() {
        let (base, log) = pairing_server().await;
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("c.toml");
        let store = Arc::new(PairStore {
            get: Ok(None),
            set: Ok(()),
            sets: Mutex::default(),
        });
        pair(&base, "ABC123", "Laptop", store.clone(), &cfg)
            .await
            .unwrap();
        assert_eq!(*log.lock().unwrap(), ["POST /api/v1/devices/register -"]);
        assert_eq!(*store.sets.lock().unwrap(), ["tok-neu"]);
        assert_eq!(Config::load(&cfg).unwrap().server_url, Some(base));
    }

    /// Secret Service, der erst nach `ready_after` Anfragen antwortet (`usize::MAX`: nie).
    struct FakeStores {
        probes: std::sync::atomic::AtomicUsize,
        ready_after: usize,
        secret: Arc<dyn TokenStore>,
        file: Arc<dyn TokenStore>,
    }

    impl StoreFactory for FakeStores {
        fn secret_service(&self) -> Option<Arc<dyn TokenStore>> {
            let n = self
                .probes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1;
            (n >= self.ready_after).then(|| Arc::clone(&self.secret))
        }
        fn file(&self) -> Arc<dyn TokenStore> {
            Arc::clone(&self.file)
        }
    }

    fn token(t: Option<&str>) -> Arc<dyn TokenStore> {
        Arc::new(ScriptedStore(Mutex::new(vec![Ok(t.map(String::from))])))
    }

    fn stores(ready_after: usize, secret: Option<&str>, file: Option<&str>) -> Arc<FakeStores> {
        Arc::new(FakeStores {
            probes: 0.into(),
            ready_after,
            secret: token(secret),
            file: token(file),
        })
    }

    fn make_net_for(net: Arc<FakeNet>) -> MakeNet {
        Box::new(move |_| Arc::clone(&net) as Arc<dyn Net>)
    }

    #[test]
    fn initial_creds_choices() {
        let net = || make_net_for(fake_net(Ok(())).0);
        // Secret Service da, Token drin: los.
        assert!(matches!(
            initial_creds(stores(1, Some("t"), None), net()),
            Creds::Ready(_)
        ));
        // Secret Service da, kein Token: nicht gekoppelt.
        assert!(matches!(
            initial_creds(stores(1, None, None), net()),
            Creds::Missing
        ));
        // Secret Service gesperrt: warten.
        let locked = Arc::new(FakeStores {
            probes: 0.into(),
            ready_after: 1,
            secret: Arc::new(ScriptedStore(Mutex::new(vec![Err(StoreError::Locked)]))),
            file: token(None),
        });
        assert!(matches!(
            initial_creds(locked, net()),
            Creds::Pending {
                source: PendingSource::Locked { .. },
                ..
            }
        ));
        // Kein Secret Service, aber eine Token-Datei: die Datei.
        assert!(matches!(
            initial_creds(stores(usize::MAX, None, Some("f")), net()),
            Creds::Ready(_)
        ));
        // Kein Secret Service und keine Datei: auf den Schlüsselbund warten.
        assert!(matches!(
            initial_creds(stores(usize::MAX, None, None), net()),
            Creds::Pending {
                source: PendingSource::WaitSecretService(_),
                ..
            }
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn controller_waits_for_secret_service() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        let f = stores(3, Some("tok"), None);
        let creds = initial_creds(f.clone(), make_net_for(net));
        let mut r = rig_with(creds, calls, conns, audios);
        r.status("Warte auf Schlüsselbund …").await;
        tokio::time::sleep(Duration::from_secs(31)).await;
        assert!(r.conns.try_recv().is_err());
        assert_eq!(f.probes.load(std::sync::atomic::Ordering::SeqCst), 2);
        // Dritte Anfrage nach 60 s: der Secret Service antwortet, das Token ist da.
        tokio::time::sleep(Duration::from_secs(30)).await;
        r.connected().await;
        assert!(!r.logged("status:Nicht gekoppelt"));
    }

    #[tokio::test(start_paused = true)]
    async fn controller_secret_service_absent_falls_back_to_file() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        let f = stores(usize::MAX, None, None);
        let creds = initial_creds(f.clone(), make_net_for(net));
        let r = rig_with(creds, calls, conns, audios);
        r.status("Warte auf Schlüsselbund …").await;
        tokio::time::sleep(Duration::from_secs(100)).await;
        assert_eq!(
            *r.ctl().status_watch().borrow(),
            "Warte auf Schlüsselbund …"
        );
        tokio::time::sleep(Duration::from_secs(25)).await;
        // Nach 2 min gilt die Token-Datei; die ist leer, also nicht gekoppelt.
        r.status("Nicht gekoppelt").await;
        let probes = f.probes.load(std::sync::atomic::Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert_eq!(f.probes.load(std::sync::atomic::Ordering::SeqCst), probes);
        assert_eq!(r.calls.lock().unwrap().events, 0);
    }

    #[tokio::test]
    async fn controller_pair_connects_without_restart() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let accounts = Arc::new(FakeAccounts {
            net,
            log: Arc::clone(&log),
        });
        let mut r = rig_full(Creds::Missing, calls, conns, audios, Some(accounts));
        r.status("Nicht gekoppelt").await;
        assert!(r.logged("account:Unpaired"));
        r.ctl().send(Command::Pair {
            server_url: "http://neu.example/".into(),
            code: "ABC123".into(),
        });
        r.connected().await;
        assert!(r.logged("paired:http://neu.example"));
        assert!(r.logged(r#"account:Paired { server: "http://neu.example" }"#));
        assert_eq!(
            log.lock().unwrap().as_slice(),
            ["pair:http://neu.example/:ABC123:Testgerät"]
        );
    }

    #[tokio::test]
    async fn controller_unpair_disconnects_and_forgets() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let accounts = Arc::new(FakeAccounts {
            net: Arc::clone(&net),
            log: Arc::clone(&log),
        });
        let mut r = rig_full(
            Creds::Ready(net),
            Arc::clone(&calls),
            conns,
            audios,
            Some(accounts),
        );
        r.connected().await;
        r.ctl().send(Command::Unpair);
        r.status("Nicht gekoppelt").await;
        until("Antwort", || r.logged("Unpaired")).await;
        assert!(r.logged("account:Unpaired"));
        until("DELETE /devices/me", || calls.lock().unwrap().unpair == 1).await;
        assert_eq!(log.lock().unwrap().as_slice(), ["forget:http://srv"]);
        // Kein Neuverbinden, auch nicht nach dem Aufwachen.
        r.inlets.sleep.send(false.into()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(r.conns.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn controller_unpair_deletes_device_after_rest_hangup() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        // Kein Audio-WebSocket: das Auflegen geht per REST und dauert.
        net.hold_audio
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *net.hangup_delay.lock().unwrap() = Duration::from_millis(500);
        let accounts = Arc::new(FakeAccounts {
            net: Arc::clone(&net),
            log: Arc::new(Mutex::new(Vec::new())),
        });
        let mut r = rig_full(
            Creds::Ready(net),
            Arc::clone(&calls),
            conns,
            audios,
            Some(accounts),
        );
        let (_conn, _audio) = r.start_call(false).await;
        r.ctl().send(Command::Unpair);
        until("DELETE /devices/me", || calls.lock().unwrap().unpair == 1).await;
        let c = calls.lock().unwrap();
        assert_eq!(c.hangup, vec!["c1".to_string()]);
        // Erst aufgelegt (mit dem alten Token), dann das Gerät gelöscht.
        assert_eq!(c.unpair_after_hangups, vec![1]);
    }

    #[tokio::test]
    async fn controller_show_overlay_passes_reason() {
        let mut r = rig(Ok(()));
        let conn = r.connected().await;
        conn.out.send(ringing("c1")).await.unwrap();
        until("Overlay mit Grund", || {
            r.logged("overlay:Codex:Build fertig:None")
        })
        .await;
    }

    #[tokio::test]
    async fn controller_history_and_settings_reply() {
        let (net, calls, conns, audios) = fake_net(Ok(()));
        let log = Arc::new(Mutex::new(Vec::new()));
        let accounts = Arc::new(FakeAccounts {
            net: Arc::clone(&net),
            log: Arc::clone(&log),
        });
        let (inlets, ports) = channels();
        let ui = FakeUi::default();
        let idle = Arc::new(Mutex::new(Vec::new()));
        let idle_seen = Arc::clone(&idle);
        let ctl = Controller::new(
            Settings::default(),
            Creds::Ready(net),
            Arc::new(FakeAudio {
                call: FakeBackend::new(MONO48, MONO48),
                ringtone: FakeBackend::new(MONO48, MONO48),
            }),
            Box::new(ui.clone()),
            ports,
        )
        .with_accounts(accounts)
        .on_idle_timeout(move |s| idle_seen.lock().unwrap().push(s));
        let task = tokio::spawn(ctl.run());
        let has = |what: &str| ui.log.lock().unwrap().iter().any(|l| l == what);
        inlets.control.send(Command::LoadHistory);
        until("Verlauf", || has("history:1")).await;
        inlets.control.send(Command::SaveSettings(UserSettings {
            idle_timeout_secs: Some(300),
            ringtone_volume: Some(0.25),
            device_name: Some("Laptop".into()),
        }));
        until("Gespeichert", || has("saved:Ok(())")).await;
        assert_eq!(idle.lock().unwrap().as_slice(), [300]);
        // Nur Geändertes geht weiter; der Idle-Timeout bleibt dann unberührt.
        inlets.control.send(Command::SaveSettings(UserSettings {
            ringtone_volume: Some(0.5),
            ..UserSettings::default()
        }));
        until("zweimal gespeichert", || {
            ui.log
                .lock()
                .unwrap()
                .iter()
                .filter(|l| *l == "saved:Ok(())")
                .count()
                == 2
        })
        .await;
        assert_eq!(idle.lock().unwrap().as_slice(), [300]);
        // Ein leerer Gerätename wird abgelehnt und nicht gespeichert.
        inlets.control.send(Command::SaveSettings(UserSettings {
            device_name: Some("  ".into()),
            ..UserSettings::default()
        }));
        until("abgelehnt", || {
            ui.log
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("saved:Err"))
        })
        .await;
        assert_eq!(
            log.lock().unwrap().as_slice(),
            [
                "save:Some(300):Some(0.25):Some(\"Laptop\")",
                "save:None:Some(0.5):None"
            ]
        );
        drop((calls, conns, audios));
        inlets.control.send(Command::Quit);
        task.await.unwrap();
    }

    #[test]
    fn status_texts() {
        use cc_core::state::PresenceState;
        let snap = |conn, call| Snapshot {
            conn,
            call,
            agent: Agent::default(),
            presence: PresenceState {
                active: true,
                dnd: false,
            },
        };
        let idle = |c| status_text(&snap(c, CallView::Idle), None);
        assert_eq!(idle(ConnState::Connected), "Verbunden");
        assert_eq!(idle(ConnState::Sleeping), "Ruhezustand");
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
