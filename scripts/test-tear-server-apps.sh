#!/usr/bin/env bash
# Run the unified Server Apps Tear models (PR 1: sa-upgrade, PR 2: sa-settings).
set -euo pipefail
cd "$(dirname "$0")/.."
dir=target/tear-audit
export PATH="$PWD/$dir/node_modules/.bin:$PATH"
if ! command -v tear >/dev/null; then
    echo "Install Tear with npm install --prefix $dir --no-audit --no-fund @anomaly/tear@0.3.1" >&2
    exit 3
fi

models=(sa-upgrade sa-settings)
case "${1:-all}" in
    all) ;;
    sa-upgrade|sa-settings) models=("$1") ;;
    *) echo "Usage: $0 [all|sa-upgrade|sa-settings] [Tear options...]" >&2; exit 3 ;;
esac
if (( $# )); then shift; fi
if (( $# == 0 )); then set -- --seed 1 --runs 30; fi

cargo build --locked -p slice-app
export SLICE_APP_BIN="$PWD/target/debug/slice-app"

cargo build --manifest-path tests/tear-server-apps/Cargo.toml \
    --target-dir target/tear-server-apps --bins

status=0
for model in "${models[@]}"; do
    tear test --host "target/tear-server-apps/debug/$model" --test "$model" "$@" || {
        code=$?
        if (( code > status )); then status=$code; fi
    }
done
exit "$status"
