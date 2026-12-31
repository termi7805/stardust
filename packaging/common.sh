root=$(cd "$(dirname "$0")/.." && pwd)
dist=${DIST:-$root/dist}
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")
: "${SOURCE_DATE_EPOCH:=$(git -C "$root" log -1 --format=%ct)}"
export SOURCE_DATE_EPOCH
programs="stardust-app stardustd stardust"

build() {
    separator=$(printf '\037')
    CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo$separator--remap-path-prefix=$root=/stardust"
    export CARGO_ENCODED_RUSTFLAGS
    (cd "$root" && "${CARGO:-$root/scripts/cargo}" build --locked --release -p stardust-app -p stardustd "$@")
    built=${CARGO_TARGET_DIR:-$root/target}/release
}

licenses() {
    [ -f "$root/LICENSE" ] || { echo "LICENSE is missing" >&2; exit 1; }
    mkdir -p "$dist"
    third_party=$dist/THIRD_PARTY_LICENSES-$2.txt
    python3 "$root/packaging/licenses.py" "$1" "$third_party"
}
