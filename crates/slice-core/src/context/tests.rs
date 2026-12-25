use super::*;
use crate::harness::Harness;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HOUR: u64 = 3600;

/// A temporary folder, removed on drop.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static ID: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "slice-context-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }

    fn write(&self, rel: &str, body: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn age(path: &Path, seconds_ago: u64) {
    let when = UNIX_EPOCH + Duration::from_secs(now() - seconds_ago);
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}

/// A home folder and a checkout under one temporary folder.
struct Rig {
    temp: Temp,
    root: PathBuf,
}

impl Rig {
    fn new() -> Rig {
        let temp = Temp::new();
        let root = temp.0.join("dev").join("my.app");
        fs::create_dir_all(&root).unwrap();
        Rig { temp, root }
    }

    fn home(&self) -> PathBuf {
        self.temp.0.join("home")
    }

    fn file(&self, rel: &str, body: impl AsRef<[u8]>) {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    /// A Claude Code transcript that ran in the checkout, as every real one names its `cwd`.
    fn claude(&self, name: &str, body: &str, hours_ago: u64) {
        let cwd = line(serde_json::json!({"type": "system", "cwd": self.root}));
        self.claude_raw(name, &format!("{cwd}\n{body}"), hours_ago);
    }

    /// A transcript in the checkout's Claude Code folder, exactly as given.
    fn claude_raw(&self, name: &str, body: &str, hours_ago: u64) {
        let slug: String = self
            .root
            .to_string_lossy()
            .chars()
            .map(|c| if c == '/' || c == '.' { '-' } else { c })
            .collect();
        let path = self
            .temp
            .write(&format!("home/.claude/projects/{slug}/{name}"), body);
        age(&path, hours_ago * HOUR);
    }

    fn codex(&self, name: &str, body: &str, hours_ago: u64) {
        let path = self
            .temp
            .write(&format!("home/.codex/sessions/2026/12/17/{name}"), body);
        age(&path, hours_ago * HOUR);
    }

    fn read(&self, branch: &str, files: &[&str], plan: bool) -> RepoContext {
        read_in(&self.home(), &self.root, branch, &paths(files), plan, now()).unwrap()
    }

    fn plan(&self, branch: &str) -> Option<Plan> {
        self.read(branch, &[], true).plan
    }
}

fn line(value: serde_json::Value) -> String {
    value.to_string()
}

fn transcript(branch: &str, first: &str, second: &str) -> String {
    use serde_json::json;
    [
        line(json!({"type": "user", "gitBranch": branch, "message": {"content": first}})),
        line(json!({"type": "assistant", "gitBranch": branch, "message": {"content": [{"type": "text", "text": "Sure, I will build it."}]}})),
        line(json!({"type": "user", "gitBranch": branch, "message": {"content": [{"type": "tool_result", "content": "Your questions have been answered: \"Which storage?\"=\"Server files\". You can now continue with these answers in mind."}]}})),
        line(json!({"type": "user", "gitBranch": branch, "message": {"content": [{"type": "tool_result", "content": "file contents: secret output, not the reviewer"}]}})),
        line(json!({"type": "user", "gitBranch": branch, "message": {"content": [{"type": "text", "text": format!("<system-reminder>harness noise</system-reminder>{second}")}]}})),
        line(json!({"type": "assistant", "gitBranch": branch, "message": {"content": [{"type": "tool_use", "id": "toolu_plan", "name": "ExitPlanMode", "input": {"plan": "Plan: store comments per review."}}]}})),
        line(json!({"type": "user", "gitBranch": branch, "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_plan", "content": "User has approved your plan. You can now start coding."}]}})),
        line(json!({"type": "user", "isSidechain": true, "gitBranch": branch, "message": {"content": "a subagent prompt, not the reviewer"}})),
        "not json".to_string(),
    ]
    .join("\n")
}

fn codex_session(cwd: &Path, branch: &str, words: &[&str]) -> String {
    use serde_json::json;
    let mut lines = vec![
        line(
            json!({"timestamp": "2026-12-17T00:00:00Z", "type": "session_meta", "payload": {"id": "x", "cwd": cwd, "thread_source": "user", "source": "cli", "git": {"commit_hash": "abc", "branch": branch, "repository_url": "git@example.com:a/b.git"}}}),
        ),
        line(
            json!({"type": "response_item", "payload": {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "developer instructions, not the reviewer"}]}}),
        ),
        line(
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "# AGENTS.md instructions for /x\n\n<INSTRUCTIONS>\nrepo rules\n</INSTRUCTIONS>"}]}}),
        ),
        line(
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>\n  <cwd>/x</cwd>\n</environment_context>"}]}}),
        ),
    ];
    for w in words {
        lines.push(line(json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": w}]}})));
        lines.push(line(json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "c", "output": "tool output, not the reviewer"}})));
        lines.push(line(json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "Shall I go ahead?"}]}})));
    }
    lines.join("\n")
}

