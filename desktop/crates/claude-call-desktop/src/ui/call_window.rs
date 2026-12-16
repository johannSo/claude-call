//! Anruffenster: Zustand, Dauer, Live-Mitschrift, „Stumm“ und „Auflegen“.

use std::time::Instant;

use cc_core::protocol::{Agent, Phase};
use cc_core::state::{CallView, Snapshot};
use rune::tok::{radius, space};
use rune::{Cx, El, ScrollSpec, col, el, row, text};

use super::Main;
use super::agent_mark::mark;
use super::theme::{Palette, Tone, button, card, font, palette};
use crate::controller::Command;

/// Was gerade passiert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallPhase {
    Idle,
    Ringing,
    Connecting,
    Speaking,
    Listening,
    Thinking,
    Ended(String),
}

/// Eine Zeile der Mitschrift.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Der Anrufer spricht (sonst der Benutzer).
    pub assistant: bool,
    pub text: String,
    pub interrupted: bool,
    /// Noch nicht fertig erkannt.
    pub partial: bool,
}

/// Ansichtsmodell des Anruffensters.
#[derive(Clone, Debug, PartialEq)]
pub struct CallVm {
    pub agent: Agent,
    pub phase: CallPhase,
    pub reason: String,
    pub started: Option<Instant>,
    pub secs: u64,
    pub muted: bool,
    pub lines: Vec<Line>,
}

impl Default for CallVm {
    fn default() -> Self {
        CallVm {
            agent: Agent::default(),
            phase: CallPhase::Idle,
            reason: String::new(),
            started: None,
            secs: 0,
            muted: false,
            lines: Vec::new(),
        }
    }
}

impl CallVm {
    /// Übernimmt einen Schnappschuss. Nach dem Ende bleiben Mitschrift und Dauer stehen.
    pub fn apply(&mut self, s: &Snapshot, now: Instant) {
        if s.call != CallView::Idle {
            self.agent = s.agent.clone();
        }
        match &s.call {
            CallView::Idle => {
                if !matches!(self.phase, CallPhase::Ended(_)) {
                    *self = CallVm::default();
                }
            }
            CallView::Ringing { reason, .. } => {
                *self = CallVm {
                    agent: s.agent.clone(),
                    phase: CallPhase::Ringing,
                    reason: reason.clone(),
                    ..CallVm::default()
                };
            }
            CallView::Connecting => {
                self.phase = CallPhase::Connecting;
                self.started = None;
                self.secs = 0;
                self.muted = false;
                self.lines.clear();
            }
            CallView::InCall {
                phase,
                transcript,
                started,
                muted,
            } => {
                self.phase = match phase {
                    Phase::Speaking => CallPhase::Speaking,
                    Phase::Listening => CallPhase::Listening,
                    Phase::Thinking => CallPhase::Thinking,
                };
                self.started = Some(*started);
                self.secs = now.saturating_duration_since(*started).as_secs();
                self.muted = *muted;
                self.lines = transcript
                    .iter()
                    .map(|t| Line {
                        assistant: t.role == "assistant",
                        text: t.text.clone(),
                        interrupted: t.interrupted,
                        partial: !t.final_,
                    })
                    .collect();
            }
            CallView::Ended { text } => {
                if let Some(st) = self.started.take() {
                    self.secs = now.saturating_duration_since(st).as_secs();
                }
                self.phase = CallPhase::Ended(text.clone());
                self.muted = false;
            }
        }
    }

    /// Zählt die Dauer weiter; `true`, wenn sich die Anzeige ändert.
    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(st) = self.started else { return false };
        let secs = now.saturating_duration_since(st).as_secs();
        let changed = secs != self.secs;
        self.secs = secs;
        changed
    }

    pub fn in_call(&self) -> bool {
        matches!(
            self.phase,
            CallPhase::Speaking | CallPhase::Listening | CallPhase::Thinking
        )
    }

    pub fn active(&self) -> bool {
        self.in_call() || self.phase == CallPhase::Connecting
    }
}

/// Zustand als Text; `name` ist der Anrufer.
pub fn phase_text(p: &CallPhase, name: &str) -> String {
    match p {
        CallPhase::Idle => "Kein Gespräch".into(),
        CallPhase::Ringing => format!("{name} ruft an"),
        CallPhase::Connecting => "Verbinde …".into(),
        CallPhase::Speaking => format!("{name} spricht"),
        CallPhase::Listening => format!("{name} hört zu"),
        CallPhase::Thinking => format!("{name} denkt nach"),
        CallPhase::Ended(t) => format!("Beendet · {t}"),
    }
}

/// `m:ss` bzw. `h:mm:ss`.
pub fn duration_text(secs: u64) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

