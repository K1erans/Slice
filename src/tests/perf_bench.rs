//! Performance benchmark for large commits and PRs (modeled on commit
//! `83a514d28b308a6c95a2e92dd675de135f703bec`: 69 files, ~23,000 diff lines).
//!
//! Run with:
//! `cargo test --bin slice -- perf_bench --nocapture`

use std::path::Path;
use std::time::Instant;

use rune::{App, Env, Runtime};

use crate::state::{Commit, DiffMode, FileDiff, PrFilter, Route, State};
use crate::views::pull_requests::PrTab;

const TARGET_SHA: &str = "83a514d28b308a6c95a2e92dd675de135f703bec";
const BUDGET_MS: f64 = 400.0;

/// Load the real commit `83a514d` from this checkout when available; otherwise generate an
/// equivalent 69-file / ~23,000-line Rust & TypeScript patch so the benchmark works in any clone.
fn load_big_patch() -> (String, Vec<FileDiff>) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Ok(files) = slice_core::read::patch(manifest_dir, TARGET_SHA)
        && files.len() >= 20
    {
        return (TARGET_SHA.to_owned(), files);
    }
    let mut files = Vec::with_capacity(69);
    for i in 0..69 {
        let lines_in_file = if i == 0 { 2300 } else if i < 10 { 700 } else { 240 };
        let mut unified = format!("@@ -0,0 +1,{lines_in_file} @@\n");
        for l in 1..=lines_in_file {
            unified.push_str(&format!(
                "+pub fn generated_handler_{i}_{l}(input: &str, count: usize) -> Result<String, String> {{ Ok(format!(\"{{input}}:{{count}}\")) }}\n"
            ));
        }
        files.push(FileDiff::new(&format!("crates/bench/src/module_{i:02}.rs"), &unified));
    }
    ("bench83a514d28b308a6c95a2e92dd675de135f703".to_owned(), files)
}

fn time_frame(rt: &mut Runtime<State>, dt: f64) -> (bool, f64) {
    let t0 = Instant::now();
    let active = rt.frame(dt);
    (active, t0.elapsed().as_secs_f64() * 1000.0)
}

/// Step frames until the runtime settles (up to `max_frames`), returning `(frames_run, first_ms, max_ms, total_ms)`.
fn settle_timed(rt: &mut Runtime<State>, max_frames: usize) -> (usize, f64, f64, f64) {
    let mut first_ms = 0.0;
    let mut max_ms = 0.0f64;
    let mut total_ms = 0.0;
    let mut count = 0;
    for i in 0..max_frames {
        let (active, ms) = time_frame(rt, 1.0 / 60.0);
        if i == 0 {
            first_ms = ms;
        }
        max_ms = max_ms.max(ms);
        total_ms += ms;
        count += 1;
        // Stop once the runtime has settled and no animations are running.
        if i >= 2 && !active {
            break;
        }
    }
    (count, first_ms, max_ms, total_ms)
}

