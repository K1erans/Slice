//! Commits and PR stack on a real target: a connected PR (read from GitHub) or the open
//! repository's local changes and branch (read with Git since the review's comparison
//! base). Everything is read on worker threads; a commit's or a layer's files are read
//! when it is shown. One target at a time: another target replaces the page.
use super::{actions, card, hint, note, title};
use crate::guide::ReviewTarget;
use crate::history::{self, Layer, Source};
use crate::local::Location;
use crate::state::*;
use crate::theme::{colors, ty};
use crate::ui;
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Button, Kit};
use slice_core::Commit;
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// The Commits and PR stack page of the one target being read.
#[derive(Default)]
pub(crate) struct HistoryUi {
    page: Option<Page>,
}

struct Page {
    key: Key,
    /// Where the commits come from, or why there is nothing to read.
    source: Result<Source, String>,
    /// "main" for a checkout compared with main; empty for a PR.
    base: String,
    commits: Load<Vec<Commit>>,
    /// The open commit, an index into the commits.
    commit: usize,
    /// Files by commit sha.
    files: HashMap<String, Load<Vec<FileDiff>>>,
    layers: Vec<Layer>,
    /// The layer shown alone; `None` shows every layer.
    layer: Option<usize>,
    /// Files by PR number, for the layers below the PR.
    layer_files: HashMap<u32, Load<Vec<FileDiff>>>,
}

/// What a page was read for. Another key (another PR, a new head, another base) reloads.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Key {
    Pull {
        repo: String,
        number: u32,
        head: Option<String>,
    },
    Checkout {
        target: ReviewTarget,
        location: Location,
        base: Option<String>,
        head: String,
    },
}

enum Load<T> {
    Loading(Receiver<history::Result<T>>),
    Failed(String),
    Ready(T),
}

/// Runs `read` on a worker thread; [`poll`] collects the answer.
fn spawn<T: Send + 'static>(
    label: &'static str,
    detail: String,
    read: impl FnOnce() -> history::Result<T> + Send + 'static,
    tx: &mut Tx,
) -> Load<T> {
    let (send, answer) = mpsc::channel();
    crate::profiler::event(crate::profiler::FlowCategory::Worker, label, format!("spawn: {detail}"));
    std::thread::spawn(move || {
        let start = crate::profiler::is_recording().then(std::time::Instant::now);
        let res = read();
        if let Some(start) = start {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            let status = match &res {
                Ok(_) => detail,
                Err(e) => format!("{detail} err: {e}"),
            };
            crate::profiler::event_timed(crate::profiler::FlowCategory::Backend, label, status, ms);
        }
        let _ = send.send(res);
    });
    tx.wake_at(tx.clock() + 0.05);
    Load::Loading(answer)
}

/// Takes a finished read's answer. True when it changed.
fn settle<T>(load: &mut Load<T>) -> bool {
    let Load::Loading(answer) = load else {
        return false;
    };
    *load = match answer.try_recv() {
        Ok(Ok(value)) => Load::Ready(value),
        Ok(Err(error)) => Load::Failed(error),
        Err(TryRecvError::Empty) => return false,
        Err(TryRecvError::Disconnected) => Load::Failed("Slice stopped reading. Try again.".into()),
    };
    true
}

fn loading<T>(load: &Load<T>) -> bool {
    matches!(load, Load::Loading(_))
}

/// The page `target` needs now, with its source and the comparison base's name.
fn wanted(s: &State, target: &ReviewTarget) -> Option<(Key, Result<Source, String>, String)> {
    match target {
        ReviewTarget::PullRequest(number) => {
            let live = s.github.live.as_ref()?;
            let key = Key::Pull {
                repo: live.repo.name.clone(),
                number: *number,
                head: live.sha.clone().filter(|_| live.selected == Some(*number)),
            };
            let source = Source::Pull {
                repo: live.repo.clone(),
                number: *number,
            };
            Some((key, Ok(source), String::new()))
        }
        ReviewTarget::LocalChanges | ReviewTarget::Branch => {
            let location = s.local.location()?.clone();
            let snapshot = s.local.target.as_ref()?;
            let compared = crate::views::review::checkout::comparison(s, snapshot);
            let key = Key::Checkout {
                target: target.clone(),
                location: location.clone(),
                base: compared.as_ref().map(|(_, reference)| reference.clone()),
                head: snapshot.head.clone(),
            };
            Some(match compared {
                Some((name, base)) => (key, Ok(Source::Checkout { location, base }), name),
                None => (key, Err("No branch to compare with. Slice looks for main, master or trunk, or the default branch in Settings.".into()), String::new()),
            })
        }
    }
}

