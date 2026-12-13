//! ext-idle-notify-v1 on its own Wayland connection and thread, next to Rune.

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};

struct State {
    seat: Option<wl_seat::WlSeat>,
    notifier: Option<(ext_idle_notifier_v1::ExtIdleNotifierV1, u32)>,
    on_change: Box<dyn FnMut(bool) + Send>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(s: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev {
            match interface.as_str() {
                "wl_seat" if s.seat.is_none() => s.seat = Some(reg.bind(name, version.min(7), qh, ())),
                "ext_idle_notifier_v1" => s.notifier = Some((reg.bind(name, version.min(2), qh, ()), version)),
                _ => {}
            }
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for State {
    fn event(s: &mut Self, _: &ext_idle_notification_v1::ExtIdleNotificationV1, ev: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match ev {
            ext_idle_notification_v1::Event::Idled => (s.on_change)(true),
            ext_idle_notification_v1::Event::Resumed => (s.on_change)(false),
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ext_idle_notifier_v1::ExtIdleNotifierV1);

/// Calls `on_change(true)` after `timeout_ms` without input and `on_change(false)` on the next
/// input. Uses `get_input_idle_notification` (v2: ignores idle inhibitors such as a playing
/// video) when available, else `get_idle_notification`.
pub fn spawn(timeout_ms: u32, on_change: impl FnMut(bool) + Send + 'static) {
    std::thread::Builder::new()
        .name("idle".into())
        .spawn(move || {
            let conn = match Connection::connect_to_env() {
                Ok(c) => c,
                Err(e) => return eprintln!("spike: idle: no wayland: {e}"),
            };
            let mut queue = conn.new_event_queue();
            let qh = queue.handle();
            conn.display().get_registry(&qh, ());
            let mut st = State { seat: None, notifier: None, on_change: Box::new(on_change) };
            if queue.roundtrip(&mut st).is_err() { return; }
            let (Some(seat), Some((notifier, version))) = (st.seat.clone(), st.notifier.clone()) else {
                return eprintln!("spike: idle: ext_idle_notifier_v1 or wl_seat missing");
            };
            let _n = if version >= 2 {
                notifier.get_input_idle_notification(timeout_ms, &seat, &qh, ())
            } else {
                notifier.get_idle_notification(timeout_ms, &seat, &qh, ())
            };
            eprintln!("spike: idle: watching ext_idle_notifier_v1 v{version}, timeout {timeout_ms} ms");
            loop {
                if queue.blocking_dispatch(&mut st).is_err() { break; }
            }
        })
        .expect("spawn idle thread");
}
