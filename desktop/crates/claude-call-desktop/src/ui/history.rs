//! Verlauf: die letzten Anrufe mit Zeit, Grund, Dauer, Ergebnis und Gerät; ein Klick zeigt
//! die Mitschrift.

use cc_core::protocol::{Agent, CallDetail, CallRecord};
use chrono::TimeZone;
use rune::tok::{radius, space};
use rune::{Cx, El, ScrollSpec, col, el, row, text};

use super::Main;
use super::agent_mark::mark;
use super::call_window::{Line, duration_text, line_view};
use super::theme::{Palette, Tone, button, font, palette};

/// Eine Zeile im Verlauf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRow {
    pub id: String,
    pub agent: Agent,
    pub time: String,
    pub reason: String,
    pub duration: String,
    pub result: String,
    pub answered_on: Option<String>,
}

/// Mitschrift eines Anrufs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub row: HistoryRow,
    /// `None`, solange sie lädt.
    pub lines: Option<Vec<Line>>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryState {
    pub loading: bool,
    pub loaded: bool,
    pub error: Option<String>,
    pub rows: Vec<HistoryRow>,
    pub detail: Option<Detail>,
}

/// Ergebnis eines Anrufs als deutscher Text (wie `endReasonText` in der Android-App); `name`
/// ist der Anrufer.
pub fn end_reason_text(status: &str, end_reason: Option<&str>, name: &str) -> String {
    let text = match end_reason.filter(|r| !r.is_empty()) {
        None => match status {
            "ringing" => "Klingelt",
            "active" => "Läuft",
            _ => "Anruf beendet",
        },
        Some("user_hung_up") => "Du hast aufgelegt",
        Some("assistant_hung_up" | "caller_hung_up") => return format!("{name} hat aufgelegt"),
        Some("declined") => "Abgelehnt",
        Some("no_answer" | "missed" | "timeout") => "Nicht angenommen",
        Some("connection_lost") => "Verbindung verloren",
        Some("orphaned") => return format!("{name} war nicht mehr erreichbar"),
        Some("admin_hung_up") => "In der Weboberfläche beendet",
        Some("server_shutdown" | "server_restart") => "Server wurde beendet",
        Some("push_failed") => "Push fehlgeschlagen",
        Some("call_gone") => "Anruf ist bereits beendet",
        Some("unauthorized") => "Gerät ist nicht mehr gekoppelt",
        Some("answered_elsewhere") => "Auf anderem Gerät angenommen",
        Some(_) => "Anruf beendet",
    };
    text.into()
}

impl HistoryRow {
    pub fn from_record<Tz: TimeZone>(r: &CallRecord, tz: &Tz) -> HistoryRow
    where
        Tz::Offset: std::fmt::Display,
    {
        let time = r
            .created_at
            .with_timezone(tz)
            .format("%d.%m. %H:%M")
            .to_string();
        let duration = match (r.answered_at, r.ended_at) {
            (Some(a), Some(e)) if e >= a => duration_text((e - a).num_seconds().max(0) as u64),
            _ => "–".into(),
        };
        HistoryRow {
            id: r.id.clone(),
            agent: r.agent.clone(),
            time,
            reason: r.reason.clone(),
            duration,
            result: end_reason_text(&r.status, r.end_reason.as_deref(), &r.agent.name),
            answered_on: r
                .answered_by_name
                .clone()
                .filter(|n| !n.is_empty())
                .or_else(|| r.answered_by.clone().filter(|n| !n.is_empty())),
        }
    }
}

/// Mitschrift aus der Antwort des Servers.
pub fn detail_lines(d: &CallDetail) -> Vec<Line> {
    d.transcript
        .iter()
        .map(|t| Line {
            assistant: t.role == "assistant",
            text: t.text.clone(),
            interrupted: t.interrupted,
            partial: false,
        })
        .collect()
}