/// The open PR's layers, bottom first, ending with it; empty for a checkout.
fn layers(s: &State, target: &ReviewTarget) -> Vec<Layer> {
    let (ReviewTarget::PullRequest(number), Some(live)) = (target, &s.github.live) else {
        return Vec::new();
    };
    live.prs
        .iter()
        .find(|p| p.number == *number)
        .map_or_else(Vec::new, |pr| history::stack(pr, &live.prs))
}

/// Starts (or keeps) loading Commits / PR stack data for `target` off the UI thread. PR:
/// s.github.live's repo and number; LocalChanges / Branch: the open repository and the
/// review's comparison base. Call it whenever Commits or PR stack is shown: the same target
/// keeps what was read.
pub(crate) fn ensure(s: &mut State, target: &ReviewTarget, tx: &mut Tx) {
    let Some((key, source, base)) = wanted(s, target) else {
        return;
    };
    let layers = layers(s, target);
    let ui = &mut s.prs_ui.history;
    if let Some(page) = &mut ui.page
        && page.key == key
    {
        if page.layers != layers {
            // A layer pushed to since its files were read is read again.
            let old = std::mem::take(&mut page.layers);
            page.layer_files.retain(|number, _| {
                let sha = |layers: &[Layer]| {
                    layers
                        .iter()
                        .find(|l| l.number == *number)
                        .map(|l| l.sha.clone())
                };
                sha(&old) == sha(&layers)
            });
            page.layers = layers;
            page.layer = None;
        }
    } else {
        let commits = match &source {
            Ok(source) => {
                let source = source.clone();
                spawn("pr_history::commits", format!("{key:?}"), move || history::commits(&source), tx)
            }
            Err(reason) => Load::Failed(reason.clone()),
        };
        ui.page = Some(Page {
            key,
            source,
            base,
            commits,
            commit: 0,
            files: HashMap::new(),
            layers,
            layer: None,
            layer_files: HashMap::new(),
        });
    }
    // Every layer below shows under All layers, so read them now; the PR's own files are loaded.
    let Some(page) = &mut ui.page else { return };
    let below: Vec<u32> = page.layers.iter().rev().skip(1).map(|l| l.number).collect();
    for number in below {
        read_layer(page, number, false, tx);
    }
}

fn read_layer(page: &mut Page, number: u32, again: bool, tx: &mut Tx) {
    let Ok(Source::Pull { repo, .. }) = &page.source else {
        return;
    };
    if !again && page.layer_files.contains_key(&number) {
        return;
    }
    let Some(layer) = page.layers.iter().find(|l| l.number == number) else {
        return;
    };
    let (repo, layer) = (repo.clone(), layer.clone());
    page.layer_files.insert(
        number,
        spawn(
            "pr_history::layer_files",
            format!("PR #{number}"),
            move || history::layer_files(&repo, &layer),
            tx,
        ),
    );
}

/// Reads the open commit's files unless they are read or being read.
fn read_files(page: &mut Page, again: bool, tx: &mut Tx) {
    let (Ok(source), Load::Ready(commits)) = (&page.source, &page.commits) else {
        return;
    };
    let Some(commit) = commits.get(page.commit) else {
        return;
    };
    if !again && page.files.contains_key(&commit.sha) {
        return;
    }
    let (source, sha) = (source.clone(), commit.sha.clone());
    let short = sha[..7.min(sha.len())].to_owned();
    page.files.insert(
        commit.sha.clone(),
        spawn("pr_history::commit_files", format!("sha={short}"), move || history::files(&source, &sha), tx),
    );
}

fn read_commits(page: &mut Page, tx: &mut Tx) {
    let Ok(source) = &page.source else { return };
    let source = source.clone();
    page.commits = spawn("pr_history::commits", format!("{:?}", page.key), move || history::commits(&source), tx);
    page.commit = 0;
    page.files.clear();
}

fn current(s: &mut State) -> Option<&mut Page> {
    s.prs_ui.history.page.as_mut()
}

fn open_commit(s: &mut State, i: usize, tx: &mut Tx) {
    let Some(page) = current(s) else { return };
    crate::profiler::event(
        crate::profiler::FlowCategory::Action,
        "pr_history::open_commit",
        format!("index={i}"),
    );
    tx.instant();
    page.commit = i;
    read_files(page, false, tx);
}

