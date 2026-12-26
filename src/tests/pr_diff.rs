//! A pull request's Diff tab keeps the lines of every file between frames
//! (`rune::memo::region_with`), except the one being commented on: typing a line comment
//! leaves the other files alone, and everything their lines draw from or do builds them again.
use super::*;
use crate::guide::Side;
use crate::state::{DiffMode, FileDiff, PrState};
use crate::views::diff::select::Sel;
use crate::views::pull_requests::{self, PrTab};
use rune::PhysicalInput;

/// The demo's PR #1482, and its files: `service.ts` and `client.ts` first.
const PR: u32 = 1482;
const COMPOSER: &str = "prs/line-composer";

fn body(pr: u32, file: usize) -> String {
    format!("prs/{pr}/file/{file}/body")
}

/// The build of a file's lines, or `None` when they aren't kept between frames.
fn version(rt: &Runtime<State>, file: usize) -> Option<u64> {
    let key = body(PR, file);
    let e = rt.elements().into_iter().find(|e| !e.exiting && e.key.as_deref() == Some(&key));
    e.unwrap_or_else(|| panic!("no {key}")).memo.map(|m| m.1)
}

/// Whether `e` is, or is inside, an element whose key starts with `key`.
fn within(e: &rune::ElementInfo, key: &str) -> bool {
    !e.exiting && e.path.contains(&key.replace('/', "%2F"))
}

/// Everything the Diff tab shows and where.
fn drawn(rt: &Runtime<State>) -> Vec<String> {
    let all: Vec<_> = rt
        .elements()
        .iter()
        .filter(|e| within(e, "prs/") && e.path.contains("%2Ffiles"))
        .map(|e| {
            let size = e.text_style.as_ref().map(|t| t.size);
            format!("{} {} {:?} {:?} {:?} {:?} {:?} {size:?}", e.path, e.role, e.text, e.label, e.target, e.fill, e.text_color)
        })
        .collect();
    assert!(!all.is_empty());
    all
}

/// What shows is what building every line from scratch gives.
fn current(rt: &mut Runtime<State>, what: &str) {
    // Tints fade in and out.
    run(rt, 1.0);
    let shown = drawn(rt);
    // Rune builds every kept part again when the system appearance changes. Slice has its own theme.
    rt.set_system_dark(false);
    run(rt, 0.1);
    let fresh = drawn(rt);
    let stale = shown.iter().zip(&fresh).find(|(a, b)| a != b);
    assert!(shown == fresh, "{what}: stale lines: {stale:?}");
    rt.set_system_dark(true);
    run(rt, 0.1);
    // Debug builds also build each reused part again and compare it.
    assert_eq!(rune::memo::region_warnings(), Vec::<String>::new(), "{what}");
}

/// `step` changes what shows, and nothing is left stale.
fn updates(rt: &mut Runtime<State>, what: &str, step: impl FnOnce(&mut Runtime<State>)) {
    let before = drawn(rt);
    step(rt);
    run(rt, 0.3);
    assert!(drawn(rt) != before, "{what}: shows");
    current(rt, what);
}

fn diff_tab() -> Runtime<State> {
    let mut rt = app();
    rt.update(|s, _| pull_requests::scene_files(s));
    run(&mut rt, 0.3);
    rt
}

fn files(s: &mut State, pr: u32) -> &mut Vec<FileDiff> {
    let prs = s.github.live.as_mut().map_or(&mut s.pull_requests, |l| &mut l.prs);
    &mut prs.iter_mut().find(|p| p.number == pr).unwrap().files
}

/// The line-number buttons of a file.
fn numbers(rt: &Runtime<State>, pr: u32, file: usize) -> Vec<rune::ElementInfo> {
    let key = body(pr, file);
    let number = |e: &rune::ElementInfo| e.role == "button" && e.label.as_ref().is_some_and(|l| l.ends_with("to comment"));
    rt.elements().into_iter().filter(|e| within(e, &key) && number(e)).collect()
}

/// The middle of the button of new-side `line`, scrolled on screen.
fn number(rt: &mut Runtime<State>, pr: u32, file: usize, line: u32) -> (f32, f32) {
    let label = format!("Select line {line} to comment");
    let find = |rt: &Runtime<State>| numbers(rt, pr, file).into_iter().find(|e| e.label.as_deref() == Some(&label));
    let e = find(rt).unwrap_or_else(|| panic!("no {label} in file {file}"));
    // The row's own key: the gutter's is the same in every row.
    let row = e.path.rsplit('/').nth(1).unwrap().trim_start_matches("#!").replace("%2F", "/");
    rt.update(move |_, tx| tx.scroll_into_view(row));
    run(rt, 0.6);
    let [x, y, w, h] = find(rt).unwrap().rect;
    (x + w / 2.0, y + h / 2.0)
}

