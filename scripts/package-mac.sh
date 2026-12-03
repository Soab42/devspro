#!/bin/sh
# Builds DevsPro for macOS as one universal (Apple Silicon + Intel) app, signed
# ad hoc — no Apple Developer ID, no notarization. See docs/PACKAGING.md, "macOS".
#
#   npm run package:mac
#
# Leaves in src-tauri/target/universal-apple-darwin/release/bundle/:
#   macos/DevsPro.app                         the app
#   dmg/DevsPro_<version>_universal.dmg        what people download
#   macos/DevsPro_<version>_universal.app.tar.gz   what the in-app updater downloads
#
# Needs: Xcode's command line tools (xcode-select --install), Rust with both
# Apple targets (this script adds them), Node.
set -eu

cd "$(dirname "$0")/.."
root=$(pwd)
tauri_dir="$root/src-tauri"
version=$(node -p "require('./package.json').version")

rustup target add aarch64-apple-darwin x86_64-apple-darwin

# 1. The privileged helper, for each architecture, then fused into one binary
#    under the name the bundler looks for in a universal build. tauri.conf.json's
#    externalBin makes every build hard-require it, so it goes first.
for arch in aarch64 x86_64; do
  cargo build --release -p ldm-helper --target "$arch-apple-darwin" --manifest-path "$tauri_dir/Cargo.toml"
done
mkdir -p "$tauri_dir/binaries"
lipo -create \
  "$tauri_dir/target/aarch64-apple-darwin/release/ldm-helper" \
  "$tauri_dir/target/x86_64-apple-darwin/release/ldm-helper" \
  -output "$tauri_dir/binaries/ldm-helper-universal-apple-darwin"
# build.rs drops the per-architecture copies itself during each half of the build.
for arch in aarch64 x86_64; do
  cp "$tauri_dir/target/$arch-apple-darwin/release/ldm-helper" "$tauri_dir/binaries/ldm-helper-$arch-apple-darwin"
done

# 2. The app. signingIdentity "-" in tauri.macos.conf.json signs it ad hoc.
npx tauri build --target universal-apple-darwin

bundle="$tauri_dir/target/universal-apple-darwin/release/bundle"
app="$bundle/macos/DevsPro.app"
helper="$app/Contents/MacOS/ldm-helper"

# 3. Re-sign, inside out, so the helper and the app each carry a valid ad-hoc
#    signature whatever the bundler did with the sidecar. Apple Silicon refuses to
#    run unsigned code at all, and a bundle whose seal doesn't match its contents
#    is reported as "damaged" rather than as "unidentified developer".
codesign --force --sign - "$helper"
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"

# The helper must be the real thing, both architectures, not build.rs's placeholder.
lipo -archs "$helper" | grep -q arm64 && lipo -archs "$helper" | grep -q x86_64 \
  || { echo "error: $helper is not a universal binary — the placeholder got bundled?" >&2; exit 1; }
main_exe=$(/usr/libexec/PlistBuddy -c "Print :CFBundleExecutable" "$app/Contents/Info.plist")
echo "main executable $main_exe: $(lipo -archs "$app/Contents/MacOS/$main_exe")"

# 4. The updater's archive: the .app in a tarball, as Tauri's own updater ships it.
#    COPYFILE_DISABLE keeps macOS tar from adding AppleDouble ._ files.
tarball="$bundle/macos/DevsPro_${version}_universal.app.tar.gz"
COPYFILE_DISABLE=1 tar -czf "$tarball" -C "$bundle/macos" DevsPro.app

# 5. The disk image was made from the app before step 3 re-signed it; make it again
#    from the re-signed app so what people download is what was verified.
dmg_dir="$bundle/dmg"
dmg="$dmg_dir/DevsPro_${version}_universal.dmg"
rm -f "$dmg_dir"/*.dmg
mkdir -p "$dmg_dir"
staging=$(mktemp -d)
cp -R "$app" "$staging/"
ln -s /Applications "$staging/Applications"
hdiutil create -volname "DevsPro" -srcfolder "$staging" -ov -format UDZO "$dmg"
rm -rf "$staging"

ls -l "$tarball" "$dmg"
