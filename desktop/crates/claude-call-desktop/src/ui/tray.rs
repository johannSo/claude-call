//! Tray-Symbol mit Menü. Die Icons sind RGBA-Bilder, gezeichnet ohne Bilddateien.

use cc_core::state::{CallView, ConnState, Snapshot};
use rune::{TrayIcon, TrayItem};

/// Welches Icon der Tray zeigt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayKind {
    /// Verbunden: grün.
    Connected,
    /// Getrennt oder nicht gekoppelt: grau.
    Disconnected,
    /// Klingelt: blau.
    Ringing,
    /// Im Gespräch: blau mit Punkt.
    InCall,
    /// Im Gespräch, stumm: rot.
    Muted,
}

impl TrayKind {
    pub fn of(s: &Snapshot) -> TrayKind {
        match &s.call {
            CallView::InCall { muted: true, .. } => TrayKind::Muted,
            CallView::InCall { .. } | CallView::Connecting => TrayKind::InCall,
            CallView::Ringing { note: None, .. } => TrayKind::Ringing,
            _ if s.conn == ConnState::Connected => TrayKind::Connected,
            _ => TrayKind::Disconnected,
        }
    }
}

pub const MENU_STATUS: &str = "status";
pub const MENU_TEST_CALL: &str = "test-call";
pub const MENU_HISTORY: &str = "history";
pub const MENU_SETTINGS: &str = "settings";
pub const MENU_QUIT: &str = "quit";

/// Das Menü mit der Statuszeile des Controllers ganz oben.
pub fn menu(status: &str) -> Vec<TrayItem> {
    vec![
        TrayItem::action(MENU_STATUS, status).enabled(false),
        TrayItem::Separator,
        TrayItem::action(MENU_TEST_CALL, "Testanruf"),
        TrayItem::action(MENU_HISTORY, "Letzte Anrufe"),
        TrayItem::action(MENU_SETTINGS, "Einstellungen…"),
        TrayItem::Separator,
        TrayItem::action(MENU_QUIT, "Beenden"),
    ]
}

const SIZE: u32 = 44;

/// Kreis in der Farbe des Zustands; „im Gespräch“ mit weißem Punkt in der Mitte, „getrennt“
/// als Ring.
pub fn icon(kind: TrayKind) -> TrayIcon {
    let (rgb, ring, center_dot) = match kind {
        TrayKind::Connected => ([52, 178, 98], false, false),
        TrayKind::Disconnected => ([140, 144, 150], true, false),
        TrayKind::Ringing => ([48, 120, 230], false, false),
        TrayKind::InCall => ([48, 120, 230], false, true),
        TrayKind::Muted => ([222, 64, 58], false, true),
    };
    TrayIcon::rgba(SIZE, SIZE, pixels(rgb, ring, center_dot))
}

fn pixels(rgb: [u8; 3], ring: bool, center_dot: bool) -> Vec<u8> {
    let c = (SIZE as f32 - 1.0) * 0.5;
    let mut px = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            // Weiche Kante über ein Pixel.
            let outer = (17.5 - d).clamp(0.0, 1.0);
            let mut a = outer;
            if ring {
                a *= (d - 11.5).clamp(0.0, 1.0);
            }
            let mut color = rgb;
            if center_dot {
                let inner = (7.0 - d).clamp(0.0, 1.0);
                color = [
                    mix(rgb[0], 255, inner),
                    mix(rgb[1], 255, inner),
                    mix(rgb[2], 255, inner),
                ];
            }
            let i = ((y * SIZE + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[color[0], color[1], color[2], (a * 255.0) as u8]);
        }
    }
    px
}

fn mix(a: u8, b: u8, t: f32) -> u8 {
    (f32::from(a) * (1.0 - t) + f32::from(b) * t).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_core::state::PresenceState;

    fn snap(conn: ConnState, call: CallView) -> Snapshot {
        Snapshot {
            conn,
            call,
            agent: Default::default(),
            presence: PresenceState {
                active: true,
                dnd: false,
            },
        }
    }

    #[test]
    fn tray_kind_follows_snapshot() {
        use std::time::Instant;
        assert_eq!(
            TrayKind::of(&snap(ConnState::Connected, CallView::Idle)),
            TrayKind::Connected
        );
        assert_eq!(
            TrayKind::of(&snap(ConnState::Unpaired, CallView::Idle)),
            TrayKind::Disconnected
        );
        let ringing = CallView::Ringing {
            call_id: "c".into(),
            reason: "r".into(),
            note: None,
        };
        assert_eq!(
            TrayKind::of(&snap(ConnState::Connected, ringing)),
            TrayKind::Ringing
        );
        let talking = |muted| CallView::InCall {
            phase: cc_core::protocol::Phase::Listening,
            transcript: vec![],
            started: Instant::now(),
            muted,
        };
        assert_eq!(
            TrayKind::of(&snap(ConnState::Connected, talking(false))),
            TrayKind::InCall
        );
        assert_eq!(
            TrayKind::of(&snap(ConnState::Connected, talking(true))),
            TrayKind::Muted
        );
    }

    #[test]
    fn tray_menu_has_status_and_entries() {
        let m = menu("Verbunden");
        let labels: Vec<_> = m
            .iter()
            .filter_map(|i| match i {
                TrayItem::Action { label, enabled, .. } => Some((label.as_str(), *enabled)),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            [
                ("Verbunden", false),
                ("Testanruf", true),
                ("Letzte Anrufe", true),
                ("Einstellungen…", true),
                ("Beenden", true)
            ]
        );
    }
}
