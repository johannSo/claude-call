//! Claude Call Desktop: Tray, Overlay „Claude ruft an“ und Anruffenster mit Rune. Mit
//! `--headless` läuft nur der Controller und schreibt ins Log.

mod cli;
mod controller;
mod dbus;
mod dnd;
#[cfg(test)]
mod e2e;
mod idle;
mod lock;
mod secrets;
mod sleep;
#[cfg(test)]
mod testutil;
mod ui;

use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cc_core::config::{self, Config};
use clap::Parser;
use cli::{Cli, Command};
use controller::{
    AudioFactory, Controller, CpalAudio, FakeAudio, HeadlessUi, Inlets, Ports, Settings,
    SystemAccounts, UiSink,
};
use dbus::Claim;

/// So lange darf der Controller beim Beenden noch auflegen und aufräumen.
const QUIT_GRACE: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    init_logging();
    let args = Cli::parse();
    if let Some(Command::Render { args }) = args.command {
        return match ui::render(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("Tokio-Laufzeit: {e}");
            return ExitCode::FAILURE;
        }
    };
    let headless = args.headless;
    let parts = match rt.block_on(prepare(args)) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if headless {
        rt.block_on(run_controller(parts, Box::new(HeadlessUi::default())));
        rt.shutdown_timeout(Duration::from_secs(1));
        ExitCode::SUCCESS
    } else {
        run_ui(rt, parts)
    }
}

/// Unter systemd (`JOURNAL_STREAM` gesetzt und stderr ist dieser Stream) ins Journal, sonst
/// nach stderr. Filter über `RUST_LOG`, Standard `info`.
fn init_logging() {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::prelude::*;
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if let Some(stream) = std::env::var_os("JOURNAL_STREAM")
        && stderr_is(&stream.to_string_lossy())
    {
        match tracing_journald::layer() {
            Ok(layer) => {
                tracing_subscriber::registry()
                    .with(filter())
                    .with(layer.with_syslog_identifier("claude-call".into()))
                    .init();
                return;
            }
            Err(e) => eprintln!("Journal nicht erreichbar ({e}), Log geht nach stderr"),
        }
    }
    tracing_subscriber::fmt()
        .with_env_filter(filter())
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(std::io::stderr)
        .init();
}

/// `JOURNAL_STREAM` ist `<dev>:<inode>` des Journal-Sockets. Kinder erben die Variable auch
/// dann, wenn ihr stderr woanders hingeht (etwa ein Terminal); deshalb wird verglichen.
fn stderr_is(journal_stream: &str) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some((dev, ino)) = journal_stream.split_once(':') else {
        return false;
    };
    let (Ok(dev), Ok(ino)) = (dev.parse::<u64>(), ino.parse::<u64>()) else {
        return false;
    };
    std::fs::metadata("/proc/self/fd/2").is_ok_and(|m| m.dev() == dev && m.ino() == ino)
}

/// Alles, was der Controller zum Laufen braucht.
struct Parts {
    /// Hält den D-Bus-Namen; geht mit dem Controller zu Ende.
    conn: zbus::Connection,
    config: Config,
    creds: controller::Creds,
    inlets: Inlets,
    ports: Ports,
}

/// D-Bus-Namen holen (oder die laufende Instanz nach vorn holen), Konfiguration und Token
/// laden. CLI-Befehle gehen direkt an die laufende Instanz.
/// `Err` mit dem Exit-Code, wenn nichts weiter zu tun ist.
async fn prepare(args: Cli) -> Result<Parts, ExitCode> {
    match args.command {
        Some(Command::Pair { server_url, code }) => return Err(pair(&server_url, &code).await),
        Some(Command::Render { .. }) => return Err(ExitCode::FAILURE),
        // Befehle an die laufende Instanz fordern den D-Bus-Namen nie an.
        Some(Command::Remote(c)) => return Err(remote(c).await),
        None => {}
    }

    let (inlets, ports) = controller::channels();
    let conn = match dbus::claim_or_forward(inlets.control.clone()).await {
        Ok(Claim::Forwarded(reply)) => {
            println!("{reply}");
            return Err(ExitCode::SUCCESS);
        }
        Ok(Claim::Primary(conn)) => conn,
        Err(zbus::Error::Failure(msg)) => {
            eprintln!("{msg}");
            return Err(ExitCode::FAILURE);
        }
        Err(e) => {
            eprintln!("D-Bus-Fehler: {e}");
            return Err(ExitCode::FAILURE);
        }
    };
    let config = match Config::load(&config::default_path()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return Err(ExitCode::FAILURE);
        }
    };
    let creds = controller::load_creds(config::config_dir(), config.server_url.clone()).await;
    Ok(Parts {
        conn,
        config,
        creds,
        inlets,
        ports,
    })
}

