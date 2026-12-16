//! Ansichtstests über Runes Headless-Runtime: Elementbaum nach Schlüsseln und Texten.

use std::sync::{Arc, Mutex};

use cc_core::config::Config;
use cc_core::protocol::{Agent, CallRecord};
use rune::{App, AppSpec, ElementInfo, Env, Key, KeyEvent, Mods, Runtime};

use super::call_window::{CallPhase, CallVm, Line};
use super::history::{Detail, HistoryRow, end_reason_text};
use super::overlay::{self, Incoming};
use super::{Act, Main, Page, WINDOW_SIZE, main_key, main_view};
use crate::controller::Command;

/// Merkt sich alle Befehle der Oberfläche.
fn recorder() -> (Act, Arc<Mutex<Vec<Command>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let l = Arc::clone(&log);
    (Arc::new(move |c| l.lock().unwrap().push(c)), log)
}

fn texts(els: &[ElementInfo]) -> Vec<String> {
    els.iter().filter_map(|e| e.text.clone()).collect()
}

/// Nach Schlüssel (`"accept"`) oder Schlüsselpfad (`"line-0/who"`): das letzte Glied ist
/// das Element, die anderen kommen der Reihe nach im Pfad vor.
fn by_key<'a>(els: &'a [ElementInfo], key: &str) -> Option<&'a ElementInfo> {
    let want: Vec<&str> = key.split('/').collect();
    els.iter().find(|e| {
        let path: Vec<&str> = e.path.split('/').collect();
        if e.exiting || path.last() != want.last() {
            return false;
        }
        let mut rest = path[..path.len() - 1].iter();
        want[..want.len() - 1].iter().all(|w| rest.any(|p| p == w))
    })
}

fn text_of(els: &[ElementInfo], key: &str) -> String {
    by_key(els, key)
        .and_then(|e| e.text.clone())
        .unwrap_or_else(|| panic!("kein Text unter {key:?}; Texte: {:?}", texts(els)))
}

fn key(k: Key) -> KeyEvent {
    KeyEvent {
        key: k,
        mods: Mods::NONE,
    }
}

fn overlay_runtime(
    agent: Agent,
    note: Option<&str>,
) -> (Runtime<Incoming>, Arc<Mutex<Vec<Command>>>) {
    let (act, log) = recorder();
    let note = note.map(str::to_string);
    let spec = AppSpec {
        on_key: Some(overlay::on_key),
        ..AppSpec::new("Overlay", overlay::SIZE, || unreachable!(), overlay::view)
    };
    let app = App::new_with(spec, move || Incoming {
        call_id: "c1".into(),
        agent,
        reason: "Build ist fertig, soll ich deployen?".into(),
        note,
        act,
    });
    let mut rt = app.headless_runtime(overlay::SIZE, Env::new(true, 1.0));
    rt.frame(0.0);
    (rt, log)
}

#[test]
fn overlay_has_accept_decline_keys() {
    let (mut rt, log) = overlay_runtime(Agent::default(), None);
    let els = rt.elements();
    assert_eq!(text_of(&els, "headline"), "Claude ruft an");
    assert_eq!(
        text_of(&els, "reason"),
        "Build ist fertig, soll ich deployen?"
    );
    assert_eq!(text_of(&els, "hint"), "Enter = annehmen · Esc = ablehnen");
    let accept = by_key(&els, "accept").expect("Knopf annehmen");
    let decline = by_key(&els, "decline").expect("Knopf ablehnen");
    assert_eq!(accept.label.as_deref(), Some("Annehmen"));
    assert_eq!(decline.label.as_deref(), Some("Ablehnen"));
    // „Ablehnen“ links, „Annehmen“ rechts.
    assert!(decline.rect[0] < accept.rect[0]);

    // Enter nimmt per Taste an (die 500-ms-Sperre prüft die Zustandsmaschine), Esc lehnt ab.
    rt.key(key(Key::Enter));
    rt.frame(1.0 / 60.0);
    rt.key(key(Key::Escape));
    rt.frame(1.0 / 60.0);
    rt.click("accept");
    rt.click("decline");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [
            Command::Accept { via_key: true },
            Command::Decline,
            Command::Accept { via_key: false },
            Command::Decline,
        ]
    );
}

