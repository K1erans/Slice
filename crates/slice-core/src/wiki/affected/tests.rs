use super::*;
use crate::wiki::changes::{Changed, Hunk, Span};
use crate::wiki::write::lines_hash;
use crate::wiki::{Lines, PageId, Reason, Source};
use std::collections::BTreeMap;

/// One commit's files.
#[derive(Default)]
struct Tree(BTreeMap<String, String>);

impl Texts for Tree {
    fn text(&self, path: &str) -> Option<String> {
        self.0.get(path).cloned()
    }

    fn mentions(&self, words: &str) -> bool {
        let on_a_line = |text: &String| text.lines().any(|line| line.contains(words));
        self.0
            .iter()
            .any(|(path, text)| path.contains(words) || on_a_line(text))
    }
}

/// Two commits, built one file at a time.
#[derive(Default)]
struct World {
    before: Tree,
    after: Tree,
    changed: Vec<Changed>,
}

impl World {
    fn same(mut self, path: &str, text: &str) -> World {
        self.before.0.insert(path.into(), text.into());
        self.after.0.insert(path.into(), text.into());
        self
    }

    fn file(self, path: &str, old: &str, new: &str) -> World {
        self.renamed(path, path, old, new)
    }

    fn renamed(mut self, from: &str, to: &str, old: &str, new: &str) -> World {
        self.before.0.insert(from.into(), old.into());
        self.after.0.insert(to.into(), new.into());
        self.changed.push(Changed {
            old: Some(from.into()),
            new: Some(to.into()),
            hunks: hunks(old, new),
            binary: false,
            ignored: false,
        });
        self
    }

    fn deleted(mut self, path: &str, old: &str) -> World {
        self.before.0.insert(path.into(), old.into());
        self.changed.push(Changed {
            old: Some(path.into()),
            new: None,
            hunks: Vec::new(),
            binary: false,
            ignored: false,
        });
        self
    }

    fn added(mut self, path: &str, new: &str) -> World {
        self.after.0.insert(path.into(), new.into());
        self.changed.push(Changed {
            old: None,
            new: Some(path.into()),
            hunks: Vec::new(),
            binary: false,
            ignored: false,
        });
        self
    }

    fn ignored(mut self) -> World {
        self.changed.last_mut().unwrap().ignored = true;
        self
    }

    fn of(&self, page: &PageText) -> Affected {
        self.with(page, &[])
    }

    fn with(&self, page: &PageText, archived: &[&str]) -> Affected {
        let changes = Changes::of(self.changed.clone());
        let between = Between {
            before: &self.before,
            after: &self.after,
            changes: &changes,
            commit: "new",
        };
        let archived: Vec<String> = archived.iter().map(|t| (*t).to_owned()).collect();
        affected(page, &between, &archived)
    }
}

/// The hunks of a plain line diff: the longest common subsequence, as Git's without context.
fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let mut common = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i][j] = match a[i] == b[j] {
                true => common[i + 1][j + 1] + 1,
                false => common[i + 1][j].max(common[i][j + 1]),
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        let (from_i, from_j) = (i, j);
        while (i < a.len() || j < b.len()) && !(i < a.len() && j < b.len() && a[i] == b[j]) {
            if j == b.len() || (i < a.len() && common[i + 1][j] >= common[i][j + 1]) {
                i += 1;
            } else {
                j += 1;
            }
        }
        if (i, j) != (from_i, from_j) {
            let span = |from: usize, to: usize| Span {
                after: from as u32,
                count: (to - from) as u32,
            };
            out.push(Hunk {
                old: span(from_i, i),
                new: span(from_j, j),
            });
        }
        while i < a.len() && j < b.len() && a[i] == b[j] {
            (i, j) = (i + 1, j + 1);
        }
    }
    out
}

/// Lines `start` to `end` of `text`, cited at the baseline.
fn lines(path: &str, text: &str, start: u32, end: u32) -> Lines {
    let all: Vec<&str> = text.lines().collect();
    Lines {
        path: path.into(),
        start,
        end,
        hash: lines_hash(&all[start as usize - 1..end as usize].join("\n")),
        commit: "old".into(),
    }
}

fn page(body: &str, cited: &[Lines]) -> PageText {
    let sources = cited
        .iter()
        .zip(1..)
        .map(|(l, id)| (id.to_string(), Source::Code(l.clone())));
    PageText {
        id: PageId(1),
        title: "The ledger".into(),
        group: "Engineering".into(),
        questions: vec!["How long does it wait?".into()],
        body: body.into(),
        sources: sources.collect(),
        reasons: Vec::new(),
        kept_links: Vec::new(),
        baseline: "old".into(),
    }
}

