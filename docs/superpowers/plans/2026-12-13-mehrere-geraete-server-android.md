# Mehrere Geräte: Server und Android – Umsetzungsplan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Ziel:** Ein Anruf klingelt gleichzeitig auf allen Handys und auf aktiven Desktops. Wer zuerst annimmt, hat ihn, alle anderen bekommen eine Absage.

**Architektur:** Ein `Call` bekommt statt eines festen Geräts eine Menge von Zielgeräten und erst beim Annehmen ein Gerät (`answeredBy`), geschützt durch das bestehende `Call.mu`. Desktops verbinden sich über ein neues Event-WebSocket. Ein neues Paket `devicehub` hält diese Verbindungen und die Aktivität der Desktops. Der `call.Manager` spricht den Hub über ein schmales Interface an.

**Technik:** Go 1.27, `github.com/coder/websocket`, SQLite (`modernc.org/sqlite`), Next.js (Weboberfläche), Kotlin (Android).

**Spec:** `docs/superpowers/specs/2026-12-13-desktop-app-design.md`, Abschnitte „Lücken und Abweichungen“, „Server“ und „Android“. Schritt 2 im „Ablauf“.

## Globale Vorgaben

- Gerätearten: genau `android` und `desktop`. Ohne Angabe gilt `android`.
- Event-WebSocket: `GET /api/v1/devices/me/events`, Token nur im Header `Authorization: Bearer …`, kein `?token=`.
- Handshake: `{"t":"hello","protocol":1,"client_version":"…"}`. Unbekannte Version wird mit Code `4001` geschlossen, fehlendes `hello` nach 10 s mit `1008`.
- Ping alle 20 s, Pong-Timeout 10 s.
- Aktivitätsmeldung: `{"t":"presence","active":bool,"dnd":bool}`.
- Events: `{"t":"call.ringing","call_id","reason","expires_at"}` und `{"t":"call.cancelled","call_id","why"}`.
- `why` ist genau `answered_elsewhere | declined | caller_hung_up | timeout`. Derselbe Wert steht im Push `cancel_call` im Feld `reason`.
- Annehmen durch ein zweites Gerät: HTTP `409`. Anruf schon beendet: `410`.
- „Besetzt“ gilt für den ganzen Server.
- Bestehende `end_reason`-Werte bleiben unverändert.
- Commit-Nachrichten auf Deutsch, im Stil der bisherigen Commits, ohne KI-Hinweis.

## Review-Fokus

1. **Ein Gerät nimmt an, und das Audio verbindet sich zuerst.** Android verbindet das Audio auch, wenn der Accept-Request scheitert. Das Verbinden des Audios muss deshalb genauso exklusiv sein wie `accept`. Test: `TestAudioOfSecondDeviceIsRefused` in Task 5.
2. **Ein Desktop verbindet sich während des Klingelns neu**, etwa nach einem WLAN-Wechsel. Er muss `call.ringing` erneut bekommen und nicht doppelt in den Zielen landen. Test: `TestDesktopReconnectGetsRingingAgain` in Task 4.
3. **Ein Gerät wird entfernt, während es das einzige Ziel ist.** Der Anruf darf nicht bis zum Timeout weiterklingeln. Test: `TestRemovingLastTargetEndsCall` in Task 4.
4. **Claude legt während des Klingelns auf** (der MCP-Kontext wird abgebrochen). Alle Geräte bekommen `caller_hung_up`, und keines zeigt „verpasst“. Test: `TestCallerHangupCancelsWithCallerHungUp` in Task 3.
5. **Alte Android-Version ohne `kind`.** Die Kopplung ohne `kind` muss weiter funktionieren und `android` ergeben. Test: `TestRegisterWithoutKindIsAndroid` in Task 5.

---

### Task 1: Datenbank – Geräteart und annehmendes Gerät

**Dateien:**
- Ändern: `internal/store/store.go` (Migration 2), `internal/store/devices.go`, `internal/store/calls.go`
- Test: `internal/store/store_test.go` (neu)

