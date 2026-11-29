#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

if [[ ${1:-} != --inside-runner ]]; then
    exec bash scripts/run-rust.sh bash scripts/check-rust.sh --inside-runner
fi

# A workspace may have several manifests. Check each workspace only once.
declare -A checked=()
while IFS= read -r -d '' manifest; do
    workspace=$(cargo locate-project --manifest-path "$manifest" --workspace --message-format plain)
    if [[ -n ${checked["$workspace"]:-} ]]; then
        continue
    fi
    checked["$workspace"]=1
    echo "Checking $workspace"
    cargo fmt --manifest-path "$workspace" --all -- --check
    options=(--manifest-path "$workspace" --workspace --locked --all-features)
    # Clippy also runs the compiler checks. Treat warnings in our crates as errors.
    cargo clippy "${options[@]}" --all-targets -- -D warnings
    cargo test "${options[@]}"
done < <(find . -type d \( -name target -o -name '.*' ! -name . \) -prune -o -name Cargo.toml -type f -print0)

if (( ${#checked[@]} == 0 )); then
    echo "No Cargo projects found" >&2
    exit 1
fi
