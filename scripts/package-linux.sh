set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
command -v cargo >/dev/null 2>&1 || PATH="$HOME/.cargo/bin:$PATH"
PROFILE="${PROFILE:-release}"
VERSION="$(grep -m1 '^version' "$ROOT/Cargo.toml" | sed 's/.*"\(.*\)".*/\1/')"
OUT_DIR="$ROOT/target/package"
STAGE="$OUT_DIR/space-$VERSION-linux"
TARBALL="$STAGE.tar.gz"

cd "$ROOT"
if [[ "$PROFILE" == "release" ]]; then
  cargo build --release -p space
  BIN="$ROOT/target/release/space"
else
  cargo build -p space
  BIN="$ROOT/target/debug/space"
fi

ENGINE_BIN="$(dirname "$BIN")/space-engine"

rm -rf "$STAGE" "$TARBALL"
mkdir -p "$STAGE"
install -m 755 "$BIN" "$STAGE/space"
install -m 755 "$ENGINE_BIN" "$STAGE/space-engine"
install -m 644 "$ROOT/dist/space.desktop" "$STAGE/space.desktop"
install -m 644 "$ROOT/dist/space.png" "$STAGE/space.png"
install -m 644 "$ROOT/LICENSE.md" "$STAGE/"
mkdir -p "$STAGE/licenses/fonts"
cp "$ROOT/crates/ui/assets/fonts/licenses/"* "$STAGE/licenses/fonts/"
cp "$ROOT/crates/voice/NOTICE.md" "$STAGE/licenses/parakeet-v3.txt"

cat >"$STAGE/install.sh" <<'INSTALL'

set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
VERSION="__VERSION__"
APP_ROOT="$HOME/.space/app"
DEST="$APP_ROOT/$VERSION"
mkdir -p "$APP_ROOT"
if [ ! -x "$DEST/space" ]; then

  STAGE="$(mktemp -d "$APP_ROOT/.install-$VERSION-XXXXXX")"
  cp -R "$HERE/." "$STAGE/"
  rm -rf "$DEST"
  mv "$STAGE" "$DEST"
fi
if ! "$DEST/space" --version >/dev/null; then
  echo "Space could not start; see the loader error above. Install the missing runtime libraries (including ALSA, libasound.so.2), then retry." >&2
  exit 1
fi
ln -sfn "$DEST" "$APP_ROOT/current"
mkdir -p "$HOME/.local/bin"
ln -sfn "$APP_ROOT/current/space" "$HOME/.local/bin/space"

install_desktop_entry() {
  src="$1"
  app="$2"
  [ -f "$src/space.desktop" ] && [ -f "$src/space.png" ] || return 1
  case "${XDG_DATA_HOME:-}" in
    /*) data_home="$XDG_DATA_HOME" ;;
    *) data_home="$HOME/.local/share" ;;
  esac
  apps_dir="$data_home/applications"
  icon_dir="$data_home/icons/hicolor/1024x1024/apps"
  bin="$app/current/space"
  icon="$app/current/space.png"

  case "$bin" in
    *[!A-Za-z0-9_./-]*)
      exec_bin="\"$(printf '%s' "$bin" | sed -e 's/\\/\\\\\\\\/g' -e 's/["`$]/\\\\&/g' -e 's/%/%%/g')\""
      ;;
    *) exec_bin="$bin" ;;
  esac
  try_bin="$(printf '%s' "$bin" | sed 's/\\/\\\\/g')"
  icon_val="$(printf '%s' "$icon" | sed 's/\\/\\\\/g')"

  mkdir -p "$apps_dir" "$icon_dir" || return 1

  entry_tmp="$apps_dir/.space.desktop.$$"
  while IFS= read -r line || [ -n "$line" ]; do
    case "$line" in
      Exec=*) printf 'Exec=%s %%u\n' "$exec_bin" ;;
      TryExec=*) printf 'TryExec=%s\n' "$try_bin" ;;
      Icon=*) printf 'Icon=%s\n' "$icon_val" ;;
      *) printf '%s\n' "$line" ;;
    esac
  done <"$src/space.desktop" >"$entry_tmp" || { rm -f "$entry_tmp"; return 1; }
  mv -f "$entry_tmp" "$apps_dir/space.desktop" || { rm -f "$entry_tmp"; return 1; }
  cp "$src/space.png" "$icon_dir/.space.png.$$" \
    && mv -f "$icon_dir/.space.png.$$" "$icon_dir/space.png" || return 1

  command -v update-desktop-database >/dev/null 2>&1 \
    && update-desktop-database "$apps_dir" >/dev/null 2>&1 || true
  [ -f "$data_home/icons/hicolor/icon-theme.cache" ] \
    && command -v gtk-update-icon-cache >/dev/null 2>&1 \
    && gtk-update-icon-cache -q -t -f "$data_home/icons/hicolor" >/dev/null 2>&1 || true
  return 0
}
install_desktop_entry "$HERE" "$APP_ROOT" \
  || echo "warn: could not install the desktop entry — Space won't appear in application launchers"

echo "Installed Space $VERSION. It updates itself from now on."
case ":$PATH:" in
  *":$HOME/.local/bin:"*) ;;
  *) echo "Add ~/.local/bin to your PATH to run \`space\` from a terminal." ;;
esac
INSTALL
sed -i "s/__VERSION__/$VERSION/" "$STAGE/install.sh"
chmod 755 "$STAGE/install.sh"

tar -czf "$TARBALL" -C "$OUT_DIR" "$(basename "$STAGE")"
rm -rf "$STAGE"
echo "packaged: $TARBALL"

if [[ "$(uname -m)" == "x86_64" ]]; then
  APPDIR="$OUT_DIR/space-$VERSION-linux.AppDir"
  rm -rf "$APPDIR"
  mkdir -p "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/1024x1024/apps"
  install -m 755 "$BIN" "$APPDIR/usr/bin/space"

  install -m 755 "$ENGINE_BIN" "$APPDIR/usr/bin/space-engine"
  install -m 644 "$ROOT/dist/space.desktop" "$APPDIR/usr/share/applications/space.desktop"
  install -m 644 "$ROOT/dist/space.desktop" "$APPDIR/space.desktop"
  install -m 644 "$ROOT/dist/space.png" "$APPDIR/usr/share/icons/hicolor/1024x1024/apps/space.png"
  install -m 644 "$ROOT/dist/space.png" "$APPDIR/space.png"
  install -m 755 /dev/null "$APPDIR/AppRun"
  cat >"$APPDIR/AppRun" <<'APPRUN'

APPDIR="$(dirname "$(readlink -f "$0")")"
exec "$APPDIR/usr/bin/space" "$@"
APPRUN
  chmod 755 "$APPDIR/AppRun"
  ln -sfn "space.png" "$APPDIR/.DirIcon"
  TOOL="${APPIMAGETOOL_URL:-https://github.com/AppImage/AppImageKit/releases/download/continuous/appimagetool-x86_64.AppImage}"
  TOOL_FILE="$OUT_DIR/appimagetool-x86_64.AppImage"
  curl -fsSL "$TOOL" -o "$TOOL_FILE"
  chmod +x "$TOOL_FILE"
  "$TOOL_FILE" --appimage-extract-and-run -n "$APPDIR" "$OUT_DIR/space-$VERSION-linux.appimage"
  rm -rf "$APPDIR" "$TOOL_FILE"
  echo "packaged: $OUT_DIR/space-$VERSION-linux.appimage"
fi

tar -tzf "$TARBALL"
