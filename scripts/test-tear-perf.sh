#!/usr/bin/env bash
# Run one Slice diff-perf / profiler Tear model or the whole set. Pass Tear options after the model name.
set -euo pipefail
cd "$(dirname "$0")/.."
dir=target/tear-audit
export PATH="$PWD/$dir/node_modules/.bin:$PATH"
if ! command -v tear >/dev/null; then
    echo "Install Tear with npm install --prefix $dir --no-audit --no-fund @anomaly/tear@0.3.1" >&2
    exit 3
fi

models=(perf-diff-nav perf-diff-stream perf-profiler perf-virtual-lists launch)
case "${1:-all}" in
    all) ;;
    perf-diff-nav|perf-diff-stream|perf-profiler|perf-virtual-lists|launch) models=("$1") ;;
    *) echo "Usage: $0 [all|perf-diff-nav|perf-diff-stream|perf-profiler|perf-virtual-lists|launch] [Tear options...]" >&2; exit 3 ;;
esac
if (( $# )); then shift; fi
if (( $# == 0 )); then set -- --seed 1 --runs 12; fi

cargo build --locked --manifest-path tests/tear-perf/Cargo.toml \
    --target-dir target/tear-perf --bins

status=0
for model in "${models[@]}"; do
    tear test --host "target/tear-perf/debug/$model" --test "$model" "$@" || {
        code=$?
        if (( code > status )); then status=$code; fi
    }
done
exit "$status"