fn press(rt: &mut Runtime<State>, pr: u32, file: usize, line: u32) {
    let (x, y) = number(rt, pr, file, line);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    run(rt, 0.6);
}

/// The new-side lines of a file drawn as selected. The row's tint, since a press covers the number's.
fn tinted(rt: &Runtime<State>, file: usize) -> Vec<u32> {
    let selected = crate::views::diff::selected_line();
    let rows: Vec<_> = rt.elements().into_iter().filter(|e| within(e, &body(PR, file)) && e.fill == selected).map(|e| e.path + "/").collect();
    let line = |e: rune::ElementInfo| e.label?.strip_prefix("Select line ")?.strip_suffix(" to comment")?.parse().ok();
    numbers(rt, PR, file).into_iter().filter(|e| rows.iter().any(|r| e.path.starts_with(r))).filter_map(line).collect()
}

/// Where the open composer is: PR, file, first and last line.
fn draft(rt: &Runtime<State>) -> Option<(u32, String, u32, u32)> {
    rt.state.prs_ui.line_draft.as_ref().map(|d| (d.number, d.file.clone(), d.start, d.end))
}

fn at(pr: u32, file: &FileDiff, start: u32, end: u32) -> Option<(u32, String, u32, u32)> {
    Some((pr, file.path.clone(), start, end))
}

/// Whether the composer shows inside a file.
fn composer_in(rt: &Runtime<State>, file: usize) -> bool {
    let key = body(PR, file);
    rt.elements().iter().any(|e| within(e, &key) && e.key.as_deref() == Some(COMPOSER))
}

fn escape(rt: &mut Runtime<State>) {
    rt.key(KeyEvent { key: Key::Escape, mods: Mods::default() });
    run(rt, 0.2);
}

#[test]
fn typing_a_line_comment_keeps_every_other_file() {
    let mut rt = diff_tab();
    press(&mut rt, PR, 1, 29);
    let count = files(&mut rt.state, PR).len();
    let versions = |rt: &Runtime<State>| (0..count).map(|i| version(rt, i)).collect::<Vec<_>>();
    let kept = versions(&rt);
    assert!(count > 2 && kept.iter().enumerate().all(|(i, v)| v.is_some() == (i != 1)), "{kept:?}");
    for (i, c) in ["F", "i", "x"].into_iter().enumerate() {
        type_text(&mut rt, c);
        assert_eq!(rt.state.prs_ui.line_text.text, "Fix"[..=i]);
        let shown = rt.elements().iter().any(|e| within(e, &body(PR, 1)) && e.text.as_deref() == Some(&"Fix"[..=i]));
        assert!(shown, "the composer shows each letter");
        assert_eq!(versions(&rt), kept, "no other file is built again");
    }
    current(&mut rt, "typing");
}

#[test]
fn dragging_over_line_numbers_tints_them_until_it_ends() {
    let mut rt = diff_tab();
    // Room for the drag: the last line first, then the one it starts on.
    let last = number(&mut rt, PR, 1, 31);
    let (x, y) = number(&mut rt, PR, 1, 29);
    let step = numbers(&rt, PR, 1)[1].rect[3];
    assert!(last.1 - y == 2.0 * step, "both on screen");
    assert!(tinted(&rt, 1).is_empty());
    updates(&mut rt, "pressing a line number", |rt| rt.pointer_down(x, y));
    assert_eq!(tinted(&rt, 1), [29]);
    updates(&mut rt, "dragging down", |rt| rt.pointer_move(x, y + 2.0 * step));
    assert_eq!(tinted(&rt, 1), [29, 30, 31]);
    updates(&mut rt, "dragging back", |rt| rt.pointer_move(x, y + step));
    assert_eq!(tinted(&rt, 1), [29, 30]);
    updates(&mut rt, "Escape", escape);
    assert!(tinted(&rt, 1).is_empty());
    rt.pointer_up(x, y + step);
    current(&mut rt, "releasing after Escape");
    assert_eq!(draft(&rt), None);

    // Released, the composer opens on the range, and closing it takes the tint away.
    rt.pointer_down(x, y);
    rt.pointer_move(x, y + step);
    updates(&mut rt, "release", |rt| rt.pointer_up(x, y + step));
    let file = files(&mut rt.state, PR)[1].clone();
    assert_eq!(draft(&rt), at(PR, &file, 29, 30));
    assert_eq!(tinted(&rt, 1), [29, 30]);
    updates(&mut rt, "Cancel", |rt| rt.click("prs/line-composer/cancel"));
    assert!(tinted(&rt, 1).is_empty());

    // The same numbers on the other side are other lines.
    let drag = |side| {
        let scope = format!("prs/{PR}/{}", file.path);
        move |rt: &mut Runtime<State>| rt.update(|s, _| s.diff_ui.drag = Some(Sel { scope, side, anchor: 32, head: 32 }))
    };
    updates(&mut rt, "a drag on new lines", drag(Side::Additions));
    updates(&mut rt, "a drag on old lines", drag(Side::Deletions));
}

