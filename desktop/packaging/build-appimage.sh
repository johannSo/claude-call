#!/usr/bin/env bash
# Baut desktop/dist/Claude_Call-x86_64.AppImage.
# Gebündelt werden libopus und libwebrtc-audio-processing-1 (fehlen auf vielen Systemen);
# glibc, libstdc++, ALSA, Wayland, Vulkan/GL und D-Bus kommen vom System.
set -euo pipefail

APPIMAGETOOL_VERSION=1.9.1
APPIMAGETOOL_SHA256=ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0
RUNTIME_VERSION=20251108
RUNTIME_SHA256=2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d
APP_ID=dev.claudecall.Desktop
BUNDLE_LIBS=(libopus.so.0 libwebrtc-audio-processing-1.so.3)

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
desktop=$(dirname "$here")
dist=$desktop/dist
cache=${XDG_CACHE_HOME:-$HOME/.cache}/claude-call-desktop/appimagetool-$APPIMAGETOOL_VERSION
tool=$cache/appimagetool-x86_64.AppImage
runtime=${cache%/*}/type2-runtime-$RUNTIME_VERSION/runtime-x86_64

if [[ $(uname -m) != x86_64 ]]; then
  echo "Nur x86_64 wird unterstützt." >&2
  exit 1
fi

# appimagetool in fester Version laden und die Prüfsumme bei jedem Lauf kontrollieren.
if [[ ! -f $tool ]]; then
  mkdir -p "$cache"
  curl -fsSL -o "$tool.part" \
    "https://github.com/AppImage/appimagetool/releases/download/$APPIMAGETOOL_VERSION/appimagetool-x86_64.AppImage"
  mv "$tool.part" "$tool"
fi
echo "$APPIMAGETOOL_SHA256  $tool" | sha256sum -c - >/dev/null \
  || { echo "Prüfsumme von appimagetool stimmt nicht: $tool" >&2; exit 1; }
chmod +x "$tool"

if [[ ! -f $runtime ]]; then
  mkdir -p "$(dirname "$runtime")"
  curl -fsSL -o "$runtime.part" \
    "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_VERSION/runtime-x86_64"
  mv "$runtime.part" "$runtime"
fi
echo "$RUNTIME_SHA256  $runtime" | sha256sum -c - >/dev/null \
  || { echo "Prüfsumme der Runtime stimmt nicht: $runtime" >&2; exit 1; }

cd "$desktop"
cargo build --release --locked -p claude-call-desktop
target=$(cargo metadata --format-version 1 --no-deps | python3 -I -c 'import json,sys;print(json.load(sys.stdin)["target_directory"])')
bin=$target/release/claude-call

appdir=$dist/AppDir
rm -rf "$appdir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/lib" "$appdir/usr/share/icons/hicolor/scalable/apps"

install -m755 "$bin" "$appdir/usr/bin/claude-call"
strip --strip-unneeded "$appdir/usr/bin/claude-call"

for lib in "${BUNDLE_LIBS[@]}"; do
  path=$(ldd "$bin" | awk -v l="$lib" '$1 == l { print $3 }')
  [[ -n $path && -f $path ]] || { echo "$lib nicht gefunden (ldd $bin)" >&2; exit 1; }
  install -m755 "$(readlink -f "$path")" "$appdir/usr/lib/$lib"
  strip --strip-unneeded "$appdir/usr/lib/$lib"
done

install -m644 "$here/$APP_ID.desktop" "$appdir/$APP_ID.desktop"
icon=$here/icons/hicolor/scalable/apps/$APP_ID.svg
install -m644 "$icon" "$appdir/$APP_ID.svg"
install -m644 "$icon" "$appdir/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
ln -s "$APP_ID.svg" "$appdir/.DirIcon"

# Mit patchelf sucht das Binary seine Bibliotheken per RPATH ($ORIGIN/../lib) und AppRun
# braucht keine Umgebungsvariable. Ohne patchelf bleibt LD_LIBRARY_PATH in AppRun (wird an
# Kindprozesse vererbt, funktioniert aber ohne zusätzliches Werkzeug).
if command -v patchelf >/dev/null; then
  patchelf --set-rpath '$ORIGIN/../lib' "$appdir/usr/bin/claude-call"
  cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
exec "$HERE/usr/bin/claude-call" "$@"
RUN
else
  cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
HERE=$(dirname "$(readlink -f "$0")")
export LD_LIBRARY_PATH="$HERE/usr/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
exec "$HERE/usr/bin/claude-call" "$@"
RUN
fi
chmod +x "$appdir/AppRun"

out=$dist/Claude_Call-x86_64.AppImage
rm -f "$out"
# Ohne FUSE läuft appimagetool entpackt.
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream --runtime-file "$runtime" "$appdir" "$out"
echo "Fertig: $out"
