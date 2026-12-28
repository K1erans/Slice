//! Changes keeps the open diff's elements between frames (`rune::memo`): typing a commit
//! summary leaves them alone, and everything the diff draws from builds them again.
use super::*;
use crate::local::{fixture::Repo, tests::settle};
use crate::state::{DiffMode, FileDiff};

const BODY: &str = "changes/diff/body";

/// The build of the diff on show: a new number each time its elements are built from new inputs.
fn version(rt: &Runtime<State>) -> u64 {
    let e = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(BODY)).expect("a diff is open");
    e.memo.expect("the diff is kept between frames").1
}

/// Whether `e` is, or is inside, an element whose key starts with `key`.
fn within(e: &rune::ElementInfo, key: &str) -> bool {
    !e.exiting && e.path.contains(&key.replace('/', "%2F"))
}

/// Everything the diff shows and where.
fn drawn(rt: &Runtime<State>) -> Vec<String> {
    let all: Vec<_> = rt
        .elements()
        .iter()
        .filter(|e| within(e, BODY))
        .map(|e| {
            let size = e.text_style.as_ref().map(|t| t.size);
            format!("{} {:?} {:?} {:?} {:?} {:?} {size:?}", e.path, e.text, e.label, e.target, e.fill, e.text_color)
        })
        .collect();
    assert!(!all.is_empty());
    all
}

fn shows(rt: &Runtime<State>, text: &str) -> bool {
    rt.elements().iter().any(|e| within(e, BODY) && e.text.as_deref() == Some(text))
}

/// `step` changes the diff, and what shows then is what building it from scratch gives.
fn updates(rt: &mut Runtime<State>, what: &str, step: impl FnOnce(&mut Runtime<State>)) {
    let (kept, before) = (version(rt), drawn(rt));
    step(rt);
    run(rt, 0.3);
    let after = drawn(rt);
    assert_ne!(version(rt), kept, "{what}: builds the diff again");
    assert!(before != after, "{what}: shows");
    // Rune builds every memo again when the system appearance changes. Slice has its own theme.
    let kept = version(rt);
    rt.set_system_dark(false);
    run(rt, 0.1);
    assert_ne!(version(rt), kept);
    assert!(drawn(rt) == after, "{what}: the diff was stale");
    rt.set_system_dark(true);
    run(rt, 0.1);
}

/// Presses the element showing `text` under `key`.
fn press_text(rt: &mut Runtime<State>, key: &str, text: &str) {
    let e = rt.elements().into_iter().find(|e| within(e, key) && e.text.as_deref() == Some(text));
    let [x, y, w, h] = e.unwrap_or_else(|| panic!("no {text} in {key}")).rect;
    rt.pointer_down(x + w / 2.0, y + h / 2.0);
    rt.pointer_up(x + w / 2.0, y + h / 2.0);
}

/// Changes on `src/ledger/client.ts`, whose unchanged lines expand.
fn client() -> Runtime<State> {
    let mut rt = app();
    rt.state.route = Route::Changes;
    rt.state.changes_ui.selected = Some(rt.state.changes[1].path.clone());
    run(&mut rt, 0.3);
    rt
}

#[test]
fn typing_a_commit_message_keeps_the_open_diff() {
    let mut rt = client();
    let (kept, before) = (version(&rt), drawn(&rt));
    rt.click("changes/summary");
    run(&mut rt, 0.1);
    for c in ["F", "i", "x"] {
        type_text(&mut rt, c);
        assert_eq!(version(&rt), kept, "no line is built again");
    }
    rt.click("changes/description");
    run(&mut rt, 0.1);
    type_text(&mut rt, "Why");
    assert_eq!((rt.state.changes_ui.summary.text.as_str(), rt.state.changes_ui.description.text.as_str()), ("Fix", "Why"));
    assert_eq!(version(&rt), kept);
    assert!(drawn(&rt) == before);
}

