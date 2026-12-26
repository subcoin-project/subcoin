#!/bin/bash
set -euo pipefail
mkdir "$1"
cp -R Cargo.toml Cargo.lock crates bins tests tools "$1/"
cd "$1"
printf '\nsubcoin-p2p = { path = "../p2p", default-features = false }\n' >> crates/storage/Cargo.toml
cargo metadata --offline --format-version 1 --all-features >/dev/null
if "$CARGO_TARGET_DIR/debug/xtask" boundaries >result 2>&1; then
    echo 'storage dependency on p2p was accepted' >&2
    exit 1
fi
grep -Fx 'xtask error member dep count mismatch' result