pub(crate) fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let Some(page) = current(s) else { return false };
    let mut changed = settle(&mut page.commits);
    if changed {
        read_files(page, false, tx);
    }
    for load in page.files.values_mut() {
        changed |= settle(load);
    }
    for load in page.layer_files.values_mut() {
        changed |= settle(load);
    }
    let busy = loading(&page.commits)
        || page.files.values().any(loading)
        || page.layer_files.values().any(loading);
    if busy {
        tx.wake_at(now + 0.05);
    }
    changed
}

/// Strips control and invisible characters from text another person wrote.
fn plain(text: &str) -> String {
    text.chars()
        .filter(|&c| !c.is_control() && !slice_core::job::invisible(c))
        .collect()
}

/// A plain sentence and a Try again button.
fn failed(error: &str, key: &str, retry: impl Fn(&mut State, &mut Tx) + 'static, k: &Kit) -> El {
    card()
        .key(format!("{key}/error"))
        .child(note(plain(error)))
        .child(
            actions().child(
                Button::new("Try again")
                    .on_press(move |s: &mut State, tx: &mut Tx| retry(s, tx))
                    .build(k)
                    .key(format!("{key}/retry")),
            ),
        )
}

fn diffs(
    s: &State,
    key: &str,
    files: &Load<Vec<FileDiff>>,
    retry: impl Fn(&mut State, &mut Tx) + 'static,
    k: &Kit,
) -> Vec<El> {
    match files {
        Load::Loading(_) => vec![hint("Loading files…")],
        Load::Failed(error) => vec![failed(error, key, retry, k)],
        Load::Ready(files) if files.is_empty() => vec![hint("No file changes.")],
        Load::Ready(files) => {
            let total_lines: usize = files.iter().map(|f| f.unified.lines().count()).sum();
            if total_lines > 400 {
                let stream_files = files
                    .iter()
                    .enumerate()
                    .map(|(j, f)| crate::views::diff::stream::StreamFile {
                        card_key: format!("{key}/{j}"),
                        body_key: format!("{key}/{j}/body"),
                        diff: f,
                        counts: Some((f.additions(), f.deletions())),
                        open: true,
                        on_toggle: None,
                        comments: None,
                        empty_note: None,
                    })
                    .collect();
                vec![crate::views::diff::stream::stream(
                    s,
                    &format!("{key}/stream"),
                    stream_files,
                    s.diff_mode,
                    0.0,
                    0.0,
                    0.0,
                    key,
                )]
            } else {
                files
                    .iter()
                    .enumerate()
                    .map(|(j, f)| {
                        crate::views::diff::file_diff(s, &format!("{key}/{j}"), f, s.diff_mode, k)
                    })
                    .collect()
            }
        }
    }
}

/// The Commits (`stack == false`) or PR stack page for a real target, inside the tools
/// panel's body.
pub(crate) fn view(s: &State, target: &ReviewTarget, stack: bool, k: &Kit) -> El {
    let body = col()
        .key("prs/history")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(title(if stack { "PR stack" } else { "Commits" }));
    let page = s
        .prs_ui
        .history
        .page
        .as_ref()
        .filter(|p| wanted(s, target).is_some_and(|(key, ..)| key == p.key));
    let Some(page) = page else {
        return body.child(hint(if stack {
            "Loading the stack…"
        } else {
            "Loading commits…"
        }));
    };
    if stack {
        return layers_view(s, target, page, body, k);
    }
    commits_view(s, target, page, body, k)
}

