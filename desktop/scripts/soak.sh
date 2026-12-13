#!/usr/bin/env bash
# Dauertest: Startet einen eigenen Go-Server auf einem freien lokalen Port, koppelt einen
# Headless-Client (privates Konfig-Verzeichnis, Token-Datei, eigener D-Bus, ohne Ton) und löst
# alle INTERVAL Sekunden einen Testanruf aus. Jeder Anruf muss beim Client als „Klingelt …“
# ankommen (`claude-call status` über D-Bus). Danach wird er mit `claude-call decline`
# abgelehnt. Pro Runde eine Logzeile, am Ende eine Zusammenfassung; Exit-Code 1 bei jedem Fehlschlag.
#
#   desktop/scripts/soak.sh [--hours H] [--interval SEKUNDEN]
#
# Das Skript fasst weder den echten Schlüsselbund, die echte Konfiguration, die echte
# D-Bus-Sitzung noch den Produktivserver an: HOME, XDG_*, der Bus und das Datenverzeichnis liegen
# in einem Wegwerf-Verzeichnis, und der Bus hat keine Dienst-Verzeichnisse (keine Aktivierung
# von gnome-keyring & Co.).
set -euo pipefail

HOURS=2
INTERVAL=300
while (($#)); do
  case $1 in
    --hours) HOURS=${2:?--hours braucht einen Wert}; shift 2 ;;
    --interval) INTERVAL=${2:?--interval braucht einen Wert}; shift 2 ;;
    -h | --help) sed -n 2,12p "$0"; exit 0 ;;
    *) echo "Unbekannte Option: $1" >&2; exit 2 ;;
  esac
done
[[ $HOURS =~ ^[0-9]+([.][0-9]+)?$ ]] || { echo "--hours: Zahl erwartet" >&2; exit 2; }
[[ $INTERVAL =~ ^[0-9]+$ ]] && ((INTERVAL > 0)) || { echo "--interval: ganze Sekunden erwartet" >&2; exit 2; }

PASSWORD=devpassword123
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
desktop=$(dirname "$here")
root=$(dirname "$desktop")
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$HOME/.cache/claude-call-desktop-target}

