# Claude Call als Desktop-App

Stand: 13.12.2026

## Worum es geht

Claude Call klingelt bisher nur auf dem Android-Handy. Sitzt du am Rechner, sollst du den Anruf auch dort annehmen können: Ein Overlay oben rechts zeigt „Claude ruft an“, du nimmst mit Enter an und sprichst über Laptop-Mikrofon und -Lautsprecher mit Claude. Das Handy klingelt weiter wie bisher. Wer zuerst annimmt, hat den Anruf, bei den anderen Geräten hört das Klingeln auf.

Zielsystem ist dein Rechner: Arch/CachyOS mit Hyprland, Omarchy-Shell (Quickshell), PipeWire und gnome-keyring.

> **Nachtrag aus dem Bau:** Gebaut und von Hand geprüft wurde auf KDE Plasma mit KWin (Wayland, Layer-Shell), getestet in einer verschachtelten KWin-Sitzung. KDE Plasma ist damit Zielsystem neben Hyprland. Tray (StatusNotifierItem), gesperrter Bildschirm (`org.freedesktop.ScreenSaver`) und „Nicht stören“ (`org.freedesktop.Notifications`) nutzen, was Plasma anbietet.

## Ziele

- Desktop-App für Linux/Wayland mit Tray-Icon, Overlay für eingehende Anrufe, Anruffenster, Verlauf und Koppeln.
- Mehrere Geräte klingeln gleichzeitig. Annehmen ist eindeutig, Ablehnen beendet den Anruf überall.
- Gespräch am Laptop ohne hörbares Echo und ohne Einrichtung in PipeWire.
- Steuerung über Tastenkürzel in Hyprland (CLI über D-Bus).

## Nicht-Ziele

- Andere Desktops als Wayland mit `wlr-layer-shell` (Hyprland, KDE Plasma mit KWin), also kein X11 und kein GNOME als Ziel. Es darf dort laufen, wird aber nicht gezielt unterstützt.
- macOS und Windows.
- Mehrere Benutzer. Der Server ist und bleibt ein Ein-Personen-Dienst.
- Ein neues Audio-Transportprotokoll (etwa WebRTC oder QUIC). Der Desktop nutzt das Audio-WebSocket wie Android.

## Anti-Ziele

Daran wäre die App gescheitert, auch wenn sie technisch läuft:

- Der Desktop klingelt, während du nicht davor sitzt, und der Anruf gilt dann als „abgelehnt“ oder „verpasst“, obwohl das Handy ihn hätte annehmen können.
- Zwei Geräte nehmen denselben Anruf an, oder das Handy klingelt weiter, obwohl du schon am Desktop sprichst.
- Das Overlay stiehlt beim Tippen den Fokus so, dass ein zufälliges Enter den Anruf annimmt. Siehe „Offen für den Bau“.
- Claude hört sich selbst über die Laptop-Lautsprecher und antwortet auf sein eigenes Echo.

## Entscheidungen

