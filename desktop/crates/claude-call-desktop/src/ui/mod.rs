//! Oberfläche mit Rune: Tray, Overlay „Claude ruft an“ und ein Fenster mit den Seiten
//! Gespräch, Letzte Anrufe und Einstellungen.
//!
//! Die Ansichten sind reine Funktionen von [`Main`] bzw. [`overlay::Incoming`]. Der Controller
//! läuft auf einem eigenen Tokio-Thread und schiebt Schnappschüsse über [`RuneUi`] (die
//! `UiSink`-Variante für Rune) mit `AppHandle::update`/`OverlayHandle::update` herein.
//! Aktionen der Oberfläche gehen als [`Command`] an den Controller.

pub mod agent_logos;
pub mod agent_mark;
pub mod call_window;
pub mod history;
pub mod overlay;
pub mod settings;
pub mod theme;
pub mod tray;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cc_core::config::Config;
use cc_core::protocol::Agent;
use cc_core::state::{CallView, ConnState, Snapshot};
use rune::tok::{radius, space};
use rune::{
    App, AppHandle, AppSpec, Cx, El, Key, KeyEvent, OverlayHandle, Tray, TrayEvent, TraySpec, Tx,
    col, row, text,
};

use crate::controller::{Account, Command, Reply, UiSink};
use call_window::{CallPhase, CallVm};
use history::{Detail, HistoryRow, HistoryState};
use overlay::Incoming;
use settings::{Notice, PairState, SettingsForm};
use theme::{Palette, font, palette};

/// Wohin Aktionen der Oberfläche gehen (echt: an den Controller).
pub type Act = Arc<dyn Fn(Command) + Send + Sync>;

pub const APP_ID: &str = "dev.claudecall.Desktop";
pub const WINDOW_SIZE: (f32, f32) = (460.0, 620.0);

/// Ohne Controller (Bilder ohne Bildschirm): Aktionen verpuffen.
pub fn no_act() -> Act {
    Arc::new(|_| {})
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Call,
    History,
    Settings,
}

/// Zustand des Fensters.
pub struct Main {
    pub page: Page,
    /// Statuszeile des Controllers (wie im Tray).
    pub status: String,
    pub conn: ConnState,
    pub call: CallVm,
    pub history: HistoryState,
    pub settings: SettingsForm,
    /// Rückmeldung auf der Seite „Gespräch“ (etwa ein fehlgeschlagener Testanruf).
    pub flash: Option<Notice>,
    pub act: Act,
}

impl Main {
    pub fn new(config: &Config, act: Act) -> Main {
        Main {
            page: Page::Call,
            status: "Startet …".into(),
            conn: ConnState::Connecting,
            call: CallVm::default(),
            history: HistoryState::default(),
            settings: SettingsForm::from_config(config),
            flash: None,
            act,
        }
    }

    pub fn send(&self, c: Command) {
        (self.act)(c);
    }

    pub fn apply_snapshot(&mut self, s: &Snapshot, now: Instant) {
        self.conn = s.conn;
        self.call.apply(s, now);
    }

    /// Seite wechseln; der Verlauf lädt dabei neu.
    pub fn goto(&mut self, page: Page) {
        self.page = page;
        if page == Page::History {
            self.history.loading = true;
            self.history.detail = None;
            self.send(Command::LoadHistory);
        }
    }

    pub fn open_detail(&mut self, row: HistoryRow) {
        let id = row.id.clone();
        self.history.detail = Some(Detail {
            row,
            lines: None,
            error: None,
        });
        self.send(Command::LoadCall(id));
    }