fn commits_view(s: &State, target: &ReviewTarget, page: &Page, mut body: El, k: &Kit) -> El {
    let m = colors();
    if !page.base.is_empty() {
        body = body.child(hint(format!("Since {}", page.base)));
    }
    let commits = match (&page.source, &page.commits) {
        (Err(reason), _) => return body.child(hint(reason.clone())),
        (_, Load::Loading(_)) => return body.child(hint("Loading commits…")),
        (_, Load::Failed(error)) => {
            return body.child(failed(
                error,
                "prs/history/commits",
                |s, tx| {
                    if let Some(page) = current(s) {
                        read_commits(page, tx);
                    }
                },
                k,
            ));
        }
        (_, Load::Ready(commits)) => commits,
    };
    if commits.is_empty() {
        return body.child(hint(match target {
            ReviewTarget::LocalChanges => {
                "No commits yet. Your changes aren't committed.".to_owned()
            }
            ReviewTarget::Branch => format!("No commits since {}.", page.base),
            ReviewTarget::PullRequest(_) => "This PR has no commits.".to_owned(),
        }));
    }
    for (i, c) in commits.iter().enumerate() {
        let summary = plain(&c.summary);
        let item = row()
            .w_full()
            .px(10.0)
            .py(9.0)
            .gap(12.0)
            .center_y()
            .label(summary.clone())
            .key(format!("prs/history/commit/{i}"))
            .child(
                text(c.short_sha().to_owned())
                    .font(ty::LABEL_MONO)
                    .color(m.fg_muted),
            )
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .child(text(summary).font(ty::LABEL_MEDIUM).color(m.fg).wrap())
                    .child(
                        text(format!("{} · {}", plain(&c.author), plain(&c.age)))
                            .font(ty::META)
                            .color(m.fg_muted)
                            .wrap(),
                    ),
            );
        body = body.child(
            ui::pages_list_option(item, k, i == page.commit)
                .press_on_return()
                .on_press(move |s: &mut State, tx: &mut Tx| open_commit(s, i, tx)),
        );
    }
    let i = page.commit.min(commits.len() - 1);
    let total = commits.len();
    let open = &commits[i];
    body = body.child(
        actions()
            .child(hint(format!("Commit {} of {total}", i + 1)))
            .child(spacer())
            .child(
                Button::new("Previous")
                    .disabled(i == 0)
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        open_commit(s, i.saturating_sub(1), tx)
                    })
                    .build(k)
                    .key("prs/history/previous"),
            )
            .child(
                Button::new("Next")
                    .disabled(i + 1 == total)
                    .on_press(move |s: &mut State, tx: &mut Tx| open_commit(s, i + 1, tx))
                    .build(k)
                    .key("prs/history/next"),
            ),
    );
    body = body
        .child(
            text(plain(&open.summary))
                .font(ty::ROW_TITLE)
                .color(m.fg)
                .wrap()
                .mt(10.0),
        )
        .child(hint(format!(
            "{} · {} · {}",
            open.short_sha(),
            plain(&open.author),
            plain(&open.age)
        )));
    let description = open
        .description
        .chars()
        .filter(|&c| c == '\n' || !c.is_control() && !slice_core::job::invisible(c))
        .collect::<String>();
    if !description.trim().is_empty() {
        body = body.child(note(description.trim().to_owned()));
    }
    let key = format!("prs/history/{}", open.short_sha());
    match page.files.get(&open.sha) {
        Some(files) => body.children(diffs(
            s,
            &key,
            files,
            |s, tx| {
                if let Some(page) = current(s) {
                    read_files(page, true, tx);
                }
            },
            k,
        )),
        None => body.child(hint("Loading files…")),
    }
}

fn layers_view(s: &State, target: &ReviewTarget, page: &Page, mut body: El, k: &Kit) -> El {
    let m = colors();
    let ReviewTarget::PullRequest(n) = *target else {
        return body.child(hint(
            "PR stack shows the pull requests a PR is built on. Open a pull request to see it.",
        ));
    };
    if page.layers.len() < 2 {
        return body.child(hint("This PR isn't stacked on another open PR."));
    }
    body = body.child(
        actions()
            .child(hint("Inspect one layer or the full sequence."))
            .child(spacer())
            .child(
                Button::new("All layers")
                    .disabled(page.layer.is_none())
                    .on_press(|s: &mut State, tx: &mut Tx| {
                        tx.instant();
                        if let Some(page) = current(s) {
                            page.layer = None;
                        }
                    })
                    .build(k)
                    .key("prs/history/all-layers"),
            ),
    );
    for (i, l) in page.layers.iter().enumerate() {
        let layer_title = plain(&l.title);
        let item = row()
            .w_full()
            .px(10.0)
            .py(9.0)
            .gap(12.0)
            .center_y()
            .label(layer_title.clone())
            .key(format!("prs/history/layer/{i}"))
            .child(
                text(format!("#{}", l.number))
                    .font(ty::LABEL_MONO)
                    .color(m.fg_muted),
            )
            .child(
                text(layer_title)
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg)
                    .wrap()
                    .shrink()
                    .min_w(0.0),
            );
        body = body.child(
            ui::pages_list_option(item, k, page.layer == Some(i))
                .press_on_return()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    if let Some(page) = current(s) {
                        page.layer = Some(i);
                    }
                }),
        );
    }
    for (i, l) in page.layers.iter().enumerate() {
        if page.layer.is_some_and(|j| j != i) {
            continue;
        }
        body = body
            .child(
                text(format!("#{}  ·  {}", l.number, plain(&l.title)))
                    .font(ty::ROW_TITLE)
                    .color(m.fg)
                    .wrap()
                    .mt(10.0),
            )
            .child(
                text(format!("{}  ←  {}", plain(&l.base), plain(&l.head)))
                    .font(ty::LABEL_MONO)
                    .color(m.fg_muted)
                    .wrap(),
            );
        if l.number == n {
            // The PR's own files take draft comments, as in Files changed.
            let own = s
                .github
                .live
                .as_ref()
                .and_then(|live| live.prs.iter().find(|p| p.number == n));
            let own_files = own.map_or(&[][..], |p| &p.files);
            let total_lines: usize = own_files.iter().map(|f| f.unified.lines().count()).sum();
            if total_lines > 400 {
                let stream_files = own_files
                    .iter()
                    .enumerate()
                    .map(|(j, f)| crate::views::diff::stream::StreamFile {
                        card_key: format!("prs/{n}/file/{j}/card"),
                        body_key: format!("prs/{n}/file/{j}/body"),
                        diff: f,
                        counts: Some((f.additions(), f.deletions())),
                        open: true,
                        on_toggle: None,
                        comments: super::super::stream_comments(s, n, f, k),
                        empty_note: None,
                    })
                    .collect();
                body = body.child(crate::views::diff::stream::stream(
                    s,
                    &format!("prs/history/layer/{n}/own-stream"),
                    stream_files,
                    s.diff_mode,
                    0.0,
                    0.0,
                    0.0,
                    super::super::stream_version_extra(s, n),
                ));
            } else {
                for (j, f) in own_files.iter().enumerate() {
                    body = body.child(super::super::file_diff(s, n, j, f, k));
                }
            }
            continue;
        }
        let number = l.number;
        let key = format!("prs/history/layer/{number}/files");
        body = match page.layer_files.get(&number) {
            Some(files) => body.children(diffs(
                s,
                &key,
                files,
                move |s, tx| {
                    if let Some(page) = current(s) {
                        read_layer(page, number, true, tx);
                    }
                },
                k,
            )),
            None => body.child(hint("Loading files…")),
        };
    }
    body
}

