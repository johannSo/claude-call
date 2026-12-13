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