// --- Glossary ---------------------------------------------------------------

#[test]
fn context_without_a_glossary_has_none() {
    let rig = Rig::new();
    assert_eq!(rig.read("main", &[], false).glossary, None);
    rig.file("GLOSSARY.md", "  \n\n ");
    assert_eq!(rig.read("main", &[], false).glossary, None);
}

#[test]
fn context_reads_the_glossary_trimmed() {
    let rig = Rig::new();
    rig.file("GLOSSARY.md", "\n# Terms\n\n**Guide**: chapters.\n\n");
    assert_eq!(
        rig.read("main", &[], false).glossary.as_deref(),
        Some("# Terms\n\n**Guide**: chapters.")
    );
}

#[test]
fn context_caps_a_huge_glossary_on_a_char_boundary() {
    let rig = Rig::new();
    // Three-byte characters: a byte cut at 4,000 would land inside one.
    rig.file("GLOSSARY.md", "é€".repeat(5_000));
    let glossary = rig.read("main", &[], false).glossary.unwrap();
    assert_eq!(glossary.chars().count(), 4_000);
    assert!(glossary.starts_with("é€é€"));
}

#[test]
fn context_never_reads_a_plan_unless_asked() {
    let rig = Rig::new();
    rig.claude("a.jsonl", &transcript("main", "Plan for main", "more"), 1);
    assert_eq!(rig.read("main", &[], false).plan, None);
    assert!(rig.read("main", &[], true).plan.is_some());
}

#[test]
fn context_of_a_missing_checkout_is_an_error() {
    let rig = Rig::new();
    let missing = rig.root.join("gone");
    assert!(read_in(&rig.home(), &missing, "main", &[], false, now()).is_err());
}

// --- Generated files ----------------------------------------------------------

#[test]
fn context_finds_generated_markers_in_the_first_five_lines() {
    let rig = Rig::new();
    rig.file("src/schema.rs", "// @generated by build.rs\nfn x() {}\n");
    rig.file("gen/api.ts", "/*\n *\n *\n *\n * @generated\n */\n");
    rig.file("src/late.rs", "1\n2\n3\n4\n5\n// @generated\n");
    rig.file("src/plain.rs", "fn main() {}\n");
    let found = rig
        .read(
            "main",
            &["src/schema.rs", "gen/api.ts", "src/late.rs", "src/plain.rs"],
            false,
        )
        .generated;
    assert_eq!(found, paths(&["src/schema.rs", "gen/api.ts"]));
}

#[test]
fn context_exempts_migrations_from_generated() {
    let rig = Rig::new();
    for p in [
        "db/migrations/001.sql",
        "app/migrate/002.rb",
        "migrations/003.sql",
        "src/migrations.rs",
    ] {
        rig.file(p, "-- @generated\n");
    }
    let found = rig
        .read(
            "main",
            &[
                "db/migrations/001.sql",
                "app/migrate/002.rb",
                "migrations/003.sql",
                "src/migrations.rs",
            ],
            false,
        )
        .generated;
    // Only a folder segment named migrations or migrate exempts a file.
    assert_eq!(found, paths(&["src/migrations.rs"]));
}

#[test]
fn context_skips_missing_binary_and_escaping_paths() {
    let rig = Rig::new();
    rig.file("logo.png", b"\x89PNG\r\n\x00\x00@generated\n");
    rig.temp.write("outside.rs", "// @generated\n");
    let found = rig
        .read(
            "main",
            &[
                "deleted.rs",
                "logo.png",
                "../../outside.rs",
                "/etc/passwd",
                "",
            ],
            false,
        )
        .generated;
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn context_reads_markers_in_non_utf8_files() {
    let rig = Rig::new();
    rig.file("latin1.c", b"/* caf\xe9 @generated */\nint x;\n");
    rig.file("latin1_plain.c", b"/* caf\xe9 */\nint x;\n");
    let found = rig
        .read("main", &["latin1.c", "latin1_plain.c"], false)
        .generated;
    assert_eq!(found, paths(&["latin1.c"]));
}

#[test]
fn context_lists_a_generated_file_once() {
    let rig = Rig::new();
    rig.file("a.rs", "// @generated\n");
    assert_eq!(
        rig.read("main", &["a.rs", "a.rs"], false).generated,
        paths(&["a.rs"])
    );
}

// --- Files the checkout controls ----------------------------------------------------

/// Runs `f` on another thread: None when it takes longer than two seconds.
fn within_two_seconds<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(2)).ok()
}

