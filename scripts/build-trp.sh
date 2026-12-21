#!/usr/bin/env bash
set -euo pipefail
target=${1:?usage: build-trp.sh <Rust target>}
case "$target" in
    x86_64-unknown-linux-musl|aarch64-unknown-linux-musl|aarch64-apple-darwin|x86_64-apple-darwin) ;;
    *) echo "Unsupported target platform $target" >&2; exit 2 ;;
esac
cargo build --locked --release --target "$target" -p trp
root=${CARGO_TARGET_DIR:-target}
mkdir -p "$root/trp-bin"
install -m 755 "$root/$target/release/trp" "$root/trp-bin/trp-$target"
if [[ $target == *-apple-darwin ]]; then
    codesign --force --sign "${TROUPE_MAC_SIGN_IDENTITY:--}" --options runtime "$root/trp-bin/trp-$target"
    codesign --verify --strict "$root/trp-bin/trp-$target"
fi
