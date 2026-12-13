//! Claude Call Desktop. Bis die Oberfläche (Task 8) kommt, läuft die App immer ohne
//! Oberfläche und schreibt nur ins Log.

mod cli;
mod controller;
mod dbus;
mod dnd;
#[cfg(test)]
mod e2e;
mod idle;
mod secrets;
mod sleep;
#[cfg(test)]
mod testutil;

use std::process::ExitCode;
use std::sync::Arc;

use cc_core::config::{self, Config};
use clap::Parser;
use cli::{Cli, Command};
use controller::{Controller, CpalAudio, HeadlessUi, Settings};
use dbus::Claim;

fn main() -> ExitCode {
    init_logging();
    let args = Cli::parse();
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
    rt.block_on(run(args))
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

async fn run(args: Cli) -> ExitCode {
    let remote = match args.command {
        Some(Command::Pair { server_url, code }) => return pair(&server_url, &code).await,
        Some(Command::Remote(c)) => Some(c),
        None => None,
    };

    let (inlets, ports) = controller::channels();
    let conn = match dbus::claim_or_forward(remote, inlets.control.clone()).await {
        Ok(Claim::Forwarded(reply)) => {
            println!("{reply}");
            return ExitCode::SUCCESS;
        }
        Ok(Claim::Primary(conn)) => conn,
        Err(zbus::Error::Failure(msg)) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("D-Bus-Fehler: {e}");
            return ExitCode::FAILURE;
        }
    };
    if remote.is_some() {
        eprintln!("Claude Call läuft nicht.");
        return ExitCode::FAILURE;
    }
    if !args.headless {
        tracing::info!("Die Oberfläche fehlt noch, Claude Call läuft ohne Oberfläche");
    }

    let config = match Config::load(&config::default_path()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let creds = controller::load_creds(config::config_dir(), config.server_url.clone()).await;
    let ctl = Controller::new(
        Settings {
            ringtone_volume: config.ringtone_volume,
        },
        creds,
        Arc::new(CpalAudio),
        Box::new(HeadlessUi::default()),
        ports,
    );

    // Systemintegration: Leerlauf, „Nicht stören“, Ruhezustand.
    let active = inlets.active;
    let timeout_ms =
        u32::try_from(config.idle_timeout_secs.saturating_mul(1000)).unwrap_or(u32::MAX);
    let _idle = tokio::task::spawn_blocking(move || {
        idle::spawn(timeout_ms, move |a| {
            tracing::debug!("Aktiv: {a}");
            let _ = active.send(a);
        })
    })
    .await
    .ok();
    tokio::spawn(dnd::watch_dnd(inlets.dnd));
    tokio::spawn(sleep::watch_sleep(inlets.sleep));

    let control = inlets.control;
    let mut task = tokio::spawn(ctl.run());
    tokio::select! {
        _ = &mut task => {}
        _ = shutdown_signal() => {
            tracing::info!("Beende");
            control.send(controller::Command::Quit);
            if tokio::time::timeout(std::time::Duration::from_secs(5), task).await.is_err() {
                tracing::warn!("Controller hält nicht an");
            }
        }
    }
    drop(conn);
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
                "Gekoppelt mit {server} als „{}“. Läuft Claude Call schon, bitte neu starten.",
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
