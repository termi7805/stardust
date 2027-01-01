#!/bin/sh
# Builds dist/stardust_<version>_<architecture>.deb. Needs dpkg-dev and Python.
set -eu
. "$(dirname "$0")/common.sh"
architecture=$(dpkg --print-architecture)
licenses "$(uname -m)-unknown-linux-gnu" "linux-$architecture"
build

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tree=$work/tree
for program in $programs; do
    install -Dm755 "$built/$program" "$tree/usr/bin/$program"
done
install -Dm644 "$root/packaging/linux/dev.stardust.app.desktop" -t "$tree/usr/share/applications"
for icon in "$root"/packaging/linux/icons/*.png; do
    size=$(basename "$icon" .png)
    install -Dm644 "$icon" "$tree/usr/share/icons/hicolor/${size}x$size/apps/dev.stardust.app.png"
done
install -Dm644 "$root/app/icons/app.svg" "$tree/usr/share/icons/hicolor/scalable/apps/dev.stardust.app.svg"
documents=$tree/usr/share/doc/stardust
install -d "$documents"
gzip -9nc "$third_party" >"$documents/THIRD_PARTY_LICENSES.txt.gz"
chmod 644 "$documents/THIRD_PARTY_LICENSES.txt.gz"
{
    printf 'Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/\n'
    printf 'Upstream-Name: Stardust\nSource: https://github.com/termi7805/stardust\n'
    printf 'Comment: The third-party code and icons are in THIRD_PARTY_LICENSES.txt.gz, in this folder.\n\n'
    printf 'Files: *\nCopyright: 2026 Termi\nLicense: Expat\n'
    sed -n '/^Permission is/,$p' "$root/LICENSE" | sed 's/^$/./; s/^/ /'
} >"$documents/copyright"
grep -q '^ Permission is' "$documents/copyright"

mkdir -p "$work/debian" "$tree/DEBIAN"
printf 'Source: stardust\n\nPackage: stardust\nArchitecture: any\n' >"$work/debian/control"
libraries=$(cd "$work" && dpkg-shlibdeps -O $(printf 'tree/usr/bin/%s ' $programs) | sed 's/^shlibs:Depends=//')
cat >"$tree/DEBIAN/control" <<END
Package: stardust
Version: $version
Architecture: $architecture
Maintainer: Stardust <noreply@stardust.invalid>
Installed-Size: $(du -sk --apparent-size "$tree/usr" | cut -f1)
Depends: $libraries, bubblewrap (>= 0.11.0), dbus-user-session, git, iproute2, libegl1, libpam-systemd, libvulkan1, libwayland-client0, libwayland-egl1, passt (>= 0.0~git20250415), systemd (>= 254), util-linux
Recommends: gh, mesa-vulkan-drivers, xdg-desktop-portal
Section: devel
Priority: optional
Homepage: https://github.com/termi7805/stardust
Description: Run several coding agents at once, each in its own worktree
 Stardust directs Claude Code, Codex, OpenCode and Antigravity on several tasks
 at once. Each agent works in its own Git worktree, inside a sandbox made with
 bubblewrap, passt and systemd, and nothing is delivered without your approval.
 The agent programs are not included.
 .
 It contains the window (stardust-app), the service that directs the work
 (stardustd) and the command line (stardust).
END
find "$tree" -type d -exec chmod 755 {} +
find "$tree" -exec touch -hd "@$SOURCE_DATE_EPOCH" {} +
mkdir -p "$dist"
package=$dist/stardust_${version}_$architecture.deb
dpkg-deb --root-owner-group -Zxz --build "$tree" "$package"
sha256sum "$package"
