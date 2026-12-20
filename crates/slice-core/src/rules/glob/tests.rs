use super::glob;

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
            took < std::time::Duration::from_secs(5),
            "{pattern} took {took:?}"
        );
    }
}

#[test]
fn ignoring_case_matches_any_capitalisation_with_the_same_wildcards() {
    use super::glob_ignoring_case as g;
    assert!(g("**/auth/**", "src/Auth/LoginController.cs"));
    assert!(g(
        "**/security/**",
        "src/main/java/com/x/Security/TokenFilter.java"
    ));
    assert!(g("**/*secret*", "config/Secrets.yml"));
    assert!(g("**/*secret*", "config/SECRET_KEY"));
    assert!(g("SRC/AUTH/**", "src/auth/a.rs"));
    assert!(g("**/ä/**", "x/Ä/y"));
    assert!(g(" src/** ", "SRC/a.rs"), "padding is trimmed");
    assert!(!g("**/auth/**", "a/OAuth/x.rs"));
    assert!(
        !g("**/auth/**", "a/AUTH"),
        "still what is below, not the folder"
    );
    assert!(
        !g("*.rs", "src/MAIN.RS"),
        "* still stays inside one segment"
    );
    assert!(!g("", "main"));
    assert!(!g("   ", ""));
}

#[test]
fn plain_glob_stays_case_sensitive() {
    assert!(!glob("**/auth/**", "src/Auth/x.rs"));
}
