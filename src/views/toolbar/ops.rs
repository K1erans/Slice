//! Completing mock sync ops: what push / pull / fetch / publish do to the mock state.

use rune::Tx;

use crate::state::*;

/// Called by `state::poll` when a mock op started with `State::run_op` is due.
pub fn complete_op(s: &mut State, op: MockOp, tx: &mut Tx) {
    let branch = s.branch().name.clone();
    match op {
        MockOp::Push => {
            let n = s.branch().ahead.max(s.unpushed_count());
            mark_pushed(s);
            s.toast(format!("Pushed {} to origin/{branch}", commits(n)), false, tx);
        }
        MockOp::Publish => {
            s.branch_mut().published = true;
            mark_pushed(s);
            s.toast(format!("Published {branch} to origin"), false, tx);
        }
        MockOp::Pull => {
            let n = s.branch().behind;
            s.last_fetched = "just now".into();
            if n == 0 {
                s.toast(format!("{branch} is already up to date"), false, tx);
                return;
            }
            // Diverged (local commits too): the mock merge stops on conflicts.
            if s.branch().ahead > 0 && s.merge.is_none() {
                crate::views::conflicts::start(s, tx);
                return;
            }
            s.branch_mut().behind = 0;
            for i in (0..n).rev() {
                let c = fake_commit(s.toolbar_ui.pulled, i);
                s.toolbar_ui.pulled += 1;
                s.commits.insert(0, c);
            }
            if let Some(c) = s.commits.first() {
                let (summary, author) = (c.summary.clone(), c.author.clone());
                let b = s.branch_mut();
                b.last_commit_summary = summary;
                b.last_commit_age = "just now".into();
                b.author = author;
            }
            s.toast(format!("Pulled {} from origin", commits(n)), false, tx);
        }
        MockOp::Fetch => {
            s.last_fetched = "just now".into();
            s.toolbar_ui.fetches += 1;
            // Deterministic "realism": the first fetch finds a teammate's new commit.
            if s.toolbar_ui.fetches == 1 && s.branch().published && s.branch().behind == 0 {
                s.branch_mut().behind = 1;
                s.toast("Fetched origin: 1 new commit to pull", false, tx);
            } else {
                s.toast("Fetched origin: up to date", false, tx);
            }
        }
    }
}

/// "1 commit" / "3 commits".
fn commits(n: usize) -> String {
    if n == 1 { "1 commit".into() } else { format!("{n} commits") }
}

/// The current branch matches origin: nothing ahead, every commit pushed.
fn mark_pushed(s: &mut State) {
    s.branch_mut().ahead = 0;
    for c in &mut s.commits {
        c.unpushed = false;
    }
}

/// A plausible teammate commit arriving with a mock pull. `seq` keeps SHAs unique.
fn fake_commit(seq: u32, i: usize) -> Commit {
    const POOL: &[(&str, &str, &str, &str, &str)] = &[
        (
            "Retry ledger writes on 503",
            "Wraps LedgerClient.write in the shared backoff helper.",
            "priya",
            "PR",
            "src/ledger/client.ts",
        ),
        (
            "Bump stripe-node to 14.21",
            "Picks up the fix for idempotency key reuse on retries.",
            "sam",
            "SM",
            "package.json",
        ),
        (
            "Log refund ids at info level",
            "Support asked for these when tracing double refunds.",
            "jun",
            "JN",
            "src/refunds/handler.ts",
        ),
        (
            "Tighten currency validation",
            "Rejects lowercase ISO codes before they reach the ledger.",
            "priya",
            "PR",
            "src/payments/validate.ts",
        ),
    ];
    let (summary, description, author, initials, path) = POOL[(seq as usize + i) % POOL.len()];
    let sha = format!("{:08x}e1d2c3b4a5968778695a4b3c2d1e0f9a8b7c6d", 0x5a1e_0000u32.wrapping_add(seq * 7919));
    let unified = format!(
        "@@ -12,3 +12,4 @@\n   // {summary}\n-  const legacy = true;\n+  const legacy = false;\n+  // {author}\n }}\n"
    );
    Commit {
        stats: None,
        sha,
        summary: summary.into(),
        description: description.into(),
        author: author.into(),
        author_initials: initials.into(),
        age: "just now".into(),
        unpushed: false,
        tags: Vec::new(),
        files: vec![FileDiff::new(path, &unified)],
    }
}
