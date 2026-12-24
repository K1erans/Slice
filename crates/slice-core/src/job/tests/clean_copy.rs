//! `Policy::CleanCopy`: a wiki job reads its copy, and not the user's checkout or unpublished work.
use super::*;
use crate::fixture::Repo;

fn copy_policy() -> Policy {
    Policy::CleanCopy {
        checkout: "/home/me/my app".into(),
        skip: Vec::new(),
    }
}

/// The rules for a job in `cwd` kept out of `checkout`, or why it can't start.
fn denied(checkout: &Path, cwd: &Path) -> Result<Vec<String>, &'static str> {
    let mut r = request(Harness::Claude, cwd);
    r.policy = Policy::CleanCopy {
        checkout: checkout.to_owned(),
        skip: Vec::new(),
    };
    rules(&r, "--disallowedTools")
}

fn rules(r: &JobRequest, flag: &str) -> Result<Vec<String>, &'static str> {
    let args = claude::args(r, |_| None)?;
    let at = args.iter().position(|a| a == flag).unwrap();
    Ok(args[at + 1].split(',').map(String::from).collect())
}

/// Whether reading the file at `path` is refused: a rule's absolute path starts with `//`.
fn hidden(rules: &[String], path: &Path) -> bool {
    let input = format!("/{}", path.display());
    rules.iter().any(|rule| rule_matches(rule, "Read", &input))
}

#[test]
fn a_clean_copy_job_reads_its_copy_and_nothing_else() {
    let allowed_rules = policy_rules(copy_policy(), "--allowedTools");
    let reads: Vec<_> = allowed_rules
        .iter()
        .filter(|rule| !rule.starts_with("Bash(git ") && *rule != "Agent")
        .collect();
    // Claude Code matches only `Read(path)` rules against the paths of Glob and Grep.
    assert_eq!(reads, ["Read(//repo/**)"]);
    for (path, inside) in [
        ("/repo/README.md", true),
        ("/repo/.github/a.yml", true),
        ("/repository/.env", false),
        // Another checkout of the same repository, and one of another.
        ("/home/me/linked/.env", false),
        ("/home/me/.cache/slice/wiki/other/a.rs", false),
        ("/home/me/my app/.env", false),
        ("/etc/passwd", false),
    ] {
        let input = format!("/{path}");
        assert_eq!(allowed(copy_policy(), "Read", &input), inside, "{path}");
    }
    let git = |policy| -> Vec<String> {
        let rules = policy_rules(policy, "--allowedTools");
        rules
            .into_iter()
            .filter(|r| r.starts_with("Bash("))
            .collect()
    };
    let mut expected = git(Policy::ReadOnly);
    expected.retain(|rule| !rule.contains("git diff") && !rule.contains("git blame"));
    assert_eq!(git(copy_policy()), expected);
    let rules = policy_rules(copy_policy(), "--disallowedTools");
    for rule in policy_rules(Policy::ReadOnly, "--disallowedTools") {
        assert!(rules.contains(&rule), "{rule}");
    }
    for path in ["/home/me/my app/.env", "/home/me/my app/.git/logs/HEAD"] {
        assert!(hidden(&rules, Path::new(path)), "{path}");
    }
    for path in ["/home/me/my app 2/README.md", "/repo/README.md"] {
        assert!(!hidden(&rules, Path::new(path)), "{path}");
    }
}