#[test]
fn a_drag_in_another_file_clears_the_first() {
    let mut rt = diff_tab();
    let paths: Vec<_> = files(&mut rt.state, PR).iter().map(|f| f.path.clone()).collect();
    let drag = |file: usize, line| {
        let scope = format!("prs/{PR}/{}", paths[file]);
        move |rt: &mut Runtime<State>| rt.update(|s, _| s.diff_ui.drag = Some(Sel { scope, side: Side::Additions, anchor: line, head: line }))
    };
    // No frame between the two: the second replaces the first directly.
    updates(&mut rt, "a drag", drag(1, 29));
    assert_eq!((tinted(&rt, 0), tinted(&rt, 1)), (vec![], vec![29]));
    updates(&mut rt, "a drag in another file", drag(0, 1));
    assert_eq!((tinted(&rt, 0), tinted(&rt, 1)), (vec![1], vec![]));
    rt.update(|s, _| s.diff_ui.drag = None);
    run(&mut rt, 0.1);

    // With the pointer: cancelled in one file, then in another.
    let from = number(&mut rt, PR, 1, 29);
    rt.pointer_down(from.0, from.1);
    run(&mut rt, 0.3);
    assert_eq!(tinted(&rt, 1), [29]);
    escape(&mut rt);
    rt.pointer_up(from.0, from.1);
    let to = number(&mut rt, PR, 0, 1);
    rt.pointer_down(to.0, to.1);
    current(&mut rt, "pressing in another file");
    assert_eq!((tinted(&rt, 0), tinted(&rt, 1)), (vec![1], vec![]));
}

#[test]
fn a_drag_builds_only_its_own_file() {
    let mut rt = diff_tab();
    let (x, y) = number(&mut rt, PR, 1, 29);
    let kept = (version(&rt, 0), version(&rt, 1), version(&rt, 2));
    rt.pointer_down(x, y);
    run(&mut rt, 0.1);
    assert_ne!(version(&rt, 1), kept.1);
    assert_eq!((version(&rt, 0), version(&rt, 2)), (kept.0, kept.2));
}

#[test]
fn a_kept_files_line_numbers_open_extend_and_move_the_composer() {
    let mut rt = diff_tab();
    let all = files(&mut rt.state, PR).clone();
    updates(&mut rt, "a click", |rt| press(rt, PR, 1, 29));
    assert_eq!(draft(&rt), at(PR, &all[1], 29, 29));
    assert!(composer_in(&rt, 1) && rt.find("prs/line-composer/input").is_some());
    assert_eq!(tinted(&rt, 1), [29]);

    updates(&mut rt, "Shift-click", |rt| {
        let (x, y) = number(rt, PR, 1, 31);
        let shift = Mods { shift: true, ..Mods::default() };
        rt.physical_input(PhysicalInput::Modifiers(shift));
        rt.pointer_down(x, y);
        run(rt, 0.1);
        rt.pointer_up(x, y);
        run(rt, 0.1);
        rt.physical_input(PhysicalInput::Modifiers(Mods::default()));
    });
    assert_eq!(draft(&rt), at(PR, &all[1], 29, 31));
    assert_eq!(tinted(&rt, 1), [29, 30, 31]);
    type_text(&mut rt, "Why");

    updates(&mut rt, "another file", |rt| press(rt, PR, 0, 1));
    assert_eq!(draft(&rt), at(PR, &all[0], 1, 1));
    assert!(composer_in(&rt, 0) && !composer_in(&rt, 1));
    assert_eq!((tinted(&rt, 0), tinted(&rt, 1)), (vec![1], vec![]));
    updates(&mut rt, "and back", |rt| press(rt, PR, 1, 30));
    assert_eq!(draft(&rt), at(PR, &all[1], 30, 30));
    assert!(composer_in(&rt, 1) && !composer_in(&rt, 0));
    assert_eq!((tinted(&rt, 0), tinted(&rt, 1)), (vec![], vec![30]));

    updates(&mut rt, "Cancel", |rt| rt.click("prs/line-composer/cancel"));
    assert!(!composer_in(&rt, 1) && tinted(&rt, 1).is_empty());
}

