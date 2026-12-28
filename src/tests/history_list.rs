//! History's list keeps a row between frames (`rune::memo`) and builds it again when
//! anything it shows changes.
use std::collections::HashMap;

use super::*;
use crate::state::{Commit, FileStat};

/// The History list over `n` commits, with their line counts loaded.
fn list(n: usize) -> Runtime<State> {
    let mut rt = app();
    rt.update(|s, _| {
        let base = s.commits.clone();
        s.commits = (0..n).map(|i| numbered(&base[i % base.len()], i)).collect();
        s.route = Route::History;
    });
    run(&mut rt, 0.2);
    rt
}

fn numbered(c: &Commit, i: usize) -> Commit {
    Commit {
        sha: format!("{:040x}", i + 1),
        summary: format!("Commit {i}"),
        unpushed: i < 3,
        files: Vec::new(),
        stats: Some(vec![FileStat {
            path: format!("src/{i}.rs"),
            additions: i % 40 + 1,
            deletions: i % 7,
        }]),
        ..c.clone()
    }
}

fn key_of(rt: &Runtime<State>, i: usize) -> String {
    format!("history/commit/{}", rt.state.commits[i].sha)
}

fn press(rt: &mut Runtime<State>, key: Key) {
    rt.key(KeyEvent {
        key,
        mods: Mods::default(),
    });
    run(rt, 0.1);
}

fn focused(rt: &Runtime<State>) -> Option<String> {
    rt.elements()
        .into_iter()
        .find(|e| e.focused && !e.exiting)
        .and_then(|e| e.key)
}

/// Every row's elements as drawn: place, text, type, colours, label and help.
fn drawn(rt: &Runtime<State>) -> Vec<String> {
    let all = rt.elements();
    let list = all
        .iter()
        .find(|e| e.key.as_deref() == Some("history/list"))
        .expect("the list is on screen");
    let inside = format!("{}/", list.path);
    let rows: Vec<_> = all
        .iter()
        .filter(|e| !e.exiting && e.path.starts_with(&inside))
        .map(|e| {
            format!(
                "{} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
                e.path,
                e.role,
                e.label,
                e.text,
                e.rect,
                e.fill,
                e.border_color,
                e.text_color,
                e.text_style,
                e.help
            )
        })
        .collect();
    assert!(
        rows.len() > rt.state.commits.len(),
        "rows and what is in them"
    );
    rows
}

/// The version each row was last built from, by row.
fn versions(rt: &Runtime<State>) -> HashMap<String, u64> {
    rt.elements()
        .into_iter()
        .filter(|e| {
            !e.exiting
                && e.key
                    .as_deref()
                    .is_some_and(|k| k.starts_with("history/commit/"))
        })
        .map(|e| {
            (
                e.key.unwrap(),
                e.memo.expect("the row is kept between frames").1,
            )
        })
        .collect()
}

/// Makes `change`, then checks that rows show something new, and just what rows built from
/// nothing show.
fn redraws(rt: &mut Runtime<State>, what: &str, change: impl FnOnce(&mut State)) {
    let before = drawn(rt);
    rt.update(|s, _| change(s));
    run(rt, 0.5);
    let kept = drawn(rt);
    assert!(before != kept, "{what}: the rows show it");
    rt.invalidate_memos_by_prefix("history/commit/");
    run(rt, 0.5);
    let fresh = drawn(rt);
    let stale: Vec<_> = kept.iter().zip(&fresh).filter(|(a, b)| a != b).collect();
    assert!(
        kept.len() == fresh.len() && stale.is_empty(),
        "{what}: stale rows (kept, fresh): {stale:#?}"
    );
}

#[test]
fn a_search_keystroke_and_a_selection_move_keep_the_other_rows() {
    let mut rt = list(40);
    let before = versions(&rt);
    assert!(
        before.len() >= 10 && before.len() < 40,
        "list is virtualized (mounted {} of 40 rows)",
        before.len()
    );

    rt.click("history/search");
    type_text(&mut rt, "commit");
    assert_eq!(rt.state.history_ui.search.text, "commit");
    let after_type = versions(&rt);
    assert!(
        before.iter().all(|(k, v)| after_type.get(k) == Some(v)),
        "every mounted row still matches, so none is built again"
    );

    press(&mut rt, Key::Down);
    let after = versions(&rt);
    let mut changed: Vec<_> = before
        .keys()
        .filter(|k| after.get(*k) != Some(&before[*k]))
        .cloned()
        .collect();
    changed.sort();
    assert_eq!(
        changed,
        [key_of(&rt, 0), key_of(&rt, 1)],
        "only the rows the highlight left and reached"
    );
}