fn glossary_of(rig: &Rig) -> Option<Option<String>> {
    let (home, root) = (rig.home(), rig.root.clone());
    within_two_seconds(move || {
        read_in(&home, &root, "main", &[], false, now())
            .unwrap()
            .glossary
    })
}

#[test]
fn context_never_reads_a_glossary_through_a_symlink() {
    let rig = Rig::new();
    let secret = rig.temp.write(
        "home/.ssh/id_rsa",
        "-----BEGIN OPENSSH PRIVATE KEY-----\nSECRET",
    );
    std::os::unix::fs::symlink(&secret, rig.root.join("GLOSSARY.md")).unwrap();
    assert_eq!(glossary_of(&rig), Some(None));
    // Even a link to a file inside the checkout: only the file itself counts.
    fs::remove_file(rig.root.join("GLOSSARY.md")).unwrap();
    rig.file("docs/terms.md", "**Guide**: chapters.");
    std::os::unix::fs::symlink("docs/terms.md", rig.root.join("GLOSSARY.md")).unwrap();
    assert_eq!(glossary_of(&rig), Some(None));
}

#[test]
fn context_never_blocks_or_floods_on_a_special_glossary() {
    let rig = Rig::new();
    std::os::unix::fs::symlink("/dev/zero", rig.root.join("GLOSSARY.md")).unwrap();
    assert_eq!(glossary_of(&rig), Some(None), "/dev/zero");
    fs::remove_file(rig.root.join("GLOSSARY.md")).unwrap();
    let fifo = rig.temp.0.join("fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    std::os::unix::fs::symlink(&fifo, rig.root.join("GLOSSARY.md")).unwrap();
    assert_eq!(glossary_of(&rig), Some(None), "a link to a FIFO");
    fs::remove_file(rig.root.join("GLOSSARY.md")).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(rig.root.join("GLOSSARY.md"))
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(glossary_of(&rig), Some(None), "a FIFO");
    fs::remove_file(rig.root.join("GLOSSARY.md")).unwrap();
    fs::create_dir(rig.root.join("GLOSSARY.md")).unwrap();
    assert_eq!(glossary_of(&rig), Some(None), "a folder");
}

#[test]
fn context_reads_only_the_head_of_a_huge_glossary() {
    let rig = Rig::new();
    // 64 MiB of one line: only the first 16 KiB is read, then 4,000 chars kept.
    let file = fs::File::create(rig.root.join("GLOSSARY.md")).unwrap();
    file.set_len(64 * 1024 * 1024).unwrap();
    drop(file);
    let mut head = fs::File::options()
        .write(true)
        .open(rig.root.join("GLOSSARY.md"))
        .unwrap();
    std::io::Write::write_all(&mut head, "word ".repeat(4_000).as_bytes()).unwrap();
    let glossary = glossary_of(&rig).unwrap().unwrap();
    assert_eq!(glossary.chars().count(), 4_000);
    assert!(glossary.starts_with("word word"));
}

#[test]
fn context_never_follows_a_symlinked_folder_to_a_generated_marker() {
    let rig = Rig::new();
    let outside = rig.temp.0.join("outside");
    rig.temp.write("outside/schema.rs", "// @generated\n");
    std::os::unix::fs::symlink(&outside, rig.root.join("gen")).unwrap();
    std::os::unix::fs::symlink(outside.join("schema.rs"), rig.root.join("link.rs")).unwrap();
    let found = rig
        .read("main", &["gen/schema.rs", "link.rs"], false)
        .generated;
    assert!(found.is_empty(), "{found:?}");
}

// --- Plan: Claude Code sessions -------------------------------------------------

#[test]
fn plan_never_takes_a_session_of_another_checkout_with_the_same_folder_name() {
    use serde_json::json;
    let rig = Rig::new();
    // `dev/my.app` and `dev/my/app` share Claude Code's folder `-…-dev-my-app`.
    let other = rig.temp.0.join("dev").join("my").join("app");
    let words = |cwd: &Path, text: &str| {
        line(json!({"type": "user", "cwd": cwd, "gitBranch": "main", "message": {"content": text}}))
    };
    rig.claude_raw(
        "other.jsonl",
        &words(&other, "Plan for the OTHER checkout"),
        1,
    );
    assert_eq!(rig.plan("main"), None);
    rig.claude_raw("none.jsonl", &line(json!({"type": "user", "gitBranch": "main", "message": {"content": "A session naming no folder"}})), 1);
    assert_eq!(rig.plan("main"), None);
    // A session started in a folder inside the checkout is the checkout's.
    rig.claude_raw(
        "sub.jsonl",
        &words(&rig.root.join("src"), "Plan from a subfolder"),
        3,
    );
    assert_eq!(rig.plan("main").unwrap().text, "- Plan from a subfolder");
    rig.claude_raw("mine.jsonl", &words(&rig.root, "Plan for this checkout"), 2);
    assert_eq!(rig.plan("main").unwrap().text, "- Plan for this checkout");
}

#[test]
fn plan_skips_a_huge_line_and_keeps_reading() {
    use serde_json::json;
    let rig = Rig::new();
    let huge = line(json!({"type": "user", "message": {"content": "x".repeat(9 * 1024 * 1024)}}));
    let after =
        line(json!({"type": "user", "message": {"content": "The plan after the huge line"}}));
    rig.claude("a.jsonl", &format!("{huge}\n{after}"), 1);
    let plan = rig.plan("main").unwrap();
    assert_eq!(plan.text, "- The plan after the huge line");
}

#[test]
fn plan_never_reads_a_session_through_a_symlink() {
    let rig = Rig::new();
    rig.claude("real.jsonl", &transcript("main", "Linked plan", "x"), 1);
    let dir = rig.home().join(".claude/projects");
    let dir = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
    fs::rename(dir.join("real.jsonl"), rig.temp.0.join("real.jsonl")).unwrap();
    std::os::unix::fs::symlink(rig.temp.0.join("real.jsonl"), dir.join("link.jsonl")).unwrap();
    assert_eq!(rig.plan("main"), None);
}

#[test]
fn plan_keeps_the_reviewers_messages_answers_and_approved_plan_only() {
    let rig = Rig::new();
    rig.claude(
        "a.jsonl",
        &transcript("feature-x", "Keep comments across pushes", "Add severities"),
        1,
    );
    let plan = rig.plan("feature-x").unwrap();
    assert_eq!(plan.harness, Harness::Claude);
    assert_eq!(plan.messages, 4);
    assert_eq!(
        plan.text,
        [
            "- Keep comments across pushes",
            "- (answer to the agent's question) \"Which storage?\"=\"Server files\".",
            "- Add severities\n  (replying to the agent, who had asked: Sure, I will build it.)",
            "- (plan) Plan: store comments per review.",
        ]
        .join("\n")
    );
    assert!(!plan.text.contains("secret output"));
    assert!(!plan.text.contains("subagent"));
    assert!(!plan.text.contains("harness noise"));
}

#[test]
fn plan_with_no_sessions_is_none() {
    let rig = Rig::new();
    assert_eq!(rig.plan("main"), None);
}

#[test]
fn plan_ignores_sessions_older_than_fourteen_days() {
    let rig = Rig::new();
    rig.claude(
        "old.jsonl",
        &transcript("main", "Ancient plan", "old"),
        15 * 24,
    );
    assert_eq!(rig.plan("main"), None);
    rig.claude(
        "new.jsonl",
        &transcript("main", "Fresh plan", "new"),
        13 * 24,
    );
    assert!(rig.plan("main").unwrap().text.contains("Fresh plan"));
}

#[test]
fn plan_prefers_the_latest_session_on_this_branch() {
    let rig = Rig::new();
    rig.claude(
        "a.jsonl",
        &transcript("feature-x", "Plan for feature x", "more x"),
        5,
    );
    rig.claude(
        "b.jsonl",
        &transcript("other", "Unrelated newer work", "more"),
        1,
    );
    rig.claude(
        "c.jsonl",
        &transcript("feature-x", "Older plan for x", "older"),
        9,
    );
    let plan = rig.plan("feature-x").unwrap();
    assert!(plan.text.contains("Plan for feature x"));
    assert!(!plan.text.contains("Unrelated"));
    assert!(plan.modified <= now() - 5 * HOUR && plan.modified > now() - 6 * HOUR);
}

#[test]
fn plan_falls_back_to_the_latest_session_on_another_branch() {
    let rig = Rig::new();
    rig.claude(
        "a.jsonl",
        &transcript("feature-x", "Plan for feature x", "more x"),
        5,
    );
    rig.claude(
        "b.jsonl",
        &transcript("other", "Unrelated newer work", "more"),
        1,
    );
    assert!(
        rig.plan("nope")
            .unwrap()
            .text
            .contains("Unrelated newer work")
    );
}

#[test]
fn plan_skips_sessions_with_none_of_the_reviewers_words() {
    let rig = Rig::new();
    rig.claude("a.jsonl", &transcript("main", "The real plan", "more"), 5);
    let only_tools = line(
        serde_json::json!({"type": "user", "gitBranch": "main", "message": {"content": [{"type": "tool_result", "content": "output"}]}}),
    );
    rig.claude("b.jsonl", &only_tools, 1);
    assert!(rig.plan("main").unwrap().text.contains("The real plan"));
}

#[test]
fn plan_checks_at_most_twelve_sessions() {
    let rig = Rig::new();
    for i in 0..12 {
        rig.claude(
            &format!("s{i}.jsonl"),
            &transcript("other", &format!("other work {i}"), "x"),
            1 + i,
        );
    }
    rig.claude(
        "branch.jsonl",
        &transcript("main", "On the branch", "x"),
        20,
    );
    let plan = rig.plan("main").unwrap();
    assert!(plan.text.contains("other work 0"), "{}", plan.text);
}

#[test]
fn plan_drops_harness_messages() {
    use serde_json::json;
    let rig = Rig::new();
    let t = [
        line(json!({"type": "user", "message": {"content": "<task-notification>\n<task-id>x</task-id>\n</task-notification>"}})),
        line(json!({"type": "user", "message": {"content": "A session-scoped Stop hook is now active with condition: \"x\""}})),
        line(json!({"type": "user", "message": {"content": [{"type": "text", "text": "[Request interrupted by user]"}]}})),
        line(json!({"type": "user", "message": {"content": "<command-name>/clear</command-name>\n<command-args></command-args>"}})),
        line(json!({"type": "user", "message": {"content": "[Image #1]"}})),
        line(json!({"type": "user", "message": {"content": "Use a call stack for one-way doors"}})),
    ]
    .join("\n");
    rig.claude("a.jsonl", &t, 1);
    let plan = rig.plan("main").unwrap();
    assert_eq!(plan.text, "- Use a call stack for one-way doors");
    assert_eq!(plan.messages, 1);
}

#[test]
fn plan_counts_only_real_answers() {
    use serde_json::json;
    let rig = Rig::new();
    let t = [
        line(json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "The user answered: \"Storage?\"=\"Disk\". Read the answers carefully."}]}})),
        line(json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "grep: src/x.ts: The user answered: (a match in some file)"}]}})),
        line(json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": [{"type": "text", "text": "Your questions have been answered: \"Q\"=\"A\""}]}]}})),
    ]
    .join("\n");
    rig.claude("a.jsonl", &t, 1);
    assert_eq!(
        rig.plan("main").unwrap().text,
        "- (answer to the agent's question) \"Storage?\"=\"Disk\". Read the answers carefully.\n- (answer to the agent's question) \"Q\"=\"A\""
    );
}

