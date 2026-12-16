//! Das Logo des Anrufers auf einer kleinen Kachel: das offizielle Zeichen bekannter Harnesses,
//! sonst der erste Buchstabe; Testanrufe bekommen das Zeichen dieser App.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use cc_core::protocol::Agent;
use rune::{Color, El, Image, ImageCache, SurfaceFit, TextStyle, el, oklch, oklcha, row, text};

use super::agent_logos::agent_logo;

/// Anteil des Logos an der Kachel.
const LOGO_SHARE: f32 = 0.62;
/// Größtes Logo in Punkten und höchste Skalierung; kleinere Größen nehmen die Mips.
const RASTER_PT: f32 = 32.0;
const RASTER_SCALE: f32 = 3.0;

/// Das Zeichen dieser App (Hörer auf einer Linie) für Testanrufe.
const APP_MARK: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="4 6 24 22"><path d="M10.2 8.5c.6-.6 1.6-.6 2.2 0l1.7 1.8c.5.5.6 1.3.2 1.9l-1 1.6a10.5 10.5 0 0 0 4.9 4.9l1.6-1c.6-.4 1.4-.3 1.9.2l1.8 1.7c.6.6.6 1.6 0 2.2l-1.2 1.2c-1.1 1.1-2.8 1.4-4.2.7a19 19 0 0 1-8.7-8.7c-.7-1.4-.4-3.1.7-4.2Z" fill="#101216"/><rect x="6" y="25" width="20" height="1.6" rx=".8" fill="#1f9d6b"/></svg>"##;

fn svg(id: &str) -> Option<&'static [u8]> {
    if id == "test" {
        Some(APP_MARK)
    } else {
        agent_logo(id)
    }
}

/// Logos, die auf Weiß nicht zu sehen wären.
fn on_dark(id: &str) -> bool {
    matches!(id, "trae" | "junie")
}

fn letter(agent: &Agent) -> String {
    agent
        .name
        .chars()
        .next()
        .map_or_else(|| "?".into(), |c| c.to_uppercase().collect())
}

/// Das gerasterte Logo, einmal pro Kennung.
fn image(id: &str) -> Option<Image> {
    static CACHE: OnceLock<(ImageCache, Mutex<HashMap<String, Image>>)> = OnceLock::new();
    let bytes = svg(id)?;
    let (cache, images) =
        CACHE.get_or_init(|| (ImageCache::new(Arc::new(|| {})), Mutex::new(HashMap::new())));
    let mut images = images.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = images.get(id) {
        return Some(i.clone());
    }
    // Die Dateien sind klein und liegen im Programm: hier zu warten spart ein Bild ohne Logo.
    let i = cache.svg(bytes, RASTER_PT, RASTER_SCALE);
    if let Err(e) = i.wait() {
        tracing::warn!("Logo {id} nicht lesbar: {e:?}");
        return None;
    }
    images.insert(id.to_string(), i.clone());
    Some(i)
}

/// Die Kachel, `size` Punkte groß. Der Name steht immer daneben, für Screenreader ist sie stumm.
pub fn mark(agent: &Agent, size: f32) -> El {
    let tile = row()
        .key("agent-mark")
        .size(size, size)
        .center()
        .radius(size * 0.26)
        .a11y_hidden();
    match image(&agent.id) {
        Some(i) => tile
            .fill(if on_dark(&agent.id) {
                oklch(0.18, 0.006, 265.0)
            } else {
                Color::WHITE
            })
            // Die feine Linie hält die weiße Kachel auf hellem Grund sichtbar.
            .border(1.0, oklcha(0.0, 0.0, 0.0, 0.08))
            .child(
                el().size(size * LOGO_SHARE, size * LOGO_SHARE)
                    .key(format!("logo-{}", agent.id))
                    .pixels_fit(i.pixels(), SurfaceFit::Fit),
            ),
        None => tile.fill(oklch(0.5, 0.02, 265.0)).child(
            text(letter(agent))
                .key("letter")
                .font(TextStyle::new(size * 0.44, 600.0))
                .color(Color::WHITE),
        ),
    }
}

/// Dasselbe als Bild für Benachrichtigungen, rund; `None` ohne Logo.
pub fn notification_image(agent: &Agent) -> Option<rune_notify::NotificationImage> {
    const PX: u32 = 128;
    let bytes = svg(&agent.id)?;
    let inner = (PX as f32 * LOGO_SHARE * 0.94) as u32;
    let (w, h, logo) = rune::image::svg_rgba(bytes, inner).ok()?;
    let bg = if on_dark(&agent.id) {
        [16.0, 18.0, 22.0]
    } else {
        [255.0; 3]
    };
    let (ox, oy) = ((PX - w.min(PX)) / 2, (PX - h.min(PX)) / 2);
    let c = PX as f32 / 2.0;
    let mut pixels = Vec::with_capacity((PX * PX * 4) as usize);
    for y in 0..PX {
        for x in 0..PX {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let mut rgb = bg;
            if x >= ox && y >= oy && x < ox + w && y < oy + h {
                let i = (((y - oy) * w + (x - ox)) * 4) as usize;
                let a = logo[i + 3] as f32 / 255.0;
                for k in 0..3 {
                    rgb[k] = logo[i + k] as f32 * a + bg[k] * (1.0 - a);
                }
            }
            pixels.extend(rgb.map(|v| v.round() as u8));
            pixels.push(((c - d + 0.5).clamp(0.0, 1.0) * 255.0) as u8);
        }
    }
    Some(rune_notify::NotificationImage::Rgba {
        width: PX,
        height: PX,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_logos_render_unknown_do_not() {
        for id in ["claude", "codex", "chatgpt", "gemini", "trae", "test"] {
            assert!(image(id).is_some(), "{id}");
        }
        assert!(image("other").is_none());
        assert!(image("brandneu").is_none());
    }

    #[test]
    fn notification_image_is_round_with_logo() {
        let rune_notify::NotificationImage::Rgba {
            width,
            height,
            pixels,
        } = notification_image(&Agent::default()).unwrap()
        else {
            panic!()
        };
        assert_eq!(pixels.len() as u32, width * height * 4);
        assert_eq!(pixels[3], 0, "Ecke durchsichtig");
        // Claudes Orange kommt im Bild vor.
        assert!(
            pixels
                .chunks(4)
                .any(|p| p == [0xD9, 0x77, 0x57, 0xFF].as_slice())
        );
        assert!(notification_image(&Agent::new("other", "X")).is_none());
    }

    #[test]
    fn letter_of_unknown() {
        assert_eq!(letter(&Agent::new("other", "mein Agent")), "M");
        assert_eq!(letter(&Agent::new("other", "")), "?");
    }
}
