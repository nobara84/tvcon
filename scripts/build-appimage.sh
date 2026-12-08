#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
RUNTIME_DIR="$ROOT_DIR/src-tauri/runtime"
LICENSE_STAGE_DIR="$ROOT_DIR/src-tauri/runtime-licenses"
MPV_BINARY="${TVCON_MPV_BINARY:-}"
MPV_LICENSE_DIR="${TVCON_MPV_LICENSE_DIR:-}"
trap 'rm -f "$RUNTIME_DIR/mpv"; rm -rf "$LICENSE_STAGE_DIR"/*' EXIT

if [[ -z "$MPV_BINARY" ]]; then
  MPV_BINARY="$(command -v mpv || true)"
fi
if [[ -z "$MPV_BINARY" || ! -x "$MPV_BINARY" ]]; then
  echo "TVCon AppImage build requires an executable mpv binary." >&2
  echo "Set TVCON_MPV_BINARY to a compatible Linux mpv binary." >&2
  exit 1
fi

if [[ -z "$MPV_LICENSE_DIR" ]]; then
  for candidate in /usr/share/licenses/mpv /usr/share/doc/mpv; do
    if [[ -f "$candidate/Copyright" && -f "$candidate/LICENSE.GPL" && -f "$candidate/LICENSE.LGPL" ]]; then
      MPV_LICENSE_DIR="$candidate"
      break
    fi
  done
fi
if [[ -z "$MPV_LICENSE_DIR" ]]; then
  echo "TVCon AppImage build requires mpv Copyright, GPL and LGPL license files." >&2
  echo "Set TVCON_MPV_LICENSE_DIR to the directory containing them." >&2
  exit 1
fi
for license in Copyright LICENSE.GPL LICENSE.LGPL; do
  if [[ ! -f "$MPV_LICENSE_DIR/$license" ]]; then
    echo "Missing mpv license file: $MPV_LICENSE_DIR/$license" >&2
    exit 1
  fi
done

mkdir -p "$RUNTIME_DIR" "$LICENSE_STAGE_DIR"
install -m 0755 "$MPV_BINARY" "$RUNTIME_DIR/mpv"
for license in Copyright LICENSE.GPL LICENSE.LGPL; do
  install -m 0644 "$MPV_LICENSE_DIR/$license" "$LICENSE_STAGE_DIR/$license"
done

echo "Building TVCon AppImage with mpv $("$MPV_BINARY" --version | sed -n '1{s/^mpv //; s/ .*//; p}')"
cd "$ROOT_DIR"
APPIMAGE_DIR="$ROOT_DIR/src-tauri/target/release/bundle/appimage"
APPDIR="$APPIMAGE_DIR/TVCon.AppDir"
APPIMAGE_PATH="$APPIMAGE_DIR/TVCon_1.9.1_amd64.AppImage"
rm -f "$APPIMAGE_PATH"

set +e
npm run tauri -- build --bundles appimage "$@"
TAURI_STATUS=$?
set -e
FAIL_STATUS="$TAURI_STATUS"
if [[ "$FAIL_STATUS" -eq 0 ]]; then
  FAIL_STATUS=1
fi

if [[ ! -f "$APPIMAGE_PATH" ]]; then
  if [[ ! -d "$APPDIR" ]]; then
    echo "TVCon AppImage build failed and did not produce an AppDir." >&2
    exit "$FAIL_STATUS"
  fi

  CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"
  LINUXDEPLOY_PLUGIN="$CACHE_DIR/linuxdeploy-plugin-appimage.AppImage"
  if [[ ! -x "$LINUXDEPLOY_PLUGIN" ]]; then
    echo "TVCon AppImage fallback requires $LINUXDEPLOY_PLUGIN." >&2
    exit "$FAIL_STATUS"
  fi

  # linuxdeploy can leave an absolute desktop-file symlink in the AppDir.
  # AppImage tooling needs a regular file inside the AppDir.
  DESKTOP_FILE="$APPDIR/usr/share/applications/TVCon.desktop"
  if [[ -f "$DESKTOP_FILE" ]]; then
    rm -f "$APPDIR/TVCon.desktop"
    install -m 0644 "$DESKTOP_FILE" "$APPDIR/TVCon.desktop"
  fi
  ICON_NAME="$(sed -n 's/^Icon=//p' "$DESKTOP_FILE" | head -n 1)"
  if [[ -n "$ICON_NAME" ]]; then
    install -m 0644 "$ROOT_DIR/src-tauri/icons/128x128.png" "$APPDIR/$ICON_NAME.png"
  fi

  FALLBACK_DIR="$(mktemp -d)"
  trap 'rm -f "$RUNTIME_DIR/mpv"; rm -rf "$LICENSE_STAGE_DIR"/* "$FALLBACK_DIR"' EXIT
  APPIMAGE_EXTRACT_AND_RUN=1 "$LINUXDEPLOY_PLUGIN" --appimage-extract \
    >/dev/null 2>&1
  # The extraction above writes squashfs-root in the current directory. Move it
  # into the temporary directory so the repository stays free of build output.
  if [[ -d "$ROOT_DIR/squashfs-root" ]]; then
    mv "$ROOT_DIR/squashfs-root" "$FALLBACK_DIR/plugin-root"
  else
    echo "TVCon AppImage fallback could not extract appimagetool." >&2
    exit "$FAIL_STATUS"
  fi
  APPIMAGETOOL="$FALLBACK_DIR/plugin-root/usr/bin/appimagetool"
  RUNTIME_OFFSET="$(grep -aob 'hsqs' "$LINUXDEPLOY_PLUGIN" | tail -n 1 | cut -d: -f1)"
  if [[ -z "$RUNTIME_OFFSET" || ! -x "$APPIMAGETOOL" ]]; then
    echo "TVCon AppImage fallback could not locate appimagetool/runtime." >&2
    exit "$FAIL_STATUS"
  fi
  dd if="$LINUXDEPLOY_PLUGIN" of="$FALLBACK_DIR/runtime" bs=1 count="$RUNTIME_OFFSET" status=none
  (
    cd "$FALLBACK_DIR"
    "$APPIMAGETOOL" --runtime-file "$FALLBACK_DIR/runtime" "$APPDIR"
  )
  if [[ ! -f "$FALLBACK_DIR/TVCon-x86_64.AppImage" ]]; then
    echo "TVCon AppImage fallback did not create an AppImage." >&2
    exit "$FAIL_STATUS"
  fi
  mv "$FALLBACK_DIR/TVCon-x86_64.AppImage" "$APPIMAGE_PATH"
fi

chmod +x "$APPIMAGE_PATH"
echo "TVCon AppImage: $APPIMAGE_PATH"
ls -lh "$APPIMAGE_PATH"
sha256sum "$APPIMAGE_PATH"
