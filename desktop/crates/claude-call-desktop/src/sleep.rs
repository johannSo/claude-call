//! Ruhezustand: logind `PrepareForSleep` auf dem System-Bus, mit Verzögerungssperre.
//!
//! Solange die App wach ist, hält sie eine `delay`-Sperre (`Inhibit("sleep", …)`). Kommt
//! `PrepareForSleep(true)`, legt der Controller auf und trennt die Verbindung; erst wenn er
//! fertig ist (höchstens [`SLEEP_HANGUP`]), geht die Sperre, und logind schläft ein. Nach dem
//! Aufwachen wird sie neu genommen.

use futures_util::StreamExt;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use zbus::Connection;

use crate::controller::{SLEEP_HANGUP, SleepMsg};

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1",
    gen_blocking = false
)]
trait Login1Manager {
    fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> zbus::Result<zbus::zvariant::OwnedFd>;

    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// Schickt `true` beim Einschlafen und `false` beim Aufwachen. Verbindet sich bei Fehlern
/// alle 30 s neu; kehrt nur zurück, wenn der Empfänger weg ist.
pub async fn watch_sleep(tx: mpsc::Sender<SleepMsg>) {
    loop {
        match Connection::system().await {
            Ok(conn) => {
                if watch_sleep_on(&conn, &tx).await.is_err() {
                    return;
                }
            }
            Err(e) => tracing::warn!("Ruhezustand: kein System-Bus: {e}"),
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}

/// Die Sperre hält, solange der Dateideskriptor offen ist. `None`, wenn logind sie verweigert;
/// dann schläft der Rechner eben ohne Aufschub ein.
async fn take_lock(proxy: &Login1ManagerProxy<'_>) -> Option<zbus::zvariant::OwnedFd> {
    match proxy
        .inhibit("sleep", "Claude Call", "Gespräch sauber beenden", "delay")
        .await
    {
        Ok(fd) => {
            tracing::debug!("Ruhezustand: Verzögerungssperre genommen");
            Some(fd)
        }
        Err(e) => {
            tracing::warn!("Ruhezustand: keine Verzögerungssperre: {e}");
            None
        }
    }
}

/// `Err`, wenn der Empfänger geschlossen ist; `Ok`, wenn der Signalstrom endet oder fehlt.
pub(crate) async fn watch_sleep_on(
    conn: &Connection,
    tx: &mpsc::Sender<SleepMsg>,
) -> Result<(), ()> {
    let proxy = match Login1ManagerProxy::new(conn).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("Ruhezustand: logind nicht erreichbar: {e}");
            return Ok(());
        }
    };
    // Erst abonnieren, dann sperren: so geht kein `PrepareForSleep` dazwischen verloren.
    let mut stream = match proxy.receive_prepare_for_sleep().await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("Ruhezustand: Signal nicht abonniert: {e}");
            return Ok(());
        }
    };
    let mut lock = take_lock(&proxy).await;
    while let Some(sig) = stream.next().await {
        let Ok(args) = sig.args() else { continue };
        if args.start {
            let (done, ready) = oneshot::channel();
            tx.send(SleepMsg {
                start: true,
                done: Some(done),
            })
            .await
            .map_err(|_| ())?;
            // Der Controller meldet sich, wenn aufgelegt ist; sonst nach höchstens 2 s.
            let _ = tokio::time::timeout(SLEEP_HANGUP, ready).await;
            if lock.take().is_some() {
                tracing::debug!("Ruhezustand: Verzögerungssperre freigegeben");
            }
        } else {
            tx.send(false.into()).await.map_err(|_| ())?;
            if lock.is_none() {
                lock = take_lock(&proxy).await;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use zbus::connection::Builder;

    struct FakeLogin;

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogin {
        #[zbus(signal)]
        async fn prepare_for_sleep(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            start: bool,
        ) -> zbus::Result<()>;
    }

    async fn recv(rx: &mut mpsc::Receiver<SleepMsg>) -> Option<bool> {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .map(|m| m.start)
    }

    type Peers = Arc<Mutex<Vec<std::os::unix::net::UnixStream>>>;
    type Calls = Arc<Mutex<Vec<[String; 4]>>>;

    /// logind mit `Inhibit`: gibt ein Ende eines Socket-Paars heraus und behält das andere,
    /// so sieht der Test, wann der Client die Sperre schließt.
    struct InhibitLogin {
        calls: Calls,
        peers: Peers,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl InhibitLogin {
        fn inhibit(
            &self,
            what: &str,
            who: &str,
            why: &str,
            mode: &str,
        ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair()
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
            theirs.set_nonblocking(true).unwrap();
            self.peers.lock().unwrap().push(theirs);
            self.calls
                .lock()
                .unwrap()
                .push([what, who, why, mode].map(str::to_string));
            Ok(std::os::fd::OwnedFd::from(ours).into())
        }

        #[zbus(signal)]
        async fn prepare_for_sleep(
            emitter: &zbus::object_server::SignalEmitter<'_>,
            start: bool,
        ) -> zbus::Result<()>;
    }

    /// Hält der Client die Sperre `n` noch?
    fn held(peers: &Peers, n: usize) -> bool {
        use std::io::Read;
        let mut buf = [0u8; 1];
        match (&peers.lock().unwrap()[n]).read(&mut buf) {
            Ok(0) => false,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => true,
            other => panic!("{other:?}"),
        }
    }

    async fn until(what: &str, secs: u64, f: impl Fn() -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
        while !f() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "Zeitüberschreitung: {what}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sleep_delay_lock_held_until_ready_and_retaken_after_wake() {
        let bus = crate::test_bus_or_skip!();
        let (calls, peers): (Calls, Peers) = Default::default();
        let server = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at(
                "/org/freedesktop/login1",
                InhibitLogin {
                    calls: calls.clone(),
                    peers: peers.clone(),
                },
            )
            .unwrap()
            .name("org.freedesktop.login1")
            .unwrap()
            .build()
            .await
            .unwrap();
        let client = Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let task = tokio::spawn(async move { watch_sleep_on(&client, &tx).await });
        let iface = server
            .object_server()
            .interface::<_, InhibitLogin>("/org/freedesktop/login1")
            .await
            .unwrap();

        until("Sperre genommen", 5, || calls.lock().unwrap().len() == 1).await;
        assert_eq!(
            calls.lock().unwrap()[0],
            ["sleep", "Claude Call", "Gespräch sauber beenden", "delay"]
        );
        assert!(held(&peers, 0));

        // Einschlafen: die Sperre bleibt, bis der Controller fertig ist.
        InhibitLogin::prepare_for_sleep(iface.signal_emitter(), true)
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(msg.start);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(held(&peers, 0), "Sperre vor der Rückmeldung freigegeben");
        msg.done.expect("Rückmeldekanal").send(()).unwrap();
        until("Sperre frei", 1, || !held(&peers, 0)).await;

        // Aufwachen: neue Sperre.
        InhibitLogin::prepare_for_sleep(iface.signal_emitter(), false)
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(!msg.start);
        until("Sperre neu genommen", 5, || {
            calls.lock().unwrap().len() == 2
        })
        .await;
        assert!(held(&peers, 1));

        // Ohne Rückmeldung geht die Sperre nach höchstens 2 s.
        InhibitLogin::prepare_for_sleep(iface.signal_emitter(), true)
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        let t0 = tokio::time::Instant::now();
        let _keep = msg.done;
        tokio::time::sleep(Duration::from_millis(1000)).await;
        assert!(held(&peers, 1), "Sperre zu früh frei");
        until("Sperre frei nach 2 s", 3, || !held(&peers, 1)).await;
        assert!(
            t0.elapsed() < Duration::from_millis(2600),
            "{:?}",
            t0.elapsed()
        );
        task.abort();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sleep_signal_is_forwarded() {
        let bus = crate::test_bus_or_skip!();
        let server = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/login1", FakeLogin)
            .unwrap()
            .name("org.freedesktop.login1")
            .unwrap()
            .build()
            .await
            .unwrap();
        let client = Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::channel(4);
        let task = tokio::spawn(async move { watch_sleep_on(&client, &tx).await });
        let iface = server
            .object_server()
            .interface::<_, FakeLogin>("/org/freedesktop/login1")
            .await
            .unwrap();
        // Bereitschaft: wiederholt senden, bis das erste Signal ankommt (höchstens 5 s).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            FakeLogin::prepare_for_sleep(iface.signal_emitter(), true)
                .await
                .unwrap();
            if let Ok(Some(v)) = tokio::time::timeout(Duration::from_millis(100), rx.recv()).await {
                assert!(v.start);
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "Signal kam nicht an"
            );
        }
        // Weitere `true` aus den Wiederholungen verwerfen, dann `false` prüfen.
        FakeLogin::prepare_for_sleep(iface.signal_emitter(), false)
            .await
            .unwrap();
        loop {
            match recv(&mut rx).await {
                Some(true) => continue,
                other => {
                    assert_eq!(other, Some(false));
                    break;
                }
            }
        }
        task.abort();
    }
}