**Schnittstellen:**
- Erzeugt:
  - `const KindAndroid = "android"`, `const KindDesktop = "desktop"`
  - `Device.Kind string` mit JSON-Feld `kind`
  - `func (s *Store) RegisterDevice(ctx context.Context, code, name, kind string) (*Device, string, error)`. Ein leerer `kind` wird `android`. Der Standardname ist „Android“ oder „Desktop“.
  - `func (s *Store) MarkCallAnswered(ctx context.Context, id, deviceID string) error`
  - `CallRecord.AnsweredBy string` (JSON `answered_by,omitempty`) und `CallRecord.AnsweredByName string` (JSON `answered_by_name,omitempty`). `DeviceID` und `DeviceName` bleiben und bedeuten „Zielgerät, falls der Anruf an ein bestimmtes Gerät ging“.
  - `ListCallsForDevice` entfällt, Aufrufer nutzen `ListCalls`.

- [ ] **Schritt 1: Fehlschlagende Tests schreiben** in `internal/store/store_test.go`:
  - `TestRegisterDeviceKind`: Koppeln mit `"desktop"` ergibt `Kind == "desktop"` und `Name == "Desktop"`, wenn kein Name übergeben wird. Koppeln mit `""` ergibt `"android"`.
  - `TestCallAnsweredBy`: Ein Anruf mit `DeviceID: ""` wird eingefügt. Nach `MarkCallAnswered(ctx, id, dev.ID)` liefert `GetCall` `AnsweredBy == dev.ID`, `AnsweredByName == dev.Name` und `Status == "active"`.
  - `TestMigrationKeepsExistingDevices`: Eine Datenbank nur mit Migration 1 anlegen (den ersten Eintrag aus `migrations` direkt ausführen und `schema_version` auf 1 setzen), ein Gerät per SQL einfügen und erneut mit `Open` öffnen. Das Gerät hat dann `Kind == "android"`.
- [ ] **Schritt 2:** `go test ./internal/store/` → schlägt beim Kompilieren fehl.
- [ ] **Schritt 3: Umsetzen.** Zweiter Eintrag in `migrations`:
  ```sql
  ALTER TABLE devices ADD COLUMN kind TEXT NOT NULL DEFAULT 'android';
  ALTER TABLE calls ADD COLUMN answered_by TEXT;
  ```
  `deviceCols` und `scanDevice` um `kind` erweitern. `callCols` um `COALESCE(c.answered_by,'')` und `COALESCE(a.name,'')` aus einem zweiten `LEFT JOIN devices a ON a.id = c.answered_by` erweitern, in `GetCall` und `ListCalls`.
- [ ] **Schritt 4: Aufrufer anpassen, damit alles kompiliert.**
  - `RegisterDevice` in `internal/api/device.go` und `internal/call/call_test.go`: vorerst mit `store.KindAndroid` aufrufen.
  - `MarkCallAnswered` in `call.Accept`: vorerst `c.DeviceID`.
  - `handleDeviceListCalls`: `ListCalls`.
  - `TestDeviceCannotSeeOtherDevicesCalls` wird zu `TestDeviceSeesAllCalls`: Der fremde Anruf ist jetzt sichtbar (`200`, `Total == 1`), ohne Token bleibt es `401`.
- [ ] **Schritt 5:** `go test ./...` → alles grün.
- [ ] **Schritt 6: Commit** `Datenbank: Geräteart und annehmendes Gerät`

### Task 2: Paket `devicehub` – Event-Verbindungen und Aktivität

**Dateien:**
- Neu: `internal/devicehub/hub.go`, `internal/devicehub/hub_test.go`
- Ändern: `internal/call/manager.go` (nur die Typen unten)

**Schnittstellen:**
- Erzeugt in `internal/call/manager.go`:
  ```go
  type DesktopState struct{ Connected, Active, DND bool }
  type Desktops interface {
      State(deviceID string) DesktopState
      Send(deviceID string, v any) bool // false, wenn nicht verbunden oder der Versand scheitert
  }
  ```
- Erzeugt in `internal/devicehub`:
  ```go
  type Conn interface {
      SendJSON(v any) error
      Close(code int, reason string)
  }
  func New() *Hub
  func (h *Hub) Attach(deviceID string, c Conn) (detach func()) // schließt eine vorherige Verbindung mit 4000 "replaced"
  func (h *Hub) SetPresence(deviceID string, active, dnd bool)
  func (h *Hub) State(deviceID string) call.DesktopState
  func (h *Hub) Send(deviceID string, v any) bool
  func (h *Hub) Kick(deviceID string, code int, reason string)
  const CloseReplaced = 4000; const CloseBadProtocol = 4001; const CloseRemoved = 4003
  ```
  `detach` entfernt nur die eigene Verbindung, nicht eine neuere. Aktivität gehört zur Verbindung: Nach `detach` ist `State` `{false,false,false}`. Eine neue Verbindung startet mit `Active: false`.