/// A page that cites these lines once each.
fn citing(cited: &[Lines]) -> PageText {
    let markers: String = (1..=cited.len()).map(|n| format!("[^{n}]")).collect();
    page(&format!("It waits {markers}.\n"), cited)
}

/// Where source `id` stands now.
fn now(affected: &Affected, id: &str) -> Option<(String, u32, u32)> {
    let lines = affected.anchors.sources.get(id)?.lines()?;
    assert_eq!(lines.commit, "new");
    Some((lines.path.clone(), lines.start, lines.end))
}

const LEDGER: &str = "a\nb\ntimeout: 5,\nc\nd\ne\nf\n";

#[test]
fn a_changed_line_lists_the_page_and_points_at_what_replaced_it() {
    let new = LEDGER.replace("timeout: 5,", "// Why.\ntimeout: 8,");
    let world = World::default().file("l.ts", LEDGER, &new);
    let got = world.of(&citing(&[lines("l.ts", LEDGER, 3, 3)]));
    assert_eq!(got.why, [Why::LinesChanged("l.ts".into())]);
    assert_eq!(now(&got, "1"), Some(("l.ts".into(), 3, 4)));
    let Source::Code(at) = &got.anchors.sources["1"] else {
        panic!("still code")
    };
    assert_eq!(at.hash, lines_hash("// Why.\ntimeout: 8,"));
}

#[test]
fn a_file_that_changed_elsewhere_lists_the_page_and_moves_its_lines() {
    let new = LEDGER.replace("a\n", "a\nnew\nnewer\n");
    let world = World::default().file("l.ts", LEDGER, &new);
    let got = world.of(&citing(&[
        lines("l.ts", LEDGER, 3, 4),
        lines("l.ts", LEDGER, 1, 1),
    ]));
    assert_eq!(got.why, [Why::FileChanged("l.ts".into())], "once");
    assert_eq!(now(&got, "1"), Some(("l.ts".into(), 5, 6)));
    assert_eq!(now(&got, "2"), None, "it didn't move");
}

#[test]
fn a_rename_points_at_the_new_name_and_lists_only_a_page_that_says_the_old_one() {
    let world = World::default().renamed("src/l.ts", "lib/m.ts", LEDGER, LEDGER);
    let cited = [lines("src/l.ts", LEDGER, 3, 3)];
    let got = world.of(&citing(&cited));
    assert_eq!(got.why, []);
    assert_eq!(now(&got, "1"), Some(("lib/m.ts".into(), 3, 3)));

    let got = world.of(&page("In `src/l.ts` [^1].\n", &cited));
    assert_eq!(got.why, [Why::TermGone("src/l.ts".into())]);

    let new = LEDGER.replace("f\n", "g\n");
    let world = World::default().renamed("src/l.ts", "lib/m.ts", LEDGER, &new);
    let got = world.of(&citing(&cited));
    assert_eq!(got.why, [Why::FileChanged("lib/m.ts".into())]);
}

#[test]
fn a_deleted_file_lists_the_page_and_keeps_its_old_place() {
    let world = World::default().deleted("l.ts", LEDGER);
    let got = world.of(&citing(&[lines("l.ts", LEDGER, 3, 3)]));
    assert_eq!(got.why, [Why::FileGone("l.ts".into())]);
    assert_eq!(got.anchors, Anchors::default());
}

#[test]
fn deleted_lines_have_no_new_place() {
    let world = World::default().file("l.ts", LEDGER, "a\nb\ne\nf\n");
    let got = world.of(&citing(&[
        lines("l.ts", LEDGER, 3, 4),
        lines("l.ts", LEDGER, 4, 6),
    ]));
    assert_eq!(got.why, [Why::LinesChanged("l.ts".into())]);
    assert_eq!(now(&got, "1"), None);
    assert_eq!(now(&got, "2"), Some(("l.ts".into(), 3, 3)), "what is left");
}

