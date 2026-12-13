//! Throwaway Rune spike for the Claude Call desktop app (design step 1).
//!
//! Runs windowless with a tray icon, an incoming-call overlay (wlr-layer-shell, top-right) and a
//! call window that opens/closes while the app keeps running. Commands come on stdin (one per
//! line): `overlay`, `hide`, `keys`, `release`, `layer top|overlay`, `open`, `close`, `notify`,
//! `unnotify`, `status`, `quit`. The app quits by itself after `SPIKE_MAX_SECS` (default 60).
//!
//! Headless PNGs (no display needed, debug build):
//!   rune-spike --snap call.png --scene in-call
//!   rune-spike --window claude-call-incoming --snap overlay.png --scene ringing

use std::io::BufRead;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::tok::{self, radius, space, type_};
use rune::{
    Align, App, AppHandle, AppSpec, Cx, El, Key, KeyEvent, KeyPolicy, OverlayHandle, OverlayOptions,
    OverlaySpec, ScreenEdge, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx, WaylandLayer, col,
    el, row, text,
};

mod idle;

// ---------------------------------------------------------------- call window (main window)

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    Ringing,
    InCall,
}

struct Main {
    phase: Phase,
    ticks: u64,
    idle: Option<bool>,
    muted: bool,
    transcript: Vec<(bool, String)>,
    secs: u64,
}

fn main_init() -> Main {
    Main { phase: Phase::Idle, ticks: 0, idle: None, muted: false, transcript: Vec::new(), secs: 0 }
}

fn button<S: 'static>(key: &'static str, label: &'static str, fill: rune::Color, fg: rune::Color, f: impl Fn(&mut S, &mut Tx) + 'static) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(34.0)
        .px(space::S3)
        .center()
        .radius(radius::MD)
        .fill(fill)
        .on_press(f)
        .child(text(label).font(type_::LABEL).color(fg))
}

fn main_view(s: &Main, cx: &mut Cx<Main>) -> El {
    let t = tok::theme(cx.system_dark());
    let status = match s.phase {
        Phase::Idle => "Kein Anruf".to_owned(),
        Phase::Ringing => "Claude ruft an …".to_owned(),
        Phase::InCall => format!("Im Gespräch · {}:{:02}{}", s.secs / 60, s.secs % 60, if s.muted { " · stumm" } else { "" }),
    };
    let mut lines = col().key("transcript").gap(space::S2).w_full().grow(1.0).min_h(0.0);
    for (i, (claude, line)) in s.transcript.iter().enumerate() {
        lines = lines.child(
            text(format!("{}: {line}", if *claude { "Claude" } else { "Du" }))
                .key(format!("line-{i}"))
                .font(type_::BODY)
                .color(if *claude { t.text } else { t.text_secondary })
                .wrap(),
        );
    }
    col()
        .key("call")
        .w_full()
        .h_full()
        .fill(t.bg)
        .padding(space::S6)
        .gap(space::S3)
        .child(text("Claude Call").key("title").font(type_::TITLE).color(t.text))
        .child(text(status).key("status").font(type_::BODY).color(t.text_secondary))
        .child(
            text(format!(
                "Hintergrund-Ticks: {} · Aktivität: {}",
                s.ticks,
                match s.idle { None => "unbekannt", Some(true) => "inaktiv", Some(false) => "aktiv" }
            ))
            .key("ticks")
            .font(type_::BODY)
            .color(t.text_secondary),
        )
        .child(lines)
        .child(
            row()
                .key("actions")
                .gap(space::S2)
                .child(button("mute", if s.muted { "Ton an" } else { "Stumm" }, t.card, t.text, |s: &mut Main, _| {
                    s.muted = !s.muted;
                    eprintln!("spike: window mute -> {}", s.muted);
                }))
                .child(button("hangup", "Auflegen", rune::oklch(0.55, 0.19, 25.0), rune::oklch(0.98, 0.0, 0.0), |s: &mut Main, tx| {
                    eprintln!("spike: window hangup");
                    s.phase = Phase::Idle;
                    tx.close_window();
                })),
        )
}

