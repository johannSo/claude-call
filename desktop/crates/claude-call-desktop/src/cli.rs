//! Kommandozeile: `claude-call [accept|decline|hangup|mute|status]`.

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(name = "claude-call", version, about = "Claude Call Desktop")]
pub struct Cli {
    /// Ohne Unterbefehl startet die App oder holt das Fenster der laufenden Instanz nach vorn.
    #[command(subcommand)]
    pub command: Option<CliCommand>,
}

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
        Cli::try_parse_from(std::iter::once("claude-call").chain(args.iter().copied()))
            .unwrap()
            .command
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
}