#[test]
fn plan_short_replies_carry_what_they_answer() {
    use serde_json::json;
    let rig = Rig::new();
    let long = "x".repeat(250);
    let t = [
        line(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Q1: key reviews by branch? Q2: lock the server to its own page?"}]}})),
        line(json!({"type": "user", "message": {"content": "yes to all"}})),
        line(json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done."}]}})),
        line(json!({"type": "user", "message": {"content": long}})),
    ]
    .join("\n");
    rig.claude("a.jsonl", &t, 1);
    assert_eq!(
        rig.plan("main").unwrap().text,
        format!(
            "- yes to all\n  (replying to the agent, who had asked: Q1: key reviews by branch? Q2: lock the server to its own page?)\n- {long}"
        )
    );
}

#[test]
fn plan_short_reply_context_is_the_questions_not_the_preamble() {
    use serde_json::json;
    let rig = Rig::new();
    let said = [
        "Here is a long brief about many things.",
        "More preamble.",
        "❓ **Q1** - **Key by branch**: should we key reviews by branch?",
        "➡️ Yes: repo + branch + label.",
        "Unrelated closing line.",
    ]
    .join("\n");
    let t = [
        line(
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": said}]}}),
        ),
        line(json!({"type": "user", "message": {"content": "yes"}})),
    ]
    .join("\n");
    rig.claude("a.jsonl", &t, 1);
    assert_eq!(
        rig.plan("main").unwrap().text,
        "- yes\n  (replying to the agent, who had asked: ❓ **Q1** - **Key by branch**: should we key reviews by branch? ➡️ Yes: repo + branch + label.)"
    );
}

#[test]
fn plan_short_reply_context_is_capped() {
    use serde_json::json;
    let rig = Rig::new();
    let said = format!("{}?", "why ".repeat(1_000));
    let t = [
        line(
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": said}]}}),
        ),
        line(json!({"type": "user", "message": {"content": "no"}})),
    ]
    .join("\n");
    rig.claude("a.jsonl", &t, 1);
    let text = rig.plan("main").unwrap().text;
    let asked = text
        .split("who had asked: ")
        .nth(1)
        .unwrap()
        .trim_end_matches(')');
    assert_eq!(asked.chars().count(), 1_501);
    assert!(asked.ends_with('…'));
}

#[test]
fn plan_cuts_to_the_budget_keeping_the_latest_words() {
    use serde_json::json;
    let rig = Rig::new();
    let t: Vec<String> = (0..20)
        .map(|i| line(json!({"type": "user", "message": {"content": format!("{i:02} {}", "w".repeat(5_000))}})))
        .collect();
    rig.claude("a.jsonl", &t.join("\n"), 1);
    let plan = rig.plan("main").unwrap();
    assert!(
        plan.text.chars().count() <= 20_000,
        "{}",
        plan.text.chars().count()
    );
    // Each message is cut to 3,000 characters, so six of the latest fit.
    assert_eq!(plan.messages, 6);
    assert!(plan.text.starts_with("- 14 "));
    assert!(plan.text.contains("- 19 "));
    for item in plan.text.split("\n- ") {
        assert!(item.trim_start_matches("- ").chars().count() <= 3_000);
    }
    assert!(plan.text.lines().next().unwrap().ends_with('…'));
}

// --- Plan: Codex sessions ---------------------------------------------------------

#[test]
fn plan_reads_a_codex_session_matched_by_cwd() {
    let rig = Rig::new();
    let elsewhere = rig.temp.0.join("dev").join("other");
    rig.codex(
        "rollout-a.jsonl",
        &codex_session(
            &rig.root,
            "main",
            &["Build the guide engine in Rust please, with a summary card first"],
        ),
        2,
    );
    rig.codex(
        "rollout-b.jsonl",
        &codex_session(&elsewhere, "main", &["Some other repository"]),
        1,
    );
    let plan = rig.plan("main").unwrap();
    assert_eq!(plan.harness, Harness::Codex);
    assert_eq!(
        plan.text,
        "- Build the guide engine in Rust please, with a summary card first"
    );
    assert_eq!(plan.messages, 1);
}

#[test]
fn plan_codex_short_replies_carry_what_they_answer() {
    let rig = Rig::new();
    rig.codex("rollout-a.jsonl", &codex_session(&rig.root, "main", &["A long first message about what to build, more than a short reply would be at all.", "yes"]), 2);
    let plan = rig.plan("main").unwrap();
    assert_eq!(plan.messages, 2);
    assert!(
        plan.text
            .ends_with("- yes\n  (replying to the agent, who had asked: Shall I go ahead?)"),
        "{}",
        plan.text
    );
}

#[test]
fn plan_skips_codex_subagent_sessions() {
    use serde_json::json;
    let rig = Rig::new();
    let meta = line(
        json!({"type": "session_meta", "payload": {"cwd": rig.root, "thread_source": "subagent", "source": {"subagent": {"thread_spawn": {}}}, "git": {"branch": "main"}}}),
    );
    let msg = line(
        json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "a prompt from the parent agent"}]}}),
    );
    rig.codex("rollout-sub.jsonl", &format!("{meta}\n{msg}"), 1);
    assert_eq!(rig.plan("main"), None);
}

