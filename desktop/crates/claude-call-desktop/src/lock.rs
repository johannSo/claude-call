//! Gesperrter Bildschirm zählt als inaktiv (Spezifikation „Aktivität erkennen“).
//!
//! Zwei Quellen, gesperrt ist, was eine von beiden meldet:
//! - logind: Property `LockedHint` der eigenen Sitzung auf dem System-Bus. Die Sitzung kommt
//!   aus `XDG_SESSION_ID`, sonst (etwa als systemd-User-Dienst) aus dem `Id` von
//!   `/org/freedesktop/login1/session/auto`. KDE (kscreenlocker) setzt den Hinweis.
//! - `org.freedesktop.ScreenSaver` auf dem Session-Bus: `GetActive` und `ActiveChanged`
//!   (KDE Plasma/KWin).
//!
//! Fehlt ein Dienst oder antwortet er nicht, gilt er als „nicht gesperrt“; die Suche wird alle
//! 30 s wiederholt.

use futures_util::StreamExt;
use std::time::Duration;
use tokio::sync::watch;
use zbus::Connection;
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedObjectPath;

const RETRY: Duration = Duration::from_secs(30);

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1",
    gen_blocking = false
)]
trait LoginManager {
    fn get_session(&self, session_id: &str) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1",
    gen_blocking = false
)]
trait LoginSession {
    #[zbus(property)]
    fn id(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

#[zbus::proxy(
    interface = "org.freedesktop.ScreenSaver",
    default_service = "org.freedesktop.ScreenSaver",
    default_path = "/org/freedesktop/ScreenSaver",
    gen_blocking = false
)]
trait ScreenSaver {
    fn get_active(&self) -> zbus::Result<bool>;
}

/// Hält `tx` auf „Bildschirm gesperrt“ (logind oder Bildschirmschoner).
pub async fn watch_lock(tx: watch::Sender<bool>) {
    let (logind_tx, logind) = watch::channel(false);
    let (saver_tx, saver) = watch::channel(false);
    let session_id = std::env::var("XDG_SESSION_ID")
        .ok()
        .filter(|s| !s.is_empty());
    tokio::spawn(async move {
        loop {
            match Connection::system().await {
                Ok(conn) => watch_logind_on(&conn, session_id.as_deref(), &logind_tx).await,
                Err(e) => tracing::debug!("Sperre: kein System-Bus: {e}"),
            }
            let _ = logind_tx.send(false);
            tokio::time::sleep(RETRY).await;
        }
    });
    tokio::spawn(async move {
        loop {
            match Connection::session().await {
                Ok(conn) => watch_screensaver_on(&conn, &saver_tx).await,
                Err(e) => tracing::debug!("Sperre: kein Session-Bus: {e}"),
            }
            let _ = saver_tx.send(false);
            tokio::time::sleep(RETRY).await;
        }
    });
    combine(logind, saver, tx).await;
}

/// `out` ist `a || b`; kehrt zurück, wenn beide Quellen weg sind.
pub(crate) async fn combine(
    mut a: watch::Receiver<bool>,
    mut b: watch::Receiver<bool>,
    out: watch::Sender<bool>,
) {
    let (mut a_open, mut b_open) = (true, true);
    loop {
        let locked = *a.borrow_and_update() || *b.borrow_and_update();
        out.send_if_modified(|v| std::mem::replace(v, locked) != locked);
        if !a_open && !b_open {
            return;
        }
        tokio::select! {
            r = a.changed(), if a_open => a_open = r.is_ok(),
            r = b.changed(), if b_open => b_open = r.is_ok(),
        }
    }
}

/// Pfad der eigenen logind-Sitzung.
async fn session_path(
    conn: &Connection,
    session_id: Option<&str>,
) -> zbus::Result<OwnedObjectPath> {
    let id = match session_id {
        Some(id) => id.to_string(),
        None => {
            LoginSessionProxy::builder(conn)
                .path("/org/freedesktop/login1/session/auto")?
                .cache_properties(CacheProperties::No)
                .build()
                .await?
                .id()
                .await?
        }
    };
    LoginManagerProxy::new(conn).await?.get_session(&id).await
}