#[test]
fn a_block_that_moved_within_its_file_counts_as_moved() {
    let old = "fn one() {\n    1\n}\n\nfn two() {\n    2\n}\n\nfn three() {\n    3\n    3\n}\n";
    let new = "fn three() {\n    3\n    3\n}\n\nfn two() {\n    2\n}\n\nfn one() {\n    1\n}\n";
    let world = World::default().file("l.rs", old, new);
    let got = world.of(&citing(&[
        lines("l.rs", old, 1, 3),
        lines("l.rs", old, 5, 7),
        lines("l.rs", old, 9, 12),
    ]));
    assert_eq!(got.why, [Why::FileChanged("l.rs".into())]);
    assert_eq!(now(&got, "1"), Some(("l.rs".into(), 10, 12)));
    assert_eq!(now(&got, "2"), Some(("l.rs".into(), 6, 8)));
    assert_eq!(now(&got, "3"), Some(("l.rs".into(), 1, 4)));
}

#[test]
fn of_the_same_text_twice_the_place_the_diff_gives_wins() {
    let old = "x\nretry\ny\nretry\nz\n";
    let world = World::default().file("l.rs", old, "new\nx\nretry\ny\nretry\nz\n");
    let got = world.of(&citing(&[lines("l.rs", old, 4, 4)]));
    assert_eq!(now(&got, "1"), Some(("l.rs".into(), 5, 5)));

    // Lines that were like the cited ones before aren't the cited ones now.
    let world = World::default().file("l.rs", old, "x\nretry\ny\nstop\nz\n");
    let got = world.of(&citing(&[lines("l.rs", old, 4, 4)]));
    assert_eq!(got.why, [Why::LinesChanged("l.rs".into())]);
    assert_eq!(now(&got, "1"), Some(("l.rs".into(), 4, 4)));
}

#[test]
fn a_name_that_is_gone_lists_the_page() {
    let world = World::default()
        .file(
            "a.rs",
            "fn retry_all() {}\nfn stay() {}\n",
            "fn stay() {}\n",
        )
        .same("b.rs", "kept_here\n");
    let body =
        "Calls `retry_all()`, `retry_all` and `stay`, never `made_up`.\n\n```\nold_only\n```\n";
    let got = world.of(&page(body, &[]));
    assert_eq!(
        got.why,
        [
            Why::TermGone("retry_all".into()),
            Why::TermGone("retry_all()".into())
        ]
    );
    let got = world.of(&page("Calls retry_all.\n\n```\nretry_all\n```\n", &[]));
    assert_eq!(got.why, [], "only code spans in the text");

    let world = World::default()
        .file("a.rs", "kept_here\n", "\n")
        .same("b.rs", "kept_here\n");
    assert_eq!(world.of(&page("See `kept_here`.\n", &[])).why, []);
}

#[test]
fn a_link_to_an_archived_page_lists_the_page() {
    let world = World::default();
    let body = "See [[old-runbook|the runbook]] and `[[Other]]`.\n";
    let got = world.with(&page(body, &[]), &["Old runbook", "Other"]);
    assert_eq!(got.why, [Why::PageArchived("Old runbook".into())]);
}

const COMMENTED: &str = "\
use std::fs;

/// Kept small: the host
/// drops large batches.
fn send() {
    let batch = 10;

    post(batch);
}

fn other() {
    1
}
";

fn takes_a_reason(text: &str, start: u32, end: u32) -> PageText {
    let comment = lines("l.rs", text, start, end);
    let mut page = page(
        "Batches are small, as the host drops large ones [^1].\n",
        std::slice::from_ref(&comment),
    );
    page.reasons.push(Reason {
        text: "Batches are small, as the host drops large ones.".into(),
        source: "1".into(),
        quote: "the host drops large batches".into(),
        comment: Some(comment),
    });
    page
}

#[test]
fn code_that_changed_around_a_comment_lists_the_page() {
    let page = takes_a_reason(COMMENTED, 3, 4);
    let changed = |from: &str, to: &str| {
        let new = COMMENTED.replace(from, to);
        assert_ne!(new, COMMENTED);
        World::default().file("l.rs", COMMENTED, &new).of(&page)
    };
    let (file, comment) = (
        Why::FileChanged("l.rs".into()),
        Why::CommentCode("l.rs".into()),
    );
    for (from, to) in [("batch = 10", "batch = 500"), ("post(batch)", "post(all)")] {
        assert_eq!(
            changed(from, to).why,
            [file.clone(), comment.clone()],
            "{from}"
        );
    }
    assert_eq!(
        changed("    1\n", "    2\n").why,
        std::slice::from_ref(&file),
        "another function"
    );
    assert_eq!(
        changed("\n    post", "\n\n    post").why,
        std::slice::from_ref(&file),
        "only a blank line"
    );

    let got = changed("use std::fs;\n", "use std::fs;\nuse std::io;\n");
    assert_eq!(got.why, [file]);
    let at = got.anchors.reasons[0].comment.as_ref().unwrap();
    assert_eq!((at.start, at.end, at.commit.as_str()), (4, 5, "new"));
    assert_eq!(got.anchors.reasons[0].text, page.reasons[0].text);
}

