use super::*;
use crate::fixture::Repo;
use std::fs;

fn commit(repo: &Repo, message: &str) -> String {
    repo.git(&["add", "-A"]);
    repo.git(&["commit", "-qm", message]);
    repo.git(&["rev-parse", "HEAD"]).trim().to_owned()
}

fn write(repo: &Repo, path: &str, text: &str) {
    let path = repo.root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn every_kind_of_change_is_told_with_its_lines() {
    let repo = Repo::new();
    let long: String = (1..=30).map(|n| format!("line {n}\n")).collect();
    write(&repo, "src/a.rs", &long);
    write(&repo, "src/moved.rs", &long.replace("line", "other"));
    write(&repo, "src/gone.rs", "gone\n");
    write(&repo, "Cargo.lock", "1\n");
    let from = commit(&repo, "one");
    write(
        &repo,
        "src/a.rs",
        &long
            .replace("line 5\n", "line 5\nnew\n")
            .replace("line 9\n", ""),
    );
    fs::remove_file(repo.root.join("src/gone.rs")).unwrap();
    fs::remove_file(repo.root.join("src/moved.rs")).unwrap();
    write(&repo, "lib/moved.rs", &long.replace("line", "other"));
    write(&repo, "Cargo.lock", "2\n");
    write(&repo, "vendor/x.js", "x\n");
    let to = commit(&repo, "two");

    let changes = Changes::between(&repo.root, &from, &to, &["vendor/**".into()]).unwrap();
    let file = |path: &str| changes.files.iter().find(|f| f.path() == path).unwrap();
    let span = |after, count| Span { after, count };
    assert_eq!(
        file("src/a.rs").hunks,
        [
            Hunk {
                old: span(5, 0),
                new: span(5, 1)
            },
            Hunk {
                old: span(8, 1),
                new: span(9, 0)
            },
        ]
    );
    assert_eq!(file("lib/moved.rs").old.as_deref(), Some("src/moved.rs"));
    assert_eq!(file("lib/moved.rs").hunks, []);
    assert_eq!(file("src/gone.rs").new, None);
    let ignored: Vec<&str> = changes
        .files
        .iter()
        .filter(|f| f.ignored)
        .map(Changed::path)
        .collect();
    assert_eq!(ignored, ["Cargo.lock", "vendor/x.js"]);
    assert!(!changes.only_ignored());

    let prompt = changes.prompt().unwrap();
    assert!(prompt.contains("renamed  src/moved.rs => lib/moved.rs") && prompt.contains("+new"));
    assert!(prompt.contains("2 more files are left out") && !prompt.contains("vendor/x.js"));
    assert!(Changes::has(&repo.root, &from) && !Changes::has(&repo.root, &"0".repeat(40)));
}

#[test]
fn a_patch_that_is_too_big_is_left_to_the_job_to_read() {
    let repo = Repo::new();
    write(&repo, "a.txt", "a\n");
    let from = commit(&repo, "one");
    write(&repo, "a.txt", &"many words here\n".repeat(40_000));
    let to = commit(&repo, "two");
    let prompt = Changes::between(&repo.root, &from, &to, &[])
        .unwrap()
        .prompt()
        .unwrap();
    assert!(
        prompt.len() < 1000 && prompt.contains("too big to include") && prompt.contains("a.txt")
    );
}

#[test]
fn a_file_in_another_encoding_is_compared_like_any_other() {
    let repo = Repo::new();
    let path = repo.root.join("a.c");
    fs::write(&path, b"// Gr\xf6\xdfe\nint a = 1;\n").unwrap();
    let from = commit(&repo, "one");
    fs::write(&path, b"// Gr\xf6\xdfe\nint a = 2;\n").unwrap();
    let to = commit(&repo, "two");
    let changes = Changes::between(&repo.root, &from, &to, &[]).unwrap();
    assert_eq!(changes.files[0].hunks.len(), 1);
    let prompt = changes.prompt().unwrap();
    assert!(prompt.contains(" // Gr\u{fffd}\u{fffd}e\n-int a = 1;\n+int a = 2;"));
}

#[test]
fn more_paths_than_a_command_may_have_are_left_to_the_job_to_read() {
    let repo = Repo::new();
    let folder = "packages/component-library/src/components/".repeat(4);
    let write_all = |text: &str| {
        for n in 0..12_000 {
            write(&repo, &format!("{folder}{}/{n:06}.tsx", n % 50), text);
        }
        write(&repo, "Cargo.lock", text);
    };
    write_all("a\n");
    let from = commit(&repo, "one");
    write_all("b\n");
    let to = commit(&repo, "two");
    let changes = Changes::between(&repo.root, &from, &to, &[]).unwrap();
    assert_eq!(changes.files.len(), 12_001);
    let prompt = changes.prompt().unwrap();
    assert!(prompt.contains("too big to include") && prompt.contains("1 more files"));
}

#[test]
fn a_file_that_becomes_a_link_is_still_one_file_of_the_patch() {
    let repo = Repo::new();
    write(&repo, "a", "one\n");
    write(&repo, "b", "x\n");
    write(&repo, "c", "one\n");
    let from = commit(&repo, "one");
    write(&repo, "a", "two\n");
    write(&repo, "c", "two\n");
    fs::remove_file(repo.root.join("b")).unwrap();
    std::os::unix::fs::symlink("nowhere", repo.root.join("b")).unwrap();
    let to = commit(&repo, "two");
    let changes = Changes::between(&repo.root, &from, &to, &[]).unwrap();
    let hunks: Vec<usize> = changes.files.iter().map(|file| file.hunks.len()).collect();
    assert_eq!(hunks, [1, 2, 1]);
    let shown = by_file(&changes.diff(&["-U0"], &[]).unwrap());
    assert_eq!(shown.len(), 3, "or Git runs once for each file");
}

#[test]
fn a_change_that_git_shows_no_lines_of_may_be_anywhere() {
    let repo = Repo::new();
    write(&repo, ".gitattributes", "*.ts -diff\n");
    write(&repo, "a.ts", "const old = 1;\n");
    write(&repo, "moved.ts", "stays\n");
    fs::write(repo.root.join("a.png"), [0, 1]).unwrap();
    let from = commit(&repo, "one");
    write(&repo, "a.ts", "const new = 1;\n");
    fs::rename(repo.root.join("moved.ts"), repo.root.join("there.ts")).unwrap();
    fs::write(repo.root.join("a.png"), [0, 2]).unwrap();
    let to = commit(&repo, "two");
    let changes = Changes::between(&repo.root, &from, &to, &[]).unwrap();
    let hunks = |path: &str| {
        let file = changes.files.iter().find(|file| file.path() == path);
        file.unwrap().hunks.clone()
    };
    assert_eq!(hunks("a.ts"), [EVERYTHING]);
    assert_eq!(hunks("a.png"), [EVERYTHING]);
    assert_eq!(hunks("there.ts"), [], "it only moved");
}

#[test]
fn a_file_that_leaves_a_skipped_folder_is_new_and_one_that_enters_it_is_gone() {
    let repo = Repo::new();
    let long = |word: &str| -> String { (0..40).map(|n| format!("{word} {n}\n")).collect() };
    write(
        &repo,
        "private/plan.md",
        &(long("plan") + "SECRET margin 71%\n"),
    );
    write(&repo, "docs/draft.md", &long("draft"));
    let from = commit(&repo, "one");
    for path in ["private/plan.md", "docs/draft.md"] {
        fs::remove_file(repo.root.join(path)).unwrap();
    }
    write(&repo, "docs/plan.md", &long("plan"));
    write(
        &repo,
        "private/draft.md",
        &(long("draft") + "SECRET date\n"),
    );
    let to = commit(&repo, "two");
    let changes = Changes::between(&repo.root, &from, &to, &["private/**".into()]).unwrap();
    let names = |file: &Changed| (file.old.clone(), file.new.clone(), file.ignored);
    let mut files: Vec<_> = changes.files.iter().map(names).collect();
    files.sort();
    assert_eq!(
        files,
        [
            (None, Some("docs/plan.md".into()), false),
            (Some("docs/draft.md".into()), None, false),
        ]
    );
    let prompt = changes.prompt().unwrap();
    assert!(prompt.contains("+plan 39") && prompt.contains("-draft 39"));
    assert!(
        !prompt.contains("SECRET") && !prompt.contains("private"),
        "{prompt}"
    );
}