- [ ] **Schritt 1: Fehlschlagende Tests** mit einer Fake-`Conn`, die Nachrichten und Close-Codes aufzeichnet:
  - `TestAttachReplacesOldConnection`: Die zweite `Attach` schließt die erste mit `4000`. Das `detach` der ersten lässt die zweite verbunden.
  - `TestPresence`: Nach `Attach` ist `Connected` true und `Active` false. Nach `SetPresence(id, true, false)` ist `Active` true. Nach `detach` ist alles false.
  - `TestSendToUnknownDeviceIsFalse`
  - `TestKickClosesWithCode`: `Kick(id, CloseRemoved, "removed")` schließt mit `4003`, danach ist `Connected` false.
- [ ] **Schritt 2:** `go test ./internal/devicehub/` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen** mit einer Map unter einem Mutex. `Send` hält den Mutex nicht während `SendJSON`.
- [ ] **Schritt 4:** `go test ./internal/devicehub/` → grün.
- [ ] **Schritt 5: Commit** `devicehub: Event-Verbindungen und Aktivität der Desktops`

### Task 3: Anruf mit mehreren Zielen – Klingeln, Annehmen, Absagen

**Dateien:**
- Ändern: `internal/call/call.go`, `internal/call/manager.go`, `internal/call/media.go`, `internal/call/call_test.go`
- Ändern, damit es kompiliert: `internal/app/app.go`, `internal/api/device.go`, `internal/api/admin.go`, `internal/api/device_test.go`

**Schnittstellen:**
- Verbraucht: `Desktops`, `DesktopState` (Task 2), `store.Kind*`, `MarkCallAnswered(ctx, id, deviceID)` (Task 1).
- Erzeugt:
  - `func NewManager(st *store.Store, v Voice, p Pusher, d Desktops, bus *events.Bus, s *config.SettingsStore, log *slog.Logger) *Manager`
  - `var ErrAnsweredElsewhere = errors.New("Anruf wurde auf einem anderen Gerät angenommen")`
  - `var ErrNotRinging = errors.New("Anruf klingelt nicht mehr")`
  - `func (c *Call) AcceptBy(deviceID string) error`: `nil` für das erste Gerät und für eine Wiederholung durch dasselbe Gerät, `ErrAnsweredElsewhere` für ein anderes, `ErrCallNotActive` nach dem Ende. Ein Gerät, das kein Ziel ist, bekommt `ErrNotFound`.
  - `func (c *Call) DeclineBy(deviceID string) error`: `ErrNotRinging`, wenn der Anruf nicht mehr klingelt.
  - `func (c *Call) Involves(deviceID string) bool`: Das Gerät ist Ziel oder hat angenommen.
  - `func (c *Call) AnsweredBy() string`
  - `func (c *Call) Attach(tr Transport, codec, deviceID string) (*Media, error)` ruft zuerst `AcceptBy` auf.
  - `Snapshot`: `DeviceID`/`DeviceName` entfallen. Neu sind `RingingOn []string` (JSON `ringing_on`, Namen der Ziele, solange es klingelt), `AnsweredBy` (JSON `answered_by,omitempty`) und `AnsweredByName` (JSON `answered_by_name,omitempty`).
  - `Call.DeviceID`/`Call.DeviceName` entfallen. `Call.TargetID string` ist das feste Zielgerät oder leer.
  - `Accept()` und `Decline()` ohne Gerät entfallen.

**Regeln, die die Tests festlegen:**
- Ziele beim Start (`pickTargets(ctx, hint string) ([]*store.Device, error)`):
  - Mit `hint` (ID oder Name, ohne Groß-/Kleinschreibung) nur dieses Gerät. Ein Android-Gerät braucht einen Push-Endpunkt und `push_status != "gone"`. Ein Desktop muss verbunden sein. Sonst gibt es den bestehenden Fehler „nicht gefunden“.
  - Ohne `hint`: alle Android-Geräte mit Push, dazu Desktops mit `Connected && Active && !DND`. Gibt es kein Android-Ziel, kommen alle Desktops mit `Connected && !DND` dazu.
  - Keine Ziele: `ErrNoDevice`.
