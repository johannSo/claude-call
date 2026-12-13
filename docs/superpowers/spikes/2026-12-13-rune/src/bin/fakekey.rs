//! Sends one key press+release through KWin's org_kde_kwin_fake_input (wtype needs
//! zwp_virtual_keyboard_v1, which KWin does not offer). Usage: fakekey esc|enter

use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;

#[derive(Default)]
struct St {
    fake: Option<(OrgKdeKwinFakeInput, u32)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for St {
    fn event(s: &mut Self, reg: &wl_registry::WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = ev
            && interface == "org_kde_kwin_fake_input"
        {
            s.fake = Some((reg.bind(name, version.min(6), qh, ()), version));
        }
    }
}
delegate_noop!(St: OrgKdeKwinFakeInput);

fn main() {
    // Linux evdev codes; `click X Y` moves the pointer (global logical coords) and left-clicks.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let click = if args.first().map(String::as_str) == Some("click") {
        Some((args[1].parse::<f64>().unwrap(), args[2].parse::<f64>().unwrap()))
    } else { None };
    let code = match args.first().map(String::as_str) {
        Some("esc") => 1,
        Some("enter") => 28,
        Some("click") => 272, // BTN_LEFT
        _ => return eprintln!("usage: fakekey esc|enter|click X Y"),
    };
    let conn = Connection::connect_to_env().expect("wayland");
    let mut q = conn.new_event_queue();
    let qh = q.handle();
    conn.display().get_registry(&qh, ());
    let mut st = St::default();
    q.roundtrip(&mut st).unwrap();
    let Some((fake, v)) = st.fake.clone() else { return eprintln!("no org_kde_kwin_fake_input") };
    fake.authenticate("rune-spike".into(), "spike key test".into());
    if let Some((x, y)) = click {
        fake.pointer_motion_absolute(x, y);
        q.roundtrip(&mut st).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(150));
        fake.button(code, 1);
        fake.button(code, 0);
    } else {
        fake.keyboard_key(code, 1);
        fake.keyboard_key(code, 0);
    }
    q.roundtrip(&mut st).unwrap();
    eprintln!("fakekey: sent code {code} via org_kde_kwin_fake_input v{v}");
}