TMP=$(mktemp -d "${TMPDIR:-/tmp}/claude-call-soak.XXXXXX")
PIDS=()
cleanup() {
  local p
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null || true; done
  for p in "${PIDS[@]}"; do wait "$p" 2>/dev/null || true; done
  rm -rf "$TMP"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

log() { printf '%s %s\n' "$(date '+%H:%M:%S')" "$*"; }

# --- Bauen -------------------------------------------------------------------------------
log "Baue Server und Client …"
(cd "$root" && go build -o "$TMP/server" ./cmd/claude-call)
(cd "$desktop" && cargo build --release -p claude-call-desktop --quiet)
CLIENT=$CARGO_TARGET_DIR/release/claude-call
[[ -x $CLIENT ]] || { echo "Client fehlt: $CLIENT" >&2; exit 1; }

# --- Eigener D-Bus ohne Dienst-Aktivierung --------------------------------------------------
cat >"$TMP/bus.conf" <<'EOF'
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
BUS_ADDR=$(dbus-daemon --config-file="$TMP/bus.conf" --print-address --fork --print-pid=3 3>"$TMP/bus.pid")
PIDS+=("$(<"$TMP/bus.pid")")

# Alles Weitere läuft mit privater Umgebung.
mkdir -p "$TMP/home" "$TMP/config" "$TMP/data" "$TMP/runtime"
chmod 700 "$TMP/runtime"
export HOME=$TMP/home
export XDG_CONFIG_HOME=$TMP/config
export XDG_DATA_HOME=$TMP/home/.local/share
export XDG_CACHE_HOME=$TMP/home/.cache
export XDG_STATE_HOME=$TMP/home/.local/state
export XDG_RUNTIME_DIR=$TMP/runtime
export DBUS_SESSION_BUS_ADDRESS=$BUS_ADDR
export CLAUDE_CALL_FAKE_AUDIO=1
unset WAYLAND_DISPLAY DISPLAY DBUS_SYSTEM_BUS_ADDRESS

# --- Server ------------------------------------------------------------------------------
PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
BASE=http://127.0.0.1:$PORT
(
  cd "$root"
  exec env CLAUDE_CALL_ADDR="127.0.0.1:$PORT" CLAUDE_CALL_PUBLIC_URL="$BASE" \
    CLAUDE_CALL_DATA_DIR="$TMP/data" CLAUDE_CALL_ADMIN_PASSWORD="$PASSWORD" \
    CLAUDE_CALL_AUTO_DOWNLOAD=false CLAUDE_CALL_MODELS_DIR="$root/data/models" \
    "$TMP/server" >"$TMP/server.log" 2>&1
) &
PIDS+=($!)
for _ in $(seq 200); do
  curl -fsS "$BASE/api/v1/health" >/dev/null 2>&1 && break
  sleep 0.1
done
curl -fsS "$BASE/api/v1/health" >/dev/null || { echo "Server wird nicht gesund" >&2; tail "$TMP/server.log" >&2; exit 1; }
log "Server läuft auf $BASE"

# --- Koppeln -----------------------------------------------------------------------------
curl -fsS -D "$TMP/login.hdr" -o /dev/null -X POST "$BASE/api/v1/auth/login" \
  -H 'X-Requested-With: claude-call' -H 'Content-Type: application/json' \
  -d "{\"password\":\"$PASSWORD\"}"
COOKIE=$(grep -i '^set-cookie:' "$TMP/login.hdr" | head -1 | cut -d' ' -f2- | cut -d';' -f1)
CODE=$(curl -fsS -X POST "$BASE/api/v1/pairing" -H 'X-Requested-With: claude-call' \
  -H "Cookie: $COOKIE" | python3 -c 'import json,sys; print(json.load(sys.stdin)["code"])')
"$CLIENT" pair "$BASE" "$CODE" >"$TMP/pair.log" 2>&1 || { cat "$TMP/pair.log" >&2; exit 1; }
TOKEN_FILE=$XDG_CONFIG_HOME/claude-call/token
[[ -s $TOKEN_FILE ]] || { echo "Token-Datei fehlt (Secret Service in der privaten Sitzung?): $TOKEN_FILE" >&2; exit 1; }
TOKEN=$(tr -d '[:space:]' <"$TOKEN_FILE")
log "Gekoppelt, Token in $TOKEN_FILE"

# --- Client ------------------------------------------------------------------------------
"$CLIENT" --headless >"$TMP/client.log" 2>&1 &
CLIENT_PID=$!
PIDS+=("$CLIENT_PID")

# Nicht `claude-call status` fragen, bevor der Client den Busnamen hat: ein Befehl ohne laufende
# Instanz würde den Namen selbst belegen, und der Headless-Client bekäme `NameTaken`.
for _ in $(seq 150); do
  dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
    org.freedesktop.DBus.NameHasOwner string:dev.claudecall.Desktop 2>/dev/null | grep -q 'boolean true' && break
  kill -0 "$CLIENT_PID" 2>/dev/null || break
  sleep 0.2
done

status() { "$CLIENT" status 2>/dev/null || true; }
wait_status() { # Muster, Sekunden
  local i s
  for ((i = 0; i < $2 * 5; i++)); do
    s=$(status)
    [[ $s =~ $1 ]] && return 0
    kill -0 "$CLIENT_PID" 2>/dev/null || return 2
    sleep 0.2
  done
  return 1
}
wait_status '^Verbunden$' 30 || { echo "Client verbindet sich nicht (Status: $(status))" >&2; tail -n 30 "$TMP/client.log" >&2; exit 1; }
sleep 1 # Presence ankommen lassen
log "Client verbunden"

# --- Runden ------------------------------------------------------------------------------
ROUNDS=$(awk -v h="$HOURS" -v i="$INTERVAL" 'BEGIN{n=int(h*3600/i+0.5); if(n<1)n=1; print n}')
log "Dauertest: $ROUNDS Runden im Abstand von $INTERVAL s (${HOURS} h)"
OK=0
FAILED=0
for ((n = 1; n <= ROUNDS; n++)); do
  t0=$SECONDS
  result=ok
  detail=
  http=$(curl -sS -o "$TMP/call.json" -w '%{http_code}' -X POST \
    -H "Authorization: Bearer $TOKEN" "$BASE/api/v1/devices/me/test-call" 2>&1) || http=000
  if [[ $http != 200 ]]; then
    result=FEHLER
    detail="Testanruf: HTTP $http $(head -c 200 "$TMP/call.json" 2>/dev/null)"
  else
    rc=0
    wait_status '^Klingelt' 15 || rc=$?
    if ((rc == 2)); then
      result=FEHLER
      detail="Client ist abgestürzt"
    elif ((rc != 0)); then
      result=FEHLER
      detail="kam nicht als klingelnd an (Status: $(status))"
    else
      st=$(status)
      "$CLIENT" decline >/dev/null 2>&1 || true
      if ! wait_status '^Verbunden$' 15; then
        result=FEHLER
        detail="nach dem Ablehnen nicht wieder frei (Status: $(status))"
      else
        detail="$st"
      fi
    fi
  fi
  if [[ $result == ok ]]; then OK=$((OK + 1)); else FAILED=$((FAILED + 1)); fi
  log "Runde $n/$ROUNDS: $result – $detail"
  if ((n < ROUNDS)); then
    rest=$((INTERVAL - (SECONDS - t0)))
    ((rest > 0)) && sleep "$rest"
  fi
done

log "Zusammenfassung: $ROUNDS Runden, $OK ok, $FAILED fehlgeschlagen"
if ((FAILED > 0)); then
  echo "--- Client-Log (Ende) ---" >&2
  tail -n 30 "$TMP/client.log" >&2
  exit 1
fi