- Besetzt: Läuft irgendein Anruf, bekommt `Start` `ErrBusy`. `byDevice` entfällt.
- Klingeln: Android bekommt den Push `incoming_call` wie bisher, Desktops `call.ringing` über `Desktops.Send` mit `expires_at` = Start + Klingel-Timeout (RFC 3339, UTC). Scheitert ein Push oder ein `Send`, fällt nur dieses Ziel weg. Ist am Ende keines übrig: `end("push_failed")` und Fehler wie bisher. Pushes gehen parallel raus.
- Absagen: `cancelWhy(endReason string) string` bildet `declined` auf `declined`, `no_answer` auf `timeout` und alles andere auf `caller_hung_up` ab. Beim Annehmen bekommen alle anderen Ziele `answered_elsewhere`, beim Ende aus dem Klingeln heraus alle Ziele außer dem auslösenden Gerät `cancelWhy(reason)`. Android als Push `cancel_call` mit `Reason = why` (TTL 60 s, dringend), Desktops als `call.cancelled`.

- [ ] **Schritt 1: Test-Harness erweitern.**
  - `fakePusher` zeichnet zusätzlich die Geräte-ID je Nachricht auf (`to []string` parallel zu `msgs`). Mit `fail map[string]error` kann ein Push an ein Gerät scheitern.
  - Neuer `fakeDesktops` mit `states map[string]DesktopState` und aufgezeichneten Nachrichten je Gerät.
  - `newHarness` übergibt `fakeDesktops`.
  - Neu ist `h.addDevice(name, kind string, withPush bool) *store.Device`.
  - In `h.start` wird `c.Attach(tr, CodecPCM16, h.dev.ID)` aufgerufen.
- [ ] **Schritt 2: Fehlschlagende Tests schreiben:**
  - `TestRingsAllPhonesAndActiveDesktops`: zwei Handys mit Push, ein aktiver Desktop, ein inaktiver Desktop. Beide Handys bekommen `incoming_call`, der aktive Desktop bekommt `call.ringing`, der inaktive nichts. `Snapshot().RingingOn` hat 3 Namen.
  - `TestInactiveDesktopRingsWhenNoPhone`: keine Android-Geräte, ein verbundener inaktiver Desktop → klingelt. Ein zweiter Desktop mit `DND` klingelt nicht.
  - `TestDNDDesktopNeverRings`: einziges Gerät ist ein Desktop mit `DND` → `ErrNoDevice`.
  - `TestHintRingsOnlyThatDevice`: zwei Handys, `StartOptions{Device: "phone2"}` → nur `phone2` bekommt einen Push.
  - `TestConcurrentAcceptExactlyOneWins`: zwei Handys, 20 Goroutinen rufen abwechselnd `AcceptBy` für beide auf. Alle Aufrufe für das gewinnende Gerät liefern `nil`, alle für das andere `ErrAnsweredElsewhere`. Das andere bekommt genau einen `cancel_call` mit `Reason == "answered_elsewhere"`. `GetCall` liefert `AnsweredBy` = Gewinner. Mit `go test -race` laufen lassen.
  - `TestDeclineEndsEverywhere`: Handy 1, Handy 2 und aktiver Desktop. `DeclineBy(handy1)` → `WaitAnswered == "declined"`, Handy 2 bekommt `cancel_call`/`declined`, der Desktop `call.cancelled`/`declined`, Handy 1 keinen `cancel_call`.
  - `TestRingTimeoutCancelsWithTimeout`: `RingTimeoutSec = 1` (wie `TestBusyAndNoAnswer`), zwei Ziele → beide bekommen `timeout`, `WaitAnswered == "no_answer"`.
  - `TestCallerHangupCancelsWithCallerHungUp`: Während es klingelt, `AdminHangup()` → alle Ziele bekommen `caller_hung_up`.
  - `TestPushFailureToOneDeviceKeepsRinging`: Handy 1 schlägt fehl, Handy 2 nicht → `Start` ohne Fehler, `RingingOn` nur Handy 2. Schlagen beide fehl → Fehler und `end_reason == "push_failed"`.
  - `TestBusyIsGlobal`: Klingelt ein Anruf auf Handy 1, bekommt `Start` mit `Device: "phone2"` `ErrBusy`.
  - `TestAttachBySecondDeviceIsRefused`: Handy 1 nimmt an, `Attach(tr, CodecPCM16, handy2)` → `ErrAnsweredElsewhere`.
  - `TestBusyAndNoAnswer` bleibt unverändert und grün.
