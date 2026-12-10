//! The small guides the mock "agent" writes for anything that isn't PR #1482:
//! local changes, a branch, and the other PRs (and stack layers). Two chapters
//! at most (the core change, then config and glue), tests set aside, no
//! whiteboard. Also the fake progress log for each.
//!
//! OWNER: review shell agent.

use crate::guide::*;
use crate::state::FileDiff;

/// Seconds between two progress lines while "Writing the guide".
pub const STEP: f64 = 0.5;

fn is_test(path: &str) -> bool {
    path.starts_with("test/")
        || path.starts_with("tests/")
        || path.contains("/test/")
        || path.contains("/tests/")
        || path.contains(".test.")
        || path.contains(".spec.")
        || path.contains("_test.")
}

/// The core of a change: source files, not config or dotfiles.
fn is_core(path: &str) -> bool {
    path.starts_with("src/") && !path.contains("/config/") && !path.ends_with(".json")
}

/// "+214 −97" for a set of files.
pub fn line_totals(files: &[FileDiff]) -> (usize, usize) {
    files.iter().fold((0, 0), |(a, d), f| (a + f.additions(), d + f.deletions()))
}

/// One sentence on what changed in one file, from its first added line.
fn summarize(f: &FileDiff) -> String {
    let first = f
        .unified
        .lines()
        .find(|l| l.starts_with('+') && !l.starts_with("+++") && l.trim_start_matches('+').trim().len() > 3)
        .map(|l| l.trim_start_matches('+').trim().to_owned());
    let counts = format!("+{} −{}", f.additions(), f.deletions());
    match first {
        Some(line) => {
            let short: String = if line.chars().count() > 64 {
                format!("{}…", line.chars().take(63).collect::<String>())
            } else {
                line
            };
            format!("Adds `{short}` ({counts}).")
        }
        None => format!("Removes lines ({counts})."),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn names(files: &[&FileDiff]) -> String {
    let v: Vec<String> = files.iter().map(|f| format!("`{}`", file_name(&f.path))).collect();
    match v.len() {
        0 => String::new(),
        1 => v[0].clone(),
        n => format!("{} and {}", v[..n - 1].join(", "), v[n - 1]),
    }
}

/// A two-chapter guide (core change, then config and glue) for `files`.
pub fn small_guide(title: &str, intent: &str, files: &[FileDiff]) -> Guide {
    let tests: Vec<&FileDiff> = files.iter().filter(|f| is_test(&f.path)).collect();
    let code: Vec<&FileDiff> = files.iter().filter(|f| !is_test(&f.path)).collect();
    let mut core: Vec<&FileDiff> = code.iter().copied().filter(|f| is_core(&f.path)).collect();
    let mut glue: Vec<&FileDiff> = code.iter().copied().filter(|f| !is_core(&f.path)).collect();
    if core.is_empty() && !glue.is_empty() {
        core.push(glue.remove(0));
    }
    if glue.is_empty() && core.len() > 1 {
        glue.push(core.pop().expect("core has two files"));
    }

    let refs = |list: &[&FileDiff]| -> Vec<DiffRef> {
        list.iter().map(|f| DiffRef { file: f.path.clone(), summary: summarize(f) }).collect()
    };
    let layout = |list: &[&FileDiff]| -> String {
        list.iter()
            .map(|f| format!("{}  +{} −{}", f.path, f.additions(), f.deletions()))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut sections = Vec::new();
    if !core.is_empty() {
        sections.push(Section {
            title: "What the change does".into(),
            overview: format!(
                "The heart of it is in {}. Read these first: everything else follows from them.\n\n- Plain code: reverting it puts the old behaviour back.\n- Nothing here moves or deletes data.",
                names(&core)
            ),
            door: Some(Door {
                kind: DoorKind::TwoWay,
                reason: "Plain code: reverting it undoes it. No data is moved.".into(),
                blast_radius: "Small".into(),
                ramifications: "If it's wrong, the callers of these files see it first.".into(),
            }),
            sketch: Some(Sketch { format: SketchFormat::Tree, label: "File layout".into(), content: layout(&core) }),
            diffs: refs(&core),
            deep_read: None,
            role: None,
        });
    }
    if !glue.is_empty() {
        sections.push(Section {
            title: "Config and the glue around it".into(),
            overview: format!(
                "{} follow from the core change: settings, wiring and examples. Skim them for names and defaults.",
                names(&glue)
            ),
            door: Some(Door {
                kind: DoorKind::TwoWay,
                reason: "Config and glue: cheap to change again.".into(),
                blast_radius: "Minimal".into(),
                ramifications: "A wrong default shows up at start-up, not in production data.".into(),
            }),
            sketch: None,
            diffs: refs(&glue),
            deep_read: None,
            role: None,
        });
    }

    let (adds, dels) = line_totals(files);
    Guide {
        title: title.into(),
        intent: intent.into(),
        overview: Some(format!(
            "{} files, +{adds} −{dels}. {} chapter{}: the core change first, then the glue.",
            files.len(),
            sections.len(),
            if sections.len() == 1 { "" } else { "s" }
        )),
        sections,
        unplaced: Vec::new(),
        tests: refs(&tests),
        tests_overview: if tests.is_empty() {
            String::new()
        } else {
            format!("{} test file{} set aside here.", tests.len(), if tests.len() == 1 { "" } else { "s" })
        },
        whiteboard: None,
        plan: None,
    }
}

/// What the fake agent prints while writing a small guide.
pub fn progress_lines(files: &[FileDiff], is_pr: bool) -> Vec<String> {
    let (adds, dels) = line_totals(files);
    let mut lines = vec![format!("Reading the patch: {} files, +{adds} −{dels}", files.len())];
    for f in files.iter().filter(|f| !is_test(&f.path)).take(3) {
        lines.push(format!("Reading {}", f.path));
    }
    if is_pr {
        lines.push("Reading the PR description".into());
    }
    lines.push("Grouping files into chapters".into());
    lines.push("Calling doors: nothing hard to undo → two-way".into());
    if files.iter().any(|f| is_test(&f.path)) {
        lines.push("Moving test files into the Tests card".into());
    }
    lines.push("Validating the guide".into());
    lines
}

/// #1485 is only in the stack (not in the inbox): its patch, for its small guide.
pub fn pr_1485_files() -> Vec<FileDiff> {
    vec![
        FileDiff::new(
            "src/dashboard/refunds/ReceiptCell.tsx",
            "@@ -0,0 +1,14 @@\n+import type { LedgerReceipt } from \"../../ledger/client\";\n+\n+export function ReceiptCell({ receipt }: { receipt?: LedgerReceipt }) {\n+  if (!receipt) return <span className=\"muted\">No receipt</span>;\n+  return (\n+    <a href={`/ledger/receipts/${receipt.id}`} title={receipt.bookedAt}>\n+      {receipt.id.slice(0, 8)}\n+    </a>\n+  );\n+}\n",
        ),
        FileDiff::new(
            "src/dashboard/refunds/RefundsTable.tsx",
            "@@ -12,6 +12,7 @@ export function RefundsTable({ rows }: Props) {\n         <th>Amount</th>\n         <th>Status</th>\n+        <th>Receipt</th>\n       </tr>\n@@ -24,5 +25,6 @@ export function RefundsTable({ rows }: Props) {\n           <td>{formatMoney(r.amount)}</td>\n           <td>{r.status}</td>\n+          <td><ReceiptCell receipt={r.receipt} /></td>\n         </tr>\n",
        ),
        FileDiff::new(
            "test/dashboard/ReceiptCell.test.tsx",
            "@@ -0,0 +1,6 @@\n+it(\"links to the ledger receipt\", () => {\n+  render(<ReceiptCell receipt={{ id: \"rcpt_1234abcd\", bookedAt: \"\" }} />);\n+  expect(screen.getByRole(\"link\")).toHaveTextContent(\"rcpt_123\");\n+});\n",
        ),
    ]
}