#[test]
fn everything_the_open_diff_draws_from_updates_it() {
    let mut rt = client();
    updates(&mut rt, "expanding a gap", |rt| rt.click(&format!("{BODY}/gap0/up")));
    updates(&mut rt, "expanding it again", |rt| rt.click(&format!("{BODY}/gap0/all")));
    updates(&mut rt, "split", |rt| ctrl(rt, 'd', true));
    assert_eq!(rt.state.diff_mode, DiffMode::Split);
    updates(&mut rt, "unified", |rt| ctrl(rt, 'd', true));
    updates(&mut rt, "theme", |rt| rt.update(|s, _| s.settings.theme_id = "slice-light".into()));
    updates(&mut rt, "font size", |rt| rt.update(|s, _| s.settings.diff_font_size += 2));
    updates(&mut rt, "whitespace", |rt| rt.update(|s, _| s.settings.show_whitespace = true));
    updates(&mut rt, "another file", |rt| rt.click("changes/file/0"));
    updates(&mut rt, "back to the first", |rt| rt.click("changes/file/1"));

    // Code colours are spans, which `drawn` can't see: a theme that changes only those.
    let kept = version(&rt);
    let mut theme = rt.state.settings.theme().clone();
    theme.id = "mine".into();
    theme.palette.code.keyword = theme.palette.code.string;
    rt.update(|s, _| {
        s.settings.custom_themes.push(theme);
        s.settings.theme_id = "mine".into();
    });
    run(&mut rt, 0.1);
    assert_ne!(version(&rt), kept, "code colours");
}

#[test]
fn code_in_the_kept_diff_can_be_selected() {
    let mut rt = client();
    let kept = version(&rt);
    let select = |rt: &mut Runtime<State>| {
        let lines = rt.elements().into_iter().filter(|e| within(e, &format!("{BODY}/h0/")));
        let code = lines.into_iter().find(|e| e.text.as_ref().is_some_and(|t| t.trim().len() > 12)).expect("a line of code");
        let ([x, y, w, h], text) = (code.rect, code.text.unwrap());
        rt.pointer_down(x + 0.5, y + h / 2.0);
        rt.pointer_move(x + w / 2.0, y + h / 2.0);
        rt.pointer_move(x + w - 0.5, y + h / 2.0);
        rt.pointer_up(x + w - 0.5, y + h / 2.0);
        run(rt, 0.1);
        text
    };
    let text = select(&mut rt);
    assert_eq!(rt.selected_text(), Some(text.clone()));
    // Drawn again from the kept lines, it stays.
    rt.invalidate();
    run(&mut rt, 0.1);
    assert_eq!((version(&rt), rt.selected_text()), (kept, Some(text.clone())));
    // Selecting reads the new lines after the diff changes.
    rt.update(|s, _| s.settings.show_whitespace = true);
    run(&mut rt, 0.1);
    let spaced = select(&mut rt);
    assert_ne!(spaced, text);
    assert_eq!(rt.selected_text(), Some(spaced));
}

#[test]
fn staged_unstaged_and_a_refresh_update_a_local_diff() {
    let repo = Repo::new();
    let file = repo.root.join("a.rs");
    std::fs::write(&file, "let a = 1;\n").unwrap();
    repo.git(&["add", "a.rs"]);
    repo.git(&["commit", "-qm", "Start"]);
    std::fs::write(&file, "let a = 2;\n").unwrap();
    repo.git(&["add", "a.rs"]);
    std::fs::write(&file, "let a = 3;\n").unwrap();
    let mut rt = app();
    rt.update(|s, tx| crate::local::open(s, crate::local::Open::Existing(repo.root.clone()), tx));
    settle(&mut rt);
    rt.state.route = Route::Changes;
    run(&mut rt, 0.3);
    assert!(shows(&rt, "let a = 2;") && !shows(&rt, "let a = 3;"), "the staged version");

    updates(&mut rt, "unstaged", |rt| press_text(rt, "changes/side", "Unstaged"));
    assert!(shows(&rt, "let a = 3;") && !shows(&rt, "let a = 1;"));
    std::fs::write(&file, "let a = 4;\n").unwrap();
    updates(&mut rt, "a refresh after an edit", |rt| {
        ctrl(rt, 'r', false);
        settle(rt);
    });
    assert!(shows(&rt, "let a = 4;") && !shows(&rt, "let a = 3;"));
    updates(&mut rt, "staged", |rt| press_text(rt, "changes/side", "Staged"));
    assert!(shows(&rt, "let a = 1;") && shows(&rt, "let a = 2;"));

    // A local diff without lines says why. The demo's words differ for the same diff.
    rt.update(|s, _| {
        s.local.entries.clear();
        s.changes[0].diff = FileDiff::new("a.rs", "Unmerged changes");
    });
    run(&mut rt, 0.1);
    assert!(shows(&rt, "Unmerged changes"));
    updates(&mut rt, "leaving the local repository", |rt| rt.update(|s, _| s.local.target = None));
    assert!(shows(&rt, "No textual changes"));
}