- [ ] **Schritt 3:** `go test ./internal/call/` → schlägt fehl.
- [ ] **Schritt 4: Umsetzen.**
  - `Call` bekommt `targets map[string]*store.Device` und `answeredBy *store.Device` unter `mu`.
  - `AcceptBy` setzt Status, `answeredBy` und `answeredAt` in einem kritischen Abschnitt und schreibt danach `MarkCallAnswered(ctx, id, deviceID)`. Die Absagen verschickt es nach dem Freigeben des Mutex.
  - `end(reason)` wird zu `endFrom(reason, originDeviceID string)`. `end(reason)` ruft `endFrom(reason, "")` auf.
  - `Snapshot` berechnet `RingingOn` aus `targets`, sortiert nach Namen.
  - `InsertCall` schreibt `DeviceID = TargetID`.
- [ ] **Schritt 5: Aufrufer anpassen, damit alles kompiliert.**
  - `app.go`: `devicehub.New()` erzeugen und an `NewManager` übergeben, zusätzlich als `Deps.Hub *devicehub.Hub`.
  - `api/device.go`:
    - `deviceCall` prüft `c.Involves(d.ID)`.
    - Accept nutzt `AcceptBy`: `ErrAnsweredElsewhere` → `409` mit dem Fehlertext, `ErrCallNotActive` → `410`.
    - Decline nutzt `DeclineBy`: `ErrNotRinging` → `409`.
    - `handleAudio` übergibt `d.ID` an `Attach`.
  - `device_test.go`: `NewManager` mit `devicehub.New()` aufrufen.
- [ ] **Schritt 6:** `go test -race ./...` → alles grün, auch `internal/e2e`.
- [ ] **Schritt 7: Commit** `Anruf klingelt auf mehreren Geräten, wer zuerst annimmt, hat ihn`

### Task 4: Desktops kommen beim Klingeln dazu, Geräte werden entfernt

**Dateien:**
- Ändern: `internal/call/manager.go`, `internal/call/call.go`, `internal/call/call_test.go`

**Schnittstellen:**
- Erzeugt:
  - `func (m *Manager) DesktopChanged(ctx context.Context, deviceID string)`: Klingelt ein Anruf ohne `TargetID` und ist das Gerät ein verbundener Desktop ohne `DND`, der aktiv ist (oder es gibt kein Android-Ziel), dann wird er Ziel und bekommt `call.ringing`. Ist er schon Ziel, bekommt er `call.ringing` erneut (Neuverbindung). Wird ein Ziel inaktiv, bleibt es Ziel.
  - `func (m *Manager) DeviceRemoved(deviceID string)`: Hat das Gerät angenommen, `end("admin_hung_up")`. Ist es Ziel, fällt es weg. Ist danach kein Ziel übrig, `end("no_answer")`.
  - `func (m *Manager) ActiveForDevice(deviceID string) (*Call, bool)` liefert den laufenden Anruf, wenn `Involves(deviceID)`.

- [ ] **Schritt 1: Fehlschlagende Tests:**
  - `TestDesktopBecomingActiveJoinsRinging`: Handy klingelt, Desktop verbunden und inaktiv. `states[desk] = {true,true,false}` setzen und `DesktopChanged` aufrufen → Desktop bekommt `call.ringing`, `RingingOn` enthält ihn. Ein zweiter Aufruf fügt ihn nicht doppelt hinzu.
  - `TestDesktopReconnectGetsRingingAgain`: Der Desktop ist Ziel. `DesktopChanged` nach einer Neuverbindung → zweites `call.ringing` mit derselben `call_id`. `RingingOn` hat ihn einmal.
  - `TestDesktopChangedWhileActiveDoesNothing`: Der Anruf ist angenommen → keine Nachricht.
  - `TestRemovingLastTargetEndsCall`: einziges Ziel entfernt → `WaitAnswered == "no_answer"`.
  - `TestRemovingAnsweringDeviceHangsUp`: → `EndReason() == "admin_hung_up"`.
- [ ] **Schritt 2:** `go test ./internal/call/` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4:** `go test -race ./internal/call/` → grün.
- [ ] **Schritt 5: Commit** `Desktops kommen beim Klingeln dazu, entfernte Geräte werden abgemeldet`

### Task 5: REST-API für Geräte

**Dateien:**
- Ändern: `internal/api/device.go`, `internal/api/admin.go`, `internal/api/device_test.go`, `internal/mcpserver/mcpserver.go`

