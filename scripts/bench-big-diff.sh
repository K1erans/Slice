#!/usr/bin/env bash
set -euo pipefail
echo "Running Slice big-diff responsiveness benchmark (budget: < 400ms)..."
cargo test --bin slice -- perf_bench::big_diff_responds_under_400ms --nocapture
