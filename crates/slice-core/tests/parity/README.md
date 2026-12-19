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