#[test]
fn overlay_elsewhere_shows_note_without_buttons() {
    let (rt, _log) = overlay_runtime(Agent::default(), Some("Auf anderem Gerät angenommen"));
    let els = rt.elements();
    assert_eq!(text_of(&els, "note"), "Auf anderem Gerät angenommen");
    assert!(by_key(&els, "accept").is_none());
    assert!(by_key(&els, "decline").is_none());
}

#[test]
fn overlay_shows_caller_name_and_logo() {
    for (agent, headline, logo) in [
        (Agent::default(), "Claude ruft an", Some("logo-claude")),
        (
            Agent::new("codex", "Codex"),
            "Codex ruft an",
            Some("logo-codex"),
        ),
        (
            Agent::new("test", "Echo-Bot"),
            "Echo-Bot ruft an",
            Some("logo-test"),
        ),
        (
            Agent::new("other", "Mein Agent"),
            "Mein Agent ruft an",
            None,
        ),
        // Ein neuerer Server kann Harnesses kennen, die diese Version nicht kennt.
        (Agent::new("neu", "Neu"), "Neu ruft an", None),
    ] {
        let id = agent.id.clone();
        let first = agent.name.chars().next().unwrap().to_string();
        let (rt, _log) = overlay_runtime(agent, None);
        let els = rt.elements();
        assert_eq!(text_of(&els, "headline"), headline);
        match logo {
            Some(key) => {
                assert!(by_key(&els, key).is_some(), "{id}: kein Logo");
                assert!(by_key(&els, "letter").is_none());
            }
            None => assert_eq!(text_of(&els, "letter"), first),
        }
    }
}

fn main_runtime(setup: impl FnOnce(&mut Main)) -> (Runtime<Main>, Arc<Mutex<Vec<Command>>>) {
    let (act, log) = recorder();
    let mut m = Main::new(&Config::default(), act);
    setup(&mut m);
    let spec = AppSpec {
        on_key: Some(main_key),
        ..AppSpec::new("Claude Call", WINDOW_SIZE, || unreachable!(), main_view)
    };
    let mut rt = App::new_with(spec, move || m).headless_runtime(WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    (rt, log)
}

fn line(assistant: bool, text: &str, interrupted: bool, partial: bool) -> Line {
    Line {
        assistant,
        text: text.into(),
        interrupted,
        partial,
    }
}

#[test]
fn call_window_shows_transcript_lines() {
    let (mut rt, log) = main_runtime(|m| {
        m.page = Page::Call;
        m.call = CallVm {
            agent: Agent::default(),
            phase: CallPhase::Speaking,
            reason: "Build fertig".into(),
            started: None,
            secs: 83,
            muted: false,
            lines: vec![
                line(true, "Der Build ist durch.", false, false),
                line(false, "Super, deploy ihn.", false, false),
                line(true, "Ich starte den", true, false),
                line(false, "Und dan", false, true),
            ],
        };
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "call-state"), "Claude spricht");
    assert_eq!(text_of(&els, "call-duration"), "1:23");
    assert_eq!(text_of(&els, "line-0/who"), "Claude");
    assert_eq!(text_of(&els, "line-0/text"), "Der Build ist durch.");
    assert_eq!(text_of(&els, "line-1/who"), "Du");
    assert_eq!(text_of(&els, "line-1/text"), "Super, deploy ihn.");
    assert_eq!(text_of(&els, "line-2/text"), "Ich starte den …");
    assert_eq!(text_of(&els, "line-2/mark"), "unterbrochen");
    assert!(by_key(&els, "line-1/mark").is_none());
    assert_eq!(text_of(&els, "line-3/text"), "Und dan …");
    assert_eq!(
        by_key(&els, "mute").unwrap().label.as_deref(),
        Some("Stumm")
    );
    assert_eq!(
        by_key(&els, "hangup").unwrap().label.as_deref(),
        Some("Auflegen")
    );

    rt.click("mute");
    rt.click("hangup");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [Command::ToggleMute, Command::Hangup]
    );
}

