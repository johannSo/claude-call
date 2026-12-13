//! Ruhezustand: logind `PrepareForSleep` auf dem System-Bus.

use futures_util::StreamExt;
use std::time::Duration;
use tokio::sync::mpsc;
use zbus::Connection;

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1",
    gen_blocking = false
)]
trait Login1Manager {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// Schickt `true` beim Einschlafen und `false` beim Aufwachen. Verbindet sich bei Fehlern
/// alle 30 s neu; kehrt nur zurück, wenn der Empfänger weg ist.
pub async fn watch_sleep(tx: mpsc::Sender<bool>) {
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

/// `Err`, wenn der Empfänger geschlossen ist; `Ok`, wenn der Signalstrom endet oder fehlt.
pub(crate) async fn watch_sleep_on(conn: &Connection, tx: &mpsc::Sender<bool>) -> Result<(), ()> {
    let proxy = match Login1ManagerProxy::new(conn).await {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("Ruhezustand: logind nicht erreichbar: {e}");
            return Ok(());
        }
    };
    let mut stream = match proxy.receive_prepare_for_sleep().await {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!("Ruhezustand: Signal nicht abonniert: {e}");
            return Ok(());
        }
    };
    while let Some(sig) = stream.next().await {
        if let Ok(args) = sig.args() {
            tx.send(args.start).await.map_err(|_| ())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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

    async fn recv(rx: &mut mpsc::Receiver<bool>) -> Option<bool> {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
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
                assert!(v);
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