pub fn view(s: &Main, cx: &mut Cx<Main>) -> El {
    let p = palette(cx.system_dark());
    let h = &s.history;
    if let Some(d) = &h.detail {
        return detail_view(d, &p);
    }
    let mut page = col().key("history-page").w_full().h_full().gap(space::S3);
    let mut bar = row()
        .key("history-bar")
        .w_full()
        .center_y()
        .justify_between()
        .child(
            text(if h.loading && !h.loaded {
                "Lädt …"
            } else {
                "Die letzten 20 Anrufe"
            })
            .key("history-caption")
            .font(font::SMALL)
            .color(p.text2),
        );
    bar = bar.child(button(
        &p,
        "reload",
        "Aktualisieren",
        Tone::Quiet,
        |s: &mut Main, _| s.goto(super::Page::History),
    ));
    page = page.child(bar);
    if let Some(e) = &h.error {
        page = page.child(
            text(format!("Verlauf nicht geladen: {e}"))
                .key("history-error")
                .font(font::BODY)
                .color(p.red)
                .w_full()
                .wrap(),
        );
    }
    if h.rows.is_empty() {
        if h.loaded {
            page = page.child(
                col()
                    .key("history-empty-box")
                    .w_full()
                    .grow(1.0)
                    .center()
                    .gap(space::S1)
                    .child(
                        text("Noch keine Anrufe")
                            .key("history-empty")
                            .font(font::TITLE)
                            .color(p.text),
                    )
                    .child(
                        text("Hier stehen die Anrufe, sobald es welche gibt.")
                            .key("history-empty-help")
                            .font(font::BODY)
                            .color(p.text2),
                    ),
            );
        }
        return page;
    }
    let mut list = col().key("rows").w_full().gap(space::S2);
    for (i, r) in h.rows.iter().enumerate() {
        list = list.child(row_view(i, r, &p));
    }
    page.child(
        col()
            .key("history-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .child(list)
            .scroll(ScrollSpec::default()),
    )
}

fn result_color(r: &HistoryRow, p: &Palette) -> rune::Color {
    match r.result.as_str() {
        "Nicht angenommen" | "Abgelehnt" | "Verbindung verloren" | "Push fehlgeschlagen" => p.red,
        "Auf anderem Gerät angenommen" | "Läuft" | "Klingelt" => p.accent,
        _ => p.text2,
    }
}

fn row_view(i: usize, r: &HistoryRow, p: &Palette) -> El {
    let row_data = r.clone();
    let mut meta = row().key("meta").w_full().gap(space::S2).center_y().child(
        text(r.result.clone())
            .key("result")
            .font(font::SMALL)
            .color(result_color(r, p))
            .shrink()
            .truncate(),
    );
    if let Some(dev) = &r.answered_on {
        meta = meta
            .child(text("·").font(font::SMALL).color(p.text2).a11y_hidden())
            .child(
                text(format!("Angenommen auf {dev}"))
                    .key("device")
                    .font(font::SMALL)
                    .color(p.text2)
                    .shrink()
                    .truncate(),
            );
    }
    row()
        .key(format!("call-{i}"))
        .role("button")
        .label(format!("{}: {}", r.agent.name, r.reason))
        .focusable(true)
        .w_full()
        .padding(space::S3)
        .gap(space::S3)
        .center_y()
        .radius(radius::LG)
        .fill(p.card)
        .border(1.0, p.card_border)
        .hover(p.hover)
        .press(p.press)
        .on_press(move |s: &mut Main| s.open_detail(row_data.clone()))
        .child(mark(&r.agent, 36.0))
        .child(
            col()
                .key("body")
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    row()
                        .key("top")
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(space::S2)
                        .child(
                            text(format!("{} · {}", r.agent.name, r.time))
                                .key("time")
                                .font(font::SMALL)
                                .color(p.text2),
                        )
                        .child(
                            text(r.duration.clone())
                                .key("duration")
                                .font(font::SMALL.features("'tnum' 1"))
                                .color(p.text2),
                        ),
                )
                .child(
                    text(r.reason.clone())
                        .key("reason")
                        .font(font::BODY)
                        .color(p.text)
                        .w_full()
                        .truncate(),
                )
                .child(meta),
        )
}

fn detail_view(d: &Detail, p: &Palette) -> El {
    let r = &d.row;
    let mut head = col()
        .key("detail-head")
        .w_full()
        .gap(space::S2)
        .child(
            row()
                .key("detail-bar")
                .w_full()
                .center_y()
                .justify_between()
                .child(button(
                    p,
                    "back",
                    "Zurück",
                    Tone::Quiet,
                    |s: &mut Main, _| s.history.detail = None,
                ))
                .child(
                    text(format!("{} · {}", r.time, r.duration))
                        .key("detail-time")
                        .font(font::SMALL)
                        .color(p.text2),
                ),
        )
        .child(
            row()
                .key("detail-title")
                .w_full()
                .center_y()
                .gap(space::S3)
                .child(mark(&r.agent, 36.0))
                .child(
                    text(r.reason.clone())
                        .key("detail-reason")
                        .font(font::TITLE)
                        .color(p.text)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    let mut meta = format!("{} · {}", r.agent.name, r.result);
    if let Some(dev) = &r.answered_on {
        meta = format!("{meta} · Angenommen auf {dev}");
    }
    head = head.child(
        text(meta)
            .key("detail-result")
            .font(font::SMALL)
            .color(result_color(r, p)),
    );
    let mut list = col().key("detail-lines").w_full().gap(space::S3);
    match (&d.lines, &d.error) {
        (_, Some(e)) => {
            list = list.child(
                text(format!("Mitschrift nicht geladen: {e}"))
                    .key("detail-error")
                    .font(font::BODY)
                    .color(p.red)
                    .w_full()
                    .wrap(),
            );
        }
        (None, None) => {
            list = list.child(
                text("Lädt …")
                    .key("detail-loading")
                    .font(font::BODY)
                    .color(p.text2),
            );
        }
        (Some(lines), None) if lines.is_empty() => {
            list = list.child(
                text("Keine Mitschrift")
                    .key("detail-empty")
                    .font(font::BODY)
                    .color(p.text2),
            );
        }
        (Some(lines), None) => {
            for (i, l) in lines.iter().enumerate() {
                list = list.child(line_view(&format!("line-{i}"), l, &r.agent.name, p));
            }
        }
    }
    col()
        .key("detail")
        .w_full()
        .h_full()
        .gap(space::S3)
        .child(head)
        .child(
            col()
                .key("detail-card")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .radius(radius::LG)
                .fill(p.card)
                .border(1.0, p.card_border)
                .child(
                    col()
                        .key("detail-scroll")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .padding(space::S3 + 2.0)
                        .child(list)
                        .scroll(ScrollSpec::default()),
                ),
        )
        .child(el().key("detail-foot"))
}