/// Folgt `LockedHint` der Sitzung; kehrt zurück, wenn logind fehlt oder der Strom endet.
pub(crate) async fn watch_logind_on(
    conn: &Connection,
    session_id: Option<&str>,
    tx: &watch::Sender<bool>,
) {
    let path = match session_path(conn, session_id).await {
        Ok(p) => p,
        Err(e) => return tracing::debug!("Sperre: keine logind-Sitzung: {e}"),
    };
    let proxy = match LoginSessionProxy::builder(conn)
        .path(path.clone())
        .map(|b| b.cache_properties(CacheProperties::Yes))
    {
        Ok(b) => match b.build().await {
            Ok(p) => p,
            Err(e) => return tracing::debug!("Sperre: Sitzung {path} nicht lesbar: {e}"),
        },
        Err(e) => return tracing::debug!("Sperre: Sitzung {path}: {e}"),
    };
    let mut changes = proxy.receive_locked_hint_changed().await;
    match proxy.locked_hint().await {
        Ok(v) => {
            tracing::debug!("Sperre (logind, {path}): {v}");
            let _ = tx.send(v);
        }
        Err(e) => return tracing::debug!("Sperre: LockedHint fehlt: {e}"),
    }
    while let Some(change) = changes.next().await {
        if let Ok(v) = change.get().await {
            tracing::debug!("Sperre (logind): {v}");
            let _ = tx.send(v);
        }
    }
}

