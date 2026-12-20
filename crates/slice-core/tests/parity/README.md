# Parity fixture

One pair of files and one pull request: every reader (slice-core, the merge App, Slice's queue) must give the
verdict in `expected.txt`. `expected.txt` is the verdict (`Ready`, `Waiting` or `Blocked`), the rule's name, then
each reason's text, one per line.

Read `slice-merge.yml` as the rules file and `slice-review.yml` as the review settings, both from the default
branch. The pull request, at head `p4r1ty0`:

- open, not a draft, not from a fork, by `sam`, `sam/invoice` into `main`; GitHub says mergeable (clean); no
  labels, no reviews, no checks, no required checks;
- changes `billing/invoice.rs` (+3 −1) and `vendor/lib/x.c` (+1 −0);
- the head arrived at 1000 (Unix seconds); one issue comment by `greptile-apps[bot]`, created and last edited at
  1100: `**Confidence score: 3/5**`.

Why that verdict: `billing/**` is sensitive in the review settings, so the risk tier is full and Small changes
doesn't apply (with the built-in sensitive paths it would). Billing applies; it needs an approval, and greptile's
score, read with the template from the review settings, is under 4. `vendor/**` is a Jev skip, which no rule here
asks about: it must change nothing.

## Shapes the two snapshot builders read differently

Each folder holds a rules file (`slice-merge.yml`; no review settings file, so the built-in settings) and the
`expected.txt` every reader must give for its pull request. Every pull request starts as: open, not a draft, by `sam`,
`sam/x` into `main` at head `abc1234`, GitHub says mergeable (clean), the head arrived at 1000, no labels, reviews,
comments or checks, and it changes `src/a.rs` (+1 −0). Each shape changes only this:

- `two-suites/`: two check runs named `test` on the head from different check suites: App 1's suite 11 failed at
  2000, App 2's suite 22 passed later, at 2100. The worst result of a name counts, so the failure blocks.
- `old-change-request/`: 102 reviews, oldest first: `bob` (can push) requests changes at 1500, a bot comments 100
  times (2000-2099), `carl` (can push) approves at 3000. Bob's change request is outside GraphQL's newest 100 and
  still blocks.
- `late-approval/`: the bot's 100 comments, then `carl`'s approval as the 101st review, past GraphQL's first 100:
  it counts.
- `many-files/`: changes 400 files `docs/f0.md` … `docs/f399.md` (+1 each), more than `compare` lists (300). Both
  read the whole list, and every file is under `docs/`.
- `too-many-files/`: changes 3,000 such files, all GitHub lists: nobody can read them all, so it blocks.
- `no-review-settings/`: changes `billing/invoice.rs` (+3 −1) and the repository has no review settings file. The
  built-in sensitive paths don't include `billing/**`, whatever this device's list says, so Small changes is Ready.
- `app-report/`: changes `src/net.rs` (+1). `report.txt` is what the merge App writes into its `Slice merge` check
  run on the head: Jev scored "makes no network calls" 0.2 on `src/net.rs:1-1`, and the App first saw the head at
  1000. Slice reads it from the check run and agrees with the App. The same report naming another head leaves Slice
  waiting on the App.