/// `claude-call status|accept|…`: Befehl an die laufende Instanz, Antwort ausgeben.
async fn remote(cmd: cli::CliCommand) -> ExitCode {
    match dbus::remote(cmd).await {
        Ok(reply) => {
            println!("{reply}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// `CLAUDE_CALL_FAKE_AUDIO=1`: keine echten Geräte (für Rauchtests ohne Lautsprecher).
fn audio_factory() -> Arc<dyn AudioFactory> {
    if std::env::var("CLAUDE_CALL_FAKE_AUDIO").as_deref() == Ok("1") {
        tracing::warn!("CLAUDE_CALL_FAKE_AUDIO=1: kein Ton, kein Mikrofon");
        Arc::new(FakeAudio::silent())
    } else {
        Arc::new(CpalAudio)
    }
}

/// Controller mit Systemintegration, bis `Quit` kommt oder ein Signal.
async fn run_controller(parts: Parts, ui: Box<dyn UiSink>) {
    let Parts {
        conn,
        config,
        creds,
        inlets,
        ports,
    } = parts;
    let server_url = config
        .server_url
        .as_deref()
        .and_then(|s| controller::normalize_server_url(s).ok());

    // Systemintegration: Leerlauf, gesperrter Bildschirm, „Nicht stören“, Ruhezustand.
    let active = inlets.active;
    let timeout_ms = idle_ms(config.idle_timeout_secs);
    let idle = tokio::task::spawn_blocking(move || {
        idle::spawn(timeout_ms, move |a| {
            tracing::debug!("Aktiv: {a}");
            let _ = active.send(a);
        })
    })
    .await
    .ok()
    .map(Arc::new);
    tokio::spawn(lock::watch_lock(inlets.locked));
    tokio::spawn(dnd::watch_dnd(inlets.dnd));
    tokio::spawn(sleep::watch_sleep(inlets.sleep));

    let mut ctl = Controller::new(
        Settings {
            ringtone_volume: config.ringtone_volume,
            server_url,
            device_name: config.device_name.clone(),
        },
        creds,
        audio_factory(),
        ui,
        ports,
    )
    .with_accounts(Arc::new(SystemAccounts {
        config_dir: config::config_dir(),
        config_path: config::default_path(),
    }));
    if let Some(idle) = idle {
        ctl = ctl.on_idle_timeout(move |secs| idle.set_timeout(idle_ms(secs)));
    }

    let control = inlets.control;
    let mut task = tokio::spawn(ctl.run());
    tokio::select! {
        _ = &mut task => {}
        _ = shutdown_signal() => {
            tracing::info!("Beende");
            control.send(controller::Command::Quit);
            if tokio::time::timeout(QUIT_GRACE, task).await.is_err() {
                tracing::warn!("Controller hält nicht an");
            }
        }
    }
    drop(conn);
}

fn idle_ms(secs: u64) -> u32 {
    u32::try_from(secs.saturating_mul(1000)).unwrap_or(u32::MAX)
}

/// Rune braucht den Hauptthread; der Controller läuft mit Tokio auf einem eigenen Thread.
/// Endet der Controller (Beenden im Tray, SIGTERM), beendet er auch die Oberfläche.
fn run_ui(rt: tokio::runtime::Runtime, parts: Parts) -> ExitCode {
    let control = Arc::clone(&parts.inlets.control);
    let act: ui::Act = {
        let c = Arc::clone(&control);
        Arc::new(move |cmd| c.send(cmd))
    };
    let (app, overlay) = ui::build_app(&parts.config, Arc::clone(&act));
    // Runes Werkzeug-Schalter kommen nur über `claude-call render`.
    let app = app.args(Vec::new());
    let handle = app.handle();

    // Startet rune_notifys Hintergrund-Worker, damit der Dienst gefunden ist, bevor der erste
    // verpasste Anruf kommt. Kein Merken des Ergebnisses: auf Linux ist es hier noch `false`
    // (siehe `ui::post_missed`).
    rune_notify::prepare();
    {
        let h = handle.clone();
        rune_notify::on_click(move |c| {
            if matches!(c.action(), None | Some("history")) {
                ui::open_page(&h, ui::Page::History, None);
            }
        });
    }
    let quit = {
        let (c, h) = (Arc::clone(&control), handle.clone());
        move || {
            c.send(controller::Command::Quit);
            // Falls der Controller hängt: spätestens dann ist Schluss.
            let h = h.clone();
            let _ = std::thread::Builder::new()
                .name("quit-guard".into())
                .spawn(move || {
                    std::thread::sleep(QUIT_GRACE + Duration::from_secs(1));
                    h.quit();
                });
        }
    };
    let tray = Arc::new(Mutex::new(ui::start_tray(&handle, Arc::clone(&act), quit)));
    ui::start_clock(&handle);
    let sink = ui::RuneUi::new(handle.clone(), overlay, tray);

    let h = handle.clone();
    let spawned = std::thread::Builder::new()
        .name("controller".into())
        .spawn(move || {
            rt.block_on(run_controller(parts, Box::new(sink)));
            // Hängende Blocking-Tasks (Audiogeräte) sollen das Beenden nicht aufhalten.
            rt.shutdown_timeout(Duration::from_secs(1));
            h.quit();
        });
    if let Err(e) = spawned {
        eprintln!("Controller-Thread: {e}");
        return ExitCode::FAILURE;
    }
    // Nach einem normalen Beenden kehrt `run` nicht zurück (FINDINGS.md); aufgeräumt hat
    // dann schon der Controller-Thread.
    app.run();
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
        }
    }
}

async fn pair(server_url: &str, code: &str) -> ExitCode {
    let server = match controller::normalize_server_url(server_url) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let path = config::default_path();
    let config = match Config::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let dir = config::config_dir();
    let store_server = server.clone();
    let store =
        match tokio::task::spawn_blocking(move || secrets::open_store(&dir, &store_server).0).await
        {
            Ok(s) => Arc::from(s),
            Err(e) => {
                eprintln!("Token-Speicher: {e}");
                return ExitCode::FAILURE;
            }
        };
    match controller::pair(&server, code, &config.device_name, store, &path).await {
        Ok(()) => {
            println!(
                "Gekoppelt mit {server} als „{}“. Läuft Claude Call schon, bitte neu starten \
                 (oder in den Einstellungen koppeln, das geht ohne Neustart).",
                config.device_name
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