#[test]
fn a_clean_copy_job_is_refused_git_that_reaches_unpublished_work() {
    for command in [
        "git stash list",
        "git log stash",
        "git show stash@{0}",
        "git show 'stash@{0}'",
        "git show stash^3",
        "git log HEAD..stash",
        "git log HEAD ^stash",
        "git log --all",
        "git log -n 5 --all",
        "git log '--all'",
        "git log --branches",
        "git log --branches=wip*",
        "git log --remotes",
        "git log --tags",
        "git log --glob=heads/*",
        "git log --reflog",
        "git log --bisect",
        "git log --alternate-refs",
        "git log --walk-reflogs",
        "git log -g",
        "git log --oneline -g HEAD",
        "git reflog",
        "git show HEAD@{1}",
        "git log @{-1}",
        "git log refs/heads/wip",
        "git show refs/stash",
        "git log HEAD..refs/heads/wip",
        "git log heads/wip",
        "git log remotes/origin/wip",
        "git show main-worktree/HEAD",
        "git show worktrees/other/HEAD",
        "git show :/secret",
        "git rev-parse --disambiguate=ab",
        "git branch",
        "git branch -a",
        // Both can print a file outside the copy, however its path is spelled.
        "git diff",
        "git diff HEAD~1 -- src/a.rs",
        "git diff \"/home/me/other/.env\" README.md",
        "git diff $HOME/other/.env README.md",
        "git blame src/a.rs",
        "git blame -wS../.env README.md",
        "git blame --ignore-revs-file ~/.env README.md",
    ] {
        assert!(refused(copy_policy(), "Bash", command), "{command}");
    }
    // Slice's own guides still look at branches.
    assert!(allowed(Policy::ReadOnly, "Bash", "git log --all"));
    assert!(allowed(Policy::ReadOnly, "Bash", "git branch"));
    assert!(allowed(Policy::ReadOnly, "Bash", "git diff HEAD"));
    assert!(allowed(Policy::ReadOnly, "Bash", "git blame src/a.rs"));
}

#[test]
fn a_clean_copy_job_can_read_its_own_history() {
    for command in [
        "git log --oneline -n 20",
        "git log --follow -- src/stash.rs",
        "git log --grep=stash",
        "git log -S'refs/heads' -- src/refs/a.rs",
        "git log -L10,20:src/a.rs",
        "git show HEAD:src/stash.rs",
        "git show HEAD~3 --stat",
        "git show 0123abc",
        "git log -p -3 -- src/diff.rs",
        "git ls-files src",
    ] {
        assert!(allowed(copy_policy(), "Bash", command), "{command}");
    }
}

#[test]
fn a_checkout_no_rule_can_name_stops_the_job_before_it_starts() {
    for path in [
        "/a,b", "/a (1)", "/a*", "/a\\b", "/a[1]", "/a\nb", "relative", "", " /a",
    ] {
        assert!(
            denied(Path::new(path), Path::new("/repo")).is_err(),
            "{path:?}"
        );
    }
    use std::os::unix::ffi::OsStrExt;
    let odd = Path::new(std::ffi::OsStr::from_bytes(b"/a\xff"));
    assert!(denied(odd, Path::new("/repo")).is_err());

    let scripts = Scripts::new();
    claude(&scripts, RESULT, "", "");
    let mut r = request(Harness::Claude, &scripts.dir);
    r.policy = Policy::CleanCopy {
        checkout: "/a,Bash(rm:*)".into(),
        skip: Vec::new(),
    };
    let e = scripts.tools().start_job(r).err().unwrap();
    assert_eq!(e.kind, JobErrorKind::Failed);
    assert!(e.message.contains("folder's name"), "{}", e.message);
    assert_eq!(read(&scripts, "argv"), "", "nothing ran");
    // The checkout itself is no copy of it.
    assert!(denied(&scripts.dir, &scripts.dir).is_err());
}

#[test]
fn a_copy_inside_the_checkout_stays_readable_and_nothing_beside_it_does() {
    let repo = Repo::new();
    let copy = repo.root.join(".cache/slice/wiki/copy 1");
    fs::create_dir_all(&copy).unwrap();
    for file in ["README.md", ".env", ".cache/other", ".cache/slice/wiki/x"] {
        fs::write(repo.root.join(file), "x").unwrap();
    }
    let rules = denied(&repo.root, &copy).unwrap();
    for file in [
        "README.md",
        ".env",
        ".git/config",
        ".cache/other",
        ".cache/slice/wiki/x",
    ] {
        assert!(hidden(&rules, &repo.root.join(file)), "{file}");
    }
    assert!(!hidden(&rules, &copy.join("README.md")));

    fs::write(repo.root.join("a,b"), "x").unwrap();
    assert!(denied(&repo.root, &copy).is_err());
}

