#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

if [[ -z ${OPENSSL_NO_VENDOR:-} ]] && command -v pkg-config >/dev/null 2>&1 && pkg-config --exists openssl; then
    export OPENSSL_NO_VENDOR=1
fi

cargo fmt --all -- --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