**Schnittstellen:**
- Verbraucht: `AcceptBy`, `DeclineBy`, `Involves`, `AnsweredBy`, `DeviceRemoved`, `ActiveForDevice` (Tasks 3–4), `Hub.Kick`, `Hub.State` (Task 2), `RegisterDevice(…, kind)` (Task 1).
- Accept und Decline sind seit Task 3 umgestellt. Hier kommen ihre Tests dazu.
- Erzeugt:
  - `POST /api/v1/devices/register` nimmt `kind`. Ein unbekannter Wert ergibt `400` mit „Unbekannte Geräteart“. Die Antwort enthält `kind`.
  - Admin-Liste `GET /api/v1/devices`: jedes Gerät mit `kind`, dazu für Desktops `connected` und `active` aus `Hub.State`.
  - `DELETE /api/v1/devices/{id}` und `DELETE /api/v1/devices/me`: `Calls.DeviceRemoved(id)`, Gerät löschen, `Hub.Kick(id, devicehub.CloseRemoved, "removed")`.
  - Hangup: nur das annehmende Gerät, sonst `409`.
  - `handleAudio` ruft vor dem WebSocket-Upgrade `AcceptBy` auf und antwortet mit `409`/`410` als HTTP-Status.
  - Die MCP-Beschreibung von `device` lautet: `"Optional device name or id. Default: all phones and active desktops ring."`

- [ ] **Schritt 1: Fehlschlagende Tests** in `device_test.go`. Neu ist `e.pairSecond(kind string) (token string)`, das ein zweites Gerät koppelt, bei Android mit eigenem `pushInbox`.
  - `TestRegisterWithoutKindIsAndroid` und `TestRegisterUnknownKindIs400`.
  - `TestSecondAcceptGets409`: zwei Handys. Den Anruf mit `calls.Start(ctx, call.StartOptions{Source: "mcp"})` direkt starten, weil ein Testanruf nur ein Gerät klingelt. Dafür bekommt `deviceEnv` ein Feld `calls *call.Manager`. Handy 1 `accept` → `200`, Handy 2 `accept` → `409`. Handy 2 bekommt den Push `cancel_call` mit `reason == "answered_elsewhere"`.
  - `TestAudioOfSecondDeviceIsRefused`: Handy 1 hat angenommen. Handy 2 öffnet `…/audio` → Dial scheitert mit HTTP-Status `409`.
  - `TestHangupByOtherDeviceIs409`
  - `TestRevokedTokenIsRejected`: Gerät über `DELETE /api/v1/devices/me` entfernen, danach liefert `GET /api/v1/devices/me` `401`.
- [ ] **Schritt 2:** `go test ./internal/api/` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4:** `go test -race ./...` → grün.
- [ ] **Schritt 5: Commit** `Geräte-API: Geräteart, 409 beim Annehmen, Entfernen trennt sofort`

### Task 6: Event-WebSocket

**Dateien:**
- Neu: `internal/api/events_ws.go`, `internal/api/events_ws_test.go`
- Ändern: `internal/api/api.go` (Route)

**Schnittstellen:**
- Verbraucht: `Hub.Attach`, `Hub.SetPresence`, `devicehub.Close*` (Task 2), `Manager.DesktopChanged` (Task 4).
- Erzeugt: `GET /api/v1/devices/me/events`. Läuft über `requireDevice`, lehnt aber zusätzlich mit `401` ab, wenn der Header `Authorization` fehlt.

**Ablauf je Verbindung:**
1. Upgrade.
2. Innerhalb von 10 s `hello` lesen, sonst Close `1008` „expected hello“. `protocol != 1` → Close `4001` „unsupported protocol“.
3. `detach := Hub.Attach(d.ID, conn)`, `defer detach()` und danach `DesktopChanged`.
4. Ping-Schleife: `conn.Ping` alle 20 s mit 10 s Timeout. Scheitert der Ping, wird die Verbindung geschlossen.
5. Leseschleife: Bei `presence` folgen `SetPresence` und `DesktopChanged`. Unbekannte Nachrichten werden ignoriert.
6. Nach `detach` folgt `DesktopChanged` nicht, weil ein getrennter Desktop Ziel bleibt.

Der `Conn`-Adapter schreibt mit 5 s Timeout wie `wsTransport`.

