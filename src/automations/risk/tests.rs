use super::{Tier, defaults, glob, tier};
use crate::automations::Changed;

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
fn double_star_matches_zero_or_more_whole_segments() {
    assert!(glob("**/auth/**", "auth/x.rs"));
    assert!(glob("**/auth/**", "a/b/auth/c/d.rs"));
    assert!(!glob("**/auth/**", "a/oauth/x.rs"));
    assert!(
        !glob("**/auth/**", "a/auth"),
        "a trailing /** is what is below, not the folder itself"
    );
    assert!(glob("src/**/mod.rs", "src/mod.rs"));
    assert!(glob("src/**/mod.rs", "src/a/b/mod.rs"));
    assert!(glob("**", "anything/at/all.rs"));
}

#[test]
fn trailing_double_star_matches_everything_below() {
    assert!(glob("release/**", "release/1.2"));
    assert!(glob("release/**", "release/1.2/hotfix"));
    assert!(!glob("release/**", "release"));
    assert!(!glob("release/**", "releases/1.2"));
}

#[test]
fn star_stays_inside_one_segment_and_question_mark_is_one_character() {
    assert!(glob("release/*", "release/1.2"));
    assert!(!glob("release/*", "release/1.2/hotfix"));
    assert!(glob("*.rs", "main.rs"));
    assert!(!glob("*.rs", "src/main.rs"));
    assert!(glob("**/*secret*", "config/my_secret.toml"));
    assert!(glob("**/*secret*", "secrets.json"));
    assert!(glob("v?.?", "v1.2"));
    assert!(!glob("v?.?", "v1.23"));
    assert!(!glob("a?b", "a/b"), "? does not match a slash");
}

#[test]
fn globs_are_exact_and_case_sensitive_without_wildcards() {
    assert!(glob("main", "main"));
    assert!(!glob("main", "main2"));
    assert!(!glob("main", "Main"));
    assert!(!glob("Src/**", "src/a.rs"));
}

#[test]
fn an_empty_pattern_matches_nothing_and_padding_is_trimmed() {
    assert!(!glob("", ""));
    assert!(!glob("", "main"));
    assert!(!glob("   ", "main"));
    assert!(glob("  main ", "main"));
    assert!(glob(" src/** ", "src/a.rs"));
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
fn only_lock_files_count_for_nothing() {
    let sensitive = defaults();
    let files = vec![file("src/main.rs", 3, 0), file("Cargo.lock", 500, 400)];
    assert_eq!(tier(&files, &sensitive), Tier::Trivial);
    let mut bundles = files.clone();
    bundles.extend((0..60).map(|i| file(&format!("web/b{i}.min.js"), 10, 0)));
    assert_eq!(
        tier(&bundles, &sensitive),
        Tier::Full,
        "minified files count"
    );
    let map = vec![file("src/main.rs", 3, 0), file("out/main.js.map", 20, 0)];
    assert_eq!(tier(&map, &sensitive), Tier::Lite, "source maps count");
}

#[test]
fn tiers_order_from_trivial_to_full() {
    assert!(Tier::Trivial < Tier::Lite && Tier::Lite < Tier::Full);
}

#[test]
fn hostile_globs_match_in_polynomial_time() {
    let deep = format!("{}/x.rs", vec!["a".repeat(60); 8].join("/"));
    let flat = "a".repeat(60);
    let cases = [
        ("**/*a*a*a*a*a*b", deep.as_str(), false),
        ("**/**/**/**/**/**/*a*a*a*b", deep.as_str(), false),
        ("*a*a*a*a*a*a*b", flat.as_str(), false),
        ("**/**/**/**/**/**/*a*a*a*", deep.as_str(), false),
        ("**/**/**/**/**/**/*.rs", deep.as_str(), true),
        ("*a*a*a*a*a*a*", flat.as_str(), true),
    ];
    for (pattern, path, want) in cases {
        let start = std::time::Instant::now();
        assert_eq!(glob(pattern, path), want, "{pattern}");
        let took = start.elapsed();
        assert!(
            took < std::time::Duration::from_millis(50),
            "{pattern} took {took:?}"
        );
    }
}
