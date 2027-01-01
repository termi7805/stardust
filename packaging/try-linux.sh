#!/bin/sh
# Installs a package in a clean container of each image and opens its programs: try-linux.sh PACKAGE IMAGE...
set -eu
package=$(realpath "$1")
shift
for image in "$@"; do
    echo "== $image"
    "${DOCKER:-docker}" run --rm -v "$package:/tmp/stardust.deb:ro" "$image" sh -euc '
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        apt-get install -y -qq --no-install-recommends /tmp/stardust.deb >/dev/null
        dpkg-query -W stardust bubblewrap passt libc6
        for program in stardust-app stardustd stardust; do
            if ldd "/usr/bin/$program" | grep "not found"; then exit 1; fi
        done
        stardust --help >/dev/null
        bwrap --help | grep -q -- --overlay-src
        pasta --map-host-loopback=none --map-guest-addr=none --host-lo-to-ns-lo --help >/dev/null
        ls -l /usr/share/doc/stardust'
done
