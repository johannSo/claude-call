//! Einstellungen und Kopplung: Serveradresse, Kopplungscode, „Koppeln“, Idle-Timeout in
//! Minuten, Lautstärke des Klingeltons, Gerätename und „Entkoppeln“.

use cc_core::config::Config;
use rune::tok::{radius, space};
use rune::{Cx, El, ScrollSpec, TextEdit, col, el, row, text, text_input};

use super::Main;
use super::theme::{
    Palette, Tone, button, button_disabled, card, dot, font, palette, section_title,
};
use crate::controller::{Account, Command, EMPTY_DEVICE_NAME, UserSettings};

/// Kopplung, wie die Einstellungen sie zeigen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairState {
    Unpaired,
    Paired {
        server: String,
    },
    Locked {
        server: String,
        issue: String,
    },
    /// Vom Server abgewiesen (401) oder entfernt (4003): wie `Unpaired`, mit Hinweis.
    Revoked {
        server: String,
        reason: String,
    },
}

impl PairState {
    pub fn from_account(a: &Account) -> PairState {
        match a {
            Account::Unpaired => PairState::Unpaired,
            Account::Paired { server } => PairState::Paired {
                server: server.clone(),
            },
            Account::Blocked { server, issue } => PairState::Locked {
                server: server.clone(),
                issue: issue.clone(),
            },
            Account::Revoked { server, reason } => PairState::Revoked {
                server: server.clone(),
                reason: reason.clone(),
            },
        }
    }
}

/// Eine Rückmeldung unter dem Formular.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub ok: bool,
    pub text: String,
}

/// Formularzustand der Einstellungen.
pub struct SettingsForm {
    pub pair: PairState,
    pub server: TextEdit,
    pub code: TextEdit,
    pub device_name: TextEdit,
    /// Idle-Timeout in Minuten (1 bis 60).
    pub idle_minutes: u32,
    /// Lautstärke des Klingeltons in Prozent (0 bis 100, Schritte von 10).
    pub volume_pct: u32,
    pub pairing: bool,
    /// Rückmeldung zu Koppeln und Entkoppeln.
    pub pair_notice: Option<Notice>,
    /// Rückmeldung zum Speichern.
    pub notice: Option<Notice>,
    /// Zuletzt gespeicherter Stand; „Speichern“ schickt nur, was davon abweicht.
    pub saved: Saved,
    /// Gesendet, aber noch nicht bestätigt.
    pub saving: Option<Saved>,
}

/// Werte des Formulars, wie sie zuletzt gespeichert wurden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Saved {
    pub device_name: String,
    pub idle_minutes: u32,
    pub volume_pct: u32,
}

pub const IDLE_MIN: u32 = 1;
pub const IDLE_MAX: u32 = 60;

impl SettingsForm {
    pub fn from_config(c: &Config) -> SettingsForm {
        let saved = Saved {
            device_name: c.device_name.clone(),
            idle_minutes: ((c.idle_timeout_secs + 30) / 60).clamp(IDLE_MIN as u64, IDLE_MAX as u64)
                as u32,
            volume_pct: ((c.ringtone_volume.clamp(0.0, 1.0) * 10.0).round() as u32) * 10,
        };
        SettingsForm {
            pair: PairState::Unpaired,
            server: TextEdit::new(c.server_url.clone().unwrap_or_default()),
            code: TextEdit::new(""),
            device_name: TextEdit::new(saved.device_name.clone()),
            idle_minutes: saved.idle_minutes,
            volume_pct: saved.volume_pct,
            pairing: false,
            pair_notice: None,
            notice: None,
            saved,
            saving: None,
        }
    }

    fn current(&self) -> Saved {
        Saved {
            device_name: self.device_name.text.trim().to_string(),
            idle_minutes: self.idle_minutes,
            volume_pct: self.volume_pct,
        }
    }

    /// Was „Speichern“ an den Controller gibt: nur Geändertes. `Err` bei leerem Gerätenamen.
    pub fn user_settings(&self) -> Result<UserSettings, String> {
        let now = self.current();
        if now.device_name.is_empty() {
            return Err(EMPTY_DEVICE_NAME.into());
        }
        let old = &self.saved;
        Ok(UserSettings {
            idle_timeout_secs: (now.idle_minutes != old.idle_minutes)
                .then(|| u64::from(now.idle_minutes) * 60),
            ringtone_volume: (now.volume_pct != old.volume_pct)
                .then(|| now.volume_pct as f32 / 100.0),
            device_name: (now.device_name != old.device_name).then_some(now.device_name),
        })
    }