#[test]
fn the_code_a_comment_is_about() {
    // The comment's lines, and what stands around it.
    for (text, start, end, about) in [
        // A setting among others: up to the next one's comment.
        (
            "{\n  // why\n  a: 1,\n  // too\n  b: 2,\n}\n",
            2,
            2,
            "  a: 1,",
        ),
        ("a: 1\n# why\nb: 2\n\nc: 3\n", 2, 2, "b: 2"),
        // Part of a longer comment.
        (
            "// one\n// why\n// three\nfn f() {\n}\n\nx\n",
            2,
            2,
            "fn f() {\n}",
        ),
        // Python ends at the next line that isn't deeper after a blank one.
        (
            "# why\ndef f():\n    a\n\n    b\n\n\ndef g():\n    c\n",
            1,
            1,
            "def f():\n    a\n    b",
        ),
        // A docstring is about the function it stands in.
        (
            "x\n\ndef f():\n    \"\"\"Why.\"\"\"\n    a\n\n    b\n\ndef g():\n    c\n",
            4,
            4,
            "def f():\n    a\n    b",
        ),
        // Nothing right under it: the nearest lines.
        ("//! why\n\na\nb\nc\nd\n", 1, 1, "a\nb\nc"),
        ("a\nb\nc\nd\n// why\n", 5, 5, "b\nc\nd"),
        ("// why\n", 1, 1, ""),
    ] {
        let got = around::around(&numbered::Numbered::new(text), start, end).join("\n");
        assert_eq!(got, about, "{text:?}");
    }
}

#[test]
fn sources_that_only_old_revisions_cite_list_nothing() {
    let new = LEDGER.replace("timeout: 5,", "timeout: 8,");
    let world = World::default().file("l.ts", LEDGER, &new);
    let page = page(
        "Nothing is cited, `[^1]` is code.\n",
        &[lines("l.ts", LEDGER, 3, 3)],
    );
    let got = world.of(&page);
    assert_eq!(got.why, []);
    assert!(
        got.anchors.sources.contains_key("1"),
        "it is still pointed at"
    );
    let changes = Changes::of(world.changed.clone());
    assert_eq!(uncovered(&[page], &changes), ["l.ts"]);
}

#[test]
fn ignored_files_count_for_nothing() {
    let world = World::default()
        .file("gen.js", "old_name\nx\n", "y\n")
        .ignored();
    let page = page(
        "Calls `old_name` [^1].\n",
        &[lines("gen.js", "old_name\nx\n", 1, 1)],
    );
    assert_eq!(world.of(&page), Affected::default());
    assert_eq!(
        uncovered(&[page], &Changes::of(world.changed.clone())),
        [""; 0]
    );
}

#[test]
fn changed_files_no_page_cites_are_uncovered_under_either_name() {
    let world = World::default()
        .renamed("a.rs", "b.rs", LEDGER, LEDGER)
        .file("c.rs", "1\n", "2\n")
        .added("d.rs", "new\n")
        .deleted("e.rs", "old\n");
    let changes = Changes::of(world.changed.clone());
    let cites = |path: &str| citing(&[lines(path, LEDGER, 1, 1)]);
    assert_eq!(
        uncovered(&[cites("a.rs")], &changes),
        ["c.rs", "d.rs", "e.rs"]
    );
    assert_eq!(
        uncovered(&[cites("b.rs"), cites("c.rs")], &changes),
        ["d.rs", "e.rs"]
    );
    assert_eq!(uncovered(&[], &changes).len(), 4);
}

#[test]
fn odd_citations_never_panic() {
    let new = LEDGER.replace("timeout: 5,", "timeout: 8,");
    let world = World::default()
        .file("l.ts", LEDGER, &new)
        .file("empty", "x\n", "");
    for (path, start, end) in [
        ("l.ts", 0, 0),
        ("l.ts", 5, 2),
        ("l.ts", 3, u32::MAX),
        ("l.ts", u32::MAX, u32::MAX),
        ("empty", 1, 1),
        ("nowhere", 1, 1),
    ] {
        let cited = Lines {
            path: path.into(),
            start,
            end,
            hash: String::new(),
            commit: "old".into(),
        };
        world.of(&citing(&[cited]));
    }
}

