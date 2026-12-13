//! Leerlauf-Erkennung über `ext-idle-notify-v1` auf einer eigenen Wayland-Verbindung.
//!
//! Ohne Wayland oder ohne das Protokoll meldet der Callback einmal `true` (aktiv) und der
//! Handle bleibt wirkungslos.

use std::sync::mpsc;
use wayland_client::protocol::{wl_callback, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{
    ext_idle_notification_v1, ext_idle_notifier_v1,
};

enum Msg {
    #[allow(dead_code)] // Einstellungen der Oberfläche (Task 8)
    Timeout(u32),
    Stop,
}

struct Live {
    conn: Connection,
    qh: QueueHandle<State>,
    tx: mpsc::Sender<Msg>,
}

/// Hält die Überwachung am Leben; beim Drop endet der Thread.
pub struct IdleHandle {
    live: Option<Live>,
}

impl IdleHandle {
    /// Legt die Benachrichtigung mit neuem Timeout neu an.
    #[allow(dead_code)] // Einstellungen der Oberfläche (Task 8)
    pub fn set_timeout(&self, ms: u32) {
        if let Some(l) = &self.live
            && l.tx.send(Msg::Timeout(ms)).is_ok()
        {
            l.wake();
        }
    }
}

impl Drop for IdleHandle {
    fn drop(&mut self) {
        if let Some(l) = &self.live {
            let _ = l.tx.send(Msg::Stop);
            l.wake();
        }
    }
}

impl Live {
    /// Weckt `blocking_dispatch` im Thread über einen `wl_display.sync`.
    fn wake(&self) {
        let _ = self.conn.display().sync(&self.qh, ());
        let _ = self.conn.flush();
    }
}

struct State {
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<(ext_idle_notifier_v1::ExtIdleNotifierV1, u32)>,
    on_change: Box<dyn Fn(bool) + Send>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        s: &mut Self,
        reg: &wl_registry::WlRegistry,
        ev: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = ev
        {
            match interface.as_str() {
                "wl_seat" if s.seat.is_none() => {
                    s.seat = Some(reg.bind(name, version.min(7), qh, ()))
                }
                "ext_idle_notifier_v1" => {
                    s.notifier = Some((reg.bind(name, version.min(2), qh, ()), version.min(2)))
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for State {
    fn event(
        s: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        ev: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match ev {
            ext_idle_notification_v1::Event::Idled => (s.on_change)(false),
            ext_idle_notification_v1::Event::Resumed => (s.on_change)(true),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore ext_idle_notifier_v1::ExtIdleNotifierV1);
delegate_noop!(State: ignore wl_callback::WlCallback);

fn inert(cb: impl Fn(bool), why: &str) -> IdleHandle {
    tracing::warn!("Leerlauf-Erkennung nicht verfügbar: {why}");
    cb(true);
    IdleHandle { live: None }
}

/// Ruft `cb(false)` nach `timeout_ms` ohne Eingabe (nicht mehr aktiv) und `cb(true)` bei der
/// nächsten Eingabe. Nimmt `get_input_idle_notification` (ab v2, ignoriert Idle-Inhibitoren
/// wie ein laufendes Video), sonst `get_idle_notification`.
pub fn spawn(timeout_ms: u32, cb: impl Fn(bool) + Send + 'static) -> IdleHandle {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => return inert(cb, &format!("kein Wayland ({e})")),
    };
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    conn.display().get_registry(&qh, ());
    let mut st = State {
        seat: None,
        notifier: None,
        on_change: Box::new(cb),
    };
    if let Err(e) = queue.roundtrip(&mut st) {
        let cb = st.on_change;
        return inert(cb, &format!("Wayland-Roundtrip fehlgeschlagen ({e})"));
    }
    let (Some(seat), Some((notifier, version))) = (st.seat.clone(), st.notifier.clone()) else {
        let cb = st.on_change;
        return inert(cb, "ext_idle_notifier_v1 oder wl_seat fehlt");
    };
    let (tx, rx) = mpsc::channel();
    let live = Live {
        conn,
        qh: qh.clone(),
        tx,
    };
    let spawned = std::thread::Builder::new()
        .name("idle".into())
        .spawn(move || {
            let make = |ms: u32| {
                if version >= 2 {
                    notifier.get_input_idle_notification(ms, &seat, &qh, ())
                } else {
                    notifier.get_idle_notification(ms, &seat, &qh, ())
                }
            };
            let mut current = make(timeout_ms);
            tracing::debug!("Leerlauf: ext_idle_notifier_v1 v{version}, Timeout {timeout_ms} ms");
            loop {
                while let Ok(msg) = rx.try_recv() {
                    match msg {
                        Msg::Stop => return current.destroy(),
                        Msg::Timeout(ms) => {
                            current.destroy();
                            current = make(ms);
                        }
                    }
                }
                if let Err(e) = queue.blocking_dispatch(&mut st) {
                    // Fail-open: ohne Verbindung gilt der Nutzer als aktiv, Präsenz hängt nie auf "idle".
                    tracing::warn!("Wayland-Verbindung für Leerlauf getrennt: {e}");
                    (st.on_change)(true);
                    return;
                }
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("Leerlauf-Thread nicht gestartet: {e}");
        return IdleHandle { live: None };
    }
    IdleHandle { live: Some(live) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rauchtest auf einer Wayland-Sitzung: `cargo test -- --ignored idle_live_smoke --nocapture`.
    /// Rührt man 2 s lang nichts an, kommt `false`; `set_timeout` legt neu an.
    #[test]
    #[ignore = "braucht Wayland mit ext-idle-notify-v1 und keine Eingabe"]
    fn idle_live_smoke() {
        use std::sync::Arc;
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let e = events.clone();
        let t0 = std::time::Instant::now();
        let h = spawn(1000, move |active| {
            e.lock().unwrap().push((t0.elapsed().as_millis(), active))
        });
        std::thread::sleep(std::time::Duration::from_millis(2500));
        eprintln!("nach 1000 ms Timeout: {:?}", events.lock().unwrap());
        h.set_timeout(500);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        eprintln!("nach set_timeout(500): {:?}", events.lock().unwrap());
        drop(h);
    }
}