/// Folgt `org.freedesktop.ScreenSaver`; kehrt zurück, wenn der Dienst fehlt oder der Strom endet.
pub(crate) async fn watch_screensaver_on(conn: &Connection, tx: &watch::Sender<bool>) {
    // KDE meldet `ActiveChanged` je nach Version unter `/ScreenSaver` oder
    // `/org/freedesktop/ScreenSaver`: deshalb ohne Pfad abonnieren, und zwar vor `GetActive`.
    let rule = match zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface("org.freedesktop.ScreenSaver")
        .and_then(|b| b.member("ActiveChanged"))
    {
        Ok(b) => b.build(),
        Err(e) => return tracing::debug!("Sperre: Regel: {e}"),
    };
    let mut signals = match zbus::MessageStream::for_match_rule(rule, conn, None).await {
        Ok(s) => s,
        Err(e) => return tracing::debug!("Sperre: ActiveChanged nicht abonniert: {e}"),
    };
    let active = async { ScreenSaverProxy::new(conn).await?.get_active().await };
    match active.await {
        Ok(v) => {
            tracing::debug!("Sperre (Bildschirmschoner): {v}");
            let _ = tx.send(v);
        }
        Err(e) => return tracing::debug!("Sperre: org.freedesktop.ScreenSaver fehlt: {e}"),
    }
    while let Some(Ok(msg)) = signals.next().await {
        if let Ok(v) = msg.body().deserialize::<bool>() {
            tracing::debug!("Sperre (Bildschirmschoner): {v}");
            let _ = tx.send(v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use zbus::connection::Builder;
    use zbus::object_server::SignalEmitter;

    const SESSION: &str = "/org/freedesktop/login1/session/_37";

    struct FakeManager;

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeManager {
        fn get_session(&self, id: &str) -> zbus::fdo::Result<OwnedObjectPath> {
            if id == "7" {
                Ok(OwnedObjectPath::try_from(SESSION).unwrap())
            } else {
                Err(zbus::fdo::Error::Failed(format!("keine Sitzung {id}")))
            }
        }
    }

    struct FakeSession(AtomicBool);

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        #[zbus(property)]
        fn id(&self) -> String {
            "7".into()
        }
        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct FakeSaver(AtomicBool);

    #[zbus::interface(name = "org.freedesktop.ScreenSaver")]
    impl FakeSaver {
        fn get_active(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        #[zbus(signal)]
        async fn active_changed(emitter: &SignalEmitter<'_>, active: bool) -> zbus::Result<()>;
    }

    async fn wait_for(rx: &mut watch::Receiver<bool>, want: bool) {
        tokio::time::timeout(Duration::from_secs(5), rx.wait_for(|v| *v == want))
            .await
            .unwrap_or_else(|_| panic!("Zeitüberschreitung beim Warten auf {want}"))
            .unwrap();
    }

    async fn client(addr: &str) -> Connection {
        Builder::address(addr).unwrap().build().await.unwrap()
    }

    /// Ohne `XDG_SESSION_ID` (systemd-User-Dienst) über `session/auto`.
    #[tokio::test(flavor = "multi_thread")]
    async fn lock_follows_logind_locked_hint() {
        let bus = crate::test_bus_or_skip!();
        let server = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at("/org/freedesktop/login1", FakeManager)
            .unwrap()
            .serve_at(SESSION, FakeSession(AtomicBool::new(false)))
            .unwrap()
            .serve_at(
                "/org/freedesktop/login1/session/auto",
                FakeSession(AtomicBool::new(false)),
            )
            .unwrap()
            .name("org.freedesktop.login1")
            .unwrap()
            .build()
            .await
            .unwrap();
        for session_id in [None, Some("7")] {
            let conn = client(&bus.address).await;
            let (tx, mut rx) = watch::channel(true);
            let task = tokio::spawn(async move { watch_logind_on(&conn, session_id, &tx).await });
            wait_for(&mut rx, false).await;
            let iface = server
                .object_server()
                .interface::<_, FakeSession>(SESSION)
                .await
                .unwrap();
            iface.get().await.0.store(true, Ordering::SeqCst);
            iface
                .get()
                .await
                .locked_hint_changed(iface.signal_emitter())
                .await
                .unwrap();
            wait_for(&mut rx, true).await;
            iface.get().await.0.store(false, Ordering::SeqCst);
            iface
                .get()
                .await
                .locked_hint_changed(iface.signal_emitter())
                .await
                .unwrap();
            wait_for(&mut rx, false).await;
            task.abort();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lock_follows_screensaver_active_changed() {
        let bus = crate::test_bus_or_skip!();
        let server = Builder::address(bus.address.as_str())
            .unwrap()
            .serve_at(
                "/org/freedesktop/ScreenSaver",
                FakeSaver(AtomicBool::new(true)),
            )
            .unwrap()
            .serve_at("/ScreenSaver", FakeSaver(AtomicBool::new(true)))
            .unwrap()
            .name("org.freedesktop.ScreenSaver")
            .unwrap()
            .build()
            .await
            .unwrap();
        let conn = client(&bus.address).await;
        let (tx, mut rx) = watch::channel(false);
        let task = tokio::spawn(async move { watch_screensaver_on(&conn, &tx).await });
        wait_for(&mut rx, true).await;
        // Das Signal kommt hier nur unter `/ScreenSaver`.
        let other = server
            .object_server()
            .interface::<_, FakeSaver>("/ScreenSaver")
            .await
            .unwrap();
        FakeSaver::active_changed(other.signal_emitter(), false)
            .await
            .unwrap();
        wait_for(&mut rx, false).await;
        FakeSaver::active_changed(other.signal_emitter(), true)
            .await
            .unwrap();
        wait_for(&mut rx, true).await;
        task.abort();
    }

    /// Ohne logind und ohne Bildschirmschoner: nicht gesperrt, und beide kehren zurück.
    #[tokio::test(flavor = "multi_thread")]
    async fn lock_missing_services_not_locked() {
        let bus = crate::test_bus_or_skip!();
        let conn = client(&bus.address).await;
        let (tx, rx) = watch::channel(false);
        tokio::time::timeout(Duration::from_secs(10), async {
            watch_logind_on(&conn, None, &tx).await;
            watch_screensaver_on(&conn, &tx).await;
        })
        .await
        .expect("kehrt zurück");
        assert!(!*rx.borrow());
    }

    #[tokio::test]
    async fn lock_combines_sources() {
        let (a_tx, a) = watch::channel(false);
        let (b_tx, b) = watch::channel(false);
        let (out, mut rx) = watch::channel(false);
        let task = tokio::spawn(combine(a, b, out));
        a_tx.send(true).unwrap();
        wait_for(&mut rx, true).await;
        b_tx.send(true).unwrap();
        a_tx.send(false).unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(*rx.borrow(), "b sperrt noch");
        b_tx.send(false).unwrap();
        wait_for(&mut rx, false).await;
        drop((a_tx, b_tx));
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap();
    }

    /// Liest nur: `cargo test -- --ignored lock_live_smoke --nocapture`.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "braucht eine echte Sitzung mit logind und Bildschirmschoner"]
    async fn lock_live_smoke() {
        let (tx, rx) = watch::channel(false);
        if let Ok(conn) = Connection::system().await {
            let id = std::env::var("XDG_SESSION_ID").ok();
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                watch_logind_on(&conn, id.as_deref(), &tx),
            )
            .await;
            eprintln!("logind LockedHint (live) = {}", *rx.borrow());
        }
        let (tx, rx) = watch::channel(false);
        if let Ok(conn) = Connection::session().await {
            let _ = tokio::time::timeout(Duration::from_secs(2), watch_screensaver_on(&conn, &tx))
                .await;
            eprintln!("ScreenSaver Active (live) = {}", *rx.borrow());
        }
    }
}