    /// „Speichern“: schickt die Änderungen oder zeigt, warum nicht.
    pub fn save(s: &mut Main) {
        let notice = |ok: bool, text: &str| Notice {
            ok,
            text: text.into(),
        };
        match s.settings.user_settings() {
            Err(e) => s.settings.notice = Some(notice(false, &e)),
            Ok(u) if u == UserSettings::default() => {
                s.settings.notice = Some(notice(true, "Keine Änderungen"));
            }
            Ok(u) => {
                s.settings.notice = None;
                s.settings.saving = Some(s.settings.current());
                s.send(Command::SaveSettings(u));
            }
        }
    }

    /// Antwort auf „Speichern“.
    pub fn saved(&mut self, ok: bool) {
        let saving = self.saving.take();
        if ok && let Some(v) = saving {
            self.saved = v;
        }
    }
}

pub const VOLUME_STEP: u32 = 10;

pub fn view(s: &Main, cx: &mut Cx<Main>) -> El {
    let p = palette(cx.system_dark());
    let f = &s.settings;
    let content = col()
        .key("settings-content")
        .w_full()
        .gap(space::S2)
        .child(section_title(&p, "pair-title", "Kopplung"))
        .child(pair_card(f, &p))
        .child(el().h(space::S1))
        .child(section_title(&p, "general-title", "Allgemein"))
        .child(general_card(f, &p));
    col()
        .key("settings-scroll")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(content)
        .scroll(ScrollSpec::default())
}

type Lens = fn(&mut Main) -> &mut TextEdit;

fn field(p: &Palette, key: &str, label: &str, edit: &TextEdit, hint: &str, lens: Lens) -> El {
    col()
        .key(format!("{key}-field"))
        .w_full()
        .gap(4.0)
        .child(
            text(label)
                .key(format!("{key}-label"))
                .font(font::SMALL)
                .color(p.text2),
        )
        .child(
            text_input(edit, font::BODY)
                .key(key)
                .label(label)
                .single_line()
                .placeholder(hint, p.text2.alpha(0.7))
                .color(p.text)
                .caret(p.accent, p.accent.alpha(0.3))
                .w_full()
                .h(36.0)
                .px(10.0)
                .py(8.0)
                .radius(radius::MD)
                .fill(p.field)
                .border(1.0, p.card_border)
                .on_edit(lens),
        )
}

fn pair_card(f: &SettingsForm, p: &Palette) -> El {
    let c = card(p, "pair-card").gap(space::S3);
    match &f.pair {
        PairState::Unpaired | PairState::Revoked { .. } => {
            let pair_btn = if f.pairing {
                button_disabled(p, "pair", "Kopple …")
            } else {
                button(p, "pair", "Koppeln", Tone::Primary, |s: &mut Main, _| start_pair(s))
            };
            let c = match &f.pair {
                PairState::Revoked { reason, .. } => c
                    .child(
                        row()
                            .key("pair-state")
                            .center_y()
                            .gap(space::S2)
                            .child(dot(p.red, 8.0))
                            .child(
                                text("Nicht gekoppelt")
                                    .key("pair-status")
                                    .font(font::TITLE)
                                    .color(p.text),
                            ),
                    )
                    .child(
                        text(format!(
                            "{reason} Erzeuge in der Weboberfläche unter „Geräte“ einen neuen Kopplungscode und kopple erneut."
                        ))
                        .key("pair-help")
                        .font(font::BODY)
                        .color(p.text2)
                        .w_full()
                        .wrap(),
                    ),
                _ => c,
            };
            c.child(field(
                p,
                "server",
                "Serveradresse",
                &f.server,
                "https://call.example.org",
                |s| &mut s.settings.server,
            ))
            .child(field(
                p,
                "code",
                "Kopplungscode",
                &f.code,
                "aus der Weboberfläche, Seite Geräte",
                |s| &mut s.settings.code,
            ))
            .child(actions_row(p, "pair-actions", &f.pair_notice, pair_btn))
        }
        PairState::Paired { server } => c.child(
            row()
                .key("paired-row")
                .w_full()
                .center_y()
                .justify_between()
                .gap(space::S3)
                .child(
                    col()
                        .key("paired-info")
                        .gap(2.0)
                        .shrink()
                        .child(
                            row()
                                .key("pair-state")
                                .center_y()
                                .gap(space::S2)
                                .child(dot(p.green, 8.0))
                                .child(
                                    text("Gekoppelt")
                                        .key("pair-status")
                                        .font(font::TITLE)
                                        .color(p.text),
                                ),
                        )
                        .child(
                            text(server.clone())
                                .key("paired-server")
                                .font(font::SMALL)
                                .color(p.text2)
                                .truncate_middle(),
                        ),
                )
                .child(unpair_button(p)),
        )
        .child(match &f.pair_notice {
            Some(n) => text(n.text.clone())
                .key("pair-actions-notice")
                .font(font::SMALL)
                .color(if n.ok { p.green } else { p.red })
                .w_full()
                .wrap(),
            None => el().key("pair-actions-spacer"),
        }),
        PairState::Locked { server, issue } => c
            .child(
                row()
                    .key("pair-state")
                    .center_y()
                    .gap(space::S2)
                    .child(dot(p.red, 8.0))
                    .child(
                        text(issue.clone())
                            .key("pair-issue")
                            .font(font::TITLE)
                            .color(p.text),
                    ),
            )
            .child(
                text(format!(
                    "Das Token für {server} liegt im Schlüsselbund. Claude Call versucht es alle 30 s erneut. Entsperre den Schlüsselbund oder entkopple und kopple danach neu."
                ))
                .key("pair-help")
                .font(font::BODY)
                .color(p.text2)
                .w_full()
                .wrap(),
            )
            .child(actions_row(p, "pair-actions", &f.pair_notice, unpair_button(p))),
    }
}