/// Seeds the page for a connected PR's scene, as if every read had finished.
fn scene_page(s: &mut State, n: u32, commits: Vec<Commit>, files: Vec<FileDiff>) {
    let target = ReviewTarget::PullRequest(n);
    let (key, source, base) = wanted(s, &target).expect("a connected PR");
    let layers = layers(s, &target);
    let layer_files = layers
        .iter()
        .filter(|l| l.number != n)
        .map(|l| (l.number, Load::Ready(files.clone())))
        .collect();
    s.prs_ui.history.page = Some(Page {
        key,
        source,
        base,
        files: commits
            .first()
            .map(|c| (c.sha.clone(), Load::Ready(files)))
            .into_iter()
            .collect(),
        commits: Load::Ready(commits),
        commit: 0,
        layers,
        layer: None,
        layer_files,
    });
    s.prs_ui.tab = super::PrTab::Tools;
    s.prs_ui.methods.insert(n, super::Tools::default());
}

fn scene_commit(n: u64, summary: &str, author: &str, age: &str) -> Commit {
    Commit {
        sha: crate::mock::fake_sha(n),
        summary: summary.into(),
        description: String::new(),
        author: author.into(),
        author_initials: crate::github::initials(author),
        age: age.into(),
        unpushed: false,
        tags: Vec::new(),
        files: Vec::new(),
        stats: None,
    }
}

/// A connected PR's Commits page: three commits, the newest open with its files.
pub fn scene_real_commits(s: &mut State) {
    let prs = crate::mock::pull_requests();
    let files = prs[0].files.iter().take(2).cloned().collect();
    let n = prs[0].number;
    super::super::workspace::scene_live(s, prs, n);
    let mut newest = scene_commit(
        3,
        "Test the new receipt and bump the version",
        "priya",
        "2 hours ago",
    );
    newest.description = "The receipt now carries the ledger id.".into();
    let commits = vec![
        newest,
        scene_commit(
            2,
            "Backfill refunds before dropping the local table",
            "priya",
            "5 hours ago",
        ),
        scene_commit(1, "Send refunds through the ledger", "priya", "1 day ago"),
    ];
    scene_page(s, n, commits, files);
    s.prs_ui.methods.get_mut(&n).unwrap().method = super::Method::Commits;
}

/// A connected PR's PR stack page: the PR on one open layer below it, all layers shown.
pub fn scene_real_stack(s: &mut State) {
    let mut prs = crate::mock::pull_requests();
    let n = prs[0].number;
    prs[0].base = "ledger-client".into();
    prs[1].head_ref = "ledger-client".into();
    prs[1].base = "main".into();
    let files = prs[1].files.iter().take(1).cloned().collect();
    super::super::workspace::scene_live(s, prs, n);
    scene_page(s, n, Vec::new(), files);
    s.prs_ui.methods.get_mut(&n).unwrap().method = super::Method::Stack;
}
