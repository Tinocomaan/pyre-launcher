#!/usr/bin/env bash
# Builds a universal (Intel x86_64 + Apple silicon arm64) Pyre.app bundle, ad-hoc signs it,
# and packages it as a zip and a DMG under dist/.
#
# Run on macOS with the Xcode command line tools:
#   bash macos/build-app.sh            # add --locked to pin Cargo.lock
#
# Deployment targets: Intel slice macOS 10.15+, Apple silicon slice macOS 11.0+.
# The Info.plist advertises LSMinimumSystemVersion 10.15.0 so Intel Macs on Catalina and
# newer can run the x86_64 slice.
set -euo pipefail

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "macos/build-app.sh must run on macOS (lipo, codesign, ditto, hdiutil)." >&2
  exit 1
fi

cd "$(dirname "$0")/.."
ROOT="$(pwd)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"
APP="$ROOT/dist/Pyre.app"
X64_BIN="$ROOT/target/x86_64-apple-darwin/release/pyre"
ARM_BIN="$ROOT/target/aarch64-apple-darwin/release/pyre"
ZIP="$ROOT/dist/Pyre-${VERSION}-macos-universal.zip"
DMG="$ROOT/dist/Pyre-${VERSION}-macos-universal.dmg"

rustup target add x86_64-apple-darwin aarch64-apple-darwin >/dev/null 2>&1 || true

echo "==> Building x86_64-apple-darwin (macOS 10.15+)"
MACOSX_DEPLOYMENT_TARGET=10.15 cargo build --release --target x86_64-apple-darwin "$@"
echo "==> Building aarch64-apple-darwin (macOS 11.0+)"
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --target aarch64-apple-darwin "$@"

[[ -f "$X64_BIN" ]] || { echo "missing $X64_BIN" >&2; exit 1; }
[[ -f "$ARM_BIN" ]] || { echo "missing $ARM_BIN" >&2; exit 1; }

echo "==> Assembling Pyre.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
lipo -create "$X64_BIN" "$ARM_BIN" -output "$APP/Contents/MacOS/pyre"
chmod 755 "$APP/Contents/MacOS/pyre"
sed "s/@VERSION@/${VERSION}/g" "$ROOT/macos/Info.plist" > "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"

if [[ -f "$ROOT/assets/icon.icns" ]]; then
  cp "$ROOT/assets/icon.icns" "$APP/Contents/Resources/Pyre.icns"
else
  echo "==> Generating Pyre.icns from assets/icon.png"
  ICON_TMP="$(mktemp -d)"
  ICONSET="$ICON_TMP/Pyre.iconset"
  mkdir -p "$ICONSET"
  for spec in \
    "16 icon_16x16.png" \
    "32 icon_16x16@2x.png" \
    "32 icon_32x32.png" \
    "64 icon_32x32@2x.png" \
    "128 icon_128x128.png" \
    "256 icon_128x128@2x.png" \
    "256 icon_256x256.png" \
    "512 icon_256x256@2x.png"; do
    set -- $spec
    sips -z "$1" "$1" "$ROOT/assets/icon.png" --out "$ICONSET/$2" >/dev/null
  done
  iconutil -c icns "$ICONSET" -o "$APP/Contents/Resources/Pyre.icns"
  rm -rf "$ICON_TMP"
fi

echo "==> Signing (ad-hoc)"
codesign --force --deep --sign - "$APP"
codesign --verify --deep --strict "$APP"
lipo -archs "$APP/Contents/MacOS/pyre"

echo "==> Packaging"
rm -f "$ZIP" "$DMG"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"
STAGE="$(mktemp -d)"
ditto "$APP" "$STAGE/Pyre.app"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "Pyre" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
rm -rf "$STAGE"

echo "Built:"
echo "  $APP"
echo "  $ZIP"
echo "  $DMG"