- [ ] **Schritt 1: Fehlschlagende Tests** mit `websocket.Dial` und dem Header `Authorization` gegen den `httptest`-Server:
  - `TestEventsRequiresHeader`: `?token=` ohne Header → `401`.
  - `TestEventsRejectsUnknownProtocol`: `hello` mit `protocol: 2` → Close-Status `4001`.
  - `TestEventsRingsActiveDesktop`: Desktop koppeln (`kind: desktop`), verbinden, `hello`, `presence active=true`. Ein Anruf per `calls.Start` → Desktop liest `call.ringing` mit passender `call_id` und `expires_at`. Nimmt das Handy per REST an, liest der Desktop `call.cancelled` mit `why == "answered_elsewhere"`. Das deckt den Handtest „Annehmen auf dem Handy stoppt das Klingeln am Desktop“ automatisch ab.
  - `TestEventsInactiveDesktopJoinsLater`: Desktop inaktiv, Handy klingelt, Desktop schickt `presence active=true` → liest `call.ringing`.
  - `TestDesktopAcceptStopsPhone`: Desktop nimmt per REST an → das Handy bekommt den Push `cancel_call`/`answered_elsewhere`.
  - `TestRemovedDeviceIsDisconnected`: Admin löscht den Desktop → Close-Status `4003`, ein neuer Verbindungsversuch bekommt `401`.
  - Die Löschung im Test über `DELETE /api/v1/devices/me` mit dem Desktop-Token auslösen. `device_test.go` hat keine Admin-Sitzung, und beide Wege rufen dieselbe Abmeldung auf.
- [ ] **Schritt 2:** `go test ./internal/api/` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
- [ ] **Schritt 4:** `go test -race ./...` → grün.
- [ ] **Schritt 5: Commit** `Event-WebSocket für Desktops`

### Task 7: Weboberfläche – „Geräte“

**Dateien:**
- Ändern: `web/lib/types.ts`, `web/components/Shell.tsx`, `web/components/Line.tsx`, `web/app/(admin)/page.tsx`, `web/app/(admin)/devices/page.tsx`, `web/app/(admin)/calls/page.tsx`, `web/app/(admin)/calls/view/page.tsx`, `README.md`

**Was sich ändert:**
- `types.ts`:
  - `LiveCall` verliert `device_id`/`device_name` und bekommt `ringing_on: string[]`, `answered_by?: string` und `answered_by_name?: string`.
  - `CallRecord` bekommt `answered_by?` und `answered_by_name?`.
  - `Device` bekommt `kind: "android" | "desktop"`, `connected?: boolean` und `active?: boolean`.
- Navigation, Seitentitel und Startseite: „Handys“ wird „Geräte“. Einleitung der Geräteseite: „Die Geräte, die klingeln, wenn Claude anruft. Handys bekommen eine Push-Nachricht, Desktops klingeln, wenn du gerade daran arbeitest.“
- Geräteliste: Art als „Handy“ oder „Desktop“. Bei Desktops statt des Push-Status „verbunden, aktiv“, „verbunden, inaktiv“ oder „getrennt“.
- `Line.tsx`: Während es klingelt `Klingelt bei ${ringing_on.join(", ")}`, im Gespräch zusätzlich `answered_by_name`.
- Anrufliste und Detail: Statt `device_name` steht `answered_by_name` unter der Bezeichnung „Angenommen auf“, bei unbeantworteten Anrufen „–“.
- README: „Handys“ wird „Geräte“.

- [ ] **Schritt 1:** Änderungen umsetzen.
- [ ] **Schritt 2:** `cd web && npm run build` → ohne Typfehler.
- [ ] **Schritt 3:** Server mit `CLAUDE_CALL_ADMIN_PASSWORD=devpassword123` starten, im Browser „Geräte“ öffnen, ein Handy koppeln und einen Testanruf auslösen. Die Seite zeigt „Klingelt bei <Name>“.
- [ ] **Schritt 4: Commit** `Weboberfläche: Geräte statt Handys`

### Task 8: Android – Absagen ohne „verpasst“, 409, Geräteart

**Dateien:**
- Ändern: `android/app/src/main/java/io/github/johannso/claudecall/telecom/CallState.kt`, `…/telecom/CallController.kt`, `…/net/Protocol.kt`, `…/net/ApiClient.kt`
- Test: `android/app/src/test/java/io/github/johannso/claudecall/telecom/CallStateTest.kt` (neu), `…/net/ApiClientTest.kt`

