# Bauplan: Claude Call – Claude ruft dich an

Name „Claude Call“. Selbst gehosteter Docker-Dienst (Go + Next.js-Frontend) mit nativer Android-App (Kotlin). Claude ruft über MCP ein Tool auf, das Handy klingelt wie bei einem echten Anruf, und du sprichst mit Claude. Deine Sprache wird per STT zu Text, Claudes Text per TTS zu Sprache.

## 1. Architektur

```
Claude Code / Desktop / claude.ai
        │ MCP (Streamable HTTP, Bearer-Token)
        ▼
┌───────────────────── Docker-Container: ein Go-Programm ─────────────────────┐
│  /mcp  ──►  Anruf-Manager  ──►  Push (UnifiedPush, Web Push) ───────────────────► Handy klingelt
│                 │                                                            │
│  STT (sherpa-onnx) ◄── /api/v1/calls/{id}/audio (WebSocket) ──► TTS (sherpa) │◄──► Android-App
│  /api/v1/*  REST + SSE                                                       │
│  /  ─ Next.js-Frontend (statischer Export, ins Programm eingebettet)         │
│  SQLite + Modelle in /data                                                   │
└──────────────────────────────────────────────────────────────────────────────┘
```

Grundsätze:
- **Am Telefon spricht der Claude, der das Tool aufruft** („Durchreichen“). Jede Gesprächsrunde ist ein Tool-Aufruf. Der Container braucht kein eigenes LLM und keinen API-Key.
- **Ein Container, ein Programm, ein Port (8080).** Das Frontend wird als statische Seite gebaut und per `go:embed` mitgeliefert.
- **Das Handy verbindet sich immer selbst nach außen** (Push → WebSocket). Am Handy braucht es keine offenen Ports, NAT ist kein Problem.

## 2. MCP-Tools

Endpunkt `/mcp`, offizielles Go-SDK `github.com/modelcontextprotocol/go-sdk`, Streamable HTTP, Zugriff per `Authorization: Bearer <mcp-token>`.

| Tool | Eingabe | Blockiert bis | Rückgabe |
|---|---|---|---|
| `call_user` | `reason` (wird auf dem Anrufbildschirm angezeigt), `opening` (erster gesprochener Satz), optional `device` | abgelehnt, keine Antwort oder erster Redebeitrag erkannt | `{call_id, status: answered\|declined\|no_answer\|busy, user_said}` |
| `say` | `call_id`, `text` | nächster Redebeitrag erkannt, Stille-Timeout oder Auflegen | `{status: ok\|silence\|user_hung_up, user_said, interrupted, heard_until}` |
| `hang_up` | `call_id`, optional `closing` | Abschiedssatz gesprochen | `{duration_s, transcript}` |

Die Tool-Beschreibungen sagen Claude: kurze, gesprochene Sätze, kein Markdown, keine Codeblöcke oder URLs vorlesen, bei `declined`/`no_answer` normal weiterarbeiten, bei `silence` nachfragen oder auflegen.

Timeouts und Keepalive:
- Klingeldauer standardmäßig 45 s → `no_answer`, dazu ein Push „Anruf abbrechen“ ans Handy.
- Zuhören maximal 60 s pro Aufruf → `silence`.
- Hat der Client ein `progressToken` gesendet, schickt der Server während des Wartens alle 5 s eine Fortschrittsmeldung, damit der Client nicht vorzeitig abbricht.
- Ruft Claude nach einer Rückgabe 90 s lang weder `say` noch `hang_up` auf, gilt die Sitzung als verwaist: Der Server sagt per TTS „Claude ist gerade nicht erreichbar“ und legt auf.
- Pro Gerät ist nur ein aktiver Anruf erlaubt. Ein zweiter `call_user` ergibt `busy`.

## 3. Ablauf eines Anrufs