#[test]
fn plan_prefers_this_branch_across_harnesses() {
    let rig = Rig::new();
    rig.claude(
        "a.jsonl",
        &transcript("other", "Claude work on another branch", "x"),
        1,
    );
    rig.codex(
        "rollout-a.jsonl",
        &codex_session(
            &rig.root,
            "feature",
            &["Codex work on this branch, described at some length"],
        ),
        3,
    );
    let plan = rig.plan("feature").unwrap();
    assert_eq!(plan.harness, Harness::Codex);
    let plan = rig.plan("other").unwrap();
    assert_eq!(plan.harness, Harness::Claude);
}

#[test]
fn plan_takes_the_newest_when_neither_names_the_branch() {
    let rig = Rig::new();
    rig.claude("a.jsonl", &transcript("x", "Claude work, older", "x"), 4);
    rig.codex(
        "rollout-a.jsonl",
        &codex_session(
            &rig.root,
            "y",
            &["Codex work, newer and long enough to stand alone"],
        ),
        2,
    );
    assert_eq!(rig.plan("main").unwrap().harness, Harness::Codex);
}

#[test]
fn plan_ignores_old_codex_sessions() {
    let rig = Rig::new();
    rig.codex(
        "rollout-a.jsonl",
        &codex_session(&rig.root, "main", &["An old plan"]),
        15 * 24,
    );
    assert_eq!(rig.plan("main"), None);
}

