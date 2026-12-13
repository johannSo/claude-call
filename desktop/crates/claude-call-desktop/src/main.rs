//! Claude Call Desktop. Der Controller (Task 7) und die Oberfläche (Task 8) kommen später;
//! bisher parst `main` nur die Kommandozeile und leitet an eine laufende Instanz weiter.
#![allow(dead_code)] // Die Module werden vom Controller in Task 7 angeschlossen.

mod cli;
mod dbus;
mod dnd;
mod idle;
mod secrets;
mod sleep;
#[cfg(test)]
mod testutil;

use clap::Parser;
use dbus::{Claim, ControlSink};
use std::sync::Arc;

/// Platzhalter, bis der Controller die Schnittstelle umsetzt.
struct LogSink;

impl ControlSink for LogSink {
    fn accept(&self) {
        tracing::info!("accept");
    }
    fn decline(&self) {
        tracing::info!("decline");
    }
    fn hangup(&self) {
        tracing::info!("hangup");
    }
    fn toggle_mute(&self) {
        tracing::info!("mute");
    }
    fn status(&self) -> String {
        "Bereit".into()
    }
    fn show(&self) {
        tracing::info!("show");
    }
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let args = cli::Cli::parse();
    match dbus::claim_or_forward(args.command, Arc::new(LogSink)).await {
        Ok(Claim::Forwarded(reply)) => {
            println!("{reply}");
            std::process::ExitCode::SUCCESS
        }
        Ok(Claim::Primary(_conn)) => {
            if args.command.is_some() {
                eprintln!("Claude Call läuft nicht.");
                return std::process::ExitCode::FAILURE;
            }
            let _ = tokio::signal::ctrl_c().await;
            std::process::ExitCode::SUCCESS
        }
        Err(zbus::Error::Failure(msg)) => {
            eprintln!("{msg}");
            std::process::ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("D-Bus-Fehler: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
