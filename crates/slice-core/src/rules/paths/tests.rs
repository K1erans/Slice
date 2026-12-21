use super::*;
use crate::rules::condition::Id;
use crate::rules::snapshot::Changed;
use crate::rules::verdict::Reason;

fn file(path: &str, added: usize, removed: usize) -> Changed {
    Changed {
        path: path.into(),
        added,
        removed,
    }
}

fn with_files(files: Vec<Changed>) -> Snapshot {
    Snapshot {
        files: Some(files),
        ..Snapshot::default()
    }
}

fn globs(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn waiting_for_files(id: Id) -> Check {
    Check::Unmet(Reason::waiting(id, "", "Changed files not read yet"))
}

#[test]
fn label_absent_holds_when_no_label_matches() {
    let snap = Snapshot {
        labels: vec!["bug".into()],
        ..Snapshot::default()
    };
    assert_eq!(
        label_absent("do-not-merge", &snap),
        Check::Holds("No label do-not-merge".into())
    );
}

#[test]
fn label_absent_skips_on_a_label_differing_only_in_case_and_spaces() {
    let snap = Snapshot {
        labels: vec![" WIP ".into()],
        ..Snapshot::default()
    };
    assert_eq!(
        label_absent("  wip", &snap),
        Check::Skips("Has label wip".into())
    );
}

#[test]
fn label_absent_holds_with_no_labels_at_all() {
    assert_eq!(
        label_absent("wip", &Snapshot::default()),
        Check::Holds("No label wip".into())
    );
}

#[test]
fn a_docs_only_pull_request_only_touches_docs() {
    let snap = with_files(vec![file("docs/guide.md", 3, 1), file("README.md", 1, 0)]);
    assert_eq!(
        only_touches(&globs(&["docs/**", "**/*.md"]), &snap),
        Check::Holds("Only touches docs/** or **/*.md".into())
    );
}

#[test]
fn a_pull_request_that_also_touches_src_skips_only_touches_docs() {
    let snap = with_files(vec![file("docs/guide.md", 3, 1), file("src/main.rs", 1, 0)]);
    assert_eq!(
        only_touches(&globs(&["docs/**", "**/*.md"]), &snap),
        Check::Skips("Touches src/main.rs".into())
    );
}

#[test]
fn a_rename_counts_its_old_path_for_only_touches() {
    let snap = Snapshot {
        moved_from: vec!["src/notes.md".into()],
        ..with_files(vec![file("docs/notes.md", 0, 0)])
    };
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &snap),
        Check::Skips("Touches src/notes.md".into())
    );
}

#[test]
fn a_rename_counts_its_new_path_for_only_touches() {
    let snap = Snapshot {
        moved_from: vec!["docs/notes.md".into()],
        ..with_files(vec![file("src/notes.md", 0, 0)])
    };
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &snap),
        Check::Skips("Touches src/notes.md".into())
    );
}

#[test]
fn a_deleted_file_counts_for_only_touches() {
    let snap = with_files(vec![file("docs/a.md", 1, 0), file("src/old.rs", 0, 40)]);
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &snap),
        Check::Skips("Touches src/old.rs".into())
    );
}

#[test]
fn noise_files_still_count_as_touched() {
    let snap = with_files(vec![file("docs/a.md", 1, 0), file("Cargo.lock", 9, 9)]);
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &snap),
        Check::Skips("Touches Cargo.lock".into())
    );
}

#[test]
fn an_empty_file_list_only_touches_anything() {
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &with_files(vec![])),
        Check::Holds("Only touches docs/**".into())
    );
}

#[test]
fn only_touches_trims_padded_globs() {
    let snap = with_files(vec![file("docs/a.md", 1, 0)]);
    assert_eq!(
        only_touches(&globs(&["  docs/** "]), &snap),
        Check::Holds("Only touches docs/**".into())
    );
}

#[test]
fn only_touches_with_no_globs_skips_on_any_file() {
    let snap = with_files(vec![file("docs/a.md", 1, 0)]);
    assert_eq!(
        only_touches(&[], &snap),
        Check::Skips("Touches docs/a.md".into())
    );
}

#[test]
fn path_conditions_wait_for_the_changed_files() {
    let snap = Snapshot::default();
    let g = globs(&["docs/**"]);
    assert_eq!(only_touches(&g, &snap), waiting_for_files(Id::OnlyTouches));
    assert_eq!(
        never_touches(&g, &snap),
        waiting_for_files(Id::NeverTouches)
    );
    assert_eq!(files_at_most(5, &snap), waiting_for_files(Id::FilesAtMost));
}

#[test]
fn never_touches_skips_naming_the_path_and_the_glob() {
    let snap = with_files(vec![
        file("README.md", 1, 0),
        file("src/auth/login.rs", 2, 2),
    ]);
    assert_eq!(
        never_touches(&globs(&["**/*.sql", "src/auth/**"]), &snap),
        Check::Skips("Touches src/auth/login.rs (src/auth/**)".into())
    );
}

#[test]
fn never_touches_holds_when_nothing_matches() {
    let snap = with_files(vec![file("README.md", 1, 0)]);
    assert_eq!(
        never_touches(&globs(&["src/auth/**", "**/*.sql"]), &snap),
        Check::Holds("Touches nothing in src/auth/** or **/*.sql".into())
    );
}