// --- Latest session -----------------------------------------------------------

impl Rig {
    fn session(&self, branch: &str, harness: Harness) -> Option<String> {
        latest_session(
            &self.home(),
            &self.home().join(".codex"),
            &self.root,
            branch,
            harness,
            now(),
        )
    }

    /// A Codex rollout that opens with `session_meta` naming `id`, `cwd` and `branch`.
    fn codex_meta(&self, name: &str, id: serde_json::Value, cwd: &Path, branch: &str, ago: u64) {
        let meta = line(serde_json::json!({
            "type": "session_meta",
            "payload": {"id": id, "cwd": cwd, "thread_source": "user", "source": "cli", "git": {"branch": branch}},
        }));
        self.codex(name, &meta, ago);
    }
}

#[test]
fn latest_session_without_sessions_is_none() {
    let rig = Rig::new();
    assert_eq!(rig.session("main", Harness::Claude), None);
    assert_eq!(rig.session("main", Harness::Codex), None);
}

#[test]
fn latest_claude_session_is_the_newest_transcript_on_this_branch() {
    let rig = Rig::new();
    rig.claude(
        "1f0e-aaaa.jsonl",
        &transcript("feature-x", "Plan x", "more"),
        5,
    );
    rig.claude(
        "2f0e-bbbb.jsonl",
        &transcript("other", "Newer work", "more"),
        1,
    );
    rig.claude(
        "3f0e-cccc.jsonl",
        &transcript("feature-x", "Older x", "more"),
        9,
    );
    assert_eq!(
        rig.session("feature-x", Harness::Claude).as_deref(),
        Some("1f0e-aaaa")
    );
    // No session on the branch, or no branch: the newest of any.
    assert_eq!(
        rig.session("nope", Harness::Claude).as_deref(),
        Some("2f0e-bbbb")
    );
    assert_eq!(
        rig.session("", Harness::Claude).as_deref(),
        Some("2f0e-bbbb")
    );
    // Only the asked harness's sessions count.
    assert_eq!(rig.session("feature-x", Harness::Codex), None);
}

