# Review invariants

Run `lean -DwarningAsError=true Review.lean` from this directory with Elan. The local toolchain file selects Lean 4.36.0. Only Lean's standard library is required.

From the repository root, [scripts/verify-review.sh](../../../../scripts/verify-review.sh) also runs Slice core's Rust tests and the five original Tear replays. Install the [Tear CLI](../tear/README.md) first.

## What Lean checks

[Review.lean](Review.lean) proves the decision rules over arbitrary finite inputs. The corresponding [Rust tests](../../src/read/tests.rs) exercise those rules through Git. Lean does not compile or verify the Rust source.

| Rule | Scope of the proof | Rust boundary |
| --- | --- | --- |
| Stash coverage | The merged list contains exactly the union of working-tree and index paths. If both inputs are individually unique, the result is unique. | [stash](../../src/read/patches.rs) reads both lists by the same stash object ID. The test includes a staged-only path, a shared path, and an untracked file. A shared path keeps its working-tree preview. |
| UTF-8 isolation | Any NUL-free UTF-8 section survives decoding unchanged at any position, even beside arbitrary invalid bytes. An invalid section yields no text. | [sections](../../src/read/patches.rs) splits Git output on byte boundaries before decoding. The tests cover U+FFFD and an invalid byte in the same batch. Hunk selection, binary notices and size limits follow decoding. |
| Review freshness | The selected config preserves the ordered conversion records. A change to them rejects staging and leaves the index alone. This includes adding `core.autocrlf=input`. With deterministic conversion, accepted writes match the reviewed conversion. | [config](../../src/read.rs) supplies settings for the target stamp. [apply](../../src/worktree.rs) checks the target before writing. The tests check all eight key patterns and compare Git object IDs before and after a fresh review. |

The staging model compares the inputs to the digest. It assumes no digest collision or ambiguous encoding for the two observations, stable external attributes and filters, and no concurrent mutation between the final check and Git's write. It covers changes between review and that check. Git subprocess behavior, parsing and the hash implementation are outside the proof.