**Schnittstellen:**
- Erzeugt in `CallState.kt`: `fun cancelIsMissed(reason: String): Boolean`. Wahr für `""`, `"no_answer"` und `"timeout"`, sonst falsch.
- `endReasonText` ergänzt:
  - `"timeout"` → „Nicht angenommen“
  - `"caller_hung_up"` → „Claude hat aufgelegt“
  - `"answered_elsewhere"` → „Auf anderem Gerät angenommen“ (ersetzt „Anderswo angenommen“)
- `RegisterRequest(val code: String, val name: String, val kind: String = "android")`

- [ ] **Schritt 1: Fehlschlagende Tests:**
  - `CallStateTest.cancelIsMissedOnlyForTimeouts`: `cancelIsMissed("timeout")` und `("no_answer")` und `("")` sind wahr. `("answered_elsewhere")`, `("declined")` und `("caller_hung_up")` sind falsch.
  - `CallStateTest.endReasonTexts`: `endReasonText("answered_elsewhere") == "Auf anderem Gerät angenommen"`, `endReasonText("caller_hung_up") == "Claude hat aufgelegt"`.
  - In `ApiClientTest`: Der Body von `register` enthält `"kind":"android"`. An bestehenden Tests in der Datei orientieren.
- [ ] **Schritt 2:** `cd android && ./gradlew --no-daemon :app:testDebugUnitTest` → schlägt fehl.
- [ ] **Schritt 3: Umsetzen.**
  - `CallController.onPush` bei `CancelCall`: `finish(p.reason.ifBlank { "no_answer" }, missed = cancelIsMissed(p.reason))`.
  - In `answerNow` wird `e.code == 409` zu `finish("answered_elsewhere")` ohne Audio.
- [ ] **Schritt 4:** `./gradlew --no-daemon :app:testDebugUnitTest :app:assembleDebug` → grün.
- [ ] **Schritt 5: Commit** `Android: Absage ohne verpasst, 409 beim Annehmen, Geräteart`

### Task 9: Abnahme von Schritt 2

- [ ] **Schritt 1:** `go test -race ./...` und `CLAUDE_CALL_TEST_MODELS=$PWD/data/models go test ./internal/e2e/`, falls die Modelle lokal da sind → grün.
- [ ] **Schritt 2:** Abgleich mit den Abnahmekriterien der Spec, Schritt 2. Jedes Kriterium hat einen Test:

  | Kriterium | Test |
  |---|---|
  | zwei nehmen gleichzeitig an, genau eines gewinnt | `TestConcurrentAcceptExactlyOneWins`, `TestSecondAcceptGets409` |
  | Ablehnen beendet überall | `TestDeclineEndsEverywhere` |
  | Klingel-Timeout | `TestRingTimeoutCancelsWithTimeout` |
  | inaktiver Desktop klingelt nicht, aktiv geworden klingelt er mit | `TestRingsAllPhonesAndActiveDesktops`, `TestEventsInactiveDesktopJoinsLater` |
  | widerrufenes Token abgewiesen, Event-WebSocket geschlossen | `TestRevokedTokenIsRejected`, `TestRemovedDeviceIsDisconnected` |
  | gescheiterter Push beendet den Anruf nicht | `TestPushFailureToOneDeviceKeepsRinging` |

- [ ] **Schritt 3: Handtest mit dem echten Handy.** Ein Desktop-Client existiert noch nicht. Den Desktop deshalb mit `websocat` nachbilden (`pacman -S websocat`):
  ```bash
  websocat -H "Authorization: Bearer $DESKTOP_TOKEN" ws://<server>/api/v1/devices/me/events
  # dann eintippen:
  {"t":"hello","protocol":1,"client_version":"manual"}
  {"t":"presence","active":true,"dnd":false}
  ```
  Das Desktop-Token kommt aus `curl -X POST …/api/v1/devices/register -d '{"code":"…","kind":"desktop"}'`. Einen Anruf aus Claude Code starten:
  - Annehmen auf dem Handy → in `websocat` erscheint `call.cancelled` mit `answered_elsewhere`.
  - Neuer Anruf, Annehmen per `curl -X POST …/calls/<id>/accept` mit dem Desktop-Token → das Handy hört auf zu klingeln und zeigt keine Verpasst-Meldung.
- [ ] **Schritt 4:** Den Handtest kurz im PR beschreiben.