1. `call_user` legt den Anruf mit Zustand `ringing` an und schickt per UnifiedPush (Web Push, verschlüsselt, `Urgency: high`, TTL = Klingeldauer) `{type:"incoming_call", call_id, reason, expires_at}`.
2. Die App zeigt den eingehenden Anruf über Core-Telecom und eine CallStyle-Benachrichtigung im Vollbild, mit Klingelton.
3. Annehmen: Die App ruft `POST /api/v1/calls/{id}/accept` auf und öffnet den WebSocket. Zustand `active`. Ablehnen: `POST …/decline` → das Tool gibt `declined` zurück.
4. Der Server erzeugt die TTS-Ausgabe für `opening` satzweise im Streaming und schickt sie, dann folgt Zuhören.
5. Zuhören: Die VAD erkennt Sprache. Nach dem Ende eines Redebeitrags (Stille ≥ 700 ms, einstellbar) läuft STT über den ganzen Abschnitt, und das Tool gibt `user_said` zurück. Danach schickt der Server `state: thinking`, und die App spielt einen leisen Hinweiston in Schleife.
6. `say`: TTS, dann wieder zuhören (siehe 5).
7. **Dazwischenreden:** Erkennt die VAD Sprache, während TTS läuft, sendet der Server `stop_playback`, bricht die TTS ab und nimmt den neuen Beitrag auf. Die App meldet laufend `playback_progress`. Daraus leitet der Server über die Satz- und Zeitgrenzen `heard_until` ab und setzt `interrupted: true`. Dazwischenreden lässt sich in den Einstellungen abschalten (Schutz vor Echo).
8. Ende durch `hang_up` oder durch Auflegen am Handy. Das Transkript wird gespeichert (abschaltbar), Audio nie.

Der Anruf-Manager (`internal/call`) ist eine explizite Zustandsmaschine: `ringing → active(speaking|listening|thinking) → ended(reason)`. Alle Zustandswechsel gehen als Ereignisse an den SSE-Bus für das Frontend.

## 4. Server (Go)

**Bibliotheken**
- HTTP: `net/http` aus der Standardbibliothek (Routing von Go 1.22+), WebSocket: `github.com/coder/websocket`
- MCP: `github.com/modelcontextprotocol/go-sdk/mcp`
- Datenbank: `modernc.org/sqlite` mit `database/sql`, Migrationen eingebettet
- Audio: `gopkg.in/hraban/opus.v2` (cgo, libopus) und ein Resampler (`github.com/zaf/resample` mit soxr oder ein eigener windowed-sinc)
- Sprache: `github.com/k2-fsa/sherpa-onnx-go` (cgo, liefert fertige Bibliotheken für linux amd64/arm64 mit)
- Push: **nur UnifiedPush**, und zwar als Web Push nach RFC 8291 (aes128gcm) mit VAPID über `github.com/SherClockHolmes/webpush-go`. Der Server erzeugt beim ersten Start ein VAPID-Schlüsselpaar in `/data` und gibt den öffentlichen Schlüssel bei der Registrierung an die App. Die Nutzdaten sind Ende-zu-Ende verschlüsselt, der Verteiler (z. B. ein ntfy-Server) sieht nichts. Nachrichtentypen: `incoming_call`, `cancel_call`, `test`.
- Konfiguration: Umgebungsvariablen und Werte aus der Datenbank (Frontend-Einstellungen)

**Sprache: eine Schnittstelle, mehrere Umsetzungen**
```go
type STT interface { Transcribe(ctx, pcm []float32, sampleRate int) (string, error) }
type TTS interface { Synthesize(ctx, text string) (<-chan AudioChunk, error) } // Streaming
type VAD interface { Feed(pcm []float32) []VADEvent }                          // SpeechStart/SpeechEnd
```
- Standard-STT: sherpa-onnx mit **Parakeet Ultra** (`sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8`, Nachtraining von Moondream auf Basis von Parakeet-TDT 0.6B v3, kann Deutsch, läuft auf CPU). Parakeet-TDT v3 bleibt als Alternative im Katalog.
- Standard-VAD: sherpa-onnx mit **Silero VAD**
- Standard-TTS: sherpa-onnx mit **Piper `de_DE-thorsten-medium`** (VITS)
- Externe Alternative für beides: OpenAI-kompatibles HTTP (`/v1/audio/transcriptions`, `/v1/audio/speech`), konfigurierbare Basis-URL und Key
- Satzweises TTS: Der Text wird an Satzenden geteilt, der erste Satz wird sofort erzeugt und gestreamt.

**Audio-Pipeline**
- Vom Handy: Opus 48 kHz mono, 20 ms → dekodiert direkt mit 16 kHz (libopus kann das) → VAD → Puffer → STT
- Zum Handy: TTS (Piper 22,05 kHz) → Resampling auf 48 kHz → Opus, 20 ms
- Ersatzcodec im Protokoll: `pcm16` mit 16 kHz, für Tests und Fehlersuche

**Modellverwaltung** (`internal/models`): Kennt die Download-URLs aus den sherpa-onnx-Releases. Lädt beim ersten Start die Standardmodelle nach `/data/models`, prüft Prüfsummen und meldet den Fortschritt per SSE. Über das Frontend lassen sich weitere Stimmen und Modelle nachladen.

