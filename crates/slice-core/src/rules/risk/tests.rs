use super::{Tier, defaults, size, tier, tier_with_renames};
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
fn lock_files_count_for_no_size() {
    let files = vec![
        file("src/main.rs", 3, 0),
        file("Cargo.lock", 500, 400),
        file("web/package-lock.json", 9000, 0),
        file("go.sum", 0, 70),
    ];
    assert_eq!(size(&files), (3, 1));
    assert_eq!(tier(&files, &defaults()), Tier::Trivial);
}

#[test]
fn minified_bundled_and_map_files_count_toward_size() {
    for path in [
        "web/app.min.js",
        "static/site.min.css",
        "out/main.bundle.js",
        "out/main.js.map",
    ] {
        let files = vec![file("src/main.rs", 3, 0), file(path, 40, 2)];
        assert_eq!(size(&files), (45, 2), "{path}");
        assert_eq!(tier(&files, &defaults()), Tier::Lite, "{path}");
    }
    let mut many = vec![file("src/main.rs", 1, 0)];
    many.extend((0..60).map(|i| file(&format!("web/b{i}.min.js"), 1, 0)));
    assert_eq!(size(&many), (61, 61));
    assert_eq!(tier(&many, &defaults()), Tier::Full, "61 files");
}

#[test]
fn a_sensitive_noise_file_still_makes_the_change_full() {
    let sensitive = defaults();
    for path in [
        "web/auth/login.min.js",
        "src/crypto/keys.js.map",
        "config/app_secret.js.map",
    ] {
        assert_eq!(
            tier(&[file("src/main.rs", 1, 0), file(path, 1, 0)], &sensitive),
            Tier::Full,
            "{path}"
        );
    }
}

#[test]
fn sensitive_globs_match_any_capitalisation() {
    let sensitive = defaults();
    for path in [
        "src/Auth/LoginController.cs",
        "src/main/java/com/x/Security/TokenFilter.java",
        "lib/CRYPTO/aes.rs",
        "config/Secrets.yml",
        "config/SECRET_KEY",
    ] {
        assert_eq!(tier(&[file(path, 3, 0)], &sensitive), Tier::Full, "{path}");
    }
    assert_eq!(
        tier(
            &[file("Billing/Invoice.rs", 1, 0)],
            &[" billing/** ".into()]
        ),
        Tier::Full,
        "the repository's own globs too"
    );
    assert_eq!(
        tier(&[file("src/OAuth.rs", 1, 0)], &sensitive),
        Tier::Trivial
    );
}

#[test]
fn a_rename_out_of_a_sensitive_folder_is_full() {
    let sensitive = defaults();
    let files = [file("src/util/check.rs", 3, 0)];
    assert_eq!(
        tier_with_renames(&files, &["src/auth/check.rs".into()], &sensitive),
        Tier::Full
    );
    assert_eq!(
        tier_with_renames(&files, &["src/Auth/check.rs".into()], &sensitive),
        Tier::Full,
        "the old path ignores case too"
    );
    assert_eq!(
        tier_with_renames(&files, &["src/old/check.rs".into()], &sensitive),
        Tier::Trivial
    );
    assert_eq!(tier_with_renames(&files, &[], &sensitive), Tier::Trivial);
    assert_eq!(
        tier_with_renames(&[], &["src/auth/gone.rs".into()], &sensitive),
        Tier::Full,
        "an old path alone counts"
    );
}

#[test]
fn tiers_order_from_trivial_to_full() {
    assert!(Tier::Trivial < Tier::Lite && Tier::Lite < Tier::Full);
}
