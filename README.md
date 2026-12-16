# Claude Call

Claude ruft dich an. Claude Call ist ein selbst gehosteter Server, der sich per MCP mit Claude Code verbindet. Ruft Claude das Tool `call_user` auf, klingelt dein Android-Handy wie bei einem normalen Anruf. Du nimmst ab und sprichst mit Claude: Deine Sprache wird lokal per STT zu Text, Claudes Antworten per TTS zu Sprache.

- Server in Go, Weboberfläche in Next.js, alles in einem Docker-Image
- Spracherkennung: Parakeet Ultra (lokal, CPU), Stimme: Piper Thorsten (lokal, CPU), wahlweise OpenAI-kompatible Dienste
- Push ans Handy über UnifiedPush (z. B. ntfy), kein Firebase
- Anmeldung von Claude Code per OAuth 2.1 oder mit statischem Token

Die Android-App liegt unter [`android/`](android/) (Kotlin, Jetpack Compose, ab Android 10). Sie braucht keine Google-Dienste.

## Handy einrichten

1. Einen UnifiedPush-Verteiler installieren, z. B. [ntfy aus F-Droid](https://f-droid.org/packages/io.heckel.ntfy/), und ihn einmal öffnen.
2. Claude Call installieren: die APK aus den [Releases](https://github.com/johannSo/claude-call/releases) laden und öffnen.
3. In der Weboberfläche unter „Geräte" einen Kopplungscode erzeugen und den QR-Code scannen, oder Adresse und Code von Hand eingeben. Im Heimnetz reicht die IP, auch mit `http://`.
4. Die Checkliste in der App abarbeiten: Benachrichtigungen, Mikrofon, Anrufe im Vollbild, Akku-Optimierung für Claude Call und für den Verteiler aus. Erst dann klingelt das Handy zuverlässig, auch gesperrt und im Standby.
5. „Testanruf anfordern": Der Echo-Bot ruft an und wiederholt, was du sagst.

## Starten

In `docker-compose.yml` die Adresse und ein Passwort eintragen:

```yaml
CLAUDE_CALL_PUBLIC_URL: http://192.168.1.20:8080   # im Heimnetz reicht die IP
CLAUDE_CALL_ADMIN_PASSWORD: "mindestens-8-zeichen"
```

```bash
docker compose up -d
```

Statt selbst zu bauen geht auch das fertige Image aus den Releases: in `docker-compose.yml` `build: .` entfernen und `image: ghcr.io/johannso/claude-call:<version>` eintragen.

Beim ersten Start lädt der Server die Sprachmodelle (etwa 720 MB) ins Volume. Die Weboberfläche liegt unter der eingetragenen Adresse.

## Claude Code verbinden

```bash
claude mcp add --transport http --scope user claude-call http://192.168.1.20:8080/mcp
```

Danach in Claude Code `/mcp` öffnen, `claude-call` wählen und den Zugriff im Browser freigeben. Ohne OAuth geht es mit einem Token, das du unter „Claude verbinden" erstellst:

```bash
claude mcp add --transport http --scope user claude-call http://192.168.1.20:8080/mcp \
  --header "Authorization: Bearer cct_…"
```

### Codex, Gemini, Cursor und andere

Der Server spricht MCP, also können auch andere Harnesses anrufen. Wer anruft, erkennt er am Namen, mit dem sich der Client meldet: Codex erscheint mit dem ChatGPT-Logo, Gemini, Cursor, GitHub Copilot und viele weitere mit ihrem eigenen, unbekannte Clients mit Name und Anfangsbuchstabe. Das gilt für Weboberfläche, Android- und Desktop-App.

Ein weiteres Logo kommt als `web/public/agents/<id>.svg` ins Repo, der Client dazu in [`internal/agent`](internal/agent/). Danach erzeugt `go run ./cmd/agentlogos` die Dateien für Android und Desktop.

## Konfiguration

| Variable | Standard | |
|---|---|---|
| `CLAUDE_CALL_ADMIN_PASSWORD` | – | Pflicht, mindestens 8 Zeichen |
| `CLAUDE_CALL_PUBLIC_URL` | `http://localhost:8080` | Adresse für Handy und Claude Code |
| `CLAUDE_CALL_ADDR` | `:8080` | Listen-Adresse |
| `CLAUDE_CALL_DATA_DIR` | `./data` (`/data` im Image) | Datenbank und Modelle |
| `CLAUDE_CALL_MODELS_DIR` | `<data>/models` | |
| `CLAUDE_CALL_AUTO_DOWNLOAD` | `true` | Standardmodelle beim Start laden |
| `CLAUDE_CALL_LOG_LEVEL` | `info` | `debug` für Details |

Stimme, Spracherkennung, Zeiten im Gespräch, Ruhezeiten und Anruflimit stellst du in der Weboberfläche ein.

## Desktop-App

Die Desktop-App unter [`desktop/`](desktop/) (Rust, Oberfläche mit Rune) klingelt wie das Handy: Bei einem Anruf erscheint oben rechts ein Overlay mit „Annehmen“ und „Ablehnen“, das Gespräch läuft über Laptop-Mikrofon und -Lautsprecher mit Echo-Unterdrückung. Die App lebt im Tray und braucht einen Wayland-Compositor mit Layer-Shell (Hyprland, KDE Plasma, Sway, …).

### Installieren

Arch Linux: das Paket aus `desktop/packaging/PKGBUILD` bauen. Es liegt bewusst bei den anderen Dateien zur Verpackung und nicht unter `packaging/aur/`.

```bash
cd desktop/packaging
makepkg -si
```

Es installiert `claude-call`, die `.desktop`-Datei, das Icon und die User-Unit. Zum Bauen braucht es `rust`, `cargo` und `pkgconf`, zur Laufzeit `opus`, `webrtc-audio-processing-1`, `alsa-lib`, `wayland`, `libxkbcommon`, `vulkan-icd-loader` (mit einem Vulkan-Treiber), `fontconfig` und `libglvnd`. Die Tests in `check()` brauchen `dbus-daemon` aus `dbus`.

Andere Distributionen: das AppImage bauen. Es braucht Rust, `curl`, `python3`, `sha256sum`, `strip` und die Entwicklungspakete von `libopus` und `webrtc-audio-processing-1`. Es bringt `libopus` und `libwebrtc-audio-processing-1` mit; glibc, libstdc++, Grafiktreiber, Wayland und D-Bus kommen vom System. Gebaut wird gegen glibc und libstdc++ des Build-Rechners: Das AppImage läuft auf Systemen mit gleicher oder neuerer Version. Für ältere Systeme auf der ältesten Zieldistribution bauen.

```bash
desktop/packaging/build-appimage.sh
desktop/dist/Claude_Call-x86_64.AppImage --help
```

Das Skript lädt `appimagetool` und die AppImage-Runtime in festen Versionen nach `~/.cache/claude-call-desktop/` und prüft deren Prüfsummen.

### Koppeln

In der Weboberfläche unter „Geräte“ einen Kopplungscode erzeugen. Dann in den Einstellungen der App Server-Adresse und Code eintragen, oder ohne Oberfläche:

```bash
claude-call pair http://192.168.1.20:8080 <code>
```

Das Token landet im Schlüsselbund (Secret Service), die Einstellungen in `~/.config/claude-call/config.toml`.

### Autostart

```bash
systemctl --user enable --now claude-call
```

Die Unit hängt an `graphical-session.target`. KDE Plasma startet es selbst. Unter Hyprland und anderen Compositoren wird es nur erreicht, wenn man mit `uwsm` startet oder es selbst anstößt, z. B. in `hyprland.conf`:

```
exec-once = dbus-update-activation-environment --systemd WAYLAND_DISPLAY XDG_CURRENT_DESKTOP && systemctl --user start graphical-session.target
```

Alternativ ohne systemd: die `.desktop`-Datei nach `~/.config/autostart/` kopieren (`cp /usr/share/applications/dev.claudecall.Desktop.desktop ~/.config/autostart/`), wenn der Compositor XDG-Autostart ausführt. Das Log steht im Journal: `journalctl --user -u claude-call -f`. Ohne Oberfläche, nur mit Log, läuft `claude-call --headless`.

### Release

Server, Android-App und Desktop-App teilen sich ein Release-Tag (`git tag v0.2.0 && git push origin v0.2.0`). Der Workflow baut das Container-Image und die APK und legt das GitHub-Release an. Das AppImage (`desktop/packaging/build-appimage.sh`) kommt danach mit `gh release upload` dazu. Im PKGBUILD danach `pkgver` anheben und `updpkgsums` ausführen.

### Tastenkürzel und Kommandozeile

Die Befehle sprechen die laufende Instanz über D-Bus an:

| Befehl | |
|---|---|
| `claude-call accept` | klingelnden Anruf annehmen |
| `claude-call decline` | klingelnden Anruf ablehnen |
| `claude-call hangup` | Gespräch beenden |
| `claude-call mute` | Stummschaltung umschalten |
| `claude-call status` | Status ausgeben |

Hyprland (`~/.config/hypr/hyprland.conf`):

```
bind = SUPER, F9, exec, claude-call accept
bind = SUPER, F10, exec, claude-call decline
bind = SUPER, F11, exec, claude-call hangup
bind = SUPER, F12, exec, claude-call mute
```

KDE Plasma: Systemeinstellungen → Kurzbefehle → „Befehl hinzufügen“, als Befehl z. B. `claude-call accept` eintragen und ein Kürzel zuweisen.

### Abnahme von Hand

Diese Punkte lassen sich nur am echten Gerät ausprobieren. Als Checkliste zum Durchgehen. Ein Testanruf verbindet mit dem Echo-Bot und klingelt nur an einem Gerät: in der App über „Testanruf“ im Tray-Menü oder auf der Seite „Gespräch“ im Fenster, für ein bestimmtes Gerät auch in der Weboberfläche unter „Geräte“. Einen Anruf, der an allen Geräten zugleich klingelt, löst nur Claude aus (MCP-Werkzeug `call_user`, etwa in Claude Code mit „ruf mich an“).

- [ ] **Echo-Unterdrückung:** Ein Gespräch über die Laptop-Lautsprecher und das Laptop-Mikrofon führen, ohne Kopfhörer (echter Anruf über `call_user` oder Testanruf mit dem Echo-Bot). Claude spricht, und Claudes Stimme kommt nicht als eigene Sprache zurück: kein Selbstgespräch, keine abgehackten Sätze. Dann selbst in Claudes Satz hineinsprechen, die Wiedergabe soll abbrechen.
- [ ] **Ruhezustand:** Laptop in den Ruhezustand schicken, aufwecken und von einem zweiten Gerät aus (etwa im Browser auf dem Handy) in der Weboberfläche unter „Geräte“ beim Desktop „Testanruf“ drücken. Der Tray zeigt nach höchstens 5 s wieder „Verbunden“, und der Anruf klingelt am Desktop. Ein vor dem Einschlafen klingelnder Anruf steht danach nicht mehr da. Wird während eines Gesprächs eingeschlafen, ist es danach auch auf dem Server beendet.
- [ ] **Gesperrter Bildschirm:** Bildschirm sperren. In der Weboberfläche unter „Geräte“ steht der Desktop nach wenigen Sekunden auf „verbunden, inaktiv“, nach dem Entsperren wieder auf „verbunden, aktiv“.
- [ ] **Annehmen auf dem Handy:** Claude über `call_user` anrufen lassen, sodass Handy und Desktop klingeln (ein Testanruf klingelt nur an einem Gerät und taugt dafür nicht). Auf dem Handy annehmen: Das Klingeln am Desktop hört auf, das Overlay zeigt kurz „Auf anderem Gerät angenommen“ und verschwindet dann.
- [ ] **Dauertest über 24 Stunden:** `desktop/scripts/soak.sh --hours 24` (alle 5 Minuten ein Testanruf, einstellbar mit `--interval SEKUNDEN`). Das Skript startet einen eigenen Server auf einem freien lokalen Port und koppelt einen Headless-Client mit privater Konfiguration, Token-Datei und eigenem D-Bus, ohne Ton. Es fasst weder Schlüsselbund, Konfiguration noch den Produktivserver an. Am Ende steht eine Zusammenfassung („N Runden, N ok, N fehlgeschlagen“), der Exit-Code ist bei jedem Fehlschlag ungleich 0.

## Entwickeln

Voraussetzungen: Go 1.27, Node 26, `libopus` mit Headern und `pkg-config`.

```bash
(cd web && npm ci && npm run build)    # Frontend nach web/out, wird ins Binary eingebettet
go build -o bin/claude-call ./cmd/claude-call
CLAUDE_CALL_ADMIN_PASSWORD=devpassword123 bin/claude-call
```

Frontend mit Hot Reload: `cd web && npm run dev` (leitet `/api` an `CLAUDE_CALL_BACKEND`, Standard `http://localhost:8080`).

Tests, mit lokal vorhandenen Modellen auch die Sprach- und Ende-zu-Ende-Tests:

```bash
CLAUDE_CALL_TEST_MODELS=$PWD/data/models go test ./...
```

Android-App (JDK 21 und Android-SDK mit Plattform 37):

```bash
cd android
./gradlew test assembleDebug           # Unit-Tests und APK
./gradlew connectedDebugAndroidTest    # Opus-Tests auf Gerät oder Emulator
```

Im Emulator erreicht die App den Server auf dem Rechner unter `http://10.0.2.2:8080`.

Release-APKs werden mit dem eigenen Schlüssel signiert, sonst mit dem Debug-Schlüssel. Gradle liest ihn aus `CLAUDE_CALL_KEYSTORE`, `CLAUDE_CALL_KEYSTORE_PASSWORD`, `CLAUDE_CALL_KEY_ALIAS` und `CLAUDE_CALL_KEY_PASSWORD`, die Version aus `CLAUDE_CALL_VERSION` (z. B. `v0.2.0`). In GitHub Actions liegen dieselben Werte als Secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` und `ANDROID_KEY_PASSWORD`.

## Release

Ein Tag `vX.Y.Z` startet den Release-Workflow: Er baut das Image `ghcr.io/johannso/claude-call:X.Y.Z` und die signierte APK und legt das GitHub-Release mit APK und Prüfsumme an.

```bash
git tag v0.2.0 && git push origin v0.2.0
```

Simuliertes Handy: unter „Geräte" einen Kopplungscode erzeugen, dann

```bash
go run ./cmd/fakephone -server http://localhost:8080 -code <code> -models data/models \
  -say "Klingt gut, mach weiter." -say "Danke, auflegen."
```

Der Bauplan steht in [PLAN.md](PLAN.md).