**Authentifizierung**
- Frontend: Admin-Passwort aus `CLAUDE_CALL_ADMIN_PASSWORD` → signiertes Session-Cookie (HttpOnly, SameSite=Strict)
- MCP: mehrere benannte Bearer-Tokens, im Frontend anlegen und widerrufen, gespeichert nur als Hash
- Handy: Das Koppeln erzeugt einen einmaligen Code (5 min gültig). Die App tauscht ihn gegen ein Geräte-Token ein, das in der Datenbank nur als Hash liegt.
- Begrenzung: maximal N Anrufe pro Stunde (einstellbar), Ruhezeiten (in dieser Zeit liefert `call_user` sofort `no_answer` mit Hinweis)
- MCP per **OAuth 2.1** (so verbindet sich Claude Code von selbst): `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`, Dynamic Client Registration (`/oauth/register`), `/oauth/authorize` (Login und Zustimmung im Frontend), `/oauth/token` (Authorization Code mit PKCE S256, rotierende Refresh-Tokens). `/mcp` antwortet ohne Token mit `401` und `WWW-Authenticate: Bearer resource_metadata=…`. Zusätzlich gehen statische Tokens aus dem Frontend (für Skripte und Tests).

**Ordnerstruktur**
```
cmd/claude-call/main.go        # Server
cmd/fakephone/main.go      # Test-Client: spielt WAV ein, speichert TTS als WAV, simuliert Annehmen/Ablehnen/Auflegen
internal/config
internal/store             # SQLite, Migrationen, Repositories
internal/auth
internal/api               # REST- und SSE-Handler, Middleware
internal/mcpserver         # Tool-Definitionen → call.Manager
internal/call              # Manager, Zustandsmaschine, Pipeline pro Anruf
internal/audio             # Opus, Resampling, Rahmenbildung
internal/speech            # Schnittstellen + sherpa/, openaicompat/
internal/push              # UnifiedPush / Web Push (VAPID, Verschlüsselung, Versand, Wiederholung)
internal/models            # Downloads, Verwaltung der Modelle
internal/events            # Bus für SSE-Ereignisse
web/                       # Next.js
android/                   # Kotlin-App
api/openapi.yaml           # Vertrag zwischen Server, Frontend und App
Dockerfile, docker-compose.yml
```

**Testanruf ohne Claude:** `POST /api/v1/devices/{id}/test-call` startet einen Anruf mit einem eingebauten Echo-Bot („Du hast gesagt: …“), der denselben Weg durch Manager und Pipeline nimmt. Damit lassen sich App und Audio ohne MCP testen.

## 5. Schnittstellen

**REST** (`api/openapi.yaml` gibt die Typen vor; das Frontend erzeugt sie mit `openapi-typescript`)

Frontend (Admin-Session):
- `POST /api/v1/auth/login`, `POST /api/v1/auth/logout`, `GET /api/v1/status`
- `GET|PUT /api/v1/settings`
- `POST /api/v1/pairing` → `{code, qr_payload, expires_at}`
- `GET /api/v1/devices`, `DELETE /api/v1/devices/{id}`, `POST /api/v1/devices/{id}/test-call`
- `GET /api/v1/calls`, `GET /api/v1/calls/{id}` (mit Transkript), `POST /api/v1/calls/{id}/hangup`
- `GET|POST /api/v1/mcp-tokens`, `DELETE /api/v1/mcp-tokens/{id}`
- `GET /api/v1/models`, `POST /api/v1/models/{id}/download`, `POST /api/v1/tts/preview` → audio/wav
- `POST /api/v1/devices/{id}/test-push`
- `GET /api/v1/events` (SSE: Anrufzustände, Live-Transkript, Download-Fortschritt)

App (Geräte-Token):
- `POST /api/v1/devices/register` (mit Kopplungscode) → `{device_id, device_token}`
- `GET /api/v1/push/vapid-key` → öffentlicher VAPID-Schlüssel
- `PUT /api/v1/devices/me/push` → `{endpoint, p256dh, auth}` (vom UnifiedPush-Connector; ein neuer Endpunkt überschreibt den alten, `410 Gone` beim Versand markiert das Gerät als „Push kaputt“)
- `POST /api/v1/calls/{id}/accept|decline|hangup`
- `GET /api/v1/calls/{id}/audio` (WebSocket)
- `POST /api/v1/devices/me/test-push`, `POST /api/v1/devices/me/test-call` (Echo-Bot)
- `GET /api/v1/devices/me/calls?limit&offset`, `GET /api/v1/devices/me/calls/active`, `GET /api/v1/devices/me/calls/{id}` (nur eigene Anrufe, mit Transkript)

