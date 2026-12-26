#!/bin/sh
# Installs Rust 1.100.1 in .toolchain/ (ignored by git) without touching the system Rust.
set -eu
version=1.100.1
target=x86_64-unknown-linux-gnu
root=$(cd "$(dirname "$0")/.." && pwd)
dest=$root/.toolchain

if [ "$("$dest/bin/rustc" -V 2>/dev/null | cut -d' ' -f2)" = "$version" ]; then
    echo "Rust $version is already in $dest"
    exit 0
fi

tmp=$root/.toolchain-download
rm -rf "$tmp"
mkdir -p "$tmp" "$dest"
trap 'rm -rf "$tmp"' EXIT
for part in rustc rust-std cargo rustfmt clippy; do
    name=$part-$version-$target
    url=https://static.rust-lang.org/dist/$name.tar.xz
    curl --proto '=https' -fsSL -o "$tmp/$name.tar.xz" "$url"
    curl --proto '=https' -fsSL -o "$tmp/$name.tar.xz.sha256" "$url.sha256"
    (cd "$tmp" && sha256sum -c "$name.tar.xz.sha256")
    tar -xJf "$tmp/$name.tar.xz" -C "$tmp"
    "$tmp/$name/install.sh" --prefix="$dest" --disable-ldconfig >/dev/null
    rm -rf "${tmp:?}/$name" "$tmp/$name.tar.xz"
done
"$dest/bin/cargo" -V