#[test]
fn call_window_names_the_caller() {
    use cc_core::protocol::Phase;
    use cc_core::state::{CallView, ConnState, PresenceState, Snapshot, TranscriptEntry};
    let now = std::time::Instant::now();
    let snap = |call| Snapshot {
        conn: ConnState::Connected,
        call,
        agent: Agent::new("codex", "Codex"),
        presence: PresenceState {
            active: true,
            dnd: false,
        },
    };
    let (mut rt, _log) = main_runtime(|m| {
        m.apply_snapshot(
            &snap(CallView::InCall {
                phase: Phase::Thinking,
                transcript: vec![TranscriptEntry {
                    role: "assistant".into(),
                    text: "Hallo".into(),
                    interrupted: false,
                    final_: true,
                }],
                started: now,
                muted: false,
            }),
            now,
        );
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "call-state"), "Codex denkt nach");
    assert_eq!(text_of(&els, "line-0/who"), "Codex");
    assert!(by_key(&els, "logo-codex").is_some());
    // Nach dem Ende bleibt der Anrufer an der Mitschrift stehen.
    rt.update(|m, _| {
        m.apply_snapshot(
            &snap(CallView::Ended {
                text: "Du hast aufgelegt".into(),
            }),
            now,
        );
        m.apply_snapshot(&snap(CallView::Idle), now);
    });
    rt.frame(1.0 / 60.0);
    let els = rt.elements();
    assert_eq!(text_of(&els, "line-0/who"), "Codex");
    assert!(by_key(&els, "logo-codex").is_some());
}

