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

    fn claude(&self, name: &str, body: &str, hours_ago: u64) {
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
        line(json!({"type": "assistant", "gitBranch": branch, "message": {"content": [{"type": "tool_use", "name": "ExitPlanMode", "input": {"plan": "Plan: store comments per review."}}]}})),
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

// --- Plan: Claude Code sessions -------------------------------------------------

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