fn main_key(_: &mut Main, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Command('w') => tx.close_window(),
        Key::Command('q') => tx.quit(),
        _ => return false,
    }
    true
}

// ---------------------------------------------------------------- incoming-call overlay

struct Incoming {
    reason: String,
    shown_at: Option<Instant>,
    note: Option<&'static str>,
    app: Option<AppHandle<Main>>,
    me: Option<OverlayHandle<Incoming>>,
}

fn incoming_init() -> Incoming {
    Incoming { reason: "Build ist fertig, soll ich deployen?".into(), shown_at: None, note: None, app: None, me: None }
}

fn decide(s: &mut Incoming, accept: bool, via: &str) {
    eprintln!("spike: overlay {} via {via}", if accept { "ACCEPT" } else { "DECLINE" });
    if let Some(app) = &s.app {
        app.update(move |m, _| {
            if accept {
                m.phase = Phase::InCall;
                m.transcript = vec![(true, "Hallo, der Build ist durch.".into()), (false, "Super, deploy ihn.".into())];
            } else {
                m.phase = Phase::Idle;
            }
        });
        if accept { app.open(); }
    }
    if let Some(me) = &s.me { me.hide(); }
}

fn incoming_view(s: &Incoming, _: &mut Cx<Incoming>) -> El {
    // Always dark card; root stays unfilled so the rest of the surface is transparent.
    let t = tok::theme(true);
    let accept = button("accept", "Annehmen", rune::oklch(0.62, 0.17, 150.0), rune::oklch(0.99, 0.0, 0.0), |s: &mut Incoming, _| decide(s, true, "click"));
    let decline = button("decline", "Ablehnen", rune::oklch(0.58, 0.19, 25.0), rune::oklch(0.99, 0.0, 0.0), |s: &mut Incoming, _| decide(s, false, "click"));
    el().key("incoming-root").w_full().h_full().child(
        col()
            .key("card")
            .w_full()
            .h_full()
            .padding(space::S3)
            .gap(space::S2)
            .radius(14.0)
            .fill(t.card)
            .border(1.0, t.card_border)
            .child(text("Claude ruft an").key("headline").font(type_::TITLE).color(t.text))
            .child(text(s.note.unwrap_or(&s.reason)).key("reason").font(type_::BODY).color(t.text_secondary).truncate())
            .child(el().grow(1.0))
            .child(row().key("buttons").gap(space::S2).child(decline).child(el().grow(1.0)).child(accept))
            .child(text("Enter = annehmen · Esc = ablehnen").key("hint").font(type_::SECTION).color(t.text_secondary)),
    )
}

fn incoming_key(s: &mut Incoming, ev: &KeyEvent, _: &mut Tx) -> bool {
    let since = s.shown_at.map(|t| t.elapsed().as_millis()).unwrap_or(0);
    eprintln!("spike: overlay key {:?} ({since} ms after show)", ev.key);
    match ev.key {
        Key::Enter => decide(s, true, "Enter"),
        Key::Escape => decide(s, false, "Escape"),
        _ => return false,
    }
    true
}

fn incoming_focus(_: &mut Incoming, focused: bool, _: &mut Tx) {
    eprintln!("spike: overlay focus -> {focused}");
}

fn incoming_availability(_: &mut Incoming, a: rune::Availability, _: &mut Tx) {
    eprintln!("spike: overlay availability -> {a:?}");
}

fn key_policy() -> KeyPolicy {
    match std::env::var("SPIKE_KEYS").as_deref() {
        Ok("ondemand") => KeyPolicy::OnDemand,
        Ok("none") => KeyPolicy::None,
        _ => KeyPolicy::Exclusive,
    }
}

fn wayland_layer() -> WaylandLayer {
    match std::env::var("SPIKE_LAYER").as_deref() {
        Ok("top") => WaylandLayer::Top,
        _ => WaylandLayer::Overlay,
    }
}

// ---------------------------------------------------------------- tray