pub fn view(s: &Main, cx: &mut Cx<Main>) -> El {
    let p = palette(cx.system_dark());
    let vm = &s.call;
    let mut page = col().key("call-page").w_full().h_full().gap(space::S3);
    page = page.child(state_card(s, &p));
    if !vm.lines.is_empty() || vm.in_call() {
        page = page.child(transcript(vm, &p));
    } else {
        page = page.child(el().grow(1.0));
    }
    if vm.in_call() {
        page = page.child(
            row()
                .key("controls")
                .w_full()
                .gap(space::S2)
                .child(
                    button(
                        &p,
                        "mute",
                        if vm.muted { "Ton an" } else { "Stumm" },
                        Tone::Quiet,
                        |s: &mut Main, _| s.send(Command::ToggleMute),
                    )
                    .grow(1.0),
                )
                .child(
                    button(&p, "hangup", "Auflegen", Tone::Danger, |s: &mut Main, _| {
                        s.send(Command::Hangup)
                    })
                    .grow(1.0),
                ),
        );
    } else if !vm.active() && vm.phase != CallPhase::Ringing {
        page = page.child(
            row()
                .key("idle-actions")
                .w_full()
                .justify_end()
                .child(button(
                    &p,
                    "test-call",
                    "Testanruf",
                    Tone::Primary,
                    |s: &mut Main, _| {
                        s.flash = None;
                        s.send(Command::TestCall)
                    },
                )),
        );
    }
    page
}

fn state_card(s: &Main, p: &Palette) -> El {
    let vm = &s.call;
    let mut c = card(p, "call-card").gap(space::S1 + 2.0);
    let mut top = row()
        .key("call-top")
        .w_full()
        .center_y()
        .gap(space::S2 + 2.0);
    if vm.phase != CallPhase::Idle {
        top = top.child(mark(&vm.agent, 28.0));
    }
    top = top.child(
        text(phase_text(&vm.phase, &vm.agent.name))
            .key("call-state")
            .font(font::TITLE)
            .color(p.text)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    );
    if vm.muted && vm.in_call() {
        top = top.child(
            row()
                .key("muted-pill")
                .h(22.0)
                .px(space::S2)
                .center()
                .radius(11.0)
                .fill(p.red.alpha(0.16))
                .child(
                    text("Stumm")
                        .key("muted-badge")
                        .font(font::SMALL)
                        .color(p.red),
                ),
        );
    }
    c = c.child(top);
    match &vm.phase {
        CallPhase::Idle => {
            c = c.child(
                text("Wenn Claude anruft, erscheint oben rechts ein Hinweis. Enter nimmt an, Esc lehnt ab.")
                    .key("idle-help")
                    .font(font::BODY)
                    .color(p.text2)
                    .w_full()
                    .wrap(),
            );
            if let Some(n) = &s.flash {
                c = c.child(
                    text(n.text.clone())
                        .key("flash")
                        .font(font::SMALL)
                        .color(if n.ok { p.green } else { p.red })
                        .w_full()
                        .wrap(),
                );
            }
        }
        _ => {
            if !matches!(vm.phase, CallPhase::Connecting | CallPhase::Ringing) {
                c = c.child(
                    text(duration_text(vm.secs))
                        .key("call-duration")
                        .font(font::TIMER)
                        .color(if vm.in_call() { p.text } else { p.text2 }),
                );
            }
            if !vm.reason.is_empty() {
                c = c.child(
                    text(vm.reason.clone())
                        .key("call-reason")
                        .font(font::BODY)
                        .color(p.text2)
                        .w_full()
                        .wrap()
                        .max_lines(2),
                );
            }
        }
    }
    c
}

fn transcript(vm: &CallVm, p: &Palette) -> El {
    let mut list = col().key("lines").w_full().gap(space::S3);
    if vm.lines.is_empty() {
        list = list.child(
            text("Die Mitschrift erscheint hier, sobald jemand spricht.")
                .key("transcript-empty")
                .font(font::BODY)
                .color(p.text2)
                .w_full()
                .wrap(),
        );
    }
    for (i, l) in vm.lines.iter().enumerate() {
        list = list.child(line_view(&format!("line-{i}"), l, &vm.agent.name, p));
    }
    col()
        .key("transcript")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .radius(radius::LG)
        .fill(p.card)
        .border(1.0, p.card_border)
        .child(
            col()
                .key("transcript-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .padding(space::S3 + 2.0)
                .child(list)
                .scroll(ScrollSpec::stick_bottom()),
        )
}

/// Eine Zeile der Mitschrift: wer spricht (`name` ist der Anrufer), der Text, unterbrochene
/// Zeilen markiert.
pub fn line_view(key: &str, l: &Line, name: &str, p: &Palette) -> El {
    let who_color = if l.assistant { p.accent } else { p.green };
    let mut head = row().key("head").gap(space::S2).center_y().child(
        text(if l.assistant { name } else { "Du" })
            .key("who")
            .font(font::SMALL)
            .color(who_color),
    );
    if l.interrupted {
        head = head.child(
            row()
                .key("mark-pill")
                .h(18.0)
                .px(6.0)
                .center()
                .radius(radius::SM)
                .fill(p.field)
                .child(
                    text("unterbrochen")
                        .key("mark")
                        .font(font::SMALL)
                        .color(p.text2),
                ),
        );
    }
    let body = if l.interrupted || l.partial {
        format!("{} …", l.text.trim_end())
    } else {
        l.text.clone()
    };
    col().key(key).w_full().gap(2.0).child(head).child(
        text(body)
            .key("text")
            .font(font::BODY)
            .color(if l.partial || l.interrupted {
                p.text2
            } else {
                p.text
            })
            .w_full()
            .wrap(),
    )
}