/// Rückmeldung links, Knopf rechts.
fn actions_row(p: &Palette, key: &str, notice: &Option<Notice>, btn: El) -> El {
    row()
        .key(key)
        .w_full()
        .center_y()
        .justify_between()
        .gap(space::S3)
        .child(match notice {
            Some(n) => text(n.text.clone())
                .key(format!("{key}-notice"))
                .font(font::SMALL)
                .color(if n.ok { p.green } else { p.red })
                .shrink()
                .wrap(),
            None => el().key(format!("{key}-spacer")),
        })
        .child(btn)
}

fn unpair_button(p: &Palette) -> El {
    button(p, "unpair", "Entkoppeln", Tone::Quiet, |s: &mut Main, _| {
        s.settings.pair_notice = None;
        s.send(Command::Unpair)
    })
}

fn start_pair(s: &mut Main) {
    let server_url = s.settings.server.text.trim().to_string();
    let code = s.settings.code.text.trim().to_string();
    if server_url.is_empty() || code.is_empty() {
        s.settings.pair_notice = Some(Notice {
            ok: false,
            text: "Bitte Serveradresse und Kopplungscode eingeben".into(),
        });
        return;
    }
    s.settings.pairing = true;
    s.settings.pair_notice = None;
    s.send(Command::Pair { server_url, code });
}

/// Eine Zeile mit Beschriftung und −/+.
fn stepper(
    p: &Palette,
    key: &str,
    label: &str,
    value: String,
    minus: fn(&mut Main),
    plus: fn(&mut Main),
) -> El {
    let small = |k: String, l: &'static str, f: fn(&mut Main)| {
        row()
            .key(k)
            .role("button")
            .label(if l == "−" { "Weniger" } else { "Mehr" })
            .focusable(true)
            .size(32.0, 30.0)
            .center()
            .radius(radius::MD)
            .fill(p.field)
            .border(1.0, p.card_border)
            .hover(p.hover)
            .press(p.press)
            .on_press(move |s: &mut Main| f(s))
            .child(text(l).font(font::TITLE).color(p.text).a11y_hidden())
    };
    row()
        .key(format!("{key}-row"))
        .w_full()
        .h(36.0)
        .center_y()
        .justify_between()
        .child(
            text(label)
                .key(format!("{key}-label"))
                .font(font::BODY)
                .color(p.text),
        )
        .child(
            row()
                .key(format!("{key}-control"))
                .center_y()
                .gap(space::S2)
                .child(small(format!("{key}-minus"), "−", minus))
                .child(
                    text(value)
                        .key(format!("{key}-value"))
                        .font(font::BODY.features("'tnum' 1"))
                        .color(p.text)
                        .w(56.0)
                        .align(rune::Align::Center),
                )
                .child(small(format!("{key}-plus"), "+", plus)),
        )
}

fn general_card(f: &SettingsForm, p: &Palette) -> El {
    card(p, "general-card")
        .gap(space::S2)
        .child(field(
            p,
            "device-name",
            "Gerätename",
            &f.device_name,
            "etwa Laptop",
            |s| &mut s.settings.device_name,
        ))
        .child(el().h(space::S1))
        .child(stepper(
            p,
            "idle",
            "Inaktiv nach",
            format!("{} min", f.idle_minutes),
            |s| s.settings.idle_minutes = s.settings.idle_minutes.saturating_sub(1).max(IDLE_MIN),
            |s| s.settings.idle_minutes = (s.settings.idle_minutes + 1).min(IDLE_MAX),
        ))
        .child(stepper(
            p,
            "volume",
            "Lautstärke des Klingeltons",
            format!("{} %", f.volume_pct),
            |s| s.settings.volume_pct = s.settings.volume_pct.saturating_sub(VOLUME_STEP),
            |s| s.settings.volume_pct = (s.settings.volume_pct + VOLUME_STEP).min(100),
        ))
        .child(el().h(space::S1))
        .child(actions_row(
            p,
            "save-actions",
            &f.notice,
            button(p, "save", "Speichern", Tone::Primary, |s: &mut Main, _| {
                SettingsForm::save(s)
            }),
        ))
}