fn tray_icon(rgb: [u8; 3]) -> TrayIcon {
    const SIZE: u32 = 44;
    let c = (SIZE as f32 - 1.0) * 0.5;
    let mut px = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let a = ((18.0 - d).clamp(0.0, 1.0) * 255.0) as u8;
            let i = ((y * SIZE + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], a]);
        }
    }
    TrayIcon::rgba(SIZE, SIZE, px)
}

fn tray_menu(status: &str) -> Vec<TrayItem> {
    vec![
        TrayItem::action("status", format!("Status: {status}")).enabled(false),
        TrayItem::Separator,
        TrayItem::action("test-call", "Testanruf"),
        TrayItem::action("quit", "Beenden"),
    ]
}

// ---------------------------------------------------------------- notifications

fn post_missed() -> bool {
    let n = rune_notify::Notification::new("missed-1", "Verpasster Anruf")
        .body("Claude hat angerufen: Build ist fertig")
        .action("history", "Verlauf öffnen")
        .info("call_id", "c_spike");
    let ok = rune_notify::post(&n);
    eprintln!("spike: notify post -> {ok} (available {})", rune_notify::available());
    ok
}

// ---------------------------------------------------------------- main

fn show_incoming(overlay: &OverlayHandle<Incoming>) {
    overlay.update(|s, _| {
        s.shown_at = Some(Instant::now());
        s.note = None;
    });
    overlay.show();
    if key_policy().takes_keys() && std::env::var("SPIKE_NO_REQUEST_KEYS").is_err() {
        overlay.request_keys();
    }
}

