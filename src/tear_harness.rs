//! Shared Slice app harness for the `tests/tear-perf` isolated Tear workspace.
//!
//! Referenced only by `tests/tear-perf/Cargo.toml` (`[lib] path = "../../src/tear_harness.rs"`),
//! so desktop and server builds never compile it or depend on `tear-host`, while Tear models
//! drive the exact `src/` modules natively with zero symlinks.

#![allow(dead_code, unused_imports)]

pub mod accounts;
pub mod ai;
pub mod api_app;
pub mod api_bot;
pub mod app;
pub mod automations;
pub mod autowiki;
pub mod connectors;
pub mod crash;
pub mod github;
pub mod guide;
pub mod history;
pub mod icons;
pub mod jev;
pub mod jobs;
pub mod local;
pub mod merge_app;
pub mod merge_queue;
pub mod mock;
pub mod mock_autowiki;
pub mod mock_context;
pub mod mock_guide;
pub mod prefs;
pub mod private_file;
pub mod profiler;
pub mod remote;
pub mod remotes;
pub mod slots;
pub mod state;
pub mod theme;
pub mod ui;
#[cfg(target_os = "macos")]
pub mod updates;
pub mod views;

use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use rune::{App, AppSpec, Env, Runtime};

use crate::state::{FileDiff, State};

type UiJob = Box<dyn FnOnce(&mut Runtime<State>) + Send>;

/// `Send`-safe handle to a `rune::Runtime<State>` living on a dedicated UI thread.
/// Mirrors Slice's single-threaded UI architecture while satisfying `tear_host::Host::App: Send`.
pub struct UiHandle {
    tx: Option<mpsc::Sender<UiJob>>,
    join: Option<thread::JoinHandle<()>>,
}

impl UiHandle {
    pub fn spawn() -> Self {
        Self::spawn_with(runtime)
    }

    /// Slice as a real launch starts it, before its first frame.
    pub fn launch() -> Self {
        Self::spawn_with(|| {
            let spec = AppSpec { init: app::launch, ..spec() };
            App::new(spec).headless_runtime((1440.0, 900.0), Env::new(true, 1.0))
        })
    }

    fn spawn_with(make: fn() -> Runtime<State>) -> Self {
        let (tx, rx) = mpsc::channel::<UiJob>();
        let join = thread::Builder::new()
            .name("slice-tear-ui".into())
            .spawn(move || {
                crate::profiler::init_ui_thread();
                let mut rt = make();
                while let Ok(job) = rx.recv() {
                    job(&mut rt);
                }
            })
            .expect("spawn slice-tear-ui thread");
        Self { tx: Some(tx), join: Some(join) }
    }

    pub fn run<R: Send + 'static>(&self, f: impl FnOnce(&mut Runtime<State>) -> R + Send + 'static) -> R {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .expect("UiHandle still open")
            .send(Box::new(move |rt| {
                let _ = reply_tx.send(f(rt));
            }))
            .expect("slice-tear-ui thread alive");
        reply_rx.recv().expect("slice-tear-ui reply")
    }
}

impl Drop for UiHandle {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

/// Same `AppSpec` used by the Slice desktop binary and headless tests.
pub fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        min_size: Some((960.0, 600.0)),
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        poll: Some(state::poll),
        on_key: Some(app::on_key),
        scenes: app::SCENES,
        ..AppSpec::new("Slice", (1440.0, 900.0), State::new, app::view)
    }
}

/// Create a fresh headless Rune runtime for Slice at 1440x900.
pub fn runtime() -> Runtime<State> {
    let mut rt = App::new(spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

/// Step one frame and return `(active, elapsed_ms)`.
pub fn time_frame(rt: &mut Runtime<State>, dt: f64) -> (bool, f64) {
    let t0 = Instant::now();
    let active = rt.frame(dt);
    (active, t0.elapsed().as_secs_f64() * 1000.0)
}

/// Step frames until animations/scroll settle (up to `max_frames`).
/// Returns `(frames_run, first_ms, max_ms, total_ms)`.
pub fn settle_timed(rt: &mut Runtime<State>, max_frames: usize) -> (usize, f64, f64, f64) {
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
        if i >= 2 && !active {
            break;
        }
    }
    (count, first_ms, max_ms, total_ms)
}

/// Commit `83a514d` from this repo (69 files, 23k diff lines), with deterministic synthetic fallback.
pub const BIG_SHA: &str = "83a514d28b308a6c95a2e92dd675de135f703bec";

pub fn load_big_patch() -> (String, Vec<FileDiff>) {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    if let Ok(files) = slice_core::read::patch(&repo_root, BIG_SHA)
        && files.len() >= 20
    {
        return (BIG_SHA.to_owned(), files);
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

/// Build a multi-file diff with real context gaps (`head` supplied so context expansion works),
/// large hunks (> 400 lines total so `diff::stream::stream` engages), an empty/binary file,
/// and both Rust & TypeScript files.
pub fn context_rich_big_files() -> Vec<FileDiff> {
    let mut files = Vec::new();

    // File 0: 180-line Rust file with:
    // - Gap 0 (16 unchanged lines before hunk 0: 1..=16, so `Expand::All` replaces 1 Sep with 1 CtxRun — same item count!)
    // - Gap 1 (~100 unchanged lines between hunk 0 and hunk 1)
    let mut head0 = String::new();
    for line in 1..=180 {
        head0.push_str(&format!("pub fn line_{line:03}() -> usize {{ {line} }}\n"));
    }
    let u0 = "@@ -17,4 +17,5 @@\n\
         \x20pub fn line_017() -> usize { 17 }\n\
         -pub fn line_018() -> usize { 18 }\n\
         +pub fn line_018() -> usize { 218 }\n\
         +pub fn line_018_extra() -> usize { 219 }\n\
         \x20pub fn line_019() -> usize { 19 }\n\
         \x20pub fn line_020() -> usize { 20 }\n\
         @@ -125,4 +126,5 @@\n\
         \x20pub fn line_125() -> usize { 125 }\n\
         -pub fn line_126() -> usize { 126 }\n\
         +pub fn line_126() -> usize { 1126 }\n\
         +pub fn line_126_extra() -> usize { 1127 }\n\
         \x20pub fn line_127() -> usize { 127 }\n\
         \x20pub fn line_128() -> usize { 128 }\n";
    let mut f0 = FileDiff::new("src/alpha.rs", u0);
    f0.head = Some(head0.into());
    files.push(f0);

    // File 1: Binary / no-hunk file.
    files.push(FileDiff::new("assets/logo.png", "Binary files differ"));

    // File 2..6: Large Rust/TS files (> 400 total lines so stream virtualization triggers).
    for idx in 2..7 {
        let count = if idx == 2 { 260 } else { 110 };
        let mut unified = format!("@@ -1,2 +1,{} @@\n", count + 2);
        unified.push_str(" // header context\n");
        for l in 1..=count {
            if l % 11 == 0 {
                unified.push_str(&format!("-let old_{idx}_{l} = {l};\n+let new_{idx}_{l} = {};\n", l * 2));
            } else {
                unified.push_str(&format!("+pub const ITEM_{idx}_{l}: usize = {l};\n"));
            }
        }
        unified.push_str(" // footer context\n");
        let ext = if idx % 2 == 0 { "rs" } else { "ts" };
        files.push(FileDiff::new(&format!("src/mod_{idx}.{ext}"), &unified));
    }

    files
}
