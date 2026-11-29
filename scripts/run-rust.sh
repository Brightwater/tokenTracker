#!/usr/bin/env bash
set -euo pipefail

repo=$(cd "$(dirname "$0")/.." && pwd)

# Hold one lock across the entire command, including all workspaces and tests.
exec 9<"$repo"
if ! flock -n 9; then
    echo "Another Rust job holds the repository lock. Skipping this run." >&2
    exit 1
fi

export CARGO_BUILD_JOBS=1 RAYON_NUM_THREADS=1 RUST_TEST_THREADS=1
if [[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]]; then
    exec "$@"
fi

# Leave headroom for other services before admitting a job on the shared VM.
if ! awk '/^MemAvailable:/ { enough = $2 >= 1536 * 1024 } END { exit !enough }' /proc/meminfo; then
    echo "Rust job deferred. Less than 1.5 GiB RAM available or memory information unavailable." >&2
    exit 1
fi

exec systemd-run --user --scope --quiet \
    -p MemoryHigh=1200M -p MemoryMax=1536M -p MemorySwapMax=128M \
    -- bash -eu -c '
        group=/sys/fs/cgroup$(sed -n "s/^0:://p" /proc/self/cgroup)
        if [[ $(cat "$group/memory.max") != 1610612736 ||
              $(cat "$group/memory.swap.max") != 134217728 ]]; then
            echo "Rust job stopped. The kernel memory limits could not be verified." >&2
            exit 1
        fi
        exec nice -n 10 "$@"
    ' bash "$@"
