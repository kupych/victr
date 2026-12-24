#!/usr/bin/env bash
# Builds an ad-hoc signed macOS ViCTR.app bundle and wraps it in a drag-to-Applications .dmg.
# Usage: scripts/package-macos-app.sh <binary_path> <version_tag> <output_dmg_path> [icon_png_path]
set -euo pipefail

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
  echo "Usage: $0 <binary_path> <version_tag> <output_dmg_path> [icon_png_path]" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
BIN_PATH="$1"
TAG="$2"
OUT_DMG="$3"
ICON_PNG="${4:-${SCRIPT_DIR}/../assets/victr-icon.png}"

if [ ! -f "${BIN_PATH}" ]; then
  echo "Error: binary not found: ${BIN_PATH}" >&2
  exit 1
fi
if [ ! -f "${ICON_PNG}" ]; then
  echo "Error: icon PNG not found: ${ICON_PNG}" >&2
  exit 1
fi

SHORT_VER="${TAG#v}"
SHORT_VER="${SHORT_VER#V}"
case "${SHORT_VER}" in
  [0-9]*) ;;
  *) SHORT_VER="0.5.0" ;;
esac

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/victr-macos-pkg.XXXXXX")"
trap 'rm -rf "${WORK_DIR}"' EXIT

APP_DIR="${WORK_DIR}/ViCTR.app"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources"

cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/victr"
chmod 0755 "${APP_DIR}/Contents/MacOS/victr"

# Generate multi-resolution ViCTR.icns from victr.png using native macOS tools.
ICONSET_DIR="${WORK_DIR}/ViCTR.iconset"
mkdir -p "${ICONSET_DIR}"
sips -z 16 16     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_16x16.png" >/dev/null
sips -z 32 32     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_16x16@2x.png" >/dev/null
sips -z 32 32     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_32x32.png" >/dev/null
sips -z 64 64     "${ICON_PNG}" --out "${ICONSET_DIR}/icon_32x32@2x.png" >/dev/null
sips -z 128 128   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_128x128.png" >/dev/null
sips -z 256 256   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_128x128@2x.png" >/dev/null
sips -z 256 256   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_256x256.png" >/dev/null
sips -z 512 512   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_256x256@2x.png" >/dev/null
sips -z 512 512   "${ICON_PNG}" --out "${ICONSET_DIR}/icon_512x512.png" >/dev/null
sips -z 1024 1024 "${ICON_PNG}" --out "${ICONSET_DIR}/icon_512x512@2x.png" >/dev/null
iconutil -c icns "${ICONSET_DIR}" -o "${APP_DIR}/Contents/Resources/ViCTR.icns"

cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>ViCTR</string>
  <key>CFBundleExecutable</key>
  <string>victr</string>
  <key>CFBundleIconFile</key>
  <string>ViCTR</string>
  <key>CFBundleIdentifier</key>
  <string>tr.onvic.victr</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>ViCTR</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${SHORT_VER}</string>
  <key>CFBundleVersion</key>
  <string>${SHORT_VER}</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.video</string>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSSupportsAutomaticGraphicsSwitching</key>
  <true/>
</dict>
</plist>
EOF

# Ad-hoc sign the full .app bundle (swap `--sign -` for Developer ID identity later when notarizing).
codesign --force --deep --sign - "${APP_DIR}"
codesign --verify --deep --strict "${APP_DIR}"

# Build a drag-to-Applications compressed .dmg.
DMG_STAGE="${WORK_DIR}/dmg-stage"
mkdir -p "${DMG_STAGE}"
cp -R "${APP_DIR}" "${DMG_STAGE}/ViCTR.app"
ln -s /Applications "${DMG_STAGE}/Applications"

mkdir -p "$(dirname "${OUT_DMG}")"
rm -f "${OUT_DMG}"

for attempt in 1 2 3; do
  if hdiutil create \
    -volname "ViCTR ${TAG}" \
    -srcfolder "${DMG_STAGE}" \
    -ov -format UDZO \
    "${OUT_DMG}"; then
    break
  fi
  if [ "${attempt}" -eq 3 ]; then
    echo "Error: hdiutil create failed after 3 attempts" >&2
    exit 1
  fi
  sleep 2
done

echo "Created ${OUT_DMG}"