#[test]
fn never_touches_counts_the_old_path_of_a_rename() {
    let snap = Snapshot {
        moved_from: vec!["src/auth/session.rs".into()],
        ..with_files(vec![file("src/session.rs", 0, 0)])
    };
    assert_eq!(
        never_touches(&globs(&["src/auth/**"]), &snap),
        Check::Skips("Touches src/auth/session.rs (src/auth/**)".into())
    );
}

#[test]
fn never_touches_counts_a_deleted_file() {
    let snap = with_files(vec![file("src/auth/old.rs", 0, 12)]);
    assert_eq!(
        never_touches(&globs(&["src/auth/**"]), &snap),
        Check::Skips("Touches src/auth/old.rs (src/auth/**)".into())
    );
}

#[test]
fn never_touches_holds_on_an_empty_file_list() {
    assert_eq!(
        never_touches(&globs(&["src/**"]), &with_files(vec![])),
        Check::Holds("Touches nothing in src/**".into())
    );
}

#[test]
fn files_at_most_counts_noise_files() {
    let snap = with_files(vec![
        file("a.rs", 1, 0),
        file("Cargo.lock", 50, 50),
        file("dist/app.min.js", 1, 1),
    ]);
    assert_eq!(
        files_at_most(3, &snap),
        Check::Holds("3 files, at most 3".into())
    );
    let snap = with_files(vec![
        file("src/net.min.js", 5_000, 0),
        file("src/a.js.map", 9_000, 0),
    ]);
    assert_eq!(
        files_at_most(1, &snap),
        Check::Skips("2 files, more than 1".into())
    );
}

#[test]
fn never_touches_ignores_case() {
    let snap = with_files(vec![file("src/Auth/Login.cs", 1, 0)]);
    assert_eq!(
        never_touches(&globs(&["src/auth/**"]), &snap),
        Check::Skips("Touches src/Auth/Login.cs (src/auth/**)".into())
    );
    let renamed = Snapshot {
        moved_from: vec!["SRC/AUTH/session.rs".into()],
        ..with_files(vec![file("src/session.rs", 0, 0)])
    };
    assert_eq!(
        never_touches(&globs(&["src/auth/**"]), &renamed),
        Check::Skips("Touches SRC/AUTH/session.rs (src/auth/**)".into())
    );
}

#[test]
fn never_touches_applies_to_noise_files() {
    let snap = with_files(vec![file("migrations/schema.min.js", 1, 0)]);
    assert_eq!(
        never_touches(&globs(&["migrations/**"]), &snap),
        Check::Skips("Touches migrations/schema.min.js (migrations/**)".into())
    );
}

#[test]
fn only_touches_stays_case_sensitive() {
    let snap = with_files(vec![file("Docs/a.md", 1, 0)]);
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &snap),
        Check::Skips("Touches Docs/a.md".into())
    );
}

fn too_many() -> Snapshot {
    Snapshot {
        files: None,
        too_many_files: true,
        moved_from: vec!["src/a.rs".into()],
        ..Snapshot::default()
    }
}

#[test]
fn path_conditions_block_when_there_are_too_many_files_to_read() {
    let g = globs(&["docs/**"]);
    let blocked = |id| Check::Unmet(Reason::blocked(id, "", "Too many changed files to read"));
    let snap = too_many();
    assert_eq!(only_touches(&g, &snap), blocked(Id::OnlyTouches));
    assert_eq!(never_touches(&g, &snap), blocked(Id::NeverTouches));
    assert_eq!(files_at_most(5, &snap), blocked(Id::FilesAtMost));
    assert_eq!(
        files_at_most(usize::MAX, &snap),
        blocked(Id::FilesAtMost),
        "however high the limit"
    );
}

#[test]
fn too_many_files_is_ignored_while_the_files_are_known() {
    let snap = Snapshot {
        files: Some(vec![file("docs/a.md", 1, 0)]),
        moved_from: vec![],
        ..too_many()
    };
    assert_eq!(
        only_touches(&globs(&["docs/**"]), &snap),
        Check::Holds("Only touches docs/**".into())
    );
}

#[test]
fn files_at_most_skips_over_the_limit() {
    let files = (0..7).map(|i| file(&format!("src/{i}.rs"), 1, 0)).collect();
    assert_eq!(
        files_at_most(5, &with_files(files)),
        Check::Skips("7 files, more than 5".into())
    );
}

#[test]
fn files_at_most_counts_a_deleted_file_and_says_one_file() {
    let snap = with_files(vec![file("src/old.rs", 0, 30)]);
    assert_eq!(
        files_at_most(0, &snap),
        Check::Skips("1 file, more than 0".into())
    );
    assert_eq!(
        files_at_most(1, &snap),
        Check::Holds("1 file, at most 1".into())
    );
}

#[test]
fn files_at_most_holds_on_a_huge_limit_and_no_files() {
    assert_eq!(
        files_at_most(usize::MAX, &with_files(vec![])),
        Check::Holds(format!("0 files, at most {}", usize::MAX))
    );
}

#[test]
fn files_at_most_handles_a_huge_change() {
    let files = (0..10_000)
        .map(|i| file(&format!("src/{i}.rs"), 1, 0))
        .collect();
    assert_eq!(
        files_at_most(9_999, &with_files(files)),
        Check::Skips("10000 files, more than 9999".into())
    );
}