#[test]
fn latest_claude_session_needs_no_words_but_must_have_run_in_this_checkout() {
    let rig = Rig::new();
    // A session to resume, not a plan: one with only its first record counts.
    rig.claude("quiet.jsonl", "", 3);
    // Same slug, another checkout (`my-app` and `my.app`), and newer: not this one's.
    let other = line(serde_json::json!({"type": "system", "cwd": rig.temp.0.join("dev/my-app")}));
    rig.claude_raw("other.jsonl", &other, 1);
    // No working folder at all.
    rig.claude_raw("nowhere.jsonl", &transcript("main", "words", "more"), 2);
    assert_eq!(
        rig.session("main", Harness::Claude).as_deref(),
        Some("quiet")
    );
}

#[test]
fn latest_codex_session_is_named_by_its_session_meta() {
    use serde_json::json;
    let rig = Rig::new();
    let elsewhere = rig.temp.0.join("dev").join("other");
    rig.codex_meta("rollout-a.jsonl", json!("0199-main"), &rig.root, "main", 3);
    rig.codex_meta(
        "rollout-b.jsonl",
        json!("0199-topic"),
        &rig.root,
        "topic",
        2,
    );
    rig.codex_meta("rollout-c.jsonl", json!("0199-else"), &elsewhere, "main", 1);
    let sub = line(
        json!({"type": "session_meta", "payload": {"id": "0199-sub", "cwd": rig.root, "thread_source": "subagent", "source": {"subagent": {}}, "git": {"branch": "main"}}}),
    );
    rig.codex("rollout-sub.jsonl", &sub, 1);
    assert_eq!(
        rig.session("main", Harness::Codex).as_deref(),
        Some("0199-main")
    );
    assert_eq!(
        rig.session("nope", Harness::Codex).as_deref(),
        Some("0199-topic")
    );
    assert_eq!(rig.session("main", Harness::Claude), None);
}

