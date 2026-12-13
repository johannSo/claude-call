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

/// Nur für den Start der App: fordert den Namen auf dem Session-Bus an. Ist er belegt, holt
/// `Show()` das Fenster der laufenden Instanz nach vorn (`Forwarded`). CLI-Befehle gehen über
/// [`remote`] und fordern den Namen nie an.
pub async fn claim_or_forward(sink: Arc<dyn ControlSink>) -> zbus::Result<Claim> {
    claim_or_forward_on(zbus::connection::Builder::session, sink).await
}

/// Wie [`claim_or_forward`], aber mit frei wählbarem Bus (für Tests).
pub async fn claim_or_forward_on<F>(bus: F, sink: Arc<dyn ControlSink>) -> zbus::Result<Claim>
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
            let reply = tokio::time::timeout(FORWARD_TIMEOUT, call(&conn, method_of(None)))
                .await
                .map_err(|_| zbus::Error::Failure("Laufende Instanz antwortet nicht".into()))??;
            Ok(Claim::Forwarded(reply))
        }
        Err(e) => Err(e),
    }
}

/// Fehler eines CLI-Befehls an die laufende Instanz.
#[derive(Debug)]
pub enum RemoteError {
    /// Keine Instanz hält den Namen.
    NotRunning,
    /// Die Instanz antwortet nicht in [`FORWARD_TIMEOUT`].
    Timeout,
    Bus(zbus::Error),
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RemoteError::NotRunning => write!(f, "Claude Call läuft nicht."),
            RemoteError::Timeout => write!(f, "Laufende Instanz antwortet nicht"),
            RemoteError::Bus(e) => write!(f, "D-Bus-Fehler: {e}"),
        }
    }
}

/// Schickt `cmd` an die laufende Instanz und gibt ihre Antwort zurück (bei `status` den Status,
/// sonst „ok“).
pub async fn remote(cmd: CliCommand) -> Result<String, RemoteError> {
    remote_on(zbus::connection::Builder::session, cmd).await
}

/// Wie [`remote`], aber mit frei wählbarem Bus (für Tests).
pub async fn remote_on<F>(bus: F, cmd: CliCommand) -> Result<String, RemoteError>
where
    F: Fn() -> zbus::Result<zbus::connection::Builder<'static>>,
{
    // Nur eine einfache Verbindung: ein Befehl fordert den Namen nie an.
    let conn = bus()
        .map_err(RemoteError::Bus)?
        .build()
        .await
        .map_err(RemoteError::Bus)?;
    match tokio::time::timeout(FORWARD_TIMEOUT, call(&conn, method_of(Some(cmd)))).await {
        Err(_) => Err(RemoteError::Timeout),
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(zbus::Error::MethodError(name, _, _)))
            if matches!(
                name.as_str(),
                "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner"
            ) =>
        {
            Err(RemoteError::NotRunning)
        }
        Ok(Err(e)) => Err(RemoteError::Bus(e)),
    }
}

fn method_of(cmd: Option<CliCommand>) -> &'static str {
    match cmd {
        None => "Show",
        Some(CliCommand::Accept) => "Accept",
        Some(CliCommand::Decline) => "Decline",
        Some(CliCommand::Hangup) => "Hangup",
        Some(CliCommand::Mute) => "Mute",
        Some(CliCommand::Status) => "Status",
    }
}

/// Ruft `method` der laufenden Instanz; `Status` gibt den Text zurück, alles andere „ok“.
async fn call(conn: &Connection, method: &str) -> zbus::Result<String> {
    let reply = conn
        .call_method(Some(BUS_NAME), OBJECT_PATH, Some(INTERFACE), method, &())
        .await?;
    if method == "Status" {
        reply.body().deserialize::<String>()
    } else {
        Ok("ok".into())
    }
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
        let claim = claim_or_forward_on(&factory, first.clone()).await.unwrap();
        let Claim::Primary(_conn) = claim else {
            panic!("erste Instanz muss den Namen bekommen")
        };

        let second = Arc::new(FakeSink::default());
        let text = remote_on(&factory, CliCommand::Status).await.unwrap();
        assert_eq!(text, "Bereit");

        for (cmd, expect) in [
            (CliCommand::Accept, "accept"),
            (CliCommand::Decline, "decline"),
            (CliCommand::Hangup, "hangup"),
            (CliCommand::Mute, "mute"),
        ] {
            assert_eq!(remote_on(&factory, cmd).await.unwrap(), "ok");
            assert_eq!(first.0.lock().unwrap().last().copied(), Some(expect));
        }
        // Zweiter Start der App: Show().
        let Claim::Forwarded(_) = claim_or_forward_on(&factory, second.clone()).await.unwrap()
        else {
            panic!()
        };
        assert_eq!(first.0.lock().unwrap().last().copied(), Some("show"));
        assert!(second.0.lock().unwrap().is_empty());
    }

    async fn name_owned(addr: &str) -> bool {
        let conn = Builder::address(addr).unwrap().build().await.unwrap();
        zbus::fdo::DBusProxy::new(&conn)
            .await
            .unwrap()
            .name_has_owner(BUS_NAME.try_into().unwrap())
            .await
            .unwrap()
    }

    /// Ein CLI-Befehl ohne laufende Instanz darf den Namen nicht belegen: sonst bekäme die
    /// danach gestartete App `NameTaken`.
    #[tokio::test(flavor = "multi_thread")]
    async fn remote_without_instance_reports_not_running_and_leaves_name_free() {
        let bus = crate::test_bus_or_skip!();
        let addr = bus.address.clone();
        let factory = move || Builder::address(addr.as_str());
        for cmd in [CliCommand::Status, CliCommand::Accept] {
            let r = remote_on(&factory, cmd).await;
            assert!(matches!(r, Err(RemoteError::NotRunning)), "{r:?}");
            assert_eq!(r.unwrap_err().to_string(), "Claude Call läuft nicht.");
        }
        assert!(!name_owned(&bus.address).await, "Name wurde belegt");
        // Die App bekommt den Namen danach ganz normal.
        let Ok(Claim::Primary(_conn)) = claim_or_forward_on(&factory, Arc::new(HangingSink)).await
        else {
            panic!("App muss den Namen bekommen")
        };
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
        let Ok(Claim::Primary(_conn)) = claim_or_forward_on(&factory, Arc::new(HangingSink)).await
        else {
            panic!()
        };
        let err = match remote_on(&factory, CliCommand::Status).await {
            Err(e) => e,
            Ok(_) => panic!("Zeitüberschreitung erwartet"),
        };
        assert!(matches!(err, RemoteError::Timeout), "{err:?}");
        assert!(
            err.to_string().contains("Laufende Instanz antwortet nicht"),
            "{err}"
        );
    }
}