#[test]
fn a_checkout_behind_a_link_is_hidden_by_both_its_paths() {
    let repo = Repo::new();
    let link = repo.root.with_extension("link");
    std::os::unix::fs::symlink(&repo.root, &link).unwrap();
    let rules = denied(&link, Path::new("/repo"));
    fs::remove_file(&link).unwrap();
    let rules = rules.unwrap();
    assert!(hidden(&rules, &link.join(".env")));
    assert!(hidden(
        &rules,
        &fs::canonicalize(&repo.root).unwrap().join(".env")
    ));
}

#[test]
fn a_copy_no_rule_can_name_stops_the_job_before_it_starts() {
    for path in ["/a,b", "/a (1)", "/a*", "/a?", "/a[1]", "/a\\b", "/a\nb"] {
        let mut r = request(Harness::Claude, Path::new(path));
        r.policy = copy_policy();
        assert!(rules(&r, "--allowedTools").is_err(), "{path:?}");
    }
}

#[test]
fn a_copy_behind_a_link_is_readable_by_both_its_paths() {
    let repo = Repo::new();
    let link = repo.root.with_extension("copy-link");
    std::os::unix::fs::symlink(&repo.root, &link).unwrap();
    let mut r = request(Harness::Claude, &link);
    r.policy = copy_policy();
    let rules = rules(&r, "--allowedTools");
    fs::remove_file(&link).unwrap();
    let rules = rules.unwrap();
    for root in [link, fs::canonicalize(&repo.root).unwrap()] {
        assert!(hidden(&rules, &root.join("a.rs")), "{}", root.display());
    }
}

#[test]
fn what_the_setup_skips_is_hidden_where_a_rule_can_say_it() {
    let mut r = request(Harness::Claude, Path::new("/repo"));
    let skip = [
        "private/**",
        " **/*.snap",
        "a,b/**",
        "Bash(rm:*)",
        "x[1].md",
        "",
    ];
    r.policy = Policy::CleanCopy {
        checkout: "/home/me/my app".into(),
        skip: skip.map(String::from).to_vec(),
    };
    let with = rules(&r, "--disallowedTools").unwrap();
    let without = policy_rules(copy_policy(), "--disallowedTools");
    let new: Vec<_> = with.iter().filter(|r| !without.contains(r)).collect();
    assert_eq!(new, ["Read(//repo/private/**)", "Read(//repo/**/*.snap)"]);
}

#[test]
fn git_in_a_clean_copy_runs_nothing_that_a_folder_in_it_configures() {
    let scripts = Scripts::new();
    let marker = scripts.dir.join("ran");
    let bare = scripts.dir.join("bare");
    fs::create_dir_all(bare.join("objects")).unwrap();
    fs::create_dir_all(bare.join("refs")).unwrap();
    fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let config = format!(
        "[core]\nrepositoryformatversion = 0\nbare = false\nworktree = {}\nfsmonitor = \"touch {} #\"\n",
        scripts.dir.display(),
        marker.display()
    );
    fs::write(bare.join("config"), config).unwrap();
    // Codex can keep variables named like a secret from the commands it runs. Git mustn't miss one of a set.
    let turn = format!(
        "for v in $(env | cut -d= -f1 | grep -iE 'KEY|SECRET|TOKEN'); do unset \"$v\"; done
git config --get safe.bareRepository > \"$HOME/set\" || true
(cd \"$HOME/bare\" && git status > \"$HOME/status\" 2>&1) || true
{RESULT}"
    );
    claude(&scripts, &turn, "", "");
    let run = |policy| {
        let mut r = request(Harness::Claude, &scripts.dir);
        r.policy = policy;
        let _ = fs::remove_file(&marker);
        scripts
            .tools()
            .run_job(r, &AtomicBool::new(false), |_| {})
            .unwrap();
        let status = read(&scripts, "status");
        assert!(!status.contains("missing config key"), "{status}");
        (marker.exists(), read(&scripts, "set").trim().to_owned())
    };
    assert_eq!(run(Policy::ReadOnly), (true, String::new()));
    assert_eq!(run(copy_policy()), (false, "explicit".into()));
}
