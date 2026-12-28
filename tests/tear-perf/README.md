# Slice diff-virtualization & profiler Tear models

Isolated Tear test suite driving the real Slice desktop UI (`rune::Runtime<State>`),
virtualized diff stream (`views::diff::stream`), and in-app profiler (`src/profiler.rs`).

## Running

From the repository root (with `@anomaly/tear@0.3.1` installed in `target/tear-audit`):

```sh
npm install --prefix target/tear-audit --no-audit --no-fund @anomaly/tear@0.3.1
scripts/test-tear-perf.sh
```

Run a single model with custom options, e.g.:

```sh
scripts/test-tear-perf.sh perf-diff-nav --seed 1 --runs 25
scripts/test-tear-perf.sh perf-diff-stream --seed 1 --runs 30
scripts/test-tear-perf.sh perf-profiler --seed 1 --runs 30
```

## Models

| Model | Scope | Key invariants | Planted bug |
| --- | --- | --- | --- |
| [`perf-diff-nav`](src/bin/perf-diff-nav.rs) | Real 69-file / 23k-line big diff (`83a514d`) across History, PR Files, Stashes, Changes, Unified ↔ Split, scrolling, collapsing, and Profiler drawer | Every user action `< 400 ms` (scroll `< 150 ms`); closing/leaving settles in `<= 6` frames; mounted elements `< 4,000`; `profiler_ui.open` preserved across routes | `exceed-budget` |
| [`perf-diff-stream`](src/bin/perf-diff-stream.rs) | Flat virtualized diff stream (`views::diff::stream`) with multi-gap context expansion, collapse/expand, Unified ↔ Split, font size, whitespace, and PR line composers | Rendered DOM keys match oracle state (collapse hides body, mode matches `l0`/`r0/new`, all in-viewport revealed context lines render, fully expanded gaps remove separators, PR line composer mounts/unmounts, `< 2,500` elements) | `stale-version` |
| [`perf-profiler`](src/bin/perf-profiler.rs) | `crate::profiler` ring buffers, pause/resume, freeze capture (`>= 50 ms`), 4-thread concurrent worker logging, diff pipeline counters, `clear()`, and Chrome Trace JSON export | `frames <= 240`, `freezes <= 32`, `events <= 1000`; exact frame/freeze/cache counts; valid Perfetto `traceEvents` JSON; `diagnostic_summary()` coherent | `drop-freeze` |

## Real bug found & fixed by Tear

Running `perf-diff-stream` reproduced and shrunk a real stale-cache bug in `src/views/diff/stream.rs`:

- **Shortest sequence**: `ExpandContextDown` → `ExpandGap0All` (shrunk from 7 to 2 steps)
- **Assertion**: `gap0-expanded-replaces-separator`
- **Root cause**: `stream.rs` hashed only `s.diff_ui.revealed.len()` (number of files with any expanded context) into `virtual_rows_version`. Expanding a second gap in the *same* file kept `revealed.len() == 1`, leaving the old `gap0` separator cached in the virtual list alongside the newly revealed lines.
- **Fix**: Hash each file's `parsed.id` and `revealed(s, parsed.id)` slices into `virtual_rows_version`.
- **Replay token**: `tpbt1_VFBCVAEBsxiADk5zZUMCAAcKAAAAAAAGCgAAAADOUoKK` (passes with `--twice`).

## Launch model

[`launch`](src/bin/launch.rs) starts Slice the way `main` does, with a config folder and three real
Git repositories, and watches every frame. It opens, switches, signs out, quits mid-launch and
mid-open, and moves repositories away or breaks them. A launch that reopens a repository never
draws onboarding, lands on the last one opened, and no page or picker shows sample data.

```sh
scripts/test-tear-perf.sh launch --seed 1 --runs 400
scripts/test-tear-perf.sh launch --plant-bug --replay tpbt1_VFBCVAEBsxiADk5zZUMCAAcoAAAAAAACKAAAAABHnce0
```

## Planted-bug verification

The three diff and profiler models fail with exit code 1 under `--plant-bug` and pass with `--fixed --twice` on their shrunk replays:

```sh
scripts/test-tear-perf.sh perf-diff-nav --plant-bug --replay tpbt1_VFBCVAEBsxiADk5zZUMCAAAGAAAAAAAECgAAAADMRQzD
scripts/test-tear-perf.sh perf-diff-stream --plant-bug --replay tpbt1_VFBCVAEBsxiADk5zZUMBAAAKAAAAAOr6jMU
scripts/test-tear-perf.sh perf-profiler --plant-bug --replay tpbt1_VFBCVAEBAxkeFdZKI4UBAAIJAAAAAJALUoE
```
