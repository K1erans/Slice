#!/usr/bin/env bash
# Run one API Bot Tear model or the whole set. Pass Tear options after the model name.
set -euo pipefail
cd "$(dirname "$0")/.."
dir=target/tear-audit
export PATH="$PWD/$dir/node_modules/.bin:$PATH"
if ! command -v tear >/dev/null; then
    echo "Install Tear with npm install --prefix $dir --no-audit --no-fund @anomaly/tear@0.3.1" >&2
    exit 3
fi

models=(ab-openapi ab-inherit ab-poller ab-feeds-search ab-concurrency ab-multirepo)
case "${1:-all}" in
    all) ;;
    ab-openapi|ab-inherit|ab-poller|ab-feeds-search|ab-concurrency|ab-multirepo) models=("$1") ;;
    *) echo "Usage: $0 [all|ab-openapi|ab-inherit|ab-poller|ab-feeds-search|ab-concurrency|ab-multirepo] [Tear options...]" >&2; exit 3 ;;
esac
if (( $# )); then shift; fi
if (( $# == 0 )); then set -- --seed 1 --runs 40; fi

cargo build --locked --manifest-path tests/tear-api-bot/Cargo.toml \
    --target-dir target/tear-api-bot --bins
status=0
for model in "${models[@]}"; do
    tear test --host "target/tear-api-bot/debug/$model" --test "$model" "$@" || {
        code=$?
        if (( code > status )); then status=$code; fi
    }
done
exit "$status"