#[test]
fn a_kept_row_shows_every_change_to_what_it_draws() {
    let mut rt = list(20);
    rt.update(|s, _| s.commits[4].stats = None);
    run(&mut rt, 0.3);

    redraws(&mut rt, "stats that arrive late", |s| {
        s.commits[4].stats = Some(vec![FileStat {
            path: "late.rs".into(),
            additions: 812,
            deletions: 9,
        }]);
    });
    assert!(drawn(&rt).iter().any(|e| e.contains("+812")));
    redraws(&mut rt, "one more file", |s| {
        s.commits[4].stats.as_mut().unwrap().push(FileStat {
            path: "b.rs".into(),
            additions: 0,
            deletions: 0,
        });
    });
    redraws(&mut rt, "the selection", |s| {
        s.history_ui.selected = Some(s.commits[7].sha.clone())
    });
    redraws(&mut rt, "a tag added", |s| {
        s.commits[5].tags.push("v9.9.9".into())
    });
    redraws(&mut rt, "a tag renamed", |s| {
        s.commits[5].tags[0] = "v9.9.10".into()
    });
    redraws(&mut rt, "ages after a refresh", |s| {
        for c in &mut s.commits {
            c.age = format!("{} later", c.age);
        }
    });
    redraws(&mut rt, "one commit pushed", |s| {
        s.commits[0].unpushed = false
    });
    // The branch decides too: the commits stay marked, the arrows go.
    assert!(rt.state.is_unpushed(&rt.state.commits[1]));
    redraws(&mut rt, "a push", |s| s.branch_mut().ahead = 0);
    assert!(!drawn(&rt).iter().any(|e| e.contains("Not pushed")));

    // The same commit from another source (a host's reply, the demo).
    redraws(&mut rt, "the summary, with a pull request", |s| {
        s.commits[2].summary = "Squashed (#88)".into()
    });
    redraws(&mut rt, "the author", |s| {
        s.commits[2].author = "someone".into()
    });
    redraws(&mut rt, "the initials", |s| {
        s.commits[2].author_initials = "ZZ".into()
    });
    redraws(&mut rt, "the message", |s| {
        s.commits[2].description = "\n\nA new first line".into()
    });

    for theme in ["slice-light", "midnight", "slice-dark"] {
        redraws(&mut rt, theme, |s| s.settings.theme_id = theme.into());
    }
    // A custom theme keeps its id while its colours are edited.
    redraws(&mut rt, "a custom theme", |s| {
        let mut t = crate::theme::preset("forest").unwrap().clone();
        (t.id, t.custom) = ("mine".into(), true);
        s.settings.custom_themes.push(t);
        s.settings.theme_id = "mine".into();
    });
    redraws(&mut rt, "an edited theme", |s| {
        let ui = &mut s.settings.custom_theme_mut().unwrap().palette.ui;
        ui.fg_muted = ui.warning;
    });
}

#[test]
fn display_settings_leave_kept_rows_as_fresh_ones_draw_them() {
    let mut rt = list(20);
    let before = drawn(&rt);
    // The font size setting is for diffs: rows have their own type.
    rt.update(|s, _| {
        s.settings.diff_font_size = 16;
        s.settings.show_whitespace = true;
    });
    run(&mut rt, 0.3);
    let kept = drawn(&rt);
    assert_eq!(kept, before);
    rt.invalidate_memos_by_prefix("history/commit/");
    run(&mut rt, 0.3);
    assert_eq!(drawn(&rt), kept);

    // Width and window scale move the kept rows like fresh ones.
    for (size, scale) in [
        ((960.0, 600.0), 1.0),
        ((960.0, 600.0), 2.0),
        ((1440.0, 900.0), 1.0),
    ] {
        rt.set_viewport(size, scale);
        run(&mut rt, 0.3);
        let kept = drawn(&rt);
        rt.invalidate_memos_by_prefix("history/commit/");
        run(&mut rt, 0.3);
        assert_eq!(drawn(&rt), kept, "{size:?} at {scale}");
    }
}

#[test]
fn kept_rows_open_their_own_commit_after_the_list_shifts() {
    let mut rt = list(20);
    let moved = key_of(&rt, 2);
    rt.update(|s, _| {
        let new = numbered(&s.commits[0], 900);
        s.commits.insert(0, new);
    });
    run(&mut rt, 0.3);
    rt.click(&moved);
    run(&mut rt, 0.1);
    assert_eq!(
        rt.state
            .history_ui
            .open
            .as_ref()
            .map(|sha| format!("history/commit/{sha}")),
        Some(moved)
    );
}

