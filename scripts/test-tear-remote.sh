#!/usr/bin/env bash
# Run one remote-repository Tear model or the whole set. Pass Tear options after the model name.
set -euo pipefail
cd "$(dirname "$0")/.."
dir=target/tear-audit
export PATH="$PWD/$dir/node_modules/.bin:$PATH"
if ! command -v tear >/dev/null; then
    echo "Install Tear with npm install --prefix $dir --no-audit --no-fund @anomaly/tear@0.3.1" >&2
    exit 3
fi

# test name, then the binary that serves it
models=(
    rp-wire:rp-wire rp-parity:rp-parity rp-prepare:rp-prepare rp-push:rp-push rp-find:rp-find
    rp-install:rp-install rp-conn:rp-conn rp-reply:rp-reply rp-choice:rp-choice
    rp-harness:rp-harness rp-signin:rp-signin rp-setup:rp-setup rp-ssh:rp-ssh rp-ssh-hosts:rp-ssh
)
case "${1:-all}" in
    all) ;;
    rp-*)
        for m in "${models[@]}"; do
            if [[ ${m%%:*} == "$1" ]]; then models=("$m"); break; fi
        done
        [[ ${#models[@]} == 1 ]] || { echo "Unknown model $1" >&2; exit 3; }
        ;;
    *) echo "Usage: $0 [all|rp-...] [Tear options...]" >&2; exit 3 ;;
esac
if (( $# )); then shift; fi
if (( $# == 0 )); then set -- --seed 1 --runs 30; fi

cargo build --locked -p slice-server --features fixture
cargo build --locked --manifest-path tests/tear-remote/Cargo.toml --target-dir target/tear-remote --bins

rig=
stop_rig() {
    if [[ -n $rig ]]; then
        kill "$RP_SSHD_PID" "$RP_AGENT_PID" 2>/dev/null || true
        rm -rf "$RP_DIR"
    fi
}
trap stop_rig EXIT

# Tear allows 10 s per call by default. Slice itself waits longer on purpose: ssh's own 10 s
# connect timeout, up to 60 s for a server's hello, and rp-parity's Pile step snapshots both
# sides close to the frame cap in a debug build. 150 s still stops a call that hangs.
export TEAR_CALL_TIMEOUT_MS=${TEAR_CALL_TIMEOUT_MS:-150000}

status=0
for m in "${models[@]}"; do
    test=${m%%:*} bin=${m#*:}
    if [[ $bin == rp-ssh && -z $rig ]]; then
        rig=$(tests/tear-remote/rp-ssh-rig.sh)
        # shellcheck disable=SC1090
        source "$rig"
    fi
    tear test --host "target/tear-remote/debug/$bin" --test "$test" "$@" || {
        code=$?
        if (( code > status )); then status=$code; fi
    }
done
exit "$status"