#[test]
fn everything_the_lines_draw_from_updates_them() {
    let mut rt = diff_tab();
    let key = body(PR, 1);
    let expand = |gap: &'static str| {
        let key = format!("{key}/{gap}");
        move |rt: &mut Runtime<State>| {
            let to = key.clone();
            rt.update(move |_, tx| tx.scroll_into_view(to));
            run(rt, 0.6);
            rt.click(&key);
        }
    };
    let rows = |rt: &Runtime<State>| numbers(rt, PR, 1).len();
    let before = rows(&rt);
    updates(&mut rt, "expanding a gap", expand("gap0/up"));
    let some = rows(&rt);
    updates(&mut rt, "expanding all of it", expand("gap0/all"));
    assert!(before < some && some < rows(&rt));
    updates(&mut rt, "split", |rt| ctrl(rt, 'd', true));
    assert_eq!(rt.state.diff_mode, DiffMode::Split);
    updates(&mut rt, "unified", |rt| ctrl(rt, 'd', true));
    updates(&mut rt, "theme", |rt| rt.update(|s, _| s.settings.theme_id = "slice-light".into()));
    updates(&mut rt, "font size", |rt| rt.update(|s, _| s.settings.diff_font_size += 2));
    updates(&mut rt, "whitespace", |rt| rt.update(|s, _| s.settings.show_whitespace = true));

    // Code colours are spans, which `drawn` can't see: a theme that changes only those.
    let kept = version(&rt, 1);
    let mut theme = rt.state.settings.theme().clone();
    theme.id = "mine".into();
    theme.palette.code.keyword = theme.palette.code.string;
    rt.update(|s, _| {
        s.settings.custom_themes.push(theme);
        s.settings.theme_id = "mine".into();
    });
    run(&mut rt, 0.1);
    assert_ne!(version(&rt, 1), kept, "code colours");

    // In a connected inbox, a file without lines says why in a local repository. The demo's words differ.
    rt.update(|s, _| {
        pull_requests::scene_live_list(s);
        s.prs_ui.tab = PrTab::Files;
        files(s, PR)[1] = FileDiff::new("a.png", "Binary files differ");
    });
    run(&mut rt, 0.3);
    updates(&mut rt, "opening a local repository", |rt| {
        rt.update(|s, _| {
            s.local.target = Some(crate::local::Target {
                root: "/tmp/slice".into(),
                branch: "main".into(),
                head: String::new(),
                remote: None,
                upstream: None,
                stamp: String::new(),
                local_stamp: String::new(),
                detached: false,
            })
        })
    });
    assert!(rt.elements().iter().any(|e| within(e, &body(PR, 1)) && e.text.as_deref() == Some("Binary files differ")));
}

#[test]
fn a_new_patch_or_order_of_files_updates_the_lines_and_what_a_click_opens() {
    let mut rt = diff_tab();
    updates(&mut rt, "a new patch", |rt| {
        rt.update(|s, _| {
            let f = &mut files(s, PR)[1];
            f.unified = f.unified.replacen("\n+", "\n+// pushed", 1);
        })
    });
    // The same patch, without the rest of the file to expand.
    updates(&mut rt, "the whole file", |rt| rt.update(|s, _| files(s, PR)[1].head = None));

    // Two files with the same patch, so only the path tells them apart.
    rt.update(|s, _| {
        let all = files(s, PR);
        let copy = FileDiff::new("src/copy.ts", &all[2].unified);
        all.truncate(3);
        all.push(copy);
    });
    run(&mut rt, 0.3);
    let before = files(&mut rt.state, PR).clone();
    rt.update(|s, _| files(s, PR).swap(2, 3));
    current(&mut rt, "a new order");
    press(&mut rt, PR, 2, 1);
    assert_eq!(draft(&rt), at(PR, &before[3], 1, 1));
    assert!(composer_in(&rt, 2));
    press(&mut rt, PR, 3, 2);
    assert_eq!(draft(&rt), at(PR, &before[2], 2, 2));
    assert!(composer_in(&rt, 3));
}

