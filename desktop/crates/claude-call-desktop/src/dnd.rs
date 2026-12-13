//! „Nicht stören“: Property `Inhibited` von `org.freedesktop.Notifications`.

use std::time::Duration;
use tokio::sync::watch;
use zbus::Connection;
use zbus::proxy::CacheProperties;

const RETRY: Duration = Duration::from_secs(30);

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications",
    gen_blocking = false
)]
trait Notifications {
    #[zbus(property)]
    fn inhibited(&self) -> zbus::Result<bool>;
}

/// Hält `tx` auf dem Wert von `Inhibited`. Fehlt die Property (oder der Dienst), bleibt er
/// `false`; die Suche wird alle 30 s wiederholt.
pub async fn watch_dnd(tx: watch::Sender<bool>) {
    loop {
        match Connection::session().await {
            Ok(conn) => watch_dnd_on(&conn, &tx).await,
            Err(e) => tracing::debug!("Nicht stören: kein Session-Bus: {e}"),
        }
        let _ = tx.send(false);
        tokio::time::sleep(RETRY).await;
    }
}

/// Liest und verfolgt die Property auf `conn`; kehrt zurück, wenn sie fehlt oder der Strom endet.
pub(crate) async fn watch_dnd_on(conn: &Connection, tx: &watch::Sender<bool>) {
    use futures_util::StreamExt;
    let proxy = match NotificationsProxy::builder(conn)
        .cache_properties(CacheProperties::Yes)
        .build()
        .await
    {
        Ok(p) => p,
        Err(e) => return tracing::debug!("Nicht stören: kein Notifications-Proxy: {e}"),
    };
    let mut changes = proxy.receive_inhibited_changed().await;
    match proxy.inhibited().await {
        Ok(v) => {
            let _ = tx.send(v);
        }
        Err(e) => return tracing::debug!("Nicht stören: Property Inhibited fehlt: {e}"),
    }
    while let Some(change) = changes.next().await {
        match change.get().await {
            Ok(v) => {
                let _ = tx.send(v);
            }
            Err(e) => tracing::debug!("Nicht stören: Inhibited nicht lesbar: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zbus::connection::Builder;
    use zbus::object_server::SignalEmitter;

    struct FakeNotifications(AtomicBool);

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl FakeNotifications {
        #[zbus(property)]
        fn inhibited(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        #[zbus(property)]
        fn set_inhibited(&self, v: bool) {
            self.0.store(v, Ordering::SeqCst);
        }
    }

    async fn wait_for(rx: &mut watch::Receiver<bool>, want: bool) {
        tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|v| *v == want))
            .await
            .expect("Zeitüberschreitung")
            .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dnd_follows_inhibited_property() {
        let bus = crate::test_bus_or_skip!();
        let server = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at(
                "/org/freedesktop/Notifications",
                FakeNotifications(AtomicBool::new(true)),
            )
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .build()
            .await
            .unwrap();
        let client = Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();

        let (tx, mut rx) = watch::channel(false);
        let task = tokio::spawn(async move { watch_dnd_on(&client, &tx).await });
        wait_for(&mut rx, true).await;

        let iface = server
            .object_server()
            .interface::<_, FakeNotifications>("/org/freedesktop/Notifications")
            .await
            .unwrap();
        iface.get().await.0.store(false, Ordering::SeqCst);
        let emitter: SignalEmitter<'_> = iface.signal_emitter().clone();
        iface.get().await.inhibited_changed(&emitter).await.unwrap();
        wait_for(&mut rx, false).await;
        task.abort();
    }

    /// Dienst ohne die Property `Inhibited`: der Wert bleibt `false`.
    struct NoInhibited;

    #[zbus::interface(name = "org.freedesktop.Notifications")]
    impl NoInhibited {
        fn get_capabilities(&self) -> Vec<String> {
            Vec::new()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dnd_stays_false_without_property() {
        let bus = crate::test_bus_or_skip!();
        let _server = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/Notifications", NoInhibited)
            .unwrap()
            .name("org.freedesktop.Notifications")
            .unwrap()
            .build()
            .await
            .unwrap();
        let client = Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .await
            .unwrap();
        let (tx, rx) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(10), watch_dnd_on(&client, &tx))
            .await
            .expect("kehrt zurück");
        assert!(!*rx.borrow());
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "braucht eine Sitzung mit Benachrichtigungsdienst"]
    async fn dnd_live_smoke() {
        let conn = Connection::session().await.unwrap();
        let (tx, rx) = watch::channel(false);
        let _ = tokio::time::timeout(Duration::from_secs(2), watch_dnd_on(&conn, &tx)).await;
        eprintln!("Inhibited (live) = {}", *rx.borrow());
    }
}
