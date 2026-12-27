#!/usr/bin/env bash
# Run one Slice model or the whole set. Pass Tear options after the model name.
set -euo pipefail
cd "$(dirname "$0")/.."
dir=target/tear-audit
export PATH="$PWD/$dir/node_modules/.bin:$PATH"
if ! command -v tear >/dev/null; then
    echo "Install Tear with npm install --prefix $dir --no-audit --no-fund @anomaly/tear@0.3.1" >&2
    exit 3
fi

models=(frames history patches stale stash conflicts worktree wiki_edit rules_decide bot_score)
case "${1:-all}" in
    all) ;;
    frames|history|patches|stale|stash|conflicts|worktree|wiki_edit|rules_decide|bot_score) models=("$1") ;;
    *) echo "Usage: $0 [all|frames|history|patches|stale|stash|conflicts|worktree|wiki_edit|rules_decide|bot_score] [Tear options...]" >&2; exit 3 ;;
esac
if (( $# )); then shift; fi
if (( $# == 0 )); then set -- --seed 1 --runs 12; fi

cargo build --locked --manifest-path crates/slice-core/tests/tear/Cargo.toml \
    --target-dir "$dir/build" --bins
status=0
for model in "${models[@]}"; do
    test_id="${model//_/-}"
    tear test --host "$dir/build/debug/$model" --test "$test_id" "$@" || {
        code=$?
        if (( code > status )); then status=$code; fi
    }
done
exit "$status"
