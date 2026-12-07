#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

binary=firmamentum/target/release/firmamentum
if [ ! -x "$binary" ]; then
    cargo build --release --manifest-path firmamentum/Cargo.toml
fi
exec "$binary" "$@"