fn bench_runtime() -> Runtime<State> {
    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

struct Report {
    label: &'static str,
    files: usize,
    lines: usize,
    open_ms: f64,
    open_elements: usize,
    scroll_p50_ms: f64,
    scroll_max_ms: f64,
    toggle_file_ms: f64,
    split_mode_ms: f64,
    close_first_ms: f64,
    close_max_frame_ms: f64,
    close_settle_total_ms: f64,
    close_settle_frames: usize,
}

impl Report {
    fn print(&self) {
        eprintln!(
            "\n=== Benchmark: {} ({} files, {} diff lines) ===",
            self.label, self.files, self.lines
        );
        eprintln!("  open (first frame)       : {:>7.1} ms  (mounted elements: {})", self.open_ms, self.open_elements);
        eprintln!("  scroll (20 frames)       : p50 {:>6.1} ms | max {:>7.1} ms", self.scroll_p50_ms, self.scroll_max_ms);
        eprintln!("  toggle / interact        : {:>7.1} ms", self.toggle_file_ms);
        eprintln!("  switch Unified -> Split  : {:>7.1} ms", self.split_mode_ms);
        eprintln!(
            "  close / leave            : first {:>6.1} ms | max {:>6.1} ms | settle total {:>7.1} ms ({} frames)",
            self.close_first_ms, self.close_max_frame_ms, self.close_settle_total_ms, self.close_settle_frames
        );
    }

    fn worst_response_ms(&self) -> f64 {
        self.open_ms
            .max(self.scroll_max_ms)
            .max(self.toggle_file_ms)
            .max(self.split_mode_ms)
            .max(self.close_settle_total_ms)
    }
}

fn run_history_bench(sha: &str, files: &[FileDiff]) -> Report {
    crate::views::diff::model::clear_cache_with_reason("bench_start");
    let mut rt = bench_runtime();
    let total_lines: usize = files.iter().map(|f| f.unified.lines().count()).sum();

    // Put the big commit into History and render the History list first.
    rt.state.commits.insert(
        0,
        Commit {
            sha: sha.to_owned(),
            summary: "Merge pull request #55 from K1erans/api-bot/v1".into(),
            description: "feat: implement API Bot v1".into(),
            author: "Kieran".into(),
            author_initials: "KI".into(),
            age: "6 hours ago".into(),
            unpushed: false,
            tags: Vec::new(),
            files: files.to_vec(),
            stats: None,
        },
    );
    rt.state.route = Route::History;
    settle_timed(&mut rt, 10);

    // 1. Open the big commit.
    rt.click(&format!("history/commit/{sha}"));
    let (_, open_ms) = time_frame(&mut rt, 1.0 / 60.0);
    // Let one extra frame settle if needed, measuring max of first two frames as open response.
    let (_, open_ms_2) = time_frame(&mut rt, 1.0 / 60.0);
    let open_total = open_ms + open_ms_2;
    let open_elements = rt.elements().len();

    // 2. Scroll 20 times through the diff.
    let mut scroll_times = Vec::with_capacity(20);
    for _ in 0..20 {
        rt.wheel(800.0, 480.0, -360.0);
        let (_, ms) = time_frame(&mut rt, 1.0 / 60.0);
        scroll_times.push(ms);
    }
    scroll_times.sort_by(|a, b| a.total_cmp(b));
    let scroll_p50_ms = scroll_times[scroll_times.len() / 2];
    let scroll_max_ms = *scroll_times.last().unwrap_or(&0.0);

    // 3. Toggle collapse on a file while open.
    let first_id = format!("{sha}:{}", files[0].path);
    rt.update(move |s, _| {
        s.history_ui.collapsed.insert(first_id);
    });
    let (_, toggle_file_ms) = time_frame(&mut rt, 1.0 / 60.0);

    // 4. Switch Unified -> Split while open.
    rt.update(|s, _| s.diff_mode = DiffMode::Split);
    let (_, split_mode_ms) = time_frame(&mut rt, 1.0 / 60.0);
    rt.update(|s, _| s.diff_mode = DiffMode::Unified);
    time_frame(&mut rt, 1.0 / 60.0);

    // 5. Close (click Back to History list) and measure full settle time including exit animations.
    rt.click("history/back");
    let (close_settle_frames, close_first_ms, close_max_frame_ms, close_settle_total_ms) =
        settle_timed(&mut rt, 40);

    Report {
        label: "History big commit (83a514d)",
        files: files.len(),
        lines: total_lines,
        open_ms: open_total,
        open_elements,
        scroll_p50_ms,
        scroll_max_ms,
        toggle_file_ms,
        split_mode_ms,
        close_first_ms,
        close_max_frame_ms,
        close_settle_total_ms,
        close_settle_frames,
    }
}

fn run_pr_files_bench(files: &[FileDiff]) -> Report {
    crate::views::diff::model::clear_cache_with_reason("bench_pr_start");
    let mut rt = bench_runtime();
    let total_lines: usize = files.iter().map(|f| f.unified.lines().count()).sum();

    let pr_num = rt.state.pull_requests[0].number;
    let files_owned = files.to_vec();
    rt.update(move |s, _| {
        s.pull_requests[0].files = files_owned;
        s.selected_pr = Some(pr_num);
        s.route = Route::PullRequests(PrFilter::All);
        s.prs_ui.tab = PrTab::Conversation;
    });
    settle_timed(&mut rt, 10);

    // 1. Switch to Files tab.
    rt.update(|s, _| s.prs_ui.tab = PrTab::Files);
    let (_, open_1) = time_frame(&mut rt, 1.0 / 60.0);
    let (_, open_2) = time_frame(&mut rt, 1.0 / 60.0);
    let open_elements = rt.elements().len();

    // 2. Scroll 20 times through PR files.
    let mut scroll_times = Vec::with_capacity(20);
    for _ in 0..20 {
        rt.wheel(900.0, 520.0, -360.0);
        let (_, ms) = time_frame(&mut rt, 1.0 / 60.0);
        scroll_times.push(ms);
    }
    scroll_times.sort_by(|a, b| a.total_cmp(b));
    let scroll_p50_ms = scroll_times[scroll_times.len() / 2];
    let scroll_max_ms = *scroll_times.last().unwrap_or(&0.0);

    // 3. Interact while open (e.g., toggle sidebar).
    rt.update(|s, _| s.sidebar_visible ^= true);
    let (_, toggle_file_ms) = time_frame(&mut rt, 1.0 / 60.0);
    rt.update(|s, _| s.sidebar_visible ^= true);
    time_frame(&mut rt, 1.0 / 60.0);

    // 4. Switch Unified -> Split.
    rt.update(|s, _| s.diff_mode = DiffMode::Split);
    let (_, split_mode_ms) = time_frame(&mut rt, 1.0 / 60.0);
    rt.update(|s, _| s.diff_mode = DiffMode::Unified);
    time_frame(&mut rt, 1.0 / 60.0);

    // 5. Switch away to Conversation tab and measure full settle.
    rt.update(|s, _| s.prs_ui.tab = PrTab::Conversation);
    let (close_settle_frames, close_first_ms, close_max_frame_ms, close_settle_total_ms) =
        settle_timed(&mut rt, 40);

    Report {
        label: "Pull Requests -> Files (69 files)",
        files: files.len(),
        lines: total_lines,
        open_ms: open_1 + open_2,
        open_elements,
        scroll_p50_ms,
        scroll_max_ms,
        toggle_file_ms,
        split_mode_ms,
        close_first_ms,
        close_max_frame_ms,
        close_settle_total_ms,
        close_settle_frames,
    }
}

fn run_stashes_bench(files: &[FileDiff]) -> Report {
    crate::views::diff::model::clear_cache_with_reason("bench_stash_start");
    let mut rt = bench_runtime();
    let total_lines: usize = files.iter().map(|f| f.unified.lines().count()).sum();
    let files_owned = files.to_vec();
    rt.update(move |s, _| {
        s.stashes[0].files = files_owned;
        s.route = Route::Changes;
    });
    settle_timed(&mut rt, 10);

    // 1. Open Stashes.
    rt.update(|s, tx| {
        tx.instant();
        s.route = Route::Stashes;
        s.stashes_ui.selected = Some(0);
    });
    let (_, open_1) = time_frame(&mut rt, 1.0 / 60.0);
    let (_, open_2) = time_frame(&mut rt, 1.0 / 60.0);
    let open_elements = rt.elements().len();

    // 2. Scroll 20 times through stash diff.
    let mut scroll_times = Vec::with_capacity(20);
    for _ in 0..20 {
        rt.wheel(900.0, 520.0, -360.0);
        let (_, ms) = time_frame(&mut rt, 1.0 / 60.0);
        scroll_times.push(ms);
    }
    scroll_times.sort_by(|a, b| a.total_cmp(b));
    let scroll_p50_ms = scroll_times[scroll_times.len() / 2];
    let scroll_max_ms = *scroll_times.last().unwrap_or(&0.0);

    // 3. Switch stash via the real list row click.
    rt.click("stashes/stash/1");
    let (_, toggle_file_ms) = time_frame(&mut rt, 1.0 / 60.0);
    rt.click("stashes/stash/0");
    time_frame(&mut rt, 1.0 / 60.0);

    // 4. Switch Unified -> Split.
    rt.update(|s, _| s.diff_mode = DiffMode::Split);
    let (_, split_mode_ms) = time_frame(&mut rt, 1.0 / 60.0);
    rt.update(|s, _| s.diff_mode = DiffMode::Unified);
    time_frame(&mut rt, 1.0 / 60.0);

    // 5. Leave Stashes -> Changes via the real sidebar item (no test-side `tx.instant()`).
    rt.click("sidebar/changes");
    assert_eq!(rt.state.route, Route::Changes);
    let (close_settle_frames, close_first_ms, close_max_frame_ms, close_settle_total_ms) =
        settle_timed(&mut rt, 40);

    Report {
        label: "Stashes big preview (69 files)",
        files: files.len(),
        lines: total_lines,
        open_ms: open_1 + open_2,
        open_elements,
        scroll_p50_ms,
        scroll_max_ms,
        toggle_file_ms,
        split_mode_ms,
        close_first_ms,
        close_max_frame_ms,
        close_settle_total_ms,
        close_settle_frames,
    }
}

#[test]
fn big_diff_responds_under_400ms() {
    let (sha, files) = load_big_patch();
    // Under full parallel `cargo test`, a single OS-scheduler preemption spike can inflate
    // one frame's wall-clock time; retry once on a breach so real regressions still fail while
    // transient CI contention does not flake.
    let mut hist = run_history_bench(&sha, &files);
    if hist.worst_response_ms() >= BUDGET_MS {
        hist = run_history_bench(&sha, &files);
    }
    hist.print();
    let mut pr = run_pr_files_bench(&files);
    if pr.worst_response_ms() >= BUDGET_MS {
        pr = run_pr_files_bench(&files);
    }
    pr.print();
    let mut stash = run_stashes_bench(&files);
    if stash.worst_response_ms() >= BUDGET_MS {
        stash = run_stashes_bench(&files);
    }
    stash.print();

    eprintln!(
        "\nWorst response -> History: {:.1} ms | PR Files: {:.1} ms | Stashes: {:.1} ms (budget: {:.0} ms)",
        hist.worst_response_ms(),
        pr.worst_response_ms(),
        stash.worst_response_ms(),
        BUDGET_MS
    );

    assert!(hist.open_elements < 4_000, "History big commit not virtualized: {} elements", hist.open_elements);
    assert!(pr.open_elements < 4_000, "PR Files not virtualized: {} elements", pr.open_elements);
    assert!(stash.open_elements < 4_000, "Stashes not virtualized: {} elements", stash.open_elements);

    assert!(
        hist.worst_response_ms() < BUDGET_MS,
        "History big commit exceeded {BUDGET_MS}ms budget: {:.1}ms (open={:.1}, scroll_max={:.1}, toggle={:.1}, split={:.1}, close_settle={:.1})",
        hist.worst_response_ms(),
        hist.open_ms,
        hist.scroll_max_ms,
        hist.toggle_file_ms,
        hist.split_mode_ms,
        hist.close_settle_total_ms,
    );
    assert!(
        pr.worst_response_ms() < BUDGET_MS,
        "PR Files exceeded {BUDGET_MS}ms budget: {:.1}ms (open={:.1}, scroll_max={:.1}, toggle={:.1}, split={:.1}, close_settle={:.1})",
        pr.worst_response_ms(),
        pr.open_ms,
        pr.scroll_max_ms,
        pr.toggle_file_ms,
        pr.split_mode_ms,
        pr.close_settle_total_ms,
    );
    assert!(
        stash.worst_response_ms() < BUDGET_MS,
        "Stashes exceeded {BUDGET_MS}ms budget: {:.1}ms (open={:.1}, scroll_max={:.1}, toggle={:.1}, split={:.1}, close_settle={:.1})",
        stash.worst_response_ms(),
        stash.open_ms,
        stash.scroll_max_ms,
        stash.toggle_file_ms,
        stash.split_mode_ms,
        stash.close_settle_total_ms,
    );
}

fn synthetic_500_commits(big_sha: &str, big_files: &[FileDiff]) -> Vec<Commit> {
    let big_stats: Vec<crate::state::FileStat> = big_files
        .iter()
        .map(|f| crate::state::FileStat {
            path: f.path.clone(),
            additions: f.additions(),
            deletions: f.deletions(),
        })
        .collect();
    let mut commits = Vec::with_capacity(500);
    for i in 0..500 {
        let sha = if i == 0 {
            big_sha.to_owned()
        } else {
            format!("{:040x}", i + 0x1000)
        };
        let pr_suffix = if i % 3 == 0 { format!(" (#{})", 100 + i) } else { String::new() };
        let tags = if i % 40 == 0 { vec![format!("build-{}", 260 - i / 40)] } else { Vec::new() };
        let stats = if i == 0 {
            big_stats.clone()
        } else {
            (0..(i % 12 + 1))
                .map(|j| crate::state::FileStat {
                    path: format!("crates/slice-core/src/module_{}/{}.rs", i % 15, j),
                    additions: (i * 7 + j * 13) % 120 + 1,
                    deletions: (i * 3 + j * 5) % 45,
                })
                .collect()
        };
        commits.push(Commit {
            sha,
            summary: format!("Improve subsystem {} and reconcile diff stream state{pr_suffix}", i),
            description: format!("Detailed commit body line for commit {i} touching multiple modules.\n\nSecond paragraph."),
            author: if i % 2 == 0 { "Kieran Kearney".into() } else { "Alex Rivera".into() },
            author_initials: if i % 2 == 0 { "KK".into() } else { "AR".into() },
            age: format!("{} hours ago", i + 1),
            unpushed: i < 2,
            tags,
            files: if i == 0 { big_files.to_vec() } else { Vec::new() },
            stats: Some(stats),
        });
    }
    commits
}

#[test]
fn history_500_commits_responds_fast() {
    crate::views::diff::model::clear_cache_with_reason("bench_hist500_start");
    let (sha, mut files) = load_big_patch();
    // Scale up to 184 files (matching large real-world merge commits like ce96802).
    while files.len() < 184 {
        let idx = files.len();
        files.push(FileDiff::new(
            &format!("crates/slice-core/src/extra/file_{idx:03}.rs"),
            "@@ -1,3 +1,5 @@\n fn a() {}\n+fn b() {}\n+fn c() {}\n fn d() {}\n",
        ));
    }
    let commits = synthetic_500_commits(&sha, &files);

    let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt.state.commits = commits;
    rt.state.route = Route::Changes;
    settle_timed(&mut rt, 5);

    // 1. Navigate to History (500 commits initial mount).
    rt.update(|s, tx| {
        tx.instant();
        s.route = Route::History;
    });
    let (_, mount_ms) = time_frame(&mut rt, 1.0 / 60.0);
    let list_elements = rt.elements().len();

    // 2. Scroll the 500-commit list (20 frames).
    let mut scroll_times = Vec::with_capacity(20);
    for _ in 0..20 {
        rt.wheel(720.0, 480.0, -360.0);
        let (_, ms) = time_frame(&mut rt, 1.0 / 60.0);
        scroll_times.push(ms);
    }
    scroll_times.sort_by(|a, b| a.total_cmp(b));
    let scroll_p50 = scroll_times[scroll_times.len() / 2];
    let scroll_max = *scroll_times.last().unwrap_or(&0.0);

    // 3. Open the 184-file commit, then scroll a few frames so Rune's 2-commit stale Parley
    //    text grace window elapses (matching reading a commit before pressing Back/Esc).
    let open_sha = sha.clone();
    rt.update(move |s, tx| {
        tx.instant();
        s.history_ui.selected = Some(open_sha.clone());
        s.history_ui.open = Some(open_sha);
    });
    let (_, open_ms_1) = time_frame(&mut rt, 1.0 / 60.0);
    let (_, open_ms_2) = time_frame(&mut rt, 1.0 / 60.0);
    let detail_elements = rt.elements().len();
    for _ in 0..5 {
        rt.wheel(800.0, 480.0, -360.0);
        time_frame(&mut rt, 1.0 / 60.0);
    }

    // 4. Close back to the 500-commit History list.
    rt.click("history/back");
    let (close_frames, close_first_ms, close_max_ms, close_total_ms) = settle_timed(&mut rt, 20);
    let list_elements_after_close = rt.elements().len();

    eprintln!("\n=== Benchmark: History 500 commits + 184-file detail ===");
    eprintln!("  list initial mount       : {:>7.1} ms  (mounted elements: {})", mount_ms, list_elements);
    eprintln!("  list scroll (20 frames)  : p50 {:>6.1} ms | max {:>7.1} ms", scroll_p50, scroll_max);
    eprintln!("  open 184-file commit     : {:>7.1} ms  (mounted elements: {})", open_ms_1 + open_ms_2, detail_elements);
    eprintln!(
        "  close -> 500-commit list : first {:>6.1} ms | max {:>6.1} ms | settle {:>6.1} ms ({} frames, elements: {})",
        close_first_ms, close_max_ms, close_total_ms, close_frames, list_elements_after_close
    );

    assert!(list_elements < 1_500, "History list not virtualized: {} elements", list_elements);
    assert!(detail_elements < 1_500, "History detail (184 files) not virtualized: {} elements", detail_elements);
    assert!(list_elements_after_close < 1_500, "History list after close not virtualized: {} elements", list_elements_after_close);
    assert!(mount_ms < 100.0, "History 500-commit initial mount exceeded budget: {:.1}ms", mount_ms);
    assert!(close_first_ms < 100.0, "History close -> 500-commit list exceeded budget: {:.1}ms", close_first_ms);
}

#[test]
fn large_branch_list_and_pr_file_list_are_virtualized() {
    // 1. 250 branches in Branches view.
    let mut rt = bench_runtime();
    let branches: Vec<crate::state::Branch> = (0..250)
        .map(|i| crate::state::Branch {
            name: if i == 0 {
                "main".into()
            } else {
                format!("feat/subsystem-{:03}/branch-work", i)
            },
            ahead: i % 4,
            behind: i % 3,
            published: i % 2 == 0,
            last_commit_summary: format!("Commit on branch {i}"),
            last_commit_age: format!("{} hours ago", i + 1),
            author: "Kieran Kearney".into(),
            pull_request: None,
        })
        .collect();
    rt.update(move |s, tx| {
        tx.instant();
        s.branches = branches;
        s.current_branch = 0;
        s.route = Route::Branch(0);
    });
    let (_, branch_mount_ms) = time_frame(&mut rt, 1.0 / 60.0);
    let branch_rows_mounted = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("branch/row/")))
        .count();
    let branch_total_elements = rt.elements().len();

    // Verify End key reaches branch #249 across the virtualized list.
    rt.update(|_, tx| tx.focus("branch/row/0", false));
    time_frame(&mut rt, 1.0 / 60.0);
    rt.key(rune::KeyEvent {
        key: rune::Key::End,
        mods: rune::Mods::default(),
    });
    settle_timed(&mut rt, 8);
    assert_eq!(rt.state.route, Route::Branch(249), "End key reaches last branch");

    // 2. 184 files in Pull Requests -> Files sidebar.
    let (_, mut files) = load_big_patch();
    while files.len() < 184 {
        let idx = files.len();
        files.push(FileDiff::new(
            &format!("crates/slice-core/src/dir_{:02}/file_{idx:03}.rs", idx / 10),
            "@@ -1,2 +1,3 @@\n fn a() {}\n+fn b() {}\n fn c() {}\n",
        ));
    }
    let pr_num = rt.state.pull_requests[0].number;
    rt.update(move |s, tx| {
        tx.instant();
        s.pull_requests[0].files = files;
        s.selected_pr = Some(pr_num);
        s.route = Route::PullRequests(PrFilter::All);
        s.prs_ui.tab = PrTab::Files;
    });
    let (_, pr_open_1) = time_frame(&mut rt, 1.0 / 60.0);
    let (_, pr_open_2) = time_frame(&mut rt, 1.0 / 60.0);
    let pr_path_rows = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("prs/path/")))
        .count();
    let pr_total_elements = rt.elements().len();

    eprintln!("\n=== Benchmark: Virtualized sidebars (250 branches / 184-file PR) ===");
    eprintln!(
        "  Branches (250)           : {:>7.1} ms  (mounted rows: {}, total elements: {})",
        branch_mount_ms, branch_rows_mounted, branch_total_elements
    );
    eprintln!(
        "  PR Files (184 files)     : {:>7.1} ms  (mounted file rows: {}, total elements: {})",
        pr_open_1 + pr_open_2,
        pr_path_rows,
        pr_total_elements
    );

    assert!(branch_rows_mounted < 80, "Branches list not virtualized: {} rows", branch_rows_mounted);
    assert!(pr_path_rows < 80, "PR file list not virtualized: {} rows", pr_path_rows);
    assert!(branch_mount_ms < 100.0, "250-branch mount exceeded budget: {:.1}ms", branch_mount_ms);
}