    pub fn reply(&mut self, r: Reply) {
        match r {
            Reply::History(Ok(calls)) => {
                let tz = chrono::Local;
                self.history.rows = calls
                    .iter()
                    .map(|c| HistoryRow::from_record(c, &tz))
                    .collect();
                self.history.loading = false;
                self.history.loaded = true;
                self.history.error = None;
            }
            Reply::History(Err(e)) => {
                self.history.loading = false;
                self.history.error = Some(e);
            }
            Reply::CallDetail(r) => {
                let Some(d) = &mut self.history.detail else {
                    return;
                };
                match r {
                    Ok(detail) if detail.call.id == d.row.id => {
                        d.lines = Some(history::detail_lines(&detail));
                    }
                    Ok(_) => {}
                    Err(e) => d.error = Some(e),
                }
            }
            Reply::Paired(r) => {
                self.settings.pairing = false;
                self.settings.pair_notice = Some(match r {
                    Ok(server) => {
                        self.settings.code = rune::TextEdit::new("");
                        Notice {
                            ok: true,
                            text: format!("Gekoppelt mit {server}"),
                        }
                    }
                    Err(e) => Notice { ok: false, text: e },
                });
            }
            Reply::Unpaired => {
                self.settings.pair_notice = Some(Notice {
                    ok: true,
                    text: "Entkoppelt".into(),
                });
            }
            Reply::SettingsSaved(r) => {
                self.settings.saved(r.is_ok());
                self.settings.notice = Some(match r {
                    Ok(()) => Notice {
                        ok: true,
                        text: "Gespeichert".into(),
                    },
                    Err(e) => Notice {
                        ok: false,
                        text: format!("Nicht gespeichert: {e}"),
                    },
                });
            }
            Reply::TestCall(r) => {
                self.flash = Some(match r {
                    Ok(()) => Notice {
                        ok: true,
                        text: "Testanruf angefordert".into(),
                    },
                    Err(e) => Notice {
                        ok: false,
                        text: format!("Testanruf: {e}"),
                    },
                });
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Fenster
// ---------------------------------------------------------------------------

const TABS: [(Page, &str, &str); 3] = [
    (Page::Call, "tab-call", "Gespräch"),
    (Page::History, "tab-history", "Letzte Anrufe"),
    (Page::Settings, "tab-settings", "Einstellungen"),
];

pub fn main_view(s: &Main, cx: &mut Cx<Main>) -> El {
    let p = palette(cx.system_dark());
    let page = match s.page {
        Page::Call => call_window::view(s, cx),
        Page::History => history::view(s, cx),
        Page::Settings => settings::view(s, cx),
    };
    col()
        .key("main")
        .w_full()
        .h_full()
        .fill(p.bg)
        .padding(space::S6 - 4.0)
        .gap(space::S3 + 2.0)
        .child(header(s, &p))
        .child(tabs(s, &p))
        .child(col().key("page").w_full().grow(1.0).min_h(0.0).child(page))
}

/// Wie das Tray-Symbol: stumm rot, klingelt oder im Gespräch blau, verbunden grün.
fn status_color(s: &Main, p: &Palette) -> rune::Color {
    if s.call.active() && s.call.muted {
        p.red
    } else if s.call.active() || s.call.phase == CallPhase::Ringing {
        p.accent
    } else if s.conn == ConnState::Connected {
        p.green
    } else {
        p.text2
    }
}

fn header(s: &Main, p: &Palette) -> El {
    row()
        .key("header")
        .w_full()
        .center_y()
        .justify_between()
        .child(
            text("Claude Call")
                .key("title")
                .font(font::HEADLINE)
                .color(p.text),
        )
        .child(
            row()
                .key("status")
                .center_y()
                .gap(space::S2)
                .shrink()
                .child(theme::dot(status_color(s, p), 8.0))
                .child(
                    text(s.status.clone())
                        .key("status-text")
                        .font(font::SMALL)
                        .color(p.text2)
                        .truncate(),
                ),
        )
}

fn tabs(s: &Main, p: &Palette) -> El {
    let mut r = row()
        .key("tabs")
        .role("tablist")
        .w_full()
        .padding(3.0)
        .gap(2.0)
        .radius(radius::MD + 2.0)
        .fill(p.field);
    for (page, key, label) in TABS {
        let on = s.page == page;
        let mut tab = row()
            .key(key)
            .role("tab")
            .label(label)
            .checked(on)
            .focusable(true)
            .grow(1.0)
            .h(30.0)
            .center()
            .radius(radius::MD)
            .fill(if on {
                p.tab_on
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(p.hover)
            .on_press(move |s: &mut Main| s.goto(page))
            .child(
                text(label)
                    .font(font::BUTTON)
                    .color(if on { p.text } else { p.text2 })
                    .a11y_hidden(),
            );
        if on {
            tab = tab.shadow(1.0, 2.0, p.shadow_soft);
        }
        r = r.child(tab);
    }
    r
}

/// Strg+W schließt das Fenster, das Gespräch läuft weiter.
pub fn main_key(s: &mut Main, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('w') {
        tx.close_window();
        return true;
    }
    match &ev.key {
        Key::Escape if s.page == Page::History && s.history.detail.is_some() => {
            s.history.detail = None;
        }
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------------------
// Szenen für Bilder ohne Bildschirm
// ---------------------------------------------------------------------------

fn demo_lines() -> Vec<call_window::Line> {
    use call_window::Line;
    let l = |assistant, text: &str, interrupted, partial| Line {
        assistant,
        text: text.into(),
        interrupted,
        partial,
    };
    vec![
        l(
            true,
            "Hallo, der Build ist durch. Soll ich auf Produktion deployen?",
            false,
            false,
        ),
        l(false, "Ja, aber zuerst die Migration prüfen.", false, false),
        l(
            true,
            "Gut, ich schaue mir die Migration an und melde mich dann, bevor ich",
            true,
            false,
        ),
        l(
            false,
            "Und schick mir danach eine kurze Zusammenfassung",
            false,
            true,
        ),
    ]
}

fn scene_call(s: &mut Main, phase: CallPhase) {
    s.page = Page::Call;
    s.conn = ConnState::Connected;
    s.status = "Im Gespräch".into();
    s.call = CallVm {
        agent: Agent::default(),
        phase,
        reason: "Build ist fertig, soll ich deployen?".into(),
        started: None,
        secs: 83,
        muted: false,
        lines: demo_lines(),
    };
}

fn demo_rows() -> Vec<HistoryRow> {
    let r = |(agent, name): (&str, &str),
             time: &str,
             reason: &str,
             duration: &str,
             result: &str,
             on: Option<&str>| {
        HistoryRow {
            id: time.into(),
            agent: Agent::new(agent, name),
            time: time.into(),
            reason: reason.into(),
            duration: duration.into(),
            result: result.into(),
            answered_on: on.map(Into::into),
        }
    };
    vec![
        r(
            ("claude", "Claude"),
            "13.12. 14:05",
            "Build ist fertig, soll ich deployen?",
            "3:12",
            "Du hast aufgelegt",
            Some("Laptop"),
        ),
        r(
            ("codex", "Codex"),
            "13.12. 11:40",
            "Die Tests schlagen auf dem CI-Server fehl, ich brauche eine Entscheidung zur Datenbank",
            "–",
            "Auf anderem Gerät angenommen",
            Some("Pixel 9"),
        ),
        r(
            ("gemini", "Gemini"),
            "12.12. 18:22",
            "Frage zur Migration",
            "–",
            "Nicht angenommen",
            None,
        ),
        r(
            ("cursor", "Cursor"),
            "12.12. 09:03",
            "Deploy abgeschlossen",
            "0:47",
            "Cursor hat aufgelegt",
            Some("Laptop"),
        ),
        r(
            ("copilot", "GitHub Copilot"),
            "11.12. 16:55",
            "Review fertig",
            "–",
            "Abgelehnt",
            None,
        ),
    ]
}

fn scene_history(s: &mut Main) {
    s.page = Page::History;
    s.conn = ConnState::Connected;
    s.status = "Verbunden".into();
    s.history = HistoryState {
        loading: false,
        loaded: true,
        error: None,
        rows: demo_rows(),
        detail: None,
    };
}

fn scene_settings(s: &mut Main, pair: PairState) {
    s.page = Page::Settings;
    s.conn = match pair {
        PairState::Paired { .. } => ConnState::Connected,
        PairState::Revoked { .. } => ConnState::Unauthorized,
        _ => ConnState::Unpaired,
    };
    s.status = match &pair {
        PairState::Unpaired | PairState::Revoked { .. } => "Nicht gekoppelt".into(),
        PairState::Paired { .. } => "Verbunden".into(),
        PairState::Locked { issue, .. } => issue.clone(),
    };
    s.settings.server = rune::TextEdit::new(match &pair {
        PairState::Unpaired => "",
        PairState::Paired { server }
        | PairState::Locked { server, .. }
        | PairState::Revoked { server, .. } => server,
    });
    s.settings.device_name = rune::TextEdit::new("Laptop");
    s.settings.idle_minutes = 2;
    s.settings.volume_pct = 80;
    s.settings.pair = pair;
}

const SERVER: &str = "https://call.example.org";

/// Name und Aufbau einer Szene.
pub type Scene = (&'static str, fn(&mut Main));

pub const SCENES: &[Scene] = &[
    ("call-idle", |s| {
        s.page = Page::Call;
        s.conn = ConnState::Connected;
        s.status = "Verbunden".into();
    }),
    ("call-connecting", |s| {
        scene_call(s, CallPhase::Connecting);
        s.status = "Gespräch wird verbunden …".into();
        s.call.lines.clear();
        s.call.secs = 0;
    }),
    ("call-speaking", |s| scene_call(s, CallPhase::Speaking)),
    ("call-codex", |s| {
        scene_call(s, CallPhase::Speaking);
        s.call.agent = Agent::new("codex", "Codex");
    }),
    ("call-listening", |s| scene_call(s, CallPhase::Listening)),
    ("call-thinking", |s| scene_call(s, CallPhase::Thinking)),
    ("call-muted", |s| {
        scene_call(s, CallPhase::Listening);
        s.call.muted = true;
        s.status = "Im Gespräch (stumm)".into();
    }),
    ("call-ended", |s| {
        scene_call(s, CallPhase::Ended("Du hast aufgelegt".into()));
        s.status = "Verbunden".into();
    }),
    ("history-empty", |s| {
        scene_history(s);
        s.history.rows.clear();
    }),
    ("history-list", scene_history),
    ("history-detail", |s| {
        scene_history(s);
        let row = s.history.rows[0].clone();
        s.history.detail = Some(Detail {
            row,
            lines: Some(demo_lines().into_iter().filter(|l| !l.partial).collect()),
            error: None,
        });
    }),
    ("settings-unpaired", |s| {
        scene_settings(s, PairState::Unpaired)
    }),
    ("settings-paired", |s| {
        scene_settings(
            s,
            PairState::Paired {
                server: SERVER.into(),
            },
        )
    }),
    ("settings-revoked", |s| {
        scene_settings(
            s,
            PairState::Revoked {
                server: SERVER.into(),
                reason: crate::controller::REVOKED_UNAUTHORIZED.into(),
            },
        )
    }),
    ("settings-locked", |s| {
        scene_settings(
            s,
            PairState::Locked {
                server: SERVER.into(),
                issue: "Schlüsselbund gesperrt".into(),
            },
        )
    }),
];

// ---------------------------------------------------------------------------
// App aufbauen
// ---------------------------------------------------------------------------

/// Fenster und Overlay. Ohne Fenster beim Start (Tray-App); Schließen gibt die GPU frei.
pub fn build_app(config: &Config, act: Act) -> (App<Main>, OverlayHandle<Incoming>) {
    let main_act = Arc::clone(&act);
    let config = config.clone();
    let spec = AppSpec::<Main> {
        scenes: SCENES,
        on_key: Some(main_key),
        ..AppSpec::new("Claude Call", WINDOW_SIZE, || unreachable!(), main_view)
    };
    let mut app = App::new_with(spec, move || Main::new(&config, main_act))
        .app_id(APP_ID)
        .windowless()
        .release_gpu_when_closed();
    let overlay = app.overlay(overlay::spec(), Incoming::new(act));
    (app, overlay)
}

/// `claude-call render …`: Runes Werkzeuge ohne Bildschirm (`--snap`, `--tree`, `--scene`,
/// `--window claude-call-incoming`, `--theme`).
pub fn render(args: Vec<String>) -> Result<(), String> {
    let (app, _overlay) = build_app(&Config::default(), no_act());
    app.args(args).try_run()
}

/// Die `UiSink`-Variante für Rune. Läuft im Controller-Thread und reicht alles per
/// `update` an die Rune-Threads weiter; blockiert nie.
pub struct RuneUi {
    app: AppHandle<Main>,
    overlay: OverlayHandle<Incoming>,
    tray: Arc<Mutex<Option<Tray>>>,
    tray_kind: Mutex<Option<tray::TrayKind>>,
}

impl RuneUi {
    pub fn new(
        app: AppHandle<Main>,
        overlay: OverlayHandle<Incoming>,
        tray: Arc<Mutex<Option<Tray>>>,
    ) -> RuneUi {
        RuneUi {
            app,
            overlay,
            tray,
            tray_kind: Mutex::new(None),
        }
    }
}

/// Postet die Benachrichtigung „Verpasster Anruf“ über `post` (echt: `rune_notify::post`).
/// Bewusst bei jedem Anruf neu und ohne beim Start gemerkten Wert: auf Linux meldet
/// rune_notify erst `true`, wenn sein Hintergrund-Worker den Dienst gefunden hat.
pub fn post_missed(
    post: &dyn Fn(&rune_notify::Notification) -> bool,
    call_id: &str,
    agent: &Agent,
    reason: &str,
) -> bool {
    let mut n = rune_notify::Notification::new(format!("missed-{call_id}"), "Verpasster Anruf")
        .body(format!("{} hat angerufen: {reason}", agent.name))
        .action("history", "Verlauf öffnen")
        .info("call_id", call_id);
    if let Some(logo) = agent_mark::notification_image(agent) {
        n = n.avatar(logo);
    }
    let ok = post(&n);
    if !ok {
        tracing::warn!("Benachrichtigung „Verpasster Anruf“ nicht gesendet: {reason}");
    }
    ok
}

impl UiSink for RuneUi {
    fn snapshot(&self, s: &Snapshot) {
        let snap = s.clone();
        self.app
            .update(move |m, _| m.apply_snapshot(&snap, Instant::now()));
        if let CallView::Ringing { reason, note, .. } = &s.call {
            // „Auf anderem Gerät angenommen“: nichts mehr anzunehmen, die Tastatur geht zurück.
            if note.is_some() {
                self.overlay.release_keys();
            }
            let (agent, reason, note) = (s.agent.clone(), reason.clone(), note.map(str::to_string));
            self.overlay.update(move |o, _| {
                o.agent = agent;
                o.reason = reason;
                o.note = note;
            });
        }
        let kind = tray::TrayKind::of(s);
        let mut last = self.tray_kind.lock().unwrap_or_else(|e| e.into_inner());
        if *last != Some(kind) {
            *last = Some(kind);
            if let Some(t) = self.tray.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
                && let Err(e) = t.set_icon(tray::icon(kind))
            {
                tracing::debug!("Tray-Icon: {e}");
            }
        }
    }

    fn show_overlay(&self, call_id: &str, agent: &Agent, reason: &str, note: Option<&str>) {
        // Erst den Inhalt dieses Anrufs, dann zeigen: sonst blitzt der vorige Grund auf.
        let (id, agent, reason, note) = (
            call_id.to_string(),
            agent.clone(),
            reason.to_string(),
            note.map(str::to_string),
        );
        self.overlay.update(move |o, _| {
            o.call_id = id;
            o.agent = agent;
            o.reason = reason;
            o.note = note;
        });
        self.overlay.show();
        // Das Overlay nimmt den Fokus nicht von selbst (FINDINGS.md).
        self.overlay.request_keys();
        // Die Enter-Sperre beginnt erst, wenn das Bild wirklich auf dem Schirm ist.
        let id = call_id.to_string();
        self.overlay.after_presented(move |o, outcome, _| {
            if outcome.is_presented() {
                (o.act)(Command::OverlayShown(id));
            }
        });
    }

    fn hide_overlay(&self) {
        self.overlay.release_keys();
        self.overlay.hide();
        self.overlay.update(|o, _| o.note = None);
    }

    fn open_call_window(&self) {
        self.app.update(|m, _| m.page = Page::Call);
        self.app.open();
    }

    fn notify_missed(&self, call_id: &str, agent: &Agent, reason: &str) {
        post_missed(&rune_notify::post, call_id, agent, reason);
    }

    fn status(&self, text: &str) {
        let t = text.to_string();
        self.app.update(move |m, _| m.status = t);
        if let Some(tr) = self.tray.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            tr.set_menu(tray::menu(text));
            tr.set_tooltip(format!("Claude Call – {text}"));
        }
    }

    fn show(&self) {
        self.app.open();
    }

    fn account(&self, a: &Account) {
        let pair = PairState::from_account(a);
        self.app.update(move |m, _| {
            // Zum erneuten Koppeln steht die bisherige Serveradresse schon im Feld.
            if let PairState::Revoked { server, .. } = &pair
                && m.settings.server.text.trim().is_empty()
            {
                m.settings.server = rune::TextEdit::new(server.clone());
            }
            m.settings.pair = pair;
        });
    }

    fn reply(&self, r: Reply) {
        self.app.update(move |m, _| m.reply(r));
    }
}

/// Öffnet das Fenster auf `page`.
pub fn open_page(app: &AppHandle<Main>, page: Page, token: Option<String>) {
    app.update(move |m, _| m.goto(page));
    match token {
        Some(t) => app.activate(t),
        None => app.open(),
    }
}

/// Das Tray beim Start: grau („getrennt“), mit Menü. Bewusst ohne `icon_name`: hat das
/// Symbolthema den Namen (Breeze hat `call-start`), zeichnen SNI-Hosts wie KDE das Thema-Icon
/// und ignorieren die Pixmaps; die fünf Zustands-Icons wären dann nie zu sehen.
pub fn tray_spec() -> TraySpec {
    TraySpec::new(
        APP_ID,
        "Claude Call",
        tray::icon(tray::TrayKind::Disconnected),
    )
    .tooltip("Claude Call")
    .menu(tray::menu("Startet …"))
}

/// Tray mit Menü. Ein Klick öffnet das Anruffenster, wenn ein Gespräch läuft, sonst den Verlauf.
pub fn start_tray(
    app: &AppHandle<Main>,
    act: Act,
    quit: impl Fn() + Send + Sync + 'static,
) -> Option<Tray> {
    let h = app.clone();
    let result = Tray::new(tray_spec(), move |ev| match ev {
        TrayEvent::Activate { token } => {
            // Ob ein Gespräch läuft, weiß der Fensterzustand: dort entscheiden.
            h.update(|m, _| {
                let page = if m.call.active() {
                    Page::Call
                } else {
                    Page::History
                };
                m.goto(page);
            });
            match token {
                Some(t) => h.activate(t),
                None => h.open(),
            }
        }
        TrayEvent::Menu(id) => match id.as_str() {
            tray::MENU_TEST_CALL => act(Command::TestCall),
            tray::MENU_HISTORY => open_page(&h, Page::History, None),
            tray::MENU_SETTINGS => open_page(&h, Page::Settings, None),
            tray::MENU_QUIT => quit(),
            _ => {}
        },
        _ => {}
    });
    match result {
        Ok(t) => Some(t),
        Err(e) => {
            tracing::warn!("Kein Tray: {e}");
            None
        }
    }
}

/// Zählt die Gesprächsdauer im Fenster weiter (einmal pro halbe Sekunde, nur bei Änderung).
pub fn start_clock(app: &AppHandle<Main>) {
    let h = app.clone();
    let spawned = std::thread::Builder::new()
        .name("ui-clock".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(500));
                h.update_if(|m, _| m.call.tick(Instant::now()));
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("Uhr der Oberfläche nicht gestartet: {e}");
    }
}
