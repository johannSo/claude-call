//! Farben, Schriften und kleine Bausteine (Knöpfe, Karten) für alle Ansichten.

use rune::tok::{self, radius, space, type_};
use rune::{Color, El, Tx, el, oklch, oklcha, row, text};

/// Die Farben einer Ansicht, hell oder dunkel.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: Color,
    pub card: Color,
    pub card_border: Color,
    pub text: Color,
    pub text2: Color,
    pub hover: Color,
    pub press: Color,
    pub field: Color,
    /// Gewählter Reiter.
    pub tab_on: Color,
    pub accent: Color,
    pub green: Color,
    pub red: Color,
    pub on_color: Color,
    pub shadow: Color,
    pub shadow_soft: Color,
}

pub fn palette(dark: bool) -> Palette {
    let t = tok::theme(dark);
    Palette {
        bg: t.bg,
        card: t.card,
        card_border: t.card_border,
        text: t.text,
        text2: t.text_secondary,
        hover: t.hover,
        press: t.press,
        field: if dark {
            oklcha(1.0, 0.0, 0.0, 0.06)
        } else {
            oklcha(0.0, 0.0, 0.0, 0.045)
        },
        tab_on: if dark {
            oklch(0.33, 0.006, 265.0)
        } else {
            oklch(1.0, 0.0, 0.0)
        },
        accent: if dark {
            oklch(0.68, 0.14, 250.0)
        } else {
            oklch(0.55, 0.16, 255.0)
        },
        green: oklch(0.6, 0.15, 150.0),
        red: oklch(0.58, 0.19, 25.0),
        on_color: oklch(0.99, 0.0, 0.0),
        shadow: t.shadow,
        shadow_soft: t.shadow_soft,
    }
}

/// Schriften: ruhig, gut lesbar, eine Stufe größer als Runes Standard.
pub mod font {
    use rune::TextStyle;
    pub const HEADLINE: TextStyle = TextStyle::new(17.0, 650.0);
    pub const TITLE: TextStyle = TextStyle::new(14.0, 600.0);
    pub const BODY: TextStyle = TextStyle::new(13.5, 400.0).lh(19.0);
    pub const SMALL: TextStyle = TextStyle::new(12.0, 450.0);
    pub const BUTTON: TextStyle = TextStyle::new(13.0, 600.0);
    pub const TIMER: TextStyle = TextStyle::new(26.0, 500.0).features("'tnum' 1");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Gefüllt mit der Akzentfarbe.
    Primary,
    /// Grün (Annehmen).
    Go,
    /// Rot (Ablehnen, Auflegen).
    Danger,
    /// Zurückhaltend, Kartenfarbe.
    Quiet,
}

/// Ein Knopf mit Text. `key` ist zugleich der Testschlüssel.
pub fn button<S: 'static>(
    p: &Palette,
    key: &str,
    label: &str,
    tone: Tone,
    f: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let (fill, fg, border) = match tone {
        Tone::Primary => (p.accent, p.on_color, Color::TRANSPARENT),
        Tone::Go => (p.green, p.on_color, Color::TRANSPARENT),
        Tone::Danger => (p.red, p.on_color, Color::TRANSPARENT),
        Tone::Quiet => (p.field, p.text, p.card_border),
    };
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .h(36.0)
        .px(space::S3 + 4.0)
        .center()
        .radius(radius::MD)
        .fill(fill)
        .border(1.0, border)
        .hover(p.hover)
        .press(p.press)
        .on_press(f)
        .child(text(label).font(font::BUTTON).color(fg).a11y_hidden())
}

/// Ein deaktivierter Knopf (etwa während einer Anfrage).
pub fn button_disabled(p: &Palette, key: &str, label: &str) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .disabled(true)
        .h(36.0)
        .px(space::S3 + 4.0)
        .center()
        .radius(radius::MD)
        .fill(p.field)
        .child(text(label).font(font::BUTTON).color(p.text2).a11y_hidden())
}

/// Eine Karte mit Rand und weichem Schatten.
pub fn card(p: &Palette, key: &str) -> El {
    rune::col()
        .key(key)
        .w_full()
        .padding(space::S3 + 2.0)
        .gap(space::S2)
        .radius(radius::LG)
        .fill(p.card)
        .border(1.0, p.card_border)
        .shadow(1.0, 2.0, p.shadow_soft)
}

/// Überschrift über einer Karte.
pub fn section_title(p: &Palette, key: &str, title: &str) -> El {
    text(title)
        .key(key)
        .font(type_::SECTION)
        .color(p.text2)
        .ml(space::S1)
}

/// Kleiner runder Punkt (Status).
pub fn dot(color: Color, d: f32) -> El {
    el().size(d, d).radius(d / 2.0).fill(color).a11y_hidden()
}
