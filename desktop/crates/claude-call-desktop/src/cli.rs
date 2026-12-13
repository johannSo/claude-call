//! Kommandozeile: `claude-call [--headless] [accept|decline|hangup|mute|status|pair]`.
//! Ohne Unterbefehl startet die Oberfläche, mit `--headless` nur der Controller mit Log.

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "claude-call", version, about = "Claude Call Desktop")]
pub struct Cli {
    /// Ohne Oberfläche laufen, nur mit Log
    #[arg(long)]
    pub headless: bool,
    /// Ohne Unterbefehl startet die App oder holt das Fenster der laufenden Instanz nach vorn.
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    #[command(flatten)]
    Remote(CliCommand),
    /// Dieses Gerät mit einem Server koppeln (ohne Oberfläche)
    Pair {
        /// Adresse des Servers, etwa https://call.example.org
        server_url: String,
        /// Kopplungscode aus der Admin-Oberfläche
        code: String,
    },
    /// Bilder und Elementbaum ohne Bildschirm (Runes Werkzeuge: --snap, --tree, --scene,
    /// --window, --theme, --script)
    #[command(hide = true)]
    Render {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// Befehle an die laufende Instanz (über D-Bus).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Subcommand)]
pub enum CliCommand {
    /// Klingelnden Anruf annehmen
    Accept,
    /// Klingelnden Anruf ablehnen
    Decline,
    /// Laufendes Gespräch beenden
    Hangup,
    /// Stummschaltung umschalten
    Mute,
    /// Status der laufenden Instanz ausgeben
    Status,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<CliCommand> {
        match Cli::try_parse_from(std::iter::once("claude-call").chain(args.iter().copied()))
            .unwrap()
            .command
        {
            None => None,
            Some(Command::Remote(c)) => Some(c),
            Some(other) => panic!("{other:?}"),
        }
    }

    #[test]
    fn cli_parses_commands() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&["accept"]), Some(CliCommand::Accept));
        assert_eq!(parse(&["decline"]), Some(CliCommand::Decline));
        assert_eq!(parse(&["hangup"]), Some(CliCommand::Hangup));
        assert_eq!(parse(&["mute"]), Some(CliCommand::Mute));
        assert_eq!(parse(&["status"]), Some(CliCommand::Status));
        assert!(Cli::try_parse_from(["claude-call", "bogus"]).is_err());
    }

    #[test]
    fn cli_parses_pair_and_headless() {
        let c =
            Cli::try_parse_from(["claude-call", "pair", "https://x.example", "ABC123"]).unwrap();
        assert_eq!(
            c.command,
            Some(Command::Pair {
                server_url: "https://x.example".into(),
                code: "ABC123".into()
            })
        );
        assert!(!c.headless);
        let c = Cli::try_parse_from(["claude-call", "--headless"]).unwrap();
        assert!(c.headless);
        assert_eq!(c.command, None);
        assert!(Cli::try_parse_from(["claude-call", "pair", "https://x.example"]).is_err());
    }

    #[test]
    fn cli_passes_render_args_through() {
        let c = Cli::try_parse_from([
            "claude-call",
            "render",
            "--snap",
            "a.png",
            "--scene",
            "call-speaking",
        ])
        .unwrap();
        assert_eq!(
            c.command,
            Some(Command::Render {
                args: vec![
                    "--snap".into(),
                    "a.png".into(),
                    "--scene".into(),
                    "call-speaking".into()
                ]
            })
        );
    }
}
