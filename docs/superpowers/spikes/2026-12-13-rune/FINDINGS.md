# Rune-Test (Schritt 1) – Ergebnisse

Stand: 13.12.2026, Rune `d538fd2b95c5a71a66e140573a128b0529ec21d1`, Toolchain 1.99.1.

Der Code in diesem Ordner ist der Wegwerf-Prototyp. Er kompiliert und dient als Nachschlagewerk für die echte App: `src/main.rs` (Tray, Overlay, Fenster, Headless-PNG, Benachrichtigung, Tokio-Thread), `src/idle.rs` (`ext-idle-notify-v1`), `src/bin/fakekey.rs` (Tasten in einer verschachtelten KWin-Sitzung). `Cargo.toml` zeigt die nötige `[patch.crates-io]`-Liste.

## Wichtigste Erkenntnis zur Umgebung

Der Rechner läuft mit **KDE Plasma 6 (KWin) unter Wayland**, nicht mit Hyprland. KWin kann `wlr-layer-shell`, `ext-idle-notify-v1` und hat einen StatusNotifierWatcher. Die App zielt deshalb auf „Wayland mit Layer-Shell und SNI-Tray“: KWin und Hyprland erfüllen das beide. „Nicht stören“ meldet KDE als Property `Inhibited` auf `org.freedesktop.Notifications`.

## Ergebnisse

| Prüfung | Ergebnis | Beleg und Hinweise |
|---|---|---|
| Tray mit dbusmenu | bestanden | Über `busctl` sichtbar: StatusNotifierItem mit Menü `/MenuBar`. „Testanruf“ öffnet das Overlay, „Beenden“ beendet die App mit Code 0. |
| Overlay oben rechts | bestanden | `.edge(Top).align(End)`. Den Monitor wählt der Compositor, also den fokussierten. Klicks funktionieren. Enter und Esc gehen mit `KeyPolicy::Exclusive` und mit `OnDemand`. **Das Overlay nimmt den Fokus nicht von selbst:** direkt nach `show()` muss `request_keys()` folgen. Enter kam im Test 311 ms nach dem Anzeigen an, die Sperre von 500 ms muss also in die App. |
| Overlay vs. Benachrichtigungen | teilweise | Rune nutzt standardmäßig die Ebene `Overlay`. Umstellen geht mit `wayland_layer(Top)`, auch zur Laufzeit. Laut KWin-Ebenenreihenfolge überdeckt `Overlay` die Plasma-Benachrichtigungen und `Top` nicht. **Entscheidung: `Top`.** |
| Fenster, App läuft im Tray weiter | bestanden | `.windowless().release_gpu_when_closed()`. Das erste Öffnen dauert im Debug-Build 5,5 s, vor allem für die GPU-Einrichtung. |
| Inaktivität | bestanden | `ext_idle_notifier_v1` v2 auf eigener Wayland-Verbindung in einem Thread. Am besten `get_input_idle_notification`, damit ein laufendes Video nicht als Aktivität zählt. |
| PNG ohne Bildschirm | bestanden | `--snap`/`--script`, Bilder: `overlay-ringing.png`, `overlay-elsewhere.png`, `call-in-call.png`. Release-Builds brauchen dafür das Feature `rune/tooling`. |
| Benachrichtigung mit Aktion | bestanden (Senden) | `rune_notify::available()` muss einmal beim Start laufen, sonst gibt das erste `post()` false zurück. Den Klick auf die Aktion konnte kein Skript auslösen. |

## Bauen

- Rune steht unter MIT („Copyright 2026 Anomaly“), Edition 2024.
- Ein sauberer Debug-Build dauert 3:42 min, ein Release-Build 8:39 min.
- Die Release-Binärdatei ist 77,7 MB groß, gestrippt 60,6 MB, mit den Standard-Features von Rune. Abgeschaltete Features sollten sie kleiner machen.
- `CARGO_TARGET_DIR=/home/joni/.cache/claude-call-desktop-target` ist schon gefüllt (6,7 GB).

## Fallstricke

- Nach einem normalen Beenden läuft nichts mehr hinter `app.run()`. Aufräumen gehört in Quit-Hooks oder `rune::fast_exit(..)`/`rune::orderly_exit()`.
- Ohne passende App-ID und `.desktop`-Datei zeigt KWin das Fenster mit einem generischen Icon.
- `wtype` funktioniert auf KWin nicht. Für Tests mit Tasten nimmt man `org_kde_kwin_fake_input` in einer verschachtelten KWin-Sitzung (`nested-session.sh` im Prototyp).

## Folgen für den Plan

- Weiter mit Rune, der Wechsel zu GTK4 entfällt.
- Overlay auf der Ebene `Top`, `request_keys()` nach `show()`, Enter erst ab 500 ms.
- „Nicht stören“ unter KDE: Property `Inhibited` von `org.freedesktop.Notifications` lesen und auf `PropertiesChanged` hören.