#[test]
fn call_window_muted_and_ctrl_w() {
    let (mut rt, _log) = main_runtime(|m| {
        m.call.phase = CallPhase::Listening;
        m.call.muted = true;
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "call-state"), "Claude hört zu");
    assert_eq!(
        by_key(&els, "mute").unwrap().label.as_deref(),
        Some("Ton an")
    );
    assert_eq!(text_of(&els, "muted-badge"), "Stumm");
    // Strg+W schließt nur das Fenster (das Gespräch läuft im Controller weiter).
    rt.key(KeyEvent {
        key: Key::Command('w'),
        mods: Mods {
            cmd: true,
            ..Mods::NONE
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.take_shell_request(), Some(rune::Shell::Close));
}

fn record(status: &str, end: Option<&str>) -> CallRecord {
    serde_json::from_value(serde_json::json!({
        "id": "c1",
        "source": "mcp",
        "reason": "Build fertig",
        "status": status,
        "end_reason": end,
        "answered_by_name": "Laptop",
        "created_at": "2026-12-13T13:05:00Z",
        "answered_at": "2026-12-13T13:05:10Z",
        "ended_at": "2026-12-13T13:06:33Z"
    }))
    .unwrap()
}

#[test]
fn history_maps_end_reasons() {
    let cases = [
        ("answered_elsewhere", "Auf anderem Gerät angenommen"),
        ("timeout", "Nicht angenommen"),
        ("no_answer", "Nicht angenommen"),
        ("missed", "Nicht angenommen"),
        ("declined", "Abgelehnt"),
        ("user_hung_up", "Du hast aufgelegt"),
        ("assistant_hung_up", "Claude hat aufgelegt"),
        ("caller_hung_up", "Claude hat aufgelegt"),
        ("connection_lost", "Verbindung verloren"),
        ("orphaned", "Claude war nicht mehr erreichbar"),
        ("admin_hung_up", "In der Weboberfläche beendet"),
        ("server_shutdown", "Server wurde beendet"),
        ("server_restart", "Server wurde beendet"),
        ("push_failed", "Push fehlgeschlagen"),
        ("call_gone", "Anruf ist bereits beendet"),
        ("unauthorized", "Gerät ist nicht mehr gekoppelt"),
        ("irgendwas", "Anruf beendet"),
    ];
    for (reason, want) in cases {
        assert_eq!(
            end_reason_text("ended", Some(reason), "Claude"),
            want,
            "{reason}"
        );
    }
    assert_eq!(
        end_reason_text("ended", Some("assistant_hung_up"), "Codex"),
        "Codex hat aufgelegt"
    );
    assert_eq!(end_reason_text("ringing", None, "Claude"), "Klingelt");
    assert_eq!(end_reason_text("active", None, "Claude"), "Läuft");
    assert_eq!(end_reason_text("ended", None, "Claude"), "Anruf beendet");

    let tz = chrono::FixedOffset::east_opt(3600).unwrap();
    let row = HistoryRow::from_record(&record("ended", Some("answered_elsewhere")), &tz);
    assert_eq!(row.time, "13.12. 14:05");
    assert_eq!(row.duration, "1:23");
    assert_eq!(row.result, "Auf anderem Gerät angenommen");
    assert_eq!(row.answered_on.as_deref(), Some("Laptop"));

    // Im Elementbaum: Zeile mit Zeit, Grund, Dauer, Ergebnis und „Angenommen auf“.
    let rows = vec![
        row,
        HistoryRow::from_record(
            &CallRecord {
                agent: Agent::new("codex", "Codex"),
                ..record("ended", Some("timeout"))
            },
            &tz,
        ),
    ];
    let (mut rt, log) = main_runtime(move |m| {
        m.page = Page::History;
        m.history.loaded = true;
        m.history.rows = rows;
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "call-0/time"), "Claude · 13.12. 14:05");
    assert_eq!(text_of(&els, "call-0/reason"), "Build fertig");
    assert_eq!(text_of(&els, "call-0/duration"), "1:23");
    assert_eq!(
        text_of(&els, "call-0/result"),
        "Auf anderem Gerät angenommen"
    );
    assert_eq!(text_of(&els, "call-0/device"), "Angenommen auf Laptop");
    assert!(by_key(&els, "call-0/logo-claude").is_some());
    assert_eq!(text_of(&els, "call-1/time"), "Codex · 13.12. 14:05");
    assert!(by_key(&els, "call-1/logo-codex").is_some());
    assert_eq!(text_of(&els, "call-1/result"), "Nicht angenommen");
    // Ein Klick zeigt die Mitschrift.
    rt.click("call-0");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [Command::LoadCall("c1".into())]
    );
    assert!(rt.state.history.detail.is_some());
}

#[test]
fn history_empty_state_and_detail_transcript() {
    let (rt, _log) = main_runtime(|m| {
        m.page = Page::History;
        m.history.loaded = true;
    });
    assert_eq!(
        text_of(&rt.elements(), "history-empty"),
        "Noch keine Anrufe"
    );

    // Detail: erst „Lädt …“, dann die Mitschrift; „Zurück“ und Esc schließen es.
    let tz = chrono::FixedOffset::east_opt(3600).unwrap();
    let row = HistoryRow::from_record(&record("ended", Some("user_hung_up")), &tz);
    let (mut rt, _log) = main_runtime(move |m| {
        m.page = Page::History;
        m.history.loaded = true;
        m.history.rows = vec![row.clone()];
        m.history.detail = Some(Detail {
            row,
            lines: None,
            error: None,
        });
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "detail-reason"), "Build fertig");
    assert_eq!(text_of(&els, "detail-loading"), "Lädt …");
    rt.update(|m, _| {
        if let Some(d) = m.history.detail.as_mut() {
            d.lines = Some(vec![
                line(true, "Build ist durch.", false, false),
                line(false, "Danke", false, false),
            ]);
        }
    });
    rt.frame(1.0 / 60.0);
    let els = rt.elements();
    assert_eq!(text_of(&els, "detail-lines/line-0/who"), "Claude");
    assert_eq!(
        text_of(&els, "detail-lines/line-0/text"),
        "Build ist durch."
    );
    assert_eq!(text_of(&els, "detail-lines/line-1/who"), "Du");
    rt.click("back");
    assert!(rt.state.history.detail.is_none());

    rt.update(|m, _| {
        m.history.detail = Some(Detail {
            row: m.history.rows[0].clone(),
            lines: Some(Vec::new()),
            error: None,
        })
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(text_of(&rt.elements(), "detail-empty"), "Keine Mitschrift");
    rt.key(KeyEvent {
        key: Key::Escape,
        mods: Mods::NONE,
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.state.history.detail.is_none());
}

#[test]
fn settings_save_sends_only_changes_and_rejects_empty_name() {
    use super::settings::PairState;
    use crate::controller::{Reply, UserSettings};
    let (mut rt, log) = main_runtime(|m| {
        m.page = Page::Settings;
        m.settings.pair = PairState::Paired {
            server: "https://call.example.org".into(),
        };
    });
    // Nur die Lautstärke geändert: nur sie geht an den Controller.
    rt.click("volume-plus");
    rt.frame(1.0 / 60.0);
    rt.click("save");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [Command::SaveSettings(UserSettings {
            ringtone_volume: Some(0.9),
            ..UserSettings::default()
        })]
    );
    // Nach der Bestätigung gilt der Wert als gespeichert: ohne Änderung kein Befehl.
    rt.update(|m, _| m.reply(Reply::SettingsSaved(Ok(()))));
    rt.frame(1.0 / 60.0);
    rt.click("save");
    rt.frame(1.0 / 60.0);
    assert_eq!(log.lock().unwrap().len(), 1);
    assert_eq!(
        text_of(&rt.elements(), "save-actions-notice"),
        "Keine Änderungen"
    );
    // Leerer Gerätename: abgelehnt, mit Hinweis.
    rt.update(|m, _| m.settings.device_name = rune::TextEdit::new("   "));
    rt.frame(1.0 / 60.0);
    rt.click("save");
    rt.frame(1.0 / 60.0);
    assert_eq!(log.lock().unwrap().len(), 1);
    assert_eq!(
        text_of(&rt.elements(), "save-actions-notice"),
        "Gerätename darf nicht leer sein"
    );
}

#[test]
fn missed_call_posts_every_time_without_startup_gate() {
    // Auf Linux meldet rune_notify erst `true`, wenn der Hintergrund-Worker geantwortet hat.
    // Deshalb wird jeder verpasste Anruf gepostet, egal was beim Start galt.
    let seen = Mutex::new(Vec::new());
    let answers = Mutex::new(vec![true, false]);
    let post = |n: &rune_notify::Notification| {
        seen.lock().unwrap().push(n.clone());
        answers.lock().unwrap().pop().unwrap()
    };
    let unknown = Agent::new("other", "Mein Agent");
    assert!(!super::post_missed(
        &post,
        "c1",
        &Agent::default(),
        "Build fertig"
    ));
    assert!(super::post_missed(&post, "c2", &unknown, "Build fertig"));
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[0],
        rune_notify::Notification::new("missed-c1", "Verpasster Anruf")
            .body("Claude hat angerufen: Build fertig")
            .action("history", "Verlauf öffnen")
            .info("call_id", "c1")
            .avatar(super::agent_mark::notification_image(&Agent::default()).unwrap())
    );
    // Ohne Logo bleibt die Benachrichtigung ohne Bild.
    assert_eq!(
        seen[1],
        rune_notify::Notification::new("missed-c2", "Verpasster Anruf")
            .body("Mein Agent hat angerufen: Build fertig")
            .action("history", "Verlauf öffnen")
            .info("call_id", "c2")
    );
}

#[test]
fn settings_pair_and_unpair() {
    use super::settings::PairState;
    let (mut rt, log) = main_runtime(|m| {
        m.page = Page::Settings;
        m.settings.pair = PairState::Unpaired;
        m.settings.server = rune::TextEdit::new("https://call.example.org");
        m.settings.code = rune::TextEdit::new("ABC123");
    });
    let els = rt.elements();
    assert!(by_key(&els, "server").is_some());
    assert!(by_key(&els, "code").is_some());
    rt.click("pair");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [Command::Pair {
            server_url: "https://call.example.org".into(),
            code: "ABC123".into()
        }]
    );
    assert!(rt.state.settings.pairing);

    let (mut rt, log) = main_runtime(|m| {
        m.page = Page::Settings;
        m.settings.pair = PairState::Paired {
            server: "https://call.example.org".into(),
        };
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "paired-server"), "https://call.example.org");
    assert!(by_key(&els, "code").is_none());
    rt.click("idle-plus");
    rt.click("volume-minus");
    rt.click("unpair");
    rt.click("save");
    let log = log.lock().unwrap();
    assert_eq!(log[0], Command::Unpair);
    let Command::SaveSettings(s) = &log[1] else {
        panic!("{log:?}")
    };
    assert_eq!(s.idle_timeout_secs, Some(3 * 60));
    assert!((s.ringtone_volume.unwrap() - 0.7).abs() < 1e-6);
    assert_eq!(s.device_name, None);
}

#[test]
fn settings_locked_shows_issue() {
    use super::settings::PairState;
    let (rt, _log) = main_runtime(|m| {
        m.page = Page::Settings;
        m.settings.pair = PairState::Locked {
            server: "https://call.example.org".into(),
            issue: "Schlüsselbund gesperrt".into(),
        };
    });
    assert_eq!(
        text_of(&rt.elements(), "pair-issue"),
        "Schlüsselbund gesperrt"
    );
}

#[test]
fn tabs_switch_pages_and_load_history() {
    let (mut rt, log) = main_runtime(|_| {});
    rt.click("tab-history");
    assert_eq!(rt.state.page, Page::History);
    assert_eq!(log.lock().unwrap().as_slice(), [Command::LoadHistory]);
    rt.click("tab-settings");
    assert_eq!(rt.state.page, Page::Settings);
}

/// Ohne `icon_name`: sonst zeichnet ein SNI-Host mit passendem Symbolthema (KDE Breeze hat
/// `call-start`) immer dasselbe Thema-Icon statt der fünf Zustands-Pixmaps.
#[test]
fn tray_uses_state_pixmaps_without_icon_name() {
    let spec = format!("{:?}", super::tray_spec());
    assert!(spec.contains("icon_name: \"\""), "{spec}");
}

/// Nach 401 oder 4003: „Nicht gekoppelt“ mit Hinweis und den Feldern zum Koppeln, kein
/// „Entkoppeln“.
#[test]
fn settings_revoked_shows_pair_fields() {
    use super::settings::PairState;
    let (mut rt, log) = main_runtime(|m| {
        m.page = Page::Settings;
        m.settings.pair = PairState::from_account(&crate::controller::Account::Revoked {
            server: "https://call.example.org".into(),
            reason: crate::controller::REVOKED_REMOVED.into(),
        });
        m.settings.server = rune::TextEdit::new("https://call.example.org");
        m.settings.code = rune::TextEdit::new("NEU123");
    });
    let els = rt.elements();
    assert_eq!(text_of(&els, "pair-status"), "Nicht gekoppelt");
    assert!(
        text_of(&els, "pair-help").starts_with("Das Gerät wurde auf dem Server entfernt."),
        "{}",
        text_of(&els, "pair-help")
    );
    assert!(by_key(&els, "server").is_some());
    assert!(by_key(&els, "code").is_some());
    assert!(by_key(&els, "unpair").is_none());
    rt.click("pair");
    assert_eq!(
        log.lock().unwrap().as_slice(),
        [Command::Pair {
            server_url: "https://call.example.org".into(),
            code: "NEU123".into()
        }]
    );
}
