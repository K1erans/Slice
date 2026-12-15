# Slice core Tear models

From the repository root, install the CLI locally and run the models with Rust and Git available.

```sh
npm install --prefix target/tear-audit --no-audit --no-fund @anomaly/tear@0.3.1
scripts/test-tear.sh
```

The runner builds this isolated Cargo workspace, then runs each model with seed 1, up to 12 trials and 10 steps per trial. It continues after a finding and returns the highest exit code. Tear exits 1 for reproduced failures. For one model with custom options, use e.g. `scripts/test-tear.sh stash --seed 1 --runs 12`.

The Git hosts operate on disposable repositories using Slice's fixture. The frame host sends real protocol bytes through the server in memory. Every model uses `State = ()`. The stash host retains the observed contents for comparison after pop. The staging host retains the target and Git blob from review. History runs up to two actions concurrently with commit IDs pinned at the start of the round.

## Original failures and regression checks

Before the fixes each sequence below reproduced the stated failure with Git 2.56.1 and Tear 0.3.1. All five now pass with `--twice`. The unrestricted run `scripts/test-tear.sh all --runs 30 --seed 1` passed 150 trials over 1,393 steps.

Run `scripts/verify-review.sh` from the repository root to check the [Lean proofs](../formal/README.md), run the core tests, and replay all five sequences.

| Model | Shortest sequence observed | Assertion | Original result |
| --- | --- | --- | --- |
| [stash](src/bin/stash.rs) | Edit → Stage → Edit → Stash → Pop | `stash-preview` | Restoring the working file to its base contents leaves an edit staged. The preview lists `[]` instead of `["file"]`. Pop restores both the index and working file correctly. |
| [patches](src/bin/patches.rs) | Edit → EditOther | `patch-hunks` | A valid UTF-8 hunk containing U+FFFD becomes “Binary or non-UTF-8 file. No text preview.” when another file contains byte 0xff. |
| [history](src/bin/history.rs) | Advance → Latest | `stats-paths@/0` | The patch reports the renamed path `"c\u0001file"`. The stats parser splits on byte 0x01 and returns `"c"`. This also happens without overlapping requests. |
| [frames](src/bin/frames.rs) | Header (1 byte) → Disconnect | `truncated-frame` | The server returns `Ok(())` for a partial length header. EOF within a body produces `UnexpectedEof`. |
| [stale](src/bin/stale.rs) | Normalize → Stage | `stage-reviewed-blob` | Setting `core.autocrlf=input` after review leaves the target usable. Git stages LF (`5626abf`) where the earlier hash was CRLF (`052d31e`). This assumes a review should bind the prospective Git blob. The conversion itself is normal Git behavior. |

The exact replay tokens are in [the verification script](../../../../scripts/verify-review.sh).

## Model checks

Each control excluded one triggering action. All five passed 6/6 trials, with 60 steps each except stale (24). These limited runs check the harness.

```sh
scripts/test-tear.sh stash --fixed --seed 1 --runs 6 --weight Stage=0
scripts/test-tear.sh patches --fixed --seed 1 --runs 6 --weight EditOther=0
scripts/test-tear.sh history --fixed --seed 1 --runs 6 --weight Advance=0
scripts/test-tear.sh frames --fixed --seed 1 --runs 6 --weight Header=0
scripts/test-tear.sh stale --fixed --seed 1 --runs 6 --weight Normalize=0
```

These test-only faults each reproduced with exit 1. Replacing `--plant-bug` with `--fixed` on the same five tokens gave five passing replays. The flag only disables the injected fault.

```sh
scripts/test-tear.sh stash --plant-bug --replay tpbt1_VFBCVAEBrRWyGHg5Xm4DAAABAAAAAAACAwAAAAAAAAEAAAAA_Finvw --twice
scripts/test-tear.sh patches --plant-bug --replay tpbt1_VFBCVAEB5RciQB5AGK4CAAAEAAAAAAACBAAAAAAfWSfN --twice
scripts/test-tear.sh history --plant-bug --replay tpbt1_VFBCVAEBsxiADk5zZUMBAAEDAAAAAQACAKJRSF0 --twice
scripts/test-tear.sh frames --plant-bug --replay tpbt1_VFBCVAEBKF0RD4F5daICAAAFAAAAAAAFBgAAAAAY4YmO --twice
scripts/test-tear.sh stale --plant-bug --replay tpbt1_VFBCVAEBGcIRNbPWLX0CAAEEAAAAAAACBAAAAACXHuZt --twice
```

| Fault | Failed assertion | Other assertions beyond the reproductions above |
| --- | --- | --- |
| `lose-edit` | `stash-round-trip@/worktree` | `stash-action`, `stash-snapshot` |
| `drop-staged` | `patch-present` | `snapshot-readable`, `changed-path`, `rename-source`, `changed-count`, `git-diff`, `patch-path`, `non-utf8-preview`, `rename-preview` |
| `skip-tip` | `stats-present` | `load-stats`, `load-patch`, `stats-count` |
| `drop-last-byte` | `complete-stream` | `encode-hello` |
| `refresh-without-review` | `stage-reviewed-blob` | `read-target`, `rejection-keeps-index-empty`, `stage-only-if-fresh` |