**WebSocket-Protokoll** (Binärrahmen = Audio im ausgehandelten Codec, Textrahmen = JSON)
- App → Server: `{"t":"hello","codec":"opus","rate":48000}`, `{"t":"mute","on":true}`, `{"t":"playback_progress","utt":"u3","ms":1840}`, `{"t":"hangup"}`
- Server → App: `{"t":"state","s":"speaking|listening|thinking"}`, `{"t":"transcript","role":"user|assistant","text":"…","final":true}`, `{"t":"utt_start","utt":"u3"}`, `{"t":"utt_end","utt":"u3"}`, `{"t":"stop_playback"}`, `{"t":"bye","reason":"…"}`
- Ping/Pong alle 10 s. Bricht die Verbindung ab, darf die App 15 s lang neu verbinden, danach endet der Anruf.

**QR-Code zum Koppeln:** `claudecall://pair?url=<PUBLIC_URL>&code=<code>`

## 6. Frontend (Next.js)

- Next.js mit App Router, TypeScript, `output: "export"` (statisch), Tailwind, shadcn/ui, TanStack Query, `openapi-fetch` mit erzeugten Typen
- In der Entwicklung leitet `next dev` per Rewrite an Go auf :8080 weiter. Im Container liefert Go die Dateien aus `web/out` aus.
- Statischer Export kennt keine dynamischen Pfade, deshalb Detailseiten mit Query-Parametern: `/calls/view?id=…`

Seiten:
- `/login`
- `/`: Übersicht mit Status (Modelle geladen, Push eingerichtet, öffentliche URL erreichbar), laufender Anruf mit Live-Transkript und „Auflegen“, letzte Anrufe, Knopf „Testanruf“
- `/devices`: Liste der Geräte, „Gerät koppeln“ mit QR-Code (`qrcode.react`) und Countdown, Entfernen, Testanruf
- `/calls`, `/calls/view?id=`: Anrufliste und Transkript im Chat-Stil
- `/settings`:
  - Sprache: STT/TTS-Umsetzung (sherpa oder OpenAI-kompatibel), Modell, Stimme mit „Probehören“, Sprechtempo
  - Anruf: Klingeldauer, Stille-Schwelle, Dazwischenreden an/aus, Ruhezeiten, Anruflimit, Transkripte speichern
  - Push: Pro Gerät der UnifiedPush-Status (Verteiler, Endpunkt-Host, letzter erfolgreicher Push), Knopf „Test-Push“, öffentlicher VAPID-Schlüssel
  - Server: öffentliche URL
- `/models`: verfügbare und installierte Modelle, Download mit Fortschrittsanzeige
- `/mcp`: Tokens verwalten und Befehle zum Kopieren, z. B. `claude mcp add --transport http claude-call <PUBLIC_URL>/mcp --header "Authorization: Bearer <token>"`, plus Hinweis für Claude Desktop

## 7. Android-App (Kotlin)

- Kotlin, Jetpack Compose, Material 3; minSdk 29 (Android 10, nötig für den Opus-Encoder in MediaCodec), targetSdk aktuell
- Netzwerk: OkHttp (REST und WebSocket), kotlinx.serialization; Einstellungen in DataStore; Geräte-Token verschlüsselt mit einem Android-Keystore-Schlüssel
- Push: **nur UnifiedPush** über `org.unifiedpush.android:connector` (Version 3 mit Web Push, VAPID-Schlüssel vom Server). Keine Firebase-Abhängigkeit. Beim Koppeln wählt die App einen installierten Verteiler aus (z. B. ntfy). Ist keiner installiert, erklärt die App das und verlinkt ntfy. Die App weist darauf hin, dass die Akku-Optimierung für den Verteiler und für sich selbst ausgeschaltet sein muss, sonst kommen Anrufe im Doze-Modus zu spät. Bei `incoming_call` setzt der Push-Empfänger direkt die Vollbild-Benachrichtigung ab, bei `cancel_call` entfernt er sie.
- Anruf: `androidx.core:core-telecom` (`CallsManager`, selbstverwalteter VoIP-Anruf). Eingehend: Benachrichtigung mit `CallStyle.forIncomingCall` und `fullScreenIntent`. Während des Anrufs läuft ein Vordergrunddienst vom Typ `phoneCall|microphone`.
- Berechtigungen: `RECORD_AUDIO`, `POST_NOTIFICATIONS`, `USE_FULL_SCREEN_INTENT` (ab Android 14 prüfen und bei Bedarf in die Einstellungen schicken), `MANAGE_OWN_CALLS`, `FOREGROUND_SERVICE_PHONE_CALL`, `FOREGROUND_SERVICE_MICROPHONE`
- Audio: `AudioRecord` mit `VOICE_COMMUNICATION` (Echo-Unterdrückung über `AcousticEchoCanceler` und `NoiseSuppressor`, wo vorhanden), `AudioTrack` mit `USAGE_VOICE_COMMUNICATION`, Opus über MediaCodec in beide Richtungen, Jitter-Puffer etwa 60 ms. Lautsprecher und Bluetooth über die Audio-Endpunkte von Core-Telecom.
- QR-Scanner: `zxing-android-embedded` (funktioniert ohne Google-Dienste) plus manuelle Eingabe von URL und Code

