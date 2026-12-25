//! What a repository's files and a reply's text are taken for.
use super::*;
use std::time::Instant;

fn says(path: &str, text: &str) -> bool {
    let words = quote::Words::new(text, &comments::stating(path, text));
    !words
        .find(&quote::Quote::new("kept for speed").unwrap())
        .is_empty()
}

#[test]
fn a_comment_is_known_in_more_languages() {
    for (path, text) in [
        ("a.fs", "let u = \"http://x\" // kept for speed"),
        (
            "a.fsx",
            "let f (x: 'a) = (*) 1 // it's\n(* kept\n for speed *)",
        ),
        ("a.ml", "let c = '\"' (* kept for speed *)"),
        ("a.mli", "(** kept for speed *)"),
        ("a.ino", "// kept for speed"),
        ("a.sass", "a\n  color: red // kept for speed"),
        ("a.rb", "x = 1\n=begin\nKept for speed\n=end\n"),
        ("a.py", "def f():\n    r\"\"\"Kept for speed.\"\"\"\n"),
        (
            "a.py",
            "def f(\n    a,\n) -> int:\n    '''Kept for speed.'''\n",
        ),
        (
            "a.py",
            "A = re.compile(r\"\\((\\d+)\", rb'[')\ndef f():\n    \"\"\"Kept for speed.\"\"\"\n",
        ),
        (
            "a.py",
            "a = b if c else'('\ndef f():\n    \"\"\"Kept for speed.\"\"\"\n",
        ),
        ("a.rb", "class << self\n  # kept for speed\n  self\nend"),
        ("a.rb", "out << line\n# kept for speed\nline\n"),
        ("a.rs", "let p = r\"C:\\\"; // kept for speed"),
        ("a.rs", "let p = r##\"a\"# \" \"##; // kept for speed"),
        ("a.yml", "script: | # kept for speed\n  a\n"),
        ("a.yml", "script: |\n  a\n# kept for speed\n"),
        ("a.yml", "- run: >-\n    a\n\n    b\n  # kept for speed\n"),
        ("a.toml", "a = \"\"\"\nx\n\"\"\"\n# kept for speed"),
        ("a.sh", "cat <<EOF\nx\nEOF\n# kept for speed"),
        ("a.sh", "echo $((1 <<X)) <<<word\n# kept for speed"),
        ("a.sh", "# as in cat <<EOF\n# kept for speed\nEOF\n"),
        ("a.php", "# kept for speed\n#[Pure]"),
    ] {
        assert!(says(path, text), "{path}: {text}");
    }
}

#[test]
fn text_that_only_looks_like_a_comment_is_none() {
    for (path, text) in [
        ("a.yml", "script: |\n  a\n\n  # kept for speed\n"),
        ("a.yml", "steps:\n  - run: |-\n      # kept for speed\n"),
        ("a.yaml", "- >\n  # kept for speed\n"),
        ("a.yml", "a: |2 # note\n   # kept for speed\n"),
        ("a.toml", "a = \"\"\"\n# kept for speed\n\"\"\""),
        ("a.toml", "a = '''\n# kept for speed\n'''"),
        ("a.sh", "cat > a <<EOF\n# kept for speed\nEOF\n"),
        ("a.sh", "cat <<-'END' | sh\n\t# kept for speed\n\tEND\n"),
        ("a.sh", "cat << EOF\n# kept for speed\nEOF\n"),
        ("a.rb", "puts <<~EOF\n  # kept for speed\nEOF\n"),
        ("a.rb", "f(<<-'EOF', 1)\n# kept for speed\n  EOF\n"),
        ("Dockerfile", "RUN <<EOF\n# kept for speed\nEOF\n"),
        ("a.php", "#[Attribute(\"kept for speed\")]"),
        (
            "a.py",
            "x = {\n    \"a\":\n    \"\"\"kept for speed\"\"\",\n}",
        ),
        ("a.ml", "let a = \"(* kept for speed *)\""),
        ("a.rb", "x =begin\nkept for speed\n=end"),
    ] {
        assert!(!says(path, text), "{path}: {text}");
    }
}

#[test]
fn a_command_over_several_lines_is_marked_once() {
    let (_repo, request) = repository(&[("README.md", "Run `cat > known <<EOF`.\n")]);
    let repository = Repository::new(
        Files::at(&request.copy.root, &request.copy.commit).unwrap(),
        &request.copy.root,
    );
    for (block, now) in [
        (
            "cat > a.toml <<EOF\n[x]\n\n# y\nEOF\nnope",
            "cat > a.toml <<EOF # Not checked\n[x]\n\n# y\nEOF\nnope # Not checked",
        ),
        ("cat > known <<EOF\n[x]\nEOF", "cat > known <<EOF\n[x]\nEOF"),
        (
            "  tee a <<-'END'\n  x\n  END",
            "  tee a <<-'END' # Not checked\n  x\n  END",
        ),
        (
            "git commit -m \"One\n\n# it's two\"\n# note",
            "git commit -m \"One\n\n# it's two\" # Not checked\n# note",
        ),
        (
            "tool 'a\nb' \\\n  --x",
            "tool 'a\nb' \\\n  --x # Not checked",
        ),
        // A lone apostrophe opens nothing.
        (
            "echo it's\nnope",
            "echo it's # Not checked\nnope # Not checked",
        ),
        (
            "echo \\\"a\nnope",
            "echo \\\"a # Not checked\nnope # Not checked",
        ),
        (
            "cat <<EOF\nnope",
            "cat <<EOF # Not checked\nnope # Not checked",
        ),
        (
            "$ tee a <<EOF\nx\nEOF\noutput",
            "$ tee a <<EOF # Not checked\nx\nEOF\noutput",
        ),
    ] {
        let marked = commands::mark(&format!("```sh\n{block}\n```\n"), &repository, &Before::default());
        assert_eq!(marked, format!("```sh\n{now}\n```\n"));
    }
}