/// In a connected inbox, only an open PR takes comments. Its files stay readable.
#[test]
fn a_closed_or_merged_pr_stops_offering_line_comments() {
    for ended in [PrState::Closed, PrState::Merged] {
        let mut rt = app();
        rt.update(|s, _| {
            pull_requests::scene_live_list(s);
            s.prs_ui.tab = PrTab::Files;
        });
        run(&mut rt, 0.3);
        let set = |rt: &mut Runtime<State>, to: PrState| {
            rt.update(|s, _| s.github.live.as_mut().unwrap().prs.iter_mut().find(|p| p.number == PR).unwrap().state = to)
        };
        let count = files(&mut rt.state, PR).len();
        let open: Vec<_> = (0..count).map(|i| numbers(&rt, PR, i).len()).collect();
        assert!(open[..2].iter().all(|n| *n > 5), "{open:?}");
        let (x, y) = number(&mut rt, PR, 1, 29);
        let hits = |rt: &Runtime<State>| rt.elements_at(x, y).iter().any(|p| p.data::<crate::views::diff::select::LineHit>().is_some());
        assert!(hits(&rt));

        updates(&mut rt, "the PR ends", |rt| set(rt, ended));
        assert!((0..count).all(|i| numbers(&rt, PR, i).is_empty()), "no line number is a button");
        assert!(!hits(&rt), "nor a line to drag to");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        run(&mut rt, 0.3);
        assert!(draft(&rt).is_none() && rt.state.diff_ui.drag.is_none() && rt.find(COMPOSER).is_none());

        updates(&mut rt, "the PR reopens", |rt| set(rt, PrState::Open));
        assert_eq!((0..count).map(|i| numbers(&rt, PR, i).len()).collect::<Vec<_>>(), open);
        press(&mut rt, PR, 1, 29);
        assert!(composer_in(&rt, 1));

        // It ends while a comment is typed.
        type_text(&mut rt, "Why");
        updates(&mut rt, "the PR ends under a comment", |rt| set(rt, ended));
        assert!((0..count).all(|i| numbers(&rt, PR, i).is_empty()) && rt.find(COMPOSER).is_none());
        assert_eq!(rt.state.prs_ui.line_text.text, "Why", "the text waits for the PR to reopen");
        updates(&mut rt, "and reopens", |rt| set(rt, PrState::Open));
        assert!(composer_in(&rt, 1));
    }
}

#[test]
fn the_same_file_in_another_pr_comments_on_that_pr() {
    let mut rt = diff_tab();
    let other = 1479;
    let all = files(&mut rt.state, PR).clone();
    rt.update(|s, _| *files(s, other) = files(s, PR).clone());
    run(&mut rt, 0.3);
    for (pr, line) in [(other, 29), (PR, 30), (other, 31)] {
        rt.update(|s, _| pull_requests::select(s, pr));
        run(&mut rt, 0.3);
        current(&mut rt, "another PR");
        press(&mut rt, pr, 1, line);
        assert_eq!(draft(&rt), at(pr, &all[1], line, line));
        rt.click("prs/line-composer/cancel");
        run(&mut rt, 0.3);
    }
}

#[test]
fn a_thread_still_scrolls_to_its_line() {
    for split in [false, true] {
        let mut rt = app();
        rt.set_viewport((1440.0, 600.0), 1.0);
        rt.update(|s, _| {
            pull_requests::scene_live_threads(s);
            s.diff_mode = if split { DiffMode::Split } else { DiffMode::Unified };
            // Kept lines first, and far enough down to need scrolling to.
            let f = &mut files(s, PR)[1];
            let lines: String = (1..=80).map(|i| format!("+line {i}\n")).collect();
            *f = FileDiff::new(&f.path, &format!("@@ -0,0 +1,80 @@\n{lines}"));
            for l in &mut s.github.live.as_mut().unwrap().prs {
                l.threads.iter_mut().for_each(|t| t.line = Some(70));
            }
            s.prs_ui.tab = PrTab::Files;
        });
        run(&mut rt, 0.3);
        assert!(version(&rt, 1).is_some());
        rt.update(|s, _| s.prs_ui.tab = PrTab::Conversation);
        run(&mut rt, 0.3);
        let link = format!("prs/{PR}/thread/0/path");
        let to = link.clone();
        rt.update(move |_, tx| tx.scroll_into_view(to));
        run(&mut rt, 0.6);
        rt.click(&link);
        run(&mut rt, 1.0);
        assert_eq!((rt.state.prs_ui.tab, rt.state.prs_ui.focused_file()), (PrTab::Files, Some(1)));
        let line = rt.elements().into_iter().find(|e| within(e, &body(PR, 1)) && e.text.as_deref() == Some("line 70")).unwrap();
        let [_, y, _, h] = line.rect;
        assert!(y > 52.0 && y + h < 600.0, "line 70 is on screen: {y}");
    }
}
