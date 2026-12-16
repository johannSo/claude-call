//! Overlay „Claude ruft an“ (oder wer sonst anruft, mit dessen Logo): oben rechts, Ebene `Top`, Enter nimmt an, Esc lehnt ab.

use cc_core::protocol::Agent;
use rune::tok::space;
use rune::{
    Align, Cx, El, Key, KeyEvent, KeyPolicy, OverlayOptions, OverlaySpec, ScreenEdge, Tx,
    WaylandLayer, col, el, row, text,
};

use super::Act;
use super::agent_mark::mark;
use super::theme::{Tone, button, font, palette};
use crate::controller::Command;

pub const ID: &str = "claude-call-incoming";
pub const SIZE: (f32, f32) = (380.0, 168.0);
pub const HINT: &str = "Enter = annehmen · Esc = ablehnen";

/// Zustand des Overlays.
pub struct Incoming {
    /// Der Anruf, für den das Overlay gerade steht.
    pub call_id: String,
    pub agent: Agent,
    pub reason: String,
    /// „Auf anderem Gerät angenommen“ statt der Knöpfe.
    pub note: Option<String>,
    pub act: Act,
}

impl Incoming {
    pub fn new(act: Act) -> Self {
        Incoming {
            call_id: String::new(),
            agent: Agent::default(),
            reason: String::new(),
            note: None,
            act,
        }
    }
}

pub fn view(s: &Incoming, cx: &mut Cx<Incoming>) -> El {
    let p = palette(cx.system_dark());
    let mut card = col()
        .key("card")
        .w_full()
        .h_full()
        .padding(space::S3 + 2.0)
        .gap(space::S2)
        .radius(16.0)
        .fill(p.card)
        .border(1.0, p.card_border)
        .shadow(4.0, 18.0, p.shadow)
        .child(
            row()
                .key("top")
                .w_full()
                .center_y()
                .gap(space::S3)
                .child(mark(&s.agent, 40.0))
                .child(
                    col()
                        .key("who")
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(format!("{} ruft an", s.agent.name))
                                .key("headline")
                                .font(font::TITLE)
                                .color(p.text)
                                .w_full()
                                .truncate(),
                        )
                        .child(
                            text(s.reason.clone())
                                .key("reason")
                                .font(font::BODY)
                                .color(p.text2)
                                .w_full()
                                .wrap()
                                .max_lines(2),
                        ),
                ),
        );
    match &s.note {
        None => {
            card = card
                .child(el().grow(1.0))
                .child(
                    row()
                        .key("buttons")
                        .w_full()
                        .gap(space::S2)
                        .child(
                            button(
                                &p,
                                "decline",
                                "Ablehnen",
                                Tone::Danger,
                                |s: &mut Incoming, _| (s.act)(Command::Decline),
                            )
                            .grow(1.0),
                        )
                        .child(
                            button(&p, "accept", "Annehmen", Tone::Go, |s: &mut Incoming, _| {
                                (s.act)(Command::Accept { via_key: false })
                            })
                            .grow(1.0),
                        ),
                )
                .child(
                    text(HINT)
                        .key("hint")
                        .font(font::SMALL)
                        .color(p.text2)
                        .self_center(),
                );
        }
        Some(note) => {
            card = card.child(el().grow(1.0)).child(
                row()
                    .key("note-box")
                    .w_full()
                    .h(36.0)
                    .center()
                    .radius(8.0)
                    .fill(p.field)
                    .child(
                        text(note.clone())
                            .key("note")
                            .font(font::BUTTON)
                            .color(p.text),
                    ),
            );
        }
    }
    // Die Wurzel bleibt ohne Füllung, damit der Rest der Fläche durchsichtig ist.
    el().key("incoming-root").w_full().h_full().child(card)
}

/// Enter nimmt an (die Sperre der ersten 500 ms prüft die Zustandsmaschine), Esc lehnt ab.
pub fn on_key(s: &mut Incoming, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    match ev.key {
        Key::Enter => (s.act)(Command::Accept { via_key: true }),
        Key::Escape => (s.act)(Command::Decline),
        _ => return false,
    }
    true
}

/// Die Overlay-Fläche: oben rechts, Rand 12, Ebene `Top`. Tasten `OnDemand`: das Overlay
/// nimmt die Tastatur beim Zeigen per `request_keys`, hält sie aber nicht fest. Wer woanders
/// hinklickt, tippt dort weiter; Enter und Esc wirken nur, solange das Overlay den Fokus hat.
pub fn spec() -> OverlaySpec<Incoming> {
    OverlaySpec::new(ID, SIZE, view)
        .edge(ScreenEdge::Top)
        .align(Align::End)
        .margin(12.0)
        .inset(12.0)
        .interactive(true)
        .options(OverlayOptions {
            keys: KeyPolicy::OnDemand,
            ..OverlayOptions::default()
        })
        .wayland_layer(WaylandLayer::Top)
        .on_key(on_key)
        .scenes(&[
            ("ringing", |s| {
                s.reason = "Der Build ist fertig. Soll ich auf Produktion deployen?".into();
                s.note = None;
            }),
            ("ringing-codex", |s| {
                s.agent = Agent::new("codex", "Codex");
                s.reason = "Zwei Tests schlagen fehl. Soll ich sie anpassen oder den Code?".into();
                s.note = None;
            }),
            ("elsewhere", |s| {
                s.reason = "Der Build ist fertig. Soll ich auf Produktion deployen?".into();
                s.note = Some(cc_core::state::NOTE_ELSEWHERE.into());
            }),
        ])
}