#[test]
fn latest_session_skips_old_sessions_and_ids_that_arent_plain() {
    use serde_json::json;
    let rig = Rig::new();
    rig.claude("old.jsonl", "", 15 * 24);
    assert_eq!(rig.session("main", Harness::Claude), None);
    // An id goes on a command line: one that could read as an option, or isn't one word
    // of plain characters, is never offered.
    rig.claude("good-one.jsonl", "", 9);
    for (i, bad) in ["-rf", "has space", "semi;colon", "e\u{301}", "a\u{202e}b"]
        .iter()
        .enumerate()
    {
        rig.claude(&format!("{bad}.jsonl"), "", i as u64 + 1);
    }
    rig.claude(&format!("{}.jsonl", "a".repeat(200)), "", 1);
    assert_eq!(
        rig.session("main", Harness::Claude).as_deref(),
        Some("good-one")
    );

    rig.codex_meta(
        "rollout-good.jsonl",
        json!("0199-good"),
        &rig.root,
        "main",
        9,
    );
    for (i, bad) in [
        json!("--yolo"),
        json!(""),
        json!(" 0199 "),
        json!(42),
        json!(null),
    ]
    .into_iter()
    .enumerate()
    {
        rig.codex_meta(&format!("rollout-{i}.jsonl"), bad, &rig.root, "main", 1);
    }
    assert_eq!(
        rig.session("main", Harness::Codex).as_deref(),
        Some("0199-good")
    );
}

#[test]
fn session_of_a_missing_checkout_is_an_error() {
    let rig = Rig::new();
    assert!(session(&rig.root.join("gone"), "main", Harness::Claude).is_err());
    assert!(session(&rig.root, "main", Harness::Claude).is_ok());
}

fn plan_with_result(result: serde_json::Value) -> Option<Plan> {
    use serde_json::json;
    let rig = Rig::new();
    let body = [
        line(json!({"type": "user", "gitBranch": "main", "message": {"content": "Speed up the page load"}})),
        line(json!({"type": "assistant", "gitBranch": "main", "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "ExitPlanMode", "input": {"plan": "Drop the database and use a file."}}]}})),
        line(json!({"type": "user", "gitBranch": "main", "message": {"content": [result]}})),
    ]
    .join("\n");
    rig.claude("a.jsonl", &body, 1);
    rig.plan("main")
}

#[test]
fn plan_keeps_a_claude_plan_the_reviewer_approved() {
    let plan = plan_with_result(serde_json::json!({"type": "tool_result", "tool_use_id": "toolu_1", "content": "User has approved your plan. You can now start coding."})).unwrap();
    assert!(plan.text.contains("(plan) Drop the database"));
}

#[test]
fn plan_keeps_an_approved_edited_claude_plan_whose_body_mentions_rejected() {
    let plan = plan_with_result(serde_json::json!({
        "type": "tool_result",
        "tool_use_id": "toolu_1",
        "content": "User has approved your plan.\nApproved Plan (edited by user):\nLog rejected requests."
    }))
    .unwrap();
    assert!(plan.text.contains("(plan) Log rejected requests."), "{}", plan.text);
}

#[test]
fn plan_leaves_out_a_claude_plan_the_reviewer_rejected() {
    let plan = plan_with_result(serde_json::json!({"type": "tool_result", "tool_use_id": "toolu_1", "is_error": true, "content": "The user doesn't want to proceed with this tool use. The tool use was rejected (eg. if it was a file edit, the new_string was NOT written to the file). STOP what you are doing and wait for the user to tell you how to proceed."})).unwrap();
    assert_eq!(plan.text, "- Speed up the page load");
}

#[test]
fn plan_leaves_out_a_codex_plan_the_reviewer_never_accepted() {
    use serde_json::json;
    let rig = Rig::new();
    let mut body = codex_session(&rig.root, "main", &["Speed up the page load"]);
    for (role, kind, text) in [
        ("assistant", "output_text", "<proposed_plan>\nDrop the database and use a file.\n</proposed_plan>"),
        ("user", "input_text", "No, keep the database"),
    ] {
        body.push('\n');
        body.push_str(&line(json!({"type": "response_item", "payload": {"type": "message", "role": role, "content": [{"type": kind, "text": text}]}})));
    }
    rig.codex("rollout-a.jsonl", &body, 1);
    let plan = rig.plan("main").unwrap();
    assert!(plan.text.contains("No, keep the database"), "{}", plan.text);
    assert!(!plan.text.contains("- (plan) Drop the database"), "{}", plan.text);
}

#[test]
fn plan_keeps_a_codex_plan_the_reviewer_accepted() {
    use serde_json::json;
    let rig = Rig::new();
    let mut body = codex_session(&rig.root, "main", &["Speed up the page load"]);
    for (role, kind, text) in [
        ("assistant", "output_text", "<proposed_plan>\nCache the rendered page.\n</proposed_plan>"),
        ("user", "input_text", "Go ahead"),
    ] {
        body.push('\n');
        body.push_str(&line(json!({"type": "response_item", "payload": {"type": "message", "role": role, "content": [{"type": kind, "text": text}]}})));
    }
    rig.codex("rollout-a.jsonl", &body, 1);
    let plan = rig.plan("main").unwrap();
    assert!(plan.text.contains("- (plan) Cache the rendered page."), "{}", plan.text);
}