- **Rune statt GPUI.** [github.com/anomalyco/rune](https://github.com/anomalyco/rune), öffentlich, MIT-Lizenz. Eingebunden als Git-Abhängigkeit mit festem Commit von `dev`, zum Start `d538fd2b95c5a71a66e140573a128b0529ec21d1` (13.12.2026). Für Mikrofon und Lautsprecher `cpal` und `opus`.
- **Der Desktop klingelt nur, wenn du aktiv bist.** Das Handy klingelt immer.
- **Echo-Unterdrückung macht die App selbst** mit `webrtc-audio-processing`.
- **Den Anrufverlauf speichert der Server.** Der Desktop hat keinen eigenen.
- **Ablehnen beendet den Anruf auf allen Geräten.** Claude bekommt `declined`.
- **Während es klingelt, gibt es nur Overlay und Klingelton, keine Benachrichtigung.** Eine Benachrichtigung kommt erst bei einem verpassten Anruf.

## Ansätze

| Ansatz | Vorteil | Nachteil | |
|---|---|---|---|
| **Rune** (Rust) | Tray, Layer-Shell-Overlay, Benachrichtigungen und PNG-Rendering ohne Bildschirm sind eingebaut. Eine Sprache für UI und Audio. | Unveröffentlicht, die API kann sich ändern. | **gewählt** |
| GTK4 mit `gtk4-layer-shell` (Rust) | Ausgereift, Layer-Shell erprobt. | Tray braucht eine eigene Implementierung über `ksni`. Kein PNG-Rendering ohne Bildschirm. | Ausweichlösung, falls der Rune-Test scheitert |
| GPUI | Schnell, moderne API. | Keine Layer-Shell und kein Tray. | verworfen |

Der Wechsel zu GTK4 betrifft nur das Crate `app`. `core`, `net` und `audio` bleiben gleich.

## Was es schon gibt (Bestandsaufnahme)

Gelesen: `internal/call`, `internal/api`, `internal/store`, `internal/push`, `internal/mcpserver`, `internal/events` und auf Android `net/Protocol.kt`, `push/PushServiceImpl.kt` und `telecom/CallController.kt`.

### Was schon passt

- **Geräte mit eigenem Token.** Tabelle `devices`, Token `ccd_…` als SHA-256-Hash, Kopplungscode nur einmal gültig (`store.RegisterDevice`). Umbenennen und Entfernen gibt es in der Admin-API (`PATCH`/`DELETE /api/v1/devices/{id}`).
- **Widerrufenes Token.** `requireDevice` antwortet mit `401`, sobald das Gerät gelöscht ist.
- **Zustand und Mitschrift.** Laufen schon über das Audio-WebSocket pro Anruf: `{"t":"state","s":"speaking|listening|thinking"}` und `{"t":"transcript",…}`. Der Desktop bekommt sie dort wie Android. **Auf dem Event-WebSocket braucht es dafür keine eigenen Events.**
- **Audio-Protokoll.** `GET /api/v1/devices/me/calls/{id}/audio`. Das erste Paket vom Client ist `{"t":"hello","codec":"opus"}`. Dann folgen 20-ms-Opus-Frames in beide Richtungen, zum Client mit 48 kHz. Der Server spielt 120 ms vor Echtzeit (`playbackLead`). Steuerung vom Client: `hangup`, `mute`, `ping`. Vom Server: `hello`, `state`, `utt_start`, `utt_end`, `transcript`, `stop_playback`, `bye`, `pong`.
- **Testanruf.** `POST /api/v1/devices/me/test-call` klingelt genau dieses Gerät mit dem Echo-Bot.
- **Verlauf.** `GET /api/v1/devices/me/calls` und `…/calls/{id}` mit Mitschrift.
- **Absage per Push.** Der Push-Typ `cancel_call` mit `reason` existiert. Android stoppt damit das Klingeln.
- **Klingel-Timeout.** 45 s, in der Weboberfläche einstellbar (`RingTimeoutSec`, 10–120 s).

### Lücken und Abweichungen vom ursprünglichen Plan

1. **Ein Anruf gehört heute genau einem Gerät.** `Manager.Start` sucht ein einziges Gerät mit Push-Endpunkt aus (`pickDevice`), `Call.DeviceID` ist fest, und `deviceCall` lässt nur dieses Gerät zu. Das ist der größte Umbau: Ein Anruf hat künftig eine Menge von Zielgeräten und erst beim Annehmen ein Gerät.
2. **Annehmen ist nicht exklusiv.** `Call.Accept` gibt auch dann `true` zurück, wenn der Anruf schon läuft. `Attach` nimmt beim Verbinden des Audio-Sockets automatisch an. Beides muss prüfen, *welches* Gerät angenommen hat.
3. **Atomar im Speicher statt in der Datenbank.** Laufende Anrufe leben nur im Speicher des einen Server-Prozesses (`Manager.calls`). Die Zustandsänderung unter `Call.mu` ist schon atomar, die Datenbank wird danach geschrieben. Das reicht, ein Abgleich über die Datenbank ist nicht nötig.
4. **Zustände.** Der Server kennt `ringing | active | ended` plus `end_reason` (`declined`, `no_answer`, `user_hung_up`, `push_failed`, `connection_lost`, `orphaned`, `admin_hung_up`, `server_shutdown`, `server_restart`). Das deckt `accepted | declined | missed | cancelled` aus dem Plan ab. Die bestehenden Namen bleiben, neu ist nur, welches Gerät angenommen hat.
5. **Push-Fehler beenden den Anruf.** Heute endet ein Anruf mit `push_failed`, wenn der eine Push scheitert. Künftig erst, wenn *kein* Ziel erreichbar ist.
6. **Bei Ablehnen gibt es keine Absage.** `Call.end` schickt `cancel_call` nur, wenn der Grund nicht `declined` ist, weil bisher das ablehnende Gerät das einzige war. Künftig bekommen alle anderen Geräte die Absage.
7. **Kein `answered_elsewhere`.** Android behandelt jedes `cancel_call` als verpassten Anruf (`finish(…, missed = true)`). Bei „Auf anderem Gerät angenommen“ darf keine Verpasst-Meldung erscheinen.
8. **Android und `409`.** Android behandelt beim Annehmen `404` und `410`. Bei anderen Fehlern verbindet es trotzdem das Audio, und `Attach` würde dann annehmen. Mit `409` muss es aufhören und „Bereits angenommen“ zeigen.
9. **Kein `kind` am Gerät.** Die Tabelle `devices` hat keine Spalte für android/desktop, und `pickDevice` überspringt Geräte ohne Push-Endpunkt. Ein Desktop würde nie klingeln.
10. **Keine `user_id`.** Der Server hat nur einen Benutzer. Die Spalte aus dem Plan entfällt.
11. **Kein Event-WebSocket für Geräte.** Es gibt nur SSE für die Weboberfläche (`/api/v1/events`, Admin-Sitzung). Das Event-WebSocket für Geräte ist neu.
12. **Verlauf nur pro Gerät.** `ListCallsForDevice` filtert auf `device_id`. Für einen gemeinsamen Verlauf muss das Filter weg, und es braucht eine Spalte für das annehmende Gerät.
13. **Token in der URL.** `requireDevice` nimmt das Token auch als `?token=`, weil OkHttp bei WebSockets nicht immer Header setzt. Das bleibt für Android. Das neue Event-WebSocket nimmt nur den Header.
14. **Kopplungscode gilt 5 Minuten**, nicht 10. Bleibt so.
15. **„Besetzt“ gilt pro Gerät.** `byDevice` sperrt nur das eine Gerät. Wenn alle Geräte klingeln, muss „besetzt“ für den ganzen Benutzer gelten: Läuft schon ein Anruf, bekommt ein zweiter `busy`.
16. **Weboberfläche** heißt noch „Handys“ (`web/components/Shell.tsx`, `web/app/(admin)/devices/page.tsx`, Startseite).

## Server

### Geräte

- Neue Spalte `kind TEXT NOT NULL DEFAULT 'android'` (`android | desktop`). Neue Migration, bestehende Geräte werden `android`.
- `POST /api/v1/devices/register` nimmt zusätzlich `kind`. Ohne Angabe gilt `android`, damit alte App-Versionen weiter funktionieren.
- In der Weboberfläche wird „Handys“ zu „Geräte“, mit der Art des Geräts in der Liste. Wird ein Gerät entfernt, schließt der Server sofort sein Event-WebSocket und seine Audio-Verbindung.

### Event-WebSocket `GET /api/v1/devices/me/events`

- **Anmeldung** nur über `Authorization: Bearer <token>`.
- **Handshake:** Das erste Paket vom Client ist `{"t":"hello","protocol":1,"client_version":"…"}`. Bei unbekannter Version schließt der Server mit Code `4001`. Ohne `hello` nach 10 s schließt er mit `1008` wie beim Audio-Socket.
- **Lebenszeichen:** WebSocket-Ping alle 20 s. Kommt 10 s kein Pong, gilt das Gerät als offline, und der Server schließt die Verbindung. Der Client verbindet sich mit exponentiellem Backoff (1 s bis 60 s, Jitter) neu. Bei `401` verbindet er sich nicht mehr.
- **Aktivität:** Der Client schickt `{"t":"presence","active":true|false,"dnd":true|false}` bei jeder Änderung und direkt nach `hello`. `dnd` steht für „Nicht stören“ und ist getrennt von `active`, damit es auch die Ausnahme ohne Handy überstimmt. Der Server merkt sich pro Gerät im Speicher, ob es verbunden und ob es aktiv ist.
- **Events an den Client:**
  - `{"t":"call.ringing","call_id","reason","expires_at"}`
  - `{"t":"call.cancelled","call_id","why":"answered_elsewhere|declined|caller_hung_up|timeout"}`
  - Nach dem Verbinden schickt der Server ein `call.ringing`, wenn gerade ein Anruf für dieses Gerät klingelt.
- Pro Gerät gibt es höchstens eine Event-Verbindung. Eine neue ersetzt die alte.

### Klingeln

- **Ziele eines Anrufs:**
  - Ist im MCP-Aufruf `device` gesetzt oder ist es ein Testanruf, klingelt nur dieses Gerät, wie bisher.
  - Sonst alle Android-Geräte mit gültigem Push-Endpunkt und alle Desktops, die verbunden *und* aktiv sind.
  - Ist kein Android-Gerät erreichbar (gekoppelt und mit gültigem Push-Endpunkt), klingelt ein verbundener Desktop auch, wenn er nicht aktiv ist. Ein Desktop mit `dnd` klingelt nie.
- Wird ein Desktop aktiv oder verbindet er sich aktiv, während es klingelt, kommt er zu den Zielen dazu und bekommt `call.ringing`.
- Wird ein klingelnder Desktop inaktiv, klingelt er weiter. Das Overlay ist dann schon zu sehen.
- Gibt es kein erreichbares Ziel, endet der Anruf sofort mit `no_device` (Claude bekommt `unavailable`, wie heute bei `ErrNoDevice`).
- **Besetzt** gilt für den ganzen Server: Läuft schon ein Anruf, bekommt ein neuer `busy`.
- **Annehmen:** `POST …/calls/{id}/accept` und das Verbinden des Audio-Sockets setzen unter `Call.mu` das annehmende Gerät. Der Erste bekommt `200`, jedes andere Gerät `409 Conflict`. Das annehmende Gerät darf danach den Audio-Socket neu verbinden (bestehende Gnadenfrist von 15 s).
- **Absagen an die anderen Geräte**, sobald der Anruf nicht mehr klingelt:

  | Ereignis | `why` / Push-`reason` |
  |---|---|
  | ein Gerät nimmt an | `answered_elsewhere` |
  | ein Gerät lehnt ab | `declined` |
  | Claude legt auf, Admin legt auf, Server fährt herunter | `caller_hung_up` |
  | Klingel-Timeout | `timeout` |

  Desktops bekommen `call.cancelled` über das Event-WebSocket, Android den Push `cancel_call` mit diesem `reason`. Das Gerät, das die Aktion ausgelöst hat, bekommt keine Absage.
- **Push-Fehler:** Scheitert der Push an ein Android-Gerät, wird nur dieses Ziel gestrichen. `push_failed` gibt es erst, wenn kein Ziel übrig ist.

### Verlauf

- Neue Spalte `calls.answered_by` (Geräte-ID, leer bis zum Annehmen). `calls.device_id` bleibt für Anrufe an ein bestimmtes Gerät, sonst leer.
- `GET /api/v1/devices/me/calls?limit=20` liefert künftig alle Anrufe des Servers, nicht nur die des Geräts, mit Zeit, Grund, Dauer, Ergebnis und dem Namen des annehmenden Geräts. Die Android-App bekommt damit denselben Verlauf.
- `GET /api/v1/devices/me/calls/{id}` zeigt jeden Anruf, nicht nur eigene.

### Weitere Änderungen

- `GET /api/v1/devices/me/calls/active` liefert einen klingelnden Anruf, wenn dieses Gerät zu den Zielen gehört, und einen laufenden, wenn dieses Gerät ihn angenommen hat.
- Die Weboberfläche zeigt bei laufenden und vergangenen Anrufen das annehmende Gerät.

## Android

- `cancel_call` mit `reason = answered_elsewhere`: Klingeln und Vollbild-Benachrichtigung stoppen, keine Verpasst-Meldung. Kurz „Auf anderem Gerät angenommen“, wenn der Anrufbildschirm offen ist.
- `cancel_call` mit `reason = declined`: wie `answered_elsewhere`, ohne Verpasst-Meldung.
- `409` beim Annehmen: kein Audio verbinden, „Bereits angenommen“ zeigen, kein Fehlerbild.
- Kopplung schickt `kind = android`.

## Desktop-App

### Aufbau (`desktop/`, eigener Cargo-Workspace)

- `core`: Zustandsmaschine für Verbindung und Anruf, ohne Oberfläche und ohne Audio, vollständig mit Unit-Tests.
- `net`: Event-WebSocket mit Neuverbindung, Audio-WebSocket, REST-Client, TLS über `rustls`.
- `audio`: `cpal` für Ein- und Ausgabe, Resampling auf 48 kHz mit `rubato`, `webrtc-audio-processing`, Opus mit 20-ms-Frames.
- `app`: Rune-Oberfläche, Tray, D-Bus und Einstiegspunkt.

### Audio

- Codec `opus` in beide Richtungen, 48 kHz mono, 20-ms-Frames, wie Android.
- Die Echo-Unterdrückung bekommt Claudes Stimme als Referenzsignal, bevor sie zum Lautsprecher geht. Verarbeitung in 10-ms-Blöcken, dazu Rauschunterdrückung und automatische Lautstärkeregelung.
- `webrtc-audio-processing` wird dynamisch gegen das Arch-Paket gelinkt.
- Jitter-Buffer mit Ziel 60 ms und höchstens 120 ms, dazu Opus-PLC für verlorene Pakete. Die Obergrenze entspricht dem Vorlauf von 120 ms, den der Server zu Beginn jeder Äußerung schickt; eine kleinere Grenze würde jeden Satzanfang kappen. Nach einem Leerlauf schrumpft der Puffer wieder auf das Ziel.
- Bricht ein Stream ab, etwa weil sich ein Bluetooth-Headset verbindet, öffnet die App ihn mit dem neuen Standardgerät wieder. Das Gespräch läuft weiter.
- Klingelton über das Standard-Ausgabegerät mit eigener Lautstärke. Ist in der Shell „Nicht stören“ an, meldet der Desktop `presence dnd=true` und klingelt nicht.

### Aktivität erkennen

- Über `ext-idle-notify-v1`: Nach 2 Minuten ohne Eingabe gilt der Desktop als inaktiv. Der Wert ist einstellbar.
- Gesperrter Bildschirm und Ruhezustand zählen als inaktiv. Gesperrt ist der Bildschirm, wenn logind für die eigene Sitzung `LockedHint` meldet (System-Bus; Sitzung aus `XDG_SESSION_ID`, sonst `session/auto`) oder `org.freedesktop.ScreenSaver` aktiv ist (`GetActive`/`ActiveChanged` auf dem Session-Bus, so bei KDE). Fehlt ein Dienst, gilt er als „nicht gesperrt“.
- Vor dem Ruhezustand (logind `PrepareForSleep`) legt die App ein laufendes Gespräch auf und trennt die Verbindung. Dafür hält sie eine `delay`-Sperre (`Inhibit("sleep", …, "delay")`), die sie freigibt, sobald das Auflegen durch ist, spätestens nach 2 s. Nach dem Aufwachen nimmt sie die Sperre neu.

### Oberfläche

- **Tray:** Icons für verbunden, getrennt, klingelt, im Gespräch, stumm. Menü: Status, Testanruf, Letzte Anrufe, Einstellungen/Koppeln, Beenden.
- **Overlay bei eingehendem Anruf:** oben rechts auf dem fokussierten Monitor, mit „Claude ruft an“, dem Grund und Annehmen/Ablehnen. Enter nimmt an, Esc lehnt ab. Hat ein anderes Gerät angenommen, steht kurz „Auf anderem Gerät angenommen“, dann verschwindet das Overlay.
- **Anruffenster:** Zustand, Live-Mitschrift, Dauer, Stummschalten, Auflegen.
- **Verpasster Anruf:** Benachrichtigung mit „Verlauf öffnen“. Nur bei `timeout`, nicht bei `answered_elsewhere`, `declined` oder `caller_hung_up`.
- **Verlauf:** Fenster mit `GET /api/v1/devices/me/calls`.
- **Koppeln und Einstellungen:** Serveradresse, Kopplungscode, Idle-Timeout, Klingeltonlautstärke.

### Konfiguration und Geheimnisse

- Einstellungen in `~/.config/claude-call/config.toml`.
- Token im Schlüsselbund über Secret Service.
- Schlüsselbund gesperrt: Tray zeigt „Schlüsselbund gesperrt“, die App versucht es weiter. Kein Secret Service: Token in einer Datei mit `0600`, Warnung im Log.
- `401` vom Server: „Nicht gekoppelt“, keine Neuverbindung.

### Steuerung und Lebenszyklus

- Nur eine Instanz über den D-Bus-Namen `dev.claudecall.Desktop` (Schnittstelle `dev.claudecall.Desktop1`, Objektpfad `/dev/claudecall/Desktop`). Ohne Bindestrich, weil Schnittstellennamen und Pfade keinen `-` erlauben, und alle drei sollen gleich heißen. Ein zweiter Start öffnet das Fenster der laufenden Instanz.
- CLI über D-Bus: `claude-call accept|decline|hangup|mute|status`, Beispiele für Hyprland und KDE in der README. Die Befehle rufen nur die laufende Instanz auf und fordern den Namen nie selbst an; läuft keine, melden sie „Claude Call läuft nicht.“
- systemd-User-Unit `claude-call.service` mit `Restart=on-failure`. Logs über `tracing` ins journald.

## Ablauf mit Abnahmekriterien

0. **Bestandsaufnahme.** Erledigt, siehe oben.
1. **Wegwerf-Test für Rune (höchstens 2 Tage).** Auf Hyprland mit der Omarchy-Shell: Tray mit dbusmenu, Overlay oben rechts auf dem fokussierten Monitor mit klickbaren Knöpfen und Tastaturfokus, Overlay überdeckt keine Shell-Benachrichtigungen, normales Fenster öffnen und schließen, Idle-Erkennung, PNG-Rendering ohne Bildschirm. Die Lizenz ist geklärt: Rune steht unter MIT.
   *Abbruch:* Klappen Tray oder Overlay nach 2 Tagen nicht, Wechsel zu GTK4 mit `gtk4-layer-shell`.
2. **Server und Android.**
   *Fertig, wenn* diese Server-Tests grün sind: zwei Geräte nehmen gleichzeitig an und genau eines gewinnt; Ablehnen beendet den Anruf überall; Klingel-Timeout; ein inaktiver Desktop klingelt nicht und klingelt mit, sobald er während des Klingelns aktiv wird; ein widerrufenes Token wird abgewiesen und sein Event-WebSocket geschlossen; ein gescheiterter Push an ein Gerät beendet den Anruf nicht, solange ein anderes Ziel klingelt. Dazu einmal von Hand: Annehmen auf dem Handy stoppt das Klingeln am Desktop und umgekehrt.
3. **Desktop ohne Oberfläche.** Koppeln, Event-Verbindung, Neuverbindung, Ruhezustand, Annehmen, Audio mit Echo-Unterdrückung, CLI.
   *Fertig, wenn* ein Gespräch mit dem Echo-Bot über Laptop-Lautsprecher kein hörbares Echo hat, die Verbindung nach dem Aufwachen innerhalb von 5 s wieder steht und ein Dauertest über 24 Stunden ohne verlorene Anrufe läuft.
4. **Oberfläche.** Tray, Overlay, Anruffenster, Verlauf, Koppeln, Einstellungen.
   *Fertig, wenn* es für jeden Bildschirm und Zustand ein PNG-Rendering gibt und alles einmal von Hand auf Hyprland durchgeklickt ist.
5. **Verpacken.** PKGBUILD fürs AUR mit Binärdatei, `.desktop`-Datei, Icons im hicolor-Theme und systemd-User-Unit. CI baut und testet `desktop/` mit gecachten Abhängigkeiten, Systempaketen (ALSA, D-Bus, Opus, webrtc-audio-processing) und festem `Cargo.lock`.
   *Fertig, wenn* `makepkg -si` auf einem frischen Omarchy eine funktionierende App ergibt.

## Später

- Laufende Musik beim Annehmen per MPRIS pausieren und danach weiterspielen.
- Farben aus dem aktuellen Omarchy-Theme.
- Auswahl des Audiogeräts in der App.

## Risiken

- **Rune hat kein Release, die API kann sich ändern.** Fester Commit. Ein Update nur, wenn die PNG-Tests danach grün sind.
- **`webrtc-audio-processing` auf anderen Distributionen.** Für Arch kein Problem.
- **Head-of-Line-Blocking beim Audio über WebSocket.** Wie bei Android, wird hier nicht neu gelöst.
- **Umbau des Anruf-Modells.** Lücke 1 berührt `call`, `api`, `store`, `mcpserver` und die Weboberfläche. Die bestehenden Tests in `internal/call` und `internal/e2e` müssen dabei grün bleiben.

## Festlegungen aus der Prüfung (Vorschläge, korrigierbar)

- **PNG-Abnahme beim Wechsel zu GTK4:** Statt Rune-PNGs gibt es Screenshots unter einem Wayland-Compositor ohne Bildschirm (`sway` headless mit `grim`). Das Abnahmekriterium „ein Bild pro Bildschirm und Zustand“ bleibt.
- **Lizenz der App:** MIT, wie Rune. Dafür kommt eine `LICENSE`-Datei ins Repo, und das PKGBUILD trägt `license=('MIT')`.
- **Paket:** Das PKGBUILD baut aus dem Quellcode und liegt im Repo unter `desktop/packaging/`, bei den anderen Dateien zur Verpackung (AppImage, `.desktop`-Datei, Icons, User-Unit). Es baut aus dem gemeinsamen Release-Tag `v*`, das auch Server und Android-App veröffentlicht. So linkt die App gegen das `webrtc-audio-processing` des Zielsystems, und `release.yml` braucht keinen Arch-Container. Ins AUR hochladen ist ein eigener Schritt von Hand.
- **„Nicht stören“:** Woher der Zustand kommt (Quickshell, D-Bus oder Datei), klärt der Rune-Test in Schritt 1. „Nicht stören“ hat immer Vorrang, auch wenn kein Handy gekoppelt ist. Lässt sich der Zustand nicht lesen, entfällt die Funktion vorerst.

## Vereinbarungen aus Schritt 2 für den Desktop-Client

So verhält sich der Server seit Schritt 2. Der Desktop-Client muss dazu passen:

- **Erst `presence`, dann Klingeln.** Direkt nach `hello` schickt der Client `presence`. Solange der Server keine Aktivitätsmeldung hat, klingelt der Desktop nicht, außer bei einem Anruf, der ausdrücklich an dieses Gerät geht (Testanruf, MCP-Parameter `device`). Ein solcher Anruf klingelt auch bei „Nicht stören“.
- **Doppelte Events sind normal.** Der Server schickt `call.ringing` bei jeder Aktivitätsmeldung erneut, solange es klingelt, und `call.cancelled` erneut an frühere Ziele eines laufenden Anrufs. Der Client gleicht beides über `call_id` ab und ignoriert `call.cancelled` für Anrufe, die bei ihm nicht klingeln.
- **Neu verbinden heißt neu lernen.** Bei jeder neuen Verbindung verwirft der Client seinen lokalen Klingelzustand. Klingelt der Anruf noch, schickt der Server `call.ringing` erneut. Ein Anruf, der während der Trennung zu Ende ging, wird nicht nachgemeldet, deshalb gilt `expires_at` immer.
- **Close-Codes:** `4000` heißt, eine andere Verbindung mit demselben Token hat übernommen; nicht neu verbinden. `4001` heißt, die Protokollversion ist unbekannt. `4003` heißt, das Gerät wurde entfernt; „Nicht gekoppelt“ zeigen. `1008` heißt, `hello` fehlte. Bei `401` nicht neu verbinden.
- **Annehmen** mit `POST …/calls/{id}/accept`. `409` heißt „Auf anderem Gerät angenommen“, `404`/`410` heißt, der Anruf ist vorbei. Den Audio-Socket erst nach `200` öffnen. Er antwortet genauso mit `409`/`410`.

## Offen für den Bau

- Ob das Overlay den Tastaturfokus sofort beim Erscheinen nimmt oder erst nach einem Klick. Sofort heißt: Ein Enter, das du gerade tippst, nimmt den Anruf an. Der Rune-Test in Schritt 1 klärt, was möglich ist. Wenn beides geht: Fokus sofort, aber Enter erst ab 500 ms nach dem Erscheinen annehmen. **Entschieden:** Das Overlay fordert den Fokus beim Erscheinen an (Rune `KeyPolicy::OnDemand` mit `request_keys`), hält ihn aber nicht fest: wer woanders hinklickt, tippt dort weiter. Die 500 ms zählen ab dem ersten Bild des Overlays auf dem Schirm.
- Wie `core` die Zustände genau modelliert, wie die Crates intern aufgeteilt sind und welche Rust-Versionen der Abhängigkeiten gelten.
- Wie lange der Desktop nach einem Neustart des Servers wartet, bevor er „getrennt“ anzeigt.
