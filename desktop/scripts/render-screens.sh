#!/usr/bin/env bash
# Rendert alle Bildschirme und Zustände ohne Bildschirm nach desktop/screens/.
#
# Nutzt Runes Headless-Werkzeuge über den versteckten Unterbefehl `claude-call render`
# (Debug-Build; ein Release-Build braucht `--features screens`). Braucht einen GPU-Adapter
# (auch Software wie lavapipe), aber keinen Bildschirm.
#
#   desktop/scripts/render-screens.sh            # alles, dunkel und eine Auswahl hell
#   SCALE=2 desktop/scripts/render-screens.sh    # schärfer, größere Dateien
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="$here/screens"
scale="${SCALE:-1}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/.cache/claude-call-desktop-target}"

cargo build --manifest-path "$here/Cargo.toml" -p claude-call-desktop --quiet
bin="$CARGO_TARGET_DIR/debug/claude-call"
mkdir -p "$out"
export RUST_LOG="${RUST_LOG:-error}"

snap() { # name, theme, rune-args…
  local name="$1" theme="$2"
  shift 2
  "$bin" render --snap "$out/$name.png" --theme "$theme" --scale "$scale" "$@" >/dev/null 2>&1 \
    || { echo "Fehler bei $name" >&2; "$bin" render --snap "$out/$name.png" --theme "$theme" "$@"; exit 1; }
  echo "$out/$name.png"
}

for scene in ringing ringing-codex elsewhere; do
  snap "overlay-$scene" dark --window claude-call-incoming --scene "$scene"
done
for scene in idle connecting speaking codex listening thinking muted ended; do
  snap "call-$scene" dark --scene "call-$scene"
done
for scene in empty list detail; do
  snap "history-$scene" dark --scene "history-$scene"
done
for scene in unpaired paired locked revoked; do
  snap "settings-$scene" dark --scene "settings-$scene"
done

# Helles Design: eine Auswahl.
snap overlay-ringing-light light --window claude-call-incoming --scene ringing
snap call-speaking-light light --scene call-speaking
snap history-list-light light --scene history-list
snap settings-unpaired-light light --scene settings-unpaired