#[test]
fn any_change_ends_and_lines_that_only_moved_read_the_same() {
    let mut seed = 11u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let bits = [
        "a\n",
        "b\n",
        "}\n",
        "\n",
        "    c\n",
        "// d\n",
        "é `x`\n",
        "f() {\n",
        "  \"\"\"\n",
    ];
    for round in 0..6000 {
        let mut text =
            |most| -> String { (0..next(most)).map(|_| bits[next(bits.len())]).collect() };
        let (old, new, body) = (format!("a\n{}", text(12)), text(14), text(6));
        let count = old.lines().count();
        let mut world = World::default().file("f", &old, &new);
        // Half of the time the hunks say nothing true.
        let honest = round % 2 == 0;
        if !honest {
            let mut span = || Span {
                after: [0, 1, 3, 9, u32::MAX][next(5)],
                count: [0, 1, 2, 7, u32::MAX][next(5)],
            };
            world.changed[0].hunks = (0..3)
                .map(|_| Hunk {
                    old: span(),
                    new: span(),
                })
                .collect();
        }
        let start = 1 + next(count);
        let end = start + next(count - start + 1);
        let cited = lines("f", &old, start as u32, end as u32);
        let mut page = page(
            &format!("{body}[[a]] `b` [^1]"),
            std::slice::from_ref(&cited),
        );
        page.reasons.push(Reason {
            text: "b".into(),
            source: "1".into(),
            quote: "b".into(),
            comment: Some(cited.clone()),
        });
        let got = world.with(&page, &["A"]);
        let listed = got.why.contains(&Why::LinesChanged("f".into()));
        let now = got.anchors.sources.get("1").and_then(Source::lines);
        if let Some(now) = now {
            let all: Vec<&str> = new.lines().collect();
            let there = all[now.start as usize - 1..now.end as usize].join("\n");
            assert_eq!(now.hash, lines_hash(&there));
            assert_eq!(listed, now.hash != cited.hash, "{old:?} {new:?} {cited:?}");
        } else if !listed && honest {
            let all: Vec<&str> = new.lines().collect();
            assert_eq!(lines_hash(&all[start - 1..end].join("\n")), cited.hash);
        }
    }
}

#[test]
fn a_huge_file_of_one_line_is_followed_quickly() {
    let old = "\n".repeat(400_000) + "x\n";
    let new = "x\n".to_owned() + &"\n".repeat(400_000);
    let mut world = World::default();
    world.before.0.insert("f".into(), old.clone());
    world.after.0.insert("f".into(), new);
    let all = Span {
        after: 0,
        count: u32::MAX,
    };
    world.changed.push(Changed {
        old: Some("f".into()),
        new: Some("f".into()),
        hunks: vec![Hunk { old: all, new: all }],
        binary: false,
        ignored: false,
    });
    let cited: Vec<Lines> = (0..3).map(|n| lines("f", &old, 1, 200_000 + n)).collect();
    let started = std::time::Instant::now();
    world.of(&citing(&cited));
    assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
}

#[test]
fn a_changed_line_is_not_followed_to_new_code_that_reads_like_it() {
    let old = "fn may_refund() {\n    return false;\n}\n\nfn other() {\n    1\n}\n";
    let new = old.replace("false", "true") + "\nfn is_admin() {\n    return false;\n}\n";
    let world = World::default().file("l.rs", old, &new);
    let got = world.of(&citing(&[lines("l.rs", old, 2, 2)]));
    assert_eq!(got.why, [Why::LinesChanged("l.rs".into())]);
    assert_eq!(now(&got, "1"), Some(("l.rs".into(), 2, 2)));

    // One that moved leaves nothing behind.
    let world = World::default().file("l.ts", LEDGER, "a\nb\nc\nd\ne\nf\ntimeout: 5,\n");
    let got = world.of(&citing(&[lines("l.ts", LEDGER, 3, 3)]));
    assert_eq!(got.why, [Why::FileChanged("l.ts".into())]);
    assert_eq!(now(&got, "1"), Some(("l.ts".into(), 7, 7)));

    // Without hunks nobody knows what stands in its old place.
    let mut world = World::default().file("l.ts", LEDGER, &format!("new\n{LEDGER}"));
    world.changed[0].hunks = vec![crate::wiki::changes::EVERYTHING];
    let got = world.of(&citing(&[lines("l.ts", LEDGER, 3, 3)]));
    assert_eq!(now(&got, "1"), Some(("l.ts".into(), 4, 4)));
}