#[test]
fn only_a_footnote_definition_leaves_the_page_unsaid() {
    let kept = "It has a map.[^1]\n\n[^1] The rest is `a[b]: c` here, which stays.\n";
    let body = format!("{kept}\n[^1]: src/cache.rs\n  [^2]: more\n");
    assert_eq!(reply::body(&body).unwrap(), kept);
}

#[test]
fn a_citation_past_the_end_of_its_file_is_shortened_to_it() {
    let (_repo, request) = repository(&[("a.rs", "one\ntwo\nthree\n")]);
    let page = written(
        &request,
        page(
            "- Off by one.[^1]\n- Beyond.[^2]\n",
            &[lines(1, "a.rs", 2, 4), lines(2, "a.rs", 4, 5)],
        ),
        &[],
    );
    assert_eq!(page.body, "- Off by one.[^1]\n");
    let Source::Code(cited) = &page.sources["1"] else {
        panic!()
    };
    assert_eq!((cited.start, cited.end), (2, 3));
    assert_eq!(cited.hash, lines_hash("two\nthree"));
}

#[test]
fn a_huge_or_repeated_quote_is_looked_for_quickly() {
    let text = "a ".repeat(500_000);
    let words = quote::Words::new(&text, std::slice::from_ref(&(0..text.len())));
    let started = Instant::now();
    for quote in [
        format!("{}b", "a ".repeat(900)),
        format!("a a ... {}b", "a ".repeat(900)),
    ] {
        assert!(words.find(&quote::Quote::new(&quote).unwrap()).is_empty());
    }
    assert!(started.elapsed().as_secs() < 10, "{:?}", started.elapsed());
    assert!(quote::Quote::new(&"a ".repeat(1_001)).is_none());
}

/// Each line opens something that could go on to the end of the file.
#[test]
fn a_file_of_openings_is_read_quickly() {
    const SIZE: usize = 2 * 1024 * 1024;
    let same = |line: &str| line.repeat(SIZE / line.len());
    let words =
        |end: &str| (0..SIZE / 10).fold(String::new(), |all, n| all + &format!("<<A{n}{end}"));
    for (path, text) in [
        ("a.sh", same("<<A\n")),
        ("a.sh", same("<<A\n") + "A\n"),
        ("a.sh", words("\n")),
        ("a.sh", same("<<A\nA\n")),
        ("a.rb", same("<<A ")),
        ("a.rs", same("r#\"")),
        ("a.rs", same("r#\"\n") + "\"#"),
        ("a.py", same("\"\"\"\"\"\"")),
    ] {
        let started = Instant::now();
        comments::comments(path, &text);
        // Each takes about a second here; looking on to the end from every line takes hours.
        let head: String = text.chars().take(12).collect();
        assert!(started.elapsed().as_secs() < 20, "{path}: {head:?}");
    }
    // A page's own shell block, as long as a page may be.
    let (_repo, request) = repository(&[("a.sh", "<<A\n")]);
    let repository = Repository::new(
        Files::at(&request.copy.root, &request.copy.commit).unwrap(),
        &request.copy.root,
    );
    let body = format!("```sh\n{}```\n", "<<A\n".repeat(49_000));
    let started = Instant::now();
    assert_eq!(commands::mark(&body, &repository, &Before::default()), body);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn what_the_setup_skips_is_no_source_and_the_jobs_are_told() {
    let (_repo, mut request) = repository(&[
        ("src/cache.rs", CACHE),
        ("private/why.md", "It is kept for speed of reading.\n"),
        ("private/deep/a.rs", "x\n"),
        ("docs/a.md", "x\n"),
        ("docs/b,c.md", "x\n"),
    ]);
    let skip = [
        "private/**",
        "docs/*.md",
        "docs/b,c.md",
        " *.lock ",
        "*",
        "docs",
        "**/deep",
    ];
    request.skip = skip.map(String::from).to_vec();
    let sources = [
        lines(1, "src/cache.rs", 5, 5),
        lines(2, "private/why.md", 1, 1),
        lines(3, "docs/a.md", 1, 1),
    ];
    let quote = "kept for speed of reading";
    let checks = vec![entry("It is kept", "stated", quote, "private/why.md", "")];
    let body = "It is kept for speed.[^1] It ends.[^1]\n\n- Private.[^2]\n- Document.[^3]\n";
    let (worked, asked) = run(&request, page(body, &sources), &[checks.clone(), checks]);
    let page = worked.result.unwrap();
    assert_eq!(page.body, "It ends.[^1]\n");
    let why: Vec<_> = page.removed.iter().map(|r| r.why).collect();
    use RemovedWhy::{QuoteNotFound, SourceGone};
    assert_eq!(why, [SourceGone, SourceGone, QuoteNotFound]);
    assert!(
        asked[0]
            .prompt
            .contains("in them: `private/**`, `docs/*.md`, ")
    );
    // The last three match folders, and a rule for one would hide what is in it.
    let rules = skip[..4].iter().map(|glob| glob.to_string()).collect();
    for job in asked {
        let policy = Policy::CleanCopy {
            checkout: "/the/checkout".into(),
            skip: Clone::clone(&rules),
        };
        assert_eq!(job.policy, policy);
    }
    request.skip.clear();
    let (_, asked) = run(&request, super::page("It ends.[^1]\n", &sources), &[]);
    assert!(!asked[0].prompt.contains("left out the paths"));
}
