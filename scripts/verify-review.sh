#!/usr/bin/env bash
# Check the decision rules and run the original Git and protocol regressions.
set -euo pipefail
cd "$(dirname "$0")/.."
(
    cd crates/slice-core/tests/formal
    lean -DwarningAsError=true Review.lean
)
cargo test --locked -p slice-core

scripts/test-tear.sh stash --replay tpbt1_VFBCVAEBsxiADk5zZUMFAAABAAAAAAABAwAAAAAAAAIAAAAAAAIDAAAAAAAAAQAAAADEBg9P --twice
scripts/test-tear.sh patches --replay tpbt1_VFBCVAEB5RciQB5AGK4CAAAEAAAAAAABBAAAAAAr5ewX --twice
scripts/test-tear.sh history --replay tpbt1_VFBCVAEBsxiADk5zZUMCAAADAAAAAQACAAABAwAAAAEAAgAgEdcM --twice
scripts/test-tear.sh frames --replay tpbt1_VFBCVAEBKF0RD4F5daICAAEFAAAAAAACAwAAAAB2Lpxa --twice
scripts/test-tear.sh stale --replay tpbt1_VFBCVAEBMNMvF0Lztt0CAAMEAAAAAAACBAAAAABlBWMB --twice
