# Claude Call

Claude ruft dich an. Claude Call ist ein selbst gehosteter Server, der sich per MCP mit Claude Code verbindet. Ruft Claude das Tool `call_user` auf, klingelt dein Android-Handy wie bei einem normalen Anruf. Du nimmst ab und sprichst mit Claude: Deine Sprache wird lokal per STT zu Text, Claudes Antworten per TTS zu Sprache.

- Server in Go, Weboberfläche in Next.js, alles in einem Docker-Image
- Spracherkennung: Parakeet Ultra (lokal, CPU), Stimme: Piper Thorsten (lokal, CPU), wahlweise OpenAI-kompatible Dienste
- Push ans Handy über UnifiedPush (z. B. ntfy), kein Firebase
- Anmeldung von Claude Code per OAuth 2.1 oder mit statischem Token

Die Android-App liegt unter [`android/`](android/) (Kotlin, Jetpack Compose, ab Android 10). Sie braucht keine Google-Dienste.

## Handy einrichten

1. Einen UnifiedPush-Verteiler installieren, z. B. [ntfy aus F-Droid](https://f-droid.org/packages/io.heckel.ntfy/), und ihn einmal öffnen.
2. Claude Call installieren (`android/app/build/outputs/apk/…` nach dem Bauen) und öffnen.
3. In der Weboberfläche unter „Handys" einen Kopplungscode erzeugen und den QR-Code scannen, oder Adresse und Code von Hand eingeben. Im Heimnetz reicht die IP, auch mit `http://`.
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

Simuliertes Handy: unter „Handys" einen Kopplungscode erzeugen, dann

```bash
go run ./cmd/fakephone -server http://localhost:8080 -code <code> -models data/models \
  -say "Klingt gut, mach weiter." -say "Danke, auflegen."
```

Der Bauplan steht in [PLAN.md](PLAN.md).