#[test]
fn the_keyboard_reaches_every_row_of_a_long_list() {
    let mut rt = list(500);
    assert!(
        versions(&rt).len() < 80,
        "500-commit list should be virtualized (mounted {})",
        versions(&rt).len()
    );
    let (first, last) = (key_of(&rt, 0), key_of(&rt, 499));
    let focus = |rt: &mut Runtime<State>, key: &str| {
        let key = key.to_owned();
        rt.update(|_, tx| {
            tx.scroll_into_view(key.clone());
            tx.focus_when_shown(key, false);
        });
        run(rt, 0.15);
    };
    focus(&mut rt, &first);
    assert_eq!(focused(&rt).as_ref(), Some(&first));
    press(&mut rt, Key::End);
    assert_eq!(
        focused(&rt).as_ref(),
        Some(&last),
        "End reaches the last row"
    );
    press(&mut rt, Key::Home);
    assert_eq!(focused(&rt).as_ref(), Some(&first));
    press(&mut rt, Key::Up);
    assert_eq!(focused(&rt).as_ref(), Some(&last), "Up wraps around");

    let deep = key_of(&rt, 400);
    focus(&mut rt, &deep);
    press(&mut rt, Key::Enter);
    assert_eq!(
        rt.state.history_ui.open.as_ref(),
        Some(&rt.state.commits[400].sha)
    );
    press(&mut rt, Key::Escape);
    assert_eq!(rt.state.history_ui.open, None);
    assert_eq!(
        focused(&rt).as_ref(),
        Some(&deep),
        "Esc returns focus to the commit it left"
    );
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_ref() == Some(&deep))
        .unwrap();
    assert!(row.visible[3] > 0.0, "and it is in view");
}

#[test]
fn keyboard_nav_works_when_stored_open_commit_is_filtered_out() {
    let mut rt = list(120);
    // Store an open commit that does not match the active filter: History shows the list,
    // so End must still reach the last matching commit instead of being blocked by `open.is_some()`.
    rt.update(|s, _| {
        s.commits[0].summary = "Hidden revert entry".into();
        s.history_ui.open = Some(s.commits[0].sha.clone());
        s.history_ui.search = rune::TextEdit::new("Commit");
    });
    run(&mut rt, 0.2);

    let first_match = key_of(&rt, 1);
    let last_match = key_of(&rt, 119);
    rt.update(|_, tx| {
        tx.scroll_into_view(first_match.clone());
        tx.focus_when_shown(first_match.clone(), false);
    });
    run(&mut rt, 0.15);
    assert_eq!(focused(&rt).as_ref(), Some(&first_match));

    press(&mut rt, Key::End);
    assert_eq!(
        focused(&rt).as_ref(),
        Some(&last_match),
        "End reaches the last matching row even while a filtered-out SHA stays in history_ui.open"
    );
}

#[test]
fn open_commit_uses_late_git_counts_even_when_previews_are_limited() {
    let mut rt = list(1);
    rt.update(|s, _| {
        let c = &mut s.commits[0];
        c.stats = None;
        c.files = (0..322)
            .map(|i| crate::state::FileDiff::new(&format!("{i}.rs"), "Patch exceeds the preview limit."))
            .collect();
        s.local.target = Some(crate::local::Target {
            root: "repo".into(),
            branch: "main".into(),
            head: c.sha.clone(),
            remote: None,
            upstream: None,
            stamp: String::new(),
            local_stamp: String::new(),
            detached: false,
        });
        s.history_ui.open = Some(c.sha.clone());
    });
    run(&mut rt, 0.2);
    assert!(rt.find("history/files-head").is_some());
    assert!(!rt.elements().iter().any(|e| !e.exiting && e.text.as_deref() == Some("+0")));

    rt.update(|s, _| {
        let c = &mut s.commits[0];
        let mut stats: Vec<_> = c.files.iter().map(|f| FileStat {
            path: f.path.clone(),
            additions: 0,
            deletions: 0,
        }).collect();
        stats[0].additions = 47107;
        stats[1].additions = 22598;
        stats[1].deletions = 1767;
        stats.reverse();
        c.stats = Some(stats);
    });
    run(&mut rt, 0.2);
    let elements = rt.elements();
    let header = elements.iter().find(|e| e.key.as_deref() == Some("history/files-head")).unwrap();
    for label in ["322 CHANGED FILES", "+69705", "−1767"] {
        let item = elements.iter().find(|e| {
            !e.exiting && e.path.starts_with(&header.path) && e.text.as_deref() == Some(label)
        }).unwrap_or_else(|| panic!("missing {label} in header"));
        assert!(item.rect[0] + item.rect[2] <= header.rect[0] + header.rect[2], "{label} overflows");
    }
    let count = elements.iter().filter(|e| !e.exiting && e.text.as_deref() == Some("+47107")).count();
    assert_eq!(count, 2, "the first sidebar row and diff card both use the file's Git counts");
}
