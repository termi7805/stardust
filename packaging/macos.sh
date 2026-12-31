#!/bin/sh
# Builds dist/Stardust-<version>-macos-<architecture>-preview-unsigned.dmg. Only on a Mac with Xcode and Python.
set -eu
. "$(dirname "$0")/common.sh"
export MACOSX_DEPLOYMENT_TARGET=11.0
architecture=$(uname -m)
case $architecture in
    arm64) target=aarch64-apple-darwin ;;
    x86_64) target=x86_64-apple-darwin ;;
    *) echo "Architecture not supported: $architecture" >&2; exit 1 ;;
esac
licenses "$target" "macos-$architecture"
build

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app=$work/disk/Stardust.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$dist"
for program in $programs; do
    install -m 755 "$built/$program" "$app/Contents/MacOS/$program"
done
install -m 644 "$root/app/icons/app.icns" "$app/Contents/Resources/app.icns"
for place in "$app/Contents/Resources" "$work/disk"; do
    install -m 644 "$root/LICENSE" "$place/LICENSE.txt"
    install -m 644 "$third_party" "$place/THIRD_PARTY_LICENSES.txt"
done
sed "s/@VERSION@/$version/" "$root/packaging/macos/Info.plist" >"$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
for program in stardustd stardust; do
    codesign --force --sign - "$app/Contents/MacOS/$program"
done
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
install -m 644 "$root/packaging/macos/README.txt" "$work/disk/README.txt"
ln -s /Applications "$work/disk/Applications"
image=$dist/Stardust-$version-macos-$architecture-preview-unsigned.dmg
hdiutil create -volname Stardust -srcfolder "$work/disk" -format UDZO -ov "$image"
shasum -a 256 "$image"