fn main() {
    let started = Instant::now();
    let headless = std::env::args().any(|a| matches!(a.as_str(), "--snap" | "--tree" | "--script" | "--list-scenes" | "--list-windows"));

    let mut app = App::new(AppSpec::<Main> {
        scenes: &[
            ("ringing", |s| s.phase = Phase::Ringing),
            ("in-call", |s| {
                s.phase = Phase::InCall;
                s.secs = 83;
                s.idle = Some(false);
                s.transcript = vec![
                    (true, "Hallo, der Build ist durch. Soll ich auf Produktion deployen?".into()),
                    (false, "Ja, mach das.".into()),
                    (true, "Okay, ich starte den Deploy und melde mich, wenn er durch ist.".into()),
                ];
            }),
        ],
        on_key: Some(main_key),
        ..AppSpec::new("Claude Call", (420.0, 360.0), main_init, main_view)
    })
    .windowless() // starts without a window; implies keep_running
    .release_gpu_when_closed()
    .on_close(|_s: &mut Main, _| eprintln!("spike: window closed; app keeps running"));

    let overlay = app.overlay(
        OverlaySpec::new("claude-call-incoming", (380.0, 168.0), incoming_view)
            .edge(ScreenEdge::Top)
            .align(Align::End)
            .margin(12.0)
            .inset(12.0)
            .interactive(true)
            .options(OverlayOptions { keys: key_policy(), ..OverlayOptions::default() })
            .wayland_layer(wayland_layer())
            .on_key(incoming_key)
            .on_focus(incoming_focus)
            .on_availability(incoming_availability)
            .on_created(|c| eprintln!("spike: overlay created, capabilities {:?}", c.capabilities))
            .scenes(&[("ringing", |_| {}), ("elsewhere", |s| s.note = Some("Auf anderem Gerät angenommen"))]),
        incoming_init(),
    );
    {
        let me = overlay.clone();
        let handle = app.handle();
        overlay.update(move |s, _| {
            s.me = Some(me);
            s.app = Some(handle);
        });
    }

    if headless {
        app.run();
        return;
    }

    // Safety net: never outlive the spike session.
    let max = std::env::var("SPIKE_MAX_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(60u64);
    {
        let h = app.handle();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(max));
            eprintln!("spike: max lifetime reached, quitting");
            h.quit();
            std::thread::sleep(Duration::from_secs(3));
            std::process::exit(3);
        });
    }

    // Background async work (stands in for the WebSocket client): tokio on its own thread pushes
    // state into the UI with AppHandle::update / OverlayHandle::update (both Send).
    {
        let h = app.handle();
        std::thread::Builder::new().name("tokio".into()).spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("tokio");
            rt.block_on(async move {
                let mut iv = tokio::time::interval(Duration::from_secs(1));
                loop {
                    iv.tick().await;
                    h.update(|s, _| {
                        s.ticks += 1;
                        if s.phase == Phase::InCall { s.secs += 1; }
                    });
                }
            });
        }).expect("spawn tokio");
    }

    // Idle detection on a separate Wayland connection.
    {
        let h = app.handle();
        let ms = std::env::var("SPIKE_IDLE_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(5000u32);
        idle::spawn(ms, move |idle| {
            eprintln!("spike: idle -> {idle} at {:.1}s", started.elapsed().as_secs_f32());
            h.update(move |s, _| s.idle = Some(idle));
        });
    }

    // Notifications: the Linux backend connects lazily and `post` returns false until the
    // server answered, so start it early (README says: after the first frame / on_ready).
    let _ = rune_notify::available();
    rune_notify::on_click(|c| eprintln!("spike: notification click id={} action={:?}", c.id, c.action()));

    // Tray.
    let tray: Arc<Mutex<Option<Tray>>> = Arc::new(Mutex::new(None));
    {
        let h = app.handle();
        let ov = overlay.clone();
        let spec = TraySpec::new("dev.claude-call.Spike", "Claude Call", tray_icon([90, 200, 120]))
            .tooltip("Claude Call – verbunden")
            .icon_name("call-start")
            .menu(tray_menu("verbunden"));
        match Tray::new(spec, move |ev| {
            eprintln!("spike: tray event {ev:?}");
            match ev {
                TrayEvent::Activate { token } => match token {
                    Some(t) => h.activate(t),
                    None => h.open(),
                },
                TrayEvent::Menu(id) => match id.as_str() {
                    "test-call" => show_incoming(&ov),
                    "quit" => h.quit(),
                    _ => {}
                },
                _ => {}
            }
        }) {
            Ok(t) => *tray.lock().unwrap() = Some(t),
            Err(e) => eprintln!("spike: tray unavailable: {e}"),
        }
    }

    // stdin control.
    {
        let h = app.handle();
        let ov = overlay.clone();
        let tray = tray.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                let words: Vec<&str> = line.split_whitespace().collect();
                eprintln!("spike: cmd {words:?}");
                match words.as_slice() {
                    ["overlay"] => show_incoming(&ov),
                    ["hide"] => ov.hide(),
                    ["keys"] => ov.request_keys(),
                    ["release"] => ov.release_keys(),
                    ["layer", "top"] => ov.set_wayland_layer(WaylandLayer::Top),
                    ["layer", "overlay"] => ov.set_wayland_layer(WaylandLayer::Overlay),
                    ["open"] => h.open(),
                    ["close"] => h.close(),
                    ["notify"] => { post_missed(); }
                    ["unnotify"] => rune_notify::remove(&["missed-1"]),
                    ["status"] => {
                        let shown = tray.lock().unwrap().as_ref().and_then(|t| t.host_shown());
                        eprintln!("spike: status window visible={} overlay={:?} failure={:?} tray_host_shown={shown:?}", h.is_visible(), ov.availability(), ov.failure());
                    }
                    ["tray", status] => {
                        if let Some(t) = tray.lock().unwrap().as_ref() {
                            t.set_menu(tray_menu(status));
                            let _ = t.set_icon(tray_icon([230, 160, 40]));
                        }
                    }
                    ["quit"] => h.quit(),
                    _ => {}
                }
            }
        });
    }

    // NOTE: a normal quit ends the process inside run() (rune::fast_exit semantics); nothing
    // after this line runs unless rune::orderly_exit() was called before run(). Tray icons are
    // removed by Rune on quit.
    app.run();
    drop(tray.lock().unwrap().take());
}
