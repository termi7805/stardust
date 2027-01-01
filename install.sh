#!/bin/sh
# Installs or updates Stardust on macOS and on Linux with .deb packages:
#
#   curl -fsSL https://raw.githubusercontent.com/termi7805/stardust/main/install.sh | sh
#
# It downloads the file of this computer from the releases of GitHub, checks its SHA-256 and installs
# it. STARDUST_VERSION chooses a version, such as 0.1.0-rc.1. Without it, the latest one or, if there
# is none yet, the newest test version.
set -eu

repo=termi7805/stardust
web=https://github.com/$repo/releases

fail() {
    echo "stardust: $1" >&2
    exit 1
}

fetch() {
    curl --proto '=https' --tlsv1.2 -fL "$@"
}

find_tag() {
    if [ -n "${STARDUST_VERSION:-}" ]; then
        echo "v${STARDUST_VERSION#v}"
        return
    fi
    place=$(fetch -sS -o /dev/null -w '%{url_effective}' "$web/latest") || return 1
    case $place in
        */tag/v*) echo "${place##*/}" ;;
        *)
            # The list also has tags without files.
            tags=$(fetch -sS "$web.atom" | sed -n 's|.*/releases/tag/\(v[^"]*\)".*|\1|p') || return 1
            for tag in $tags; do
                if fetch -sI -o /dev/null "$web/download/$tag/SHA256SUMS"; then
                    echo "$tag"
                    return
                fi
            done
            ;;
    esac
}

sum_of() {
    if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

install_mac() {
    folder=/Applications
    [ -w "$folder" ] || { folder=$HOME/Applications && mkdir -p "$folder"; }
    app=$folder/Stardust.app
    mkdir "$work/disk"
    hdiutil attach "$1" -quiet -nobrowse -readonly -mountpoint "$work/disk"
    mounted=yes
    rm -rf "$app.new"
    ditto "$work/disk/Stardust.app" "$app.new"
    rm -rf "$app"
    mv "$app.new" "$app"
    echo "Stardust is in $folder. Open it from there, or with: open '$app'"
}

install_deb() {
    root=
    [ "$(id -u)" = 0 ] || root=sudo
    [ -z "$root" ] || command -v sudo >/dev/null || fail "sudo is needed to install the package"
    chmod 755 "$work"
    $root apt-get update -q || :
    $root apt-get install -y "$1" ||
        fail "the package could not be installed. It needs Debian 13, Ubuntu 26.04 or later"
    echo "Stardust is installed. Open it from the menu, or with: stardust-app"
}

clean() {
    [ -z "$mounted" ] || hdiutil detach "$work/disk" -quiet -force || :
    rm -rf "$work"
}

main() {
    command -v curl >/dev/null || fail "curl is needed"
    machine=$(uname -m)
    case $(uname -s)-$machine in
        Darwin-arm64 | Darwin-x86_64) end=-macos-$machine.dmg ;;
        Linux-x86_64) end=_amd64.deb ;;
        Linux-aarch64 | Linux-arm64) end=_arm64.deb ;;
        *) fail "there is no package for $(uname -s) on $machine" ;;
    esac
    case $end in
        *.dmg) if pgrep -x stardust-app >/dev/null; then fail "close Stardust and try again"; fi ;;
        *.deb) command -v apt-get >/dev/null ||
            fail "there is only a .deb package for Linux. To build it: https://github.com/$repo/blob/main/docs/building.md" ;;
    esac

    tag=$(find_tag) || fail "GitHub does not answer. Try again later"
    echo "$tag" | grep -Eqx 'v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?' || fail "no version was found"

    mounted=
    work=$(mktemp -d)
    trap clean EXIT
    trap 'exit 1' HUP INT TERM
    fetch -sS -o "$work/sums" "$web/download/$tag/SHA256SUMS" || fail "version $tag was not found"
    line=$(grep -F -- "$end" "$work/sums" | grep -E '^[0-9a-f]{64}  [A-Za-z0-9._-]+$') ||
        fail "version $tag has no file for this computer"
    sum=${line%%  *}
    file=${line#*  }
    echo "Downloading Stardust $tag ($file)"
    fetch --progress-bar -o "$work/$file" "$web/download/$tag/$file"
    [ "$(sum_of "$work/$file")" = "$sum" ] || fail "the SHA-256 of $file does not match. Nothing was installed"

    case $end in
        *.dmg) install_mac "$work/$file" ;;
        *) install_deb "$work/$file" ;;
    esac
}

main