#[test]
fn long_code_wraps_and_split_pairs_stay_aligned_after_resize() {
    let mut rt = client();
    let token = "a".repeat(180);
    let patch = format!("@@ -1,2 +1,2 @@\n-short\n+{token}\n after\n");
    rt.update(|s, _| {
        let f = &mut s.changes[1];
        f.diff = FileDiff::new(&f.path, &patch);
    });
    for mode in [DiffMode::Unified, DiffMode::Split] {
        rt.update(|s, _| s.diff_mode = mode);
        let mut prev = 0.0;
        for width in [1440.0, 1080.0] {
            rt.set_viewport((width, 900.0), 1.0);
            run(&mut rt, 0.2);
            let elements = rt.elements();
            let lines = |label: &str| elements.iter()
                .filter(|e| within(e, BODY) && e.text.as_deref() == Some(label))
                .map(|e| e.rect)
                .collect::<Vec<_>>();
            let [x, y, w, h] = lines(&token)[0];
            assert!(x + w <= width, "code stays inside the pane");
            assert!(h > prev && h > lines("short")[0][3], "long tokens reflow at {width}");
            prev = h;
            let after = lines("after");
            assert_eq!(after.len(), if mode == DiffMode::Split { 2 } else { 1 });
            for rect in after {
                assert!(rect[1] >= y + h - 1.0, "next line overlaps wrapped code");
                assert!((rect[1] - y - h).abs() <= 1.0, "unexpected gap after wrapped code");
            }
        }
    }
}

#[test]
fn wrapped_context_and_changes_scroll_across_chunks_after_resize() {
    // 25 expanded lines and a 50-line hunk both cross the 24-line chunk boundary.
    let lines: Vec<_> = (0..75).map(|i| format!("row{i:02}_{}", "x".repeat(130))).collect();
    let patch = format!("@@ -26,1 +26,50 @@\n {}\n+{}\n", lines[25], lines[26..].join("\n+"));
    for mode in [DiffMode::Unified, DiffMode::Split] {
        let mut rt = client();
        rt.update(|s, _| {
            s.diff_mode = mode;
            let f = &mut s.changes[1];
            f.diff = FileDiff::new(&f.path, &patch);
            f.diff.head = Some(lines.join("\n").into());
        });
        run(&mut rt, 0.1);
        rt.click(&format!("{BODY}/gap0/all"));
        run(&mut rt, 0.1);
        assert!(shows(&rt, &lines[0]));

        for width in [1440.0, 1080.0] {
            rt.set_viewport((width, 900.0), 1.0);
            run(&mut rt, 0.1);
            let mut reached_end = false;
            let mut seen = vec![false; lines.len()];
            for _ in 0..40 {
                let elements = rt.elements();
                let [_, top, _, height] = elements.iter()
                    .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("changes/diff-scroll/")))
                    .unwrap().rect;
                // Split context appears twice at the same height. Keep one rect per line.
                let rects: std::collections::HashMap<_, _> = elements.iter()
                    .filter_map(|e| Some((e.text.as_deref()?, e)))
                    .filter(|(_, e)| within(e, BODY))
                    .map(|(text, e)| (text, e.rect))
                    .collect();
                let mut previous: Option<(usize, f32)> = None;
                for (i, line) in lines.iter().enumerate() {
                    let Some(&[x, y, w, h]) = rects.get(line.as_str()) else { continue };
                    if y >= top + height || y + h <= top {
                        continue;
                    }
                    assert!(x + w <= width && h > 22.0, "line {i} should wrap");
                    if let Some((last, bottom)) = previous {
                        assert_eq!(i, last + 1);
                        assert!((y - bottom).abs() <= 1.0, "{mode:?} at {width}, gap or overlap before line {i}");
                    }
                    seen[i] = true;
                    previous = Some((i, y + h));
                    reached_end = i == lines.len() - 1 && y + h <= top + height + 1.0;
                }
                if reached_end {
                    break;
                }
                rt.wheel(width - 100.0, 450.0, -400.0);
                run(&mut rt, 0.1);
            }
            if width == 1440.0 {
                assert!(seen.iter().all(|&visible| visible), "initial scroll skipped a line");
            }
            assert!(reached_end, "{mode:?} at {width} should reach the last wrapped line");
        }
    }
}