Bildschirme:
- Koppeln
- Start: Verbindungsstatus zum Server, Push-Status, „Testanruf anfordern“
- Eingehender Anruf: Vollbild mit `reason`, Annehmen/Ablehnen
- Laufender Anruf: Live-Transkript, Statusanzeige (hört zu, denkt nach, spricht), Stumm, Lautsprecher, Auflegen
- Anrufliste (vom Server)
- Einstellungen: Server, UnifiedPush-Verteiler wechseln, Klingelton, Gerät entkoppeln

Ordner: `android/app/src/main/java/.../{data,net,push,telecom,audio,ui}`

## 8. Docker

- `Dockerfile` in mehreren Stufen:
  1. `node:26` → `web/` bauen → `web/out`
  2. `golang:1.27-bookworm` mit `libopus-dev` → `CGO_ENABLED=1` bauen, `web/out` einbetten
  3. `debian:bookworm-slim` mit `libopus0`, `ca-certificates` und den sherpa-onnx-Bibliotheken aus dem Go-Modul (`LD_LIBRARY_PATH`); Benutzer ohne Root-Rechte; `VOLUME /data`; `EXPOSE 8080`; Healthcheck auf `/api/v1/health`
- Images für amd64 und arm64
- Umgebungsvariablen: `CLAUDE_CALL_ADMIN_PASSWORD`, `CLAUDE_CALL_PUBLIC_URL`, `CLAUDE_CALL_DATA_DIR=/data`
- `docker-compose.yml` mit einem Dienst, einem Volume und einem Port, dazu auskommentierte Beispiele für einen eigenen ntfy-Server (`binwiederhier/ntfy`) als UnifiedPush-Verteiler und für einen Cloudflare Tunnel

## 9. Grenzen und offene Punkte

- **Push:** nur UnifiedPush. Firebase/FCM wird nicht verwendet. Die App braucht einen installierten Verteiler (ntfy empfohlen, wahlweise mit ntfy.sh oder eigenem ntfy-Server).
- **MCP-Anbindung:** Ziel ist Claude Code, per OAuth oder mit statischem Bearer-Token.
- **Antwortzeit:** Pro Runde etwa 3–6 s, weil Claudes Denkzeit im Client dazukommt. Ein eigenständiger Modus (der Container führt das Gespräch über die Anthropic-API mit Streaming) wäre eine spätere Erweiterung und ist hier nicht enthalten.
- Nur Android, kein iOS.

## 10. Woran ich „fertig“ messe

- `go test ./...` läuft durch. Der Anruf-Manager hat Tests für alle Zustandswechsel und Timeouts, mit Fake-STT, Fake-TTS und Fake-Push.
- `cmd/fakephone` führt gegen den laufenden Container ein Gespräch über mehrere Runden, gesteuert von einem MCP-Client im Test.
- Das Frontend baut ohne Typfehler. Koppeln, Testanruf, Einstellungen und Probehören funktionieren im Browser.
- Die App läuft im Emulator: Sie koppelt sich, ein eingehender Anruf erscheint im Vollbild, und ein Testanruf mit Echo-Bot klappt.
- Ein echter Durchlauf: Claude Code mit `claude-call` als MCP-Server ruft `call_user` auf, das Handy klingelt, ein Gespräch über mehrere Runden folgt, `hang_up`, und das Transkript erscheint im Frontend.
