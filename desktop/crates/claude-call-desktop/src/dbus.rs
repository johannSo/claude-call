//! D-Bus-Schnittstelle `dev.claudecall.Desktop1` und Einzelinstanz-Weiterleitung.

use crate::cli::CliCommand;
use std::sync::Arc;
use zbus::Connection;

pub const BUS_NAME: &str = "dev.claudecall.Desktop";
pub const OBJECT_PATH: &str = "/dev/claudecall/Desktop";
const FORWARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
pub const INTERFACE: &str = "dev.claudecall.Desktop1";

/// Wird vom Controller (Task 7) umgesetzt. Die Methoden dürfen nicht blockieren.
pub trait ControlSink: Send + Sync {
    fn accept(&self);
    fn decline(&self);
    fn hangup(&self);
    fn toggle_mute(&self);
    fn status(&self) -> String;
    fn show(&self);
}

pub enum Claim {
    Primary(Connection),
    Forwarded(String),
}

struct Desktop1 {
    sink: Arc<dyn ControlSink>,
}

#[zbus::interface(name = "dev.claudecall.Desktop1")]
impl Desktop1 {
    fn accept(&self) {
        self.sink.accept();
    }
    fn decline(&self) {
        self.sink.decline();
    }
    fn hangup(&self) {
        self.sink.hangup();
    }
    /// Schaltet die Stummschaltung um.
    fn mute(&self) {
        self.sink.toggle_mute();
    }
    fn status(&self) -> String {
        self.sink.status()
    }
    fn show(&self) {
        self.sink.show();
    }
}

/// Fordert den Namen auf dem Session-Bus an. Ist er belegt, geht der Befehl an die laufende
/// Instanz (ohne Befehl `Show()`), und die Antwort kommt als `Forwarded` zurück.
pub async fn claim_or_forward(
    cmd: Option<CliCommand>,
    sink: Arc<dyn ControlSink>,
) -> zbus::Result<Claim> {
    claim_or_forward_on(zbus::connection::Builder::session, cmd, sink).await
}

/// Wie [`claim_or_forward`], aber mit frei wählbarem Bus (für Tests).
pub async fn claim_or_forward_on<F>(
    bus: F,
    cmd: Option<CliCommand>,
    sink: Arc<dyn ControlSink>,
) -> zbus::Result<Claim>
where
    F: Fn() -> zbus::Result<zbus::connection::Builder<'static>>,
{
    // Die Schnittstelle liegt schon, wenn der Name vergeben wird, damit keine Anfrage ins Leere läuft.
    // `DoNotQueue` ist beim Builder immer an, ein belegter Name ergibt `NameTaken`.
    let claimed = bus()?
        .serve_at(OBJECT_PATH, Desktop1 { sink })?
        .name(BUS_NAME)?
        // Die Standardflags erlauben Ersetzen: die zweite Instanz würde den Namen stehlen.
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await;
    match claimed {
        Ok(conn) => Ok(Claim::Primary(conn)),
        Err(zbus::Error::NameTaken) => {
            let conn = bus()?.build().await?;
            let reply = tokio::time::timeout(FORWARD_TIMEOUT, forward(&conn, cmd))
                .await
                .map_err(|_| zbus::Error::Failure("Laufende Instanz antwortet nicht".into()))??;
            Ok(Claim::Forwarded(reply))
        }
        Err(e) => Err(e),
    }
}

async fn forward(conn: &Connection, cmd: Option<CliCommand>) -> zbus::Result<String> {
    let proxy = zbus::Proxy::new(conn, BUS_NAME, OBJECT_PATH, INTERFACE).await?;
    let method = match cmd {
        None => "Show",
        Some(CliCommand::Accept) => "Accept",
        Some(CliCommand::Decline) => "Decline",
        Some(CliCommand::Hangup) => "Hangup",
        Some(CliCommand::Mute) => "Mute",
        Some(CliCommand::Status) => return proxy.call("Status", &()).await,
    };
    proxy.call_method(method, &()).await?;
    Ok("ok".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use zbus::connection::Builder;

    #[derive(Default)]
    struct FakeSink(Mutex<Vec<&'static str>>);
    impl ControlSink for FakeSink {
        fn accept(&self) {
            self.0.lock().unwrap().push("accept");
        }
        fn decline(&self) {
            self.0.lock().unwrap().push("decline");
        }
        fn hangup(&self) {
            self.0.lock().unwrap().push("hangup");
        }
        fn toggle_mute(&self) {
            self.0.lock().unwrap().push("mute");
        }
        fn status(&self) -> String {
            "Bereit".into()
        }
        fn show(&self) {
            self.0.lock().unwrap().push("show");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dbus_forwarding() {
        let bus = crate::test_bus_or_skip!();
        let addr = bus.address.clone();
        let factory = move || Builder::address(addr.as_str());

        let first = Arc::new(FakeSink::default());
        let claim = claim_or_forward_on(&factory, None, first.clone())
            .await
            .unwrap();
        let Claim::Primary(_conn) = claim else {
            panic!("erste Instanz muss den Namen bekommen")
        };

        let second = Arc::new(FakeSink::default());
        let Claim::Forwarded(text) =
            claim_or_forward_on(&factory, Some(CliCommand::Status), second.clone())
                .await
                .unwrap()
        else {
            panic!("zweite Instanz muss weiterleiten")
        };
        assert_eq!(text, "Bereit");

        for (cmd, expect) in [
            (CliCommand::Accept, "accept"),
            (CliCommand::Decline, "decline"),
            (CliCommand::Hangup, "hangup"),
            (CliCommand::Mute, "mute"),
        ] {
            let Claim::Forwarded(_) = claim_or_forward_on(&factory, Some(cmd), second.clone())
                .await
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(first.0.lock().unwrap().last().copied(), Some(expect));
        }
        // Ohne Befehl: Show().
        let Claim::Forwarded(_) = claim_or_forward_on(&factory, None, second.clone())
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(first.0.lock().unwrap().last().copied(), Some("show"));
        assert!(second.0.lock().unwrap().is_empty());
    }

    struct HangingSink;
    impl ControlSink for HangingSink {
        fn accept(&self) {}
        fn decline(&self) {}
        fn hangup(&self) {}
        fn toggle_mute(&self) {}
        fn status(&self) -> String {
            std::thread::sleep(std::time::Duration::from_secs(7));
            String::new()
        }
        fn show(&self) {}
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn forward_to_unresponsive_instance_times_out() {
        let bus = crate::test_bus_or_skip!();
        let addr = bus.address.clone();
        let factory = move || Builder::address(addr.as_str());
        let Ok(Claim::Primary(_conn)) =
            claim_or_forward_on(&factory, None, Arc::new(HangingSink)).await
        else {
            panic!()
        };
        let err =
            match claim_or_forward_on(&factory, Some(CliCommand::Status), Arc::new(HangingSink))
                .await
            {
                Err(e) => e,
                Ok(_) => panic!("Zeitüberschreitung erwartet"),
            };
        assert!(
            err.to_string().contains("Laufende Instanz antwortet nicht"),
            "{err}"
        );
    }
}
