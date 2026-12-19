use super::{Tier, defaults, tier};
use crate::rules::snapshot::Changed;

fn file(path: &str, added: usize, removed: usize) -> Changed {
    Changed {
        path: path.into(),
        added,
        removed,
    }
}

/// `n` files of one added line each, plus one file carrying the rest of `lines`.
fn change(lines: usize, files: usize) -> Vec<Changed> {
    let mut out: Vec<Changed> = (1..files)
        .map(|i| file(&format!("src/f{i}.rs"), 1, 0))
        .collect();
    out.push(file("src/last.rs", lines - (files - 1), 0));
    out
}

#[test]
fn trivial_is_ten_lines_or_fewer() {
    assert_eq!(tier(&change(10, 1), &[]), Tier::Trivial);
    assert_eq!(tier(&change(11, 1), &[]), Tier::Lite);
    assert_eq!(
        tier(&[file("a.rs", 5, 5)], &[]),
        Tier::Trivial,
        "added and removed both count"
    );
    assert_eq!(tier(&[], &[]), Tier::Trivial);
}

#[test]
fn lite_is_a_hundred_lines_or_fewer() {
    assert_eq!(tier(&change(100, 3), &[]), Tier::Lite);
    assert_eq!(tier(&change(101, 3), &[]), Tier::Full);
}

#[test]
fn twenty_files_or_fewer_stay_small_and_fifty_one_are_full() {
    assert_eq!(
        tier(&change(20, 20), &[]),
        Tier::Lite,
        "20 lines is past trivial"
    );
    assert_eq!(tier(&change(10, 10), &[]), Tier::Trivial);
    let twenty_one: Vec<Changed> = (0..21).map(|i| file(&format!("f{i}.rs"), 0, 0)).collect();
    assert_eq!(
        tier(&twenty_one, &[]),
        Tier::Full,
        "more than 20 files is past lite"
    );
    let fifty: Vec<Changed> = (0..50).map(|i| file(&format!("f{i}.rs"), 1, 0)).collect();
    assert_eq!(tier(&fifty, &[]), Tier::Full);
    let fifty_one: Vec<Changed> = (0..51).map(|i| file(&format!("f{i}.rs"), 0, 0)).collect();
    assert_eq!(tier(&fifty_one, &[]), Tier::Full);
    let twenty: Vec<Changed> = (0..20).map(|i| file(&format!("f{i}.rs"), 0, 0)).collect();
    assert_eq!(tier(&twenty, &[]), Tier::Trivial);
}

#[test]
fn a_sensitive_path_makes_even_a_tiny_change_full() {
    let sensitive = defaults();
    assert_eq!(
        tier(&[file("src/auth/session.rs", 1, 0)], &sensitive),
        Tier::Full
    );
    assert_eq!(
        tier(&[file("config/app_secret.toml", 0, 1)], &sensitive),
        Tier::Full
    );
    assert_eq!(
        tier(&[file("src/main.rs", 1, 0)], &sensitive),
        Tier::Trivial
    );
    assert_eq!(
        tier(&[file("src/main.rs", 1, 0)], &[" src/** ".into()]),
        Tier::Full,
        "the repository's own globs, trimmed"
    );
}

#[test]
fn noise_files_count_for_nothing() {
    let sensitive = defaults();
    let mut files = vec![file("src/main.rs", 3, 0), file("Cargo.lock", 500, 400)];
    files.extend((0..60).map(|i| file(&format!("web/auth/b{i}.min.js"), 10, 0)));
    assert_eq!(tier(&files, &sensitive), Tier::Trivial);
}

#[test]
fn tiers_order_from_trivial_to_full() {
    assert!(Tier::Trivial < Tier::Lite && Tier::Lite < Tier::Full);
}
