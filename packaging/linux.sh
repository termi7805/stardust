#!/bin/sh
# Builds dist/stardust_<version>_<architecture>.deb. Needs dpkg-dev.
set -eu
. "$(dirname "$0")/common.sh"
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

mkdir -p "$work/debian" "$tree/DEBIAN"
printf 'Source: stardust\n\nPackage: stardust\nArchitecture: any\n' >"$work/debian/control"
libraries=$(cd "$work" && dpkg-shlibdeps -O $(printf 'tree/usr/bin/%s ' $programs) | sed 's/^shlibs:Depends=//')
architecture=$(dpkg --print-architecture)
cat >"$tree/DEBIAN/control" <<END
Package: stardust
Version: $version
Architecture: $architecture
Maintainer: Stardust <noreply@stardust.invalid>
Installed-Size: $(du -sk --apparent-size "$tree/usr" | cut -f1)
Depends: $libraries, bubblewrap, git, iproute2, libegl1, libvulkan1, passt, systemd, util-linux
Recommends: gh, mesa-vulkan-drivers, xdg-desktop-portal
Section: devel
Priority: optional
Description: Run several coding agents at once, each in its own worktree
 The window (stardust-app), the service that directs the work (stardustd) and
 the command line (stardust).
END
find "$tree" -type d -exec chmod 755 {} +
find "$tree" -exec touch -hd "@$SOURCE_DATE_EPOCH" {} +
mkdir -p "$dist"
package=$dist/stardust_${version}_$architecture.deb
dpkg-deb --root-owner-group -Zxz --build "$tree" "$package"
sha256sum "$package"
