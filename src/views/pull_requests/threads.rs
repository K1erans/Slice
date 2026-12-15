//! Review threads in a live PR's Conversation: a filter row, then timeline cards and
//! thread cards in time order. Open threads show expanded with their hunk and a Reply
//! box; resolved and outdated ones collapse to a row that expands in place, and a run of
//! them shares one card. The filter is saved per repository in the Slice config directory.
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use rune::{El, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Kit, Link, LinkUnderline,
    LinkVariant, SegmentedControl, TextArea,
};
use serde::{Deserialize, Serialize};

use super::{PrTab, PullRequestsUi, workspace};
use crate::github::{Action, Repo};
use crate::icons;
use crate::state::{PrComment, PullRequest, State, Thread, Verdict};
use crate::theme::{colors, size, ty};
use crate::ui;

/// Lines of a thread's hunk shown above its comments.
const HUNK_LINES: usize = 4;
const FILE: &str = "threads.json";

/// What Conversation shows of a live PR's threads and timeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Filter {
    /// Hide resolved threads.
    #[serde(default)]
    pub unresolved: bool,
    /// Hide bot comments and threads a bot started.
    #[serde(default)]
    pub hide_bots: bool,
}

impl Filter {
    /// The saved filter for `repo`, or the default when none is saved or the file is unreadable.
    pub(super) fn load(repo: &Repo) -> Filter {
        crate::theme::store::config_dir().map_or_else(Filter::default, |dir| {
            read(&dir.join(FILE)).remove(&key(repo)).unwrap_or_default()
        })
    }
}

fn key(repo: &Repo) -> String {
    format!("github.com/{}/{}", repo.login, repo.name).to_lowercase()
}

fn read(path: &Path) -> BTreeMap<String, Filter> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves `filter` under `key` in `path` (temp file, then rename). Defaults are dropped.
fn save_to(path: &Path, key: String, filter: Filter) -> io::Result<()> {
    let mut all = read(path);
    if filter == Filter::default() {
        all.remove(&key);
    } else {
        all.insert(key, filter);
    }
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(&serde_json::to_vec(&all)?)?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn set_filter(s: &mut State, change: impl Fn(&mut Filter)) {
    let Some(live) = &mut s.github.live else {
        return;
    };
    change(&mut live.thread_filter);
    let (key, filter) = (key(&live.repo), live.thread_filter);
    if let Some(dir) = crate::theme::store::config_dir()
        && let Err(e) = save_to(&dir.join(FILE), key, filter)
    {
        s.github.error = Some(format!("Could not save the thread filter. {e}"));
    }
}

fn bot(t: &Thread) -> bool {
    t.comments.first().is_some_and(|c| c.bot)
}

/// Resolved and outdated threads start as one row.
fn collapsed(t: &Thread) -> bool {
    t.resolved || t.outdated
}

fn shown(f: Filter, t: &Thread) -> bool {
    !(f.unresolved && t.resolved) && !(f.hide_bots && bot(t))
}

/// `(unresolved, resolved, outdated)`; an outdated thread counts only as outdated.
fn counts(threads: &[Thread]) -> (usize, usize, usize) {
    threads
        .iter()
        .fold((0, 0, 0), |(u, r, o), t| match (t.outdated, t.resolved) {
            (true, _) => (u, r, o + 1),
            (false, true) => (u, r + 1, o),
            (false, false) => (u + 1, r, o),
        })
}

/// The line a thread names: its current line, else the one it was written on.
fn line(t: &Thread) -> Option<u32> {
    t.line.or(t.original_line)
}

fn place(t: &Thread) -> String {
    line(t).map_or_else(|| t.path.clone(), |l| format!("{}:{l}", t.path))
}

/// One shown line of a hunk: new-side number (None for a removed line), sign, text.
#[derive(Debug, PartialEq, Eq)]
struct HunkLine<'a> {
    number: Option<u32>,
    sign: char,
    text: &'a str,
}

/// The last `n` lines of `hunk`, which GitHub ends at the commented line.
fn tail(hunk: &str, n: usize) -> Vec<HunkLine<'_>> {
    let mut next = None;
    let mut out = vec![];
    for l in hunk.lines() {
        if let Some(rest) = l.strip_prefix("@@") {
            next = rest
                .split_whitespace()
                .find_map(|w| w.strip_prefix('+'))
                .and_then(|w| w.split(',').next()?.parse::<u32>().ok());
            continue;
        }
        let (sign, text) = match l.chars().next() {
            Some(c @ ('+' | '-' | ' ')) => (c, &l[1..]),
            Some('\\') => continue,
            _ => (' ', l),
        };
        let number = if sign == '-' { None } else { next };
        if sign != '-' {
            next = next.map(|n| n + 1);
        }
        out.push(HunkLine { number, sign, text });
    }
    let skip = out.len().saturating_sub(n);
    out.split_off(skip)
}

/// Timeline cards and threads that pass the filter, in time order (each thread by its
/// first comment; ties keep comments first).
enum Item<'a> {
    Comment(usize, &'a PrComment),
    Thread(usize, &'a Thread),
}

fn items(p: &PullRequest, f: Filter) -> Vec<Item<'_>> {
    let comments = p
        .comments
        .iter()
        .enumerate()
        .filter(|(_, c)| !(f.hide_bots && c.bot))
        .map(|(i, c)| Item::Comment(i, c));
    let threads = p
        .threads
        .iter()
        .enumerate()
        .filter(|(_, t)| shown(f, t))
        .map(|(i, t)| Item::Thread(i, t));
    let mut all: Vec<_> = comments.chain(threads).collect();
    all.sort_by(|a, b| at(a).cmp(at(b)));
    all
}

/// When the item was written (ISO 8601 sorts as text).
fn at<'a>(item: &Item<'a>) -> &'a str {
    match item {
        Item::Comment(_, c) => &c.at,
        Item::Thread(_, t) => t.comments.first().map_or("", |c| &c.at),
    }
}

/// Appends the filter row, timeline cards and thread cards of live PR `p` to `feed`.
pub(super) fn feed(s: &State, p: &PullRequest, k: &Kit, mut feed: El) -> El {
    let f = s
        .github
        .live
        .as_ref()
        .map(|l| l.thread_filter)
        .unwrap_or_default();
    let n = p.number;
    if !p.threads.is_empty() || p.comments.iter().any(|c| c.bot) {
        feed = feed.child(filter_row(p, f, k));
    }
    // A run of resolved or outdated threads shares one card, a divider between rows.
    let mut group: Option<El> = None;
    for item in items(p, f) {
        match item {
            Item::Thread(i, t) if collapsed(t) => {
                let section = thread(s, p, i, t, k);
                group = Some(match group.take() {
                    Some(g) => g
                        .child(col().w_full().h(1.0).fill(colors().border))
                        .child(section),
                    None => card()
                        .key(format!("prs/{n}/threads/group/{i}"))
                        .child(section),
                });
            }
            item => {
                if let Some(g) = group.take() {
                    feed = feed.child(g);
                }
                feed = feed.child(match item {
                    Item::Comment(i, c) => {
                        let key = format!("prs/{n}/comment/{i}");
                        card()
                            .padding(12.0)
                            .child(comment(&format!("{key}/body"), c, k))
                            .key(key)
                    }
                    Item::Thread(i, t) => card().child(thread(s, p, i, t, k)),
                });
            }
        }
    }
    feed.children(group)
}

/// The bordered card timeline entries and threads sit in.
fn card() -> El {
    col()
        .w_full()
        .min_w(0.0)
        .radius(size::RADIUS_LG)
        .border(1.0, colors().border)
        .clip_rounded(size::RADIUS_LG)
}

fn filter_row(p: &PullRequest, f: Filter, k: &Kit) -> El {
    let m = colors();
    let (open, resolved, outdated) = counts(&p.threads);
    row()
        .key("prs/threads/filters")
        .w_full()
        .gap(12.0)
        .items_center()
        .flex_wrap()
        .child(
            SegmentedControl::new(&["All", "Unresolved"], Some(usize::from(f.unresolved)))
                .label("Show threads")
                .fit()
                .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
                    set_filter(s, |f| f.unresolved = i == 1)
                })
                .build(k)
                .key("prs/threads/filter"),
        )
        .child(
            Checkbox::new(f.hide_bots)
                .label("Hide bots")
                .on_toggle(|s: &mut State| set_filter(s, |f| f.hide_bots = !f.hide_bots))
                .build(k)
                .key("prs/threads/hide-bots"),
        )
        .child(spacer())
        .child(
            text(format!(
                "{open} unresolved · {resolved} resolved · {outdated} outdated"
            ))
            .font(ty::META)
            .color(m.fg_muted)
            .nowrap(),
        )
}

fn thread(s: &State, p: &PullRequest, i: usize, t: &Thread, k: &Kit) -> El {
    let key = format!("prs/{}/thread/{i}", p.number);
    let expanded = !collapsed(t) || s.prs_ui.expanded.contains(&t.id);
    let card = col().key(key.clone()).w_full().min_w(0.0);
    if !expanded {
        return card.child(header(s, p, &key, t, false, k));
    }
    let mut body = col().w_full().gap(12.0).padding(12.0);
    if !t.hunk.trim().is_empty() {
        body = body.child(hunk(&key, &t.hunk));
    }
    for (ci, c) in t.comments.iter().enumerate() {
        body = body.child(comment(&format!("{key}/comment/{ci}"), c, k));
    }
    if super::writable(s, p) {
        body = body.child(reply(s, p.number, &key, t, k));
    }
    card.child(header(s, p, &key, t, true, k)).child(body)
}

/// The thread's top row: caret (collapsible threads), `path:line`, bot / Resolved /
/// Outdated tags, comment count when collapsed, then Resolve or Reopen.
fn header(s: &State, p: &PullRequest, key: &str, t: &Thread, expanded: bool, k: &Kit) -> El {
    let m = colors();
    let n = p.number;
    let mut h = row()
        .key(format!("{key}/row"))
        .w_full()
        .min_w(0.0)
        .h(40.0)
        .px(12.0)
        .gap(8.0)
        .items_center()
        .fill(m.surface);
    if expanded {
        h = h.border_sides([0.0, 0.0, 1.0, 0.0], m.border);
    }
    if collapsed(t) {
        let id = t.id.clone();
        h = h
            .role("button")
            .label(format!(
                "{} {}",
                if expanded { "Collapse" } else { "Expand" },
                place(t)
            ))
            .focusable(true)
            .press_on_return()
            .cursor(rune::Cursor::Pointer)
            .hover_fill(m.hover)
            .on_press(move |s: &mut State| {
                let set = &mut s.prs_ui.expanded;
                if !set.remove(&id) {
                    set.insert(id.clone());
                }
            })
            .child(
                rune::icon(
                    if expanded {
                        &icons::CHEVRON_DOWN
                    } else {
                        &icons::CHEVRON_RIGHT
                    },
                    12.0,
                )
                .color(m.fg_muted),
            );
    }
    let (path, target) = (t.path.clone(), t.line);
    h = h.child(
        Link::new(place(t))
            .variant(LinkVariant::Neutral)
            .underline(if expanded {
                LinkUnderline::Always
            } else {
                LinkUnderline::Hover
            })
            .font(ty::LABEL_MONO)
            .help(format!("Open {} in Files", t.path))
            .truncate()
            .on_press(move |s: &mut State, tx: &mut Tx| jump(s, n, &path, target, tx))
            .build(k)
            .key(format!("{key}/path"))
            .shrink()
            .min_w(0.0),
    );
    if bot(t) {
        h = h.child(
            Badge::new("bot")
                .variant(BadgeVariant::Neutral)
                .build(k)
                .key(format!("{key}/bot")),
        );
    }
    if !expanded {
        let count = t.comments.len();
        h = h.child(
            text(format!(
                "{count} comment{}",
                if count == 1 { "" } else { "s" }
            ))
            .font(ty::META)
            .color(m.fg_muted)
            .nowrap(),
        );
    }
    if t.outdated {
        h = h.child(
            Badge::new("Outdated")
                .variant(BadgeVariant::Warning)
                .build(k),
        );
    } else if t.resolved {
        h = h.child(
            Badge::new("Resolved")
                .variant(BadgeVariant::Success)
                .build(k),
        );
    }
    h = h.child(spacer());
    if super::writable(s, p) {
        let (reopen, id) = (t.resolved, t.id.clone());
        let (label, suffix) = if reopen {
            ("Reopen", "reopen")
        } else {
            ("Resolve", "resolve")
        };
        h = h.child(
            Button::new(label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let action = if reopen {
                        Action::Reopen(id.clone())
                    } else {
                        Action::Resolve(id.clone())
                    };
                    workspace::send(s, n, action, tx);
                })
                .build(k)
                .key(format!("{key}/{suffix}")),
        );
    }
    h
}

/// The hunk's last lines, added ones tinted as in the diff.
fn hunk(key: &str, hunk: &str) -> El {
    let m = colors();
    let mut c = col()
        .key(format!("{key}/hunk"))
        .w_full()
        .min_w(0.0)
        .py(4.0)
        .radius(size::RADIUS_MD)
        .border(1.0, m.border)
        .fill(m.bg)
        .clip_rounded(size::RADIUS_MD);
    for l in tail(hunk, HUNK_LINES) {
        let kind = match l.sign {
            '+' => rune_kit::diff::LineKind::Added,
            '-' => rune_kit::diff::LineKind::Removed,
            _ => rune_kit::diff::LineKind::Context,
        };
        let tint = crate::views::diff::tint(kind);
        let mut r = row()
            .w_full()
            .px(10.0)
            .gap(8.0)
            .child(
                text(l.number.map_or_else(String::new, |n| n.to_string()))
                    .font(ty::MONO)
                    .color(m.fg_faint)
                    .w(32.0)
                    .nowrap(),
            )
            .child(
                text(l.sign.to_string())
                    .font(ty::MONO)
                    .color(tint.as_ref().map_or(m.fg_faint, |t| t.sign))
                    .w(10.0)
                    .nowrap(),
            )
            .child(
                text(l.text.to_owned())
                    .font(ty::MONO)
                    .color(m.fg)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            );
        if let Some(t) = tint {
            r = r.fill(t.line);
        }
        c = c.child(r);
    }
    c
}

/// One comment: avatar, author (a bot label unless the login says so), age, the review
/// verdict as a tag, then the markdown body.
fn comment(key: &str, c: &PrComment, k: &Kit) -> El {
    let m = colors();
    let mut who = row()
        .gap(8.0)
        .items_center()
        .child(text(c.author.clone()).font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(
            text(c.age.clone())
                .font(ty::META)
                .color(m.fg_muted)
                .nowrap(),
        );
    if c.bot && !c.author.ends_with("[bot]") {
        who = who.child(text("bot").font(ty::META).color(m.fg_faint));
    }
    if let Some(v) = c.verdict {
        let (label, variant) = match v {
            Verdict::Approved => ("Approved", BadgeVariant::Success),
            Verdict::ChangesRequested => ("Changes requested", BadgeVariant::Danger),
            Verdict::Dismissed => ("Review dismissed", BadgeVariant::Neutral),
        };
        who = who.child(
            Badge::new(label)
                .variant(variant)
                .build(k)
                .key(format!("{key}/verdict")),
        );
    }
    let body = (!c.body.trim().is_empty()).then(|| {
        rune_kit::markdown::Markdown::new(c.body.clone())
            .selectable(true)
            .build(k)
            .w_full()
    });
    row()
        .key(key.to_owned())
        .w_full()
        .gap(10.0)
        .items_start()
        .child(ui::avatar(&c.author_initials, 24.0, true))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(who)
                .children(body),
        )
}

/// The thread's Reply box; Reply posts at once.
fn reply(s: &State, n: u32, key: &str, t: &Thread, k: &Kit) -> El {
    let empty = TextEdit::default();
    let edit = s.prs_ui.replies.get(&t.id).unwrap_or(&empty);
    let blank = edit.text.trim().is_empty();
    let (edit_id, submit_id, press_id) = (t.id.clone(), t.id.clone(), t.id.clone());
    col()
        .w_full()
        .gap(8.0)
        .child(
            TextArea::new(edit)
                .placeholder("Reply…")
                .label(format!("Reply on {}", place(t)))
                .width(None)
                .auto_grow(1, 8)
                .return_inserts_newline(true)
                .on_edit(move |s: &mut State| s.prs_ui.replies.entry(edit_id.clone()).or_default())
                .on_submit(move |s: &mut State, tx: &mut Tx| post(s, n, &submit_id, tx))
                .build(k)
                .key(format!("{key}/reply-input")),
        )
        .children((!blank).then(|| {
            row().w_full().child(spacer()).child(
                Button::new("Reply")
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State, tx: &mut Tx| post(s, n, &press_id, tx))
                    .build(k)
                    .key(format!("{key}/reply")),
            )
        }))
}

fn post(s: &mut State, n: u32, id: &str, tx: &mut Tx) {
    let body = s
        .prs_ui
        .replies
        .get(id)
        .map_or("", |e| e.text.trim())
        .to_owned();
    if body.is_empty() {
        return;
    }
    s.prs_ui.replying = Some(id.to_owned());
    workspace::send(
        s,
        n,
        Action::Reply {
            thread: id.to_owned(),
            body,
        },
        tx,
    );
}

/// A reply was posted: clear the box it came from.
pub(super) fn replied(ui: &mut PullRequestsUi) {
    if let Some(id) = ui.replying.take() {
        ui.replies.remove(&id);
    }
}

/// Files with `path` focused and `line` (new side) scrolled into view when the patch has it.
fn jump(s: &mut State, n: u32, path: &str, line: Option<u32>, tx: &mut Tx) {
    let Some(p) = super::progress::pr(s, n) else {
        return;
    };
    let Some(i) = p.files.iter().position(|f| f.path == path) else {
        s.toast(
            format!("{path} is not in this pull request's files"),
            false,
            tx,
        );
        return;
    };
    let row = line.and_then(|line| line_key(&p.files[i], s.diff_mode, line));
    let ui = &mut s.prs_ui;
    ui.file_search.clear();
    ui.hide_viewed = false;
    ui.focus_file = Some(i);
    ui.step = i;
    ui.tab = PrTab::Files;
    if let Some(row) = row {
        tx.scroll_into_view(format!("prs/{n}/file/{i}/body/{row}"));
    }
}

/// The diff row key (under the file's body) of new-side `line`, as the shared renderer keys it.
fn line_key(f: &crate::state::FileDiff, mode: crate::state::DiffMode, line: u32) -> Option<String> {
    use rune_kit::diff::SplitRow;
    let p = crate::views::diff::model::parsed(f);
    p.hunks.iter().enumerate().find_map(|(h, hunk)| {
        let li = hunk.lines.iter().position(|l| l.new == Some(line))?;
        Some(match mode {
            crate::state::DiffMode::Unified => format!("h{h}/l{li}"),
            crate::state::DiffMode::Split => {
                let ri = hunk.split_rows().position(|r| match r {
                    SplitRow::Line(i) => i == li,
                    SplitRow::Pair { del, add } => del == li || add == li,
                })?;
                format!("h{h}/r{ri}/new")
            }
        })
    })
}

/// Live PR #1482 with a verdict, a top-level comment and mixed threads as in the approved
/// mock: two open (one by a bot), then two resolved and one outdated sharing one card.
pub fn scene_live_threads(s: &mut State) {
    let mut prs = crate::mock::pull_requests();
    prs.truncate(2);
    // Ages read against a fixed clock so the snapshot never changes.
    let now = 1_797_264_000; // 2026-12-14T16:00:00Z
    let say = |author: &str, bot: bool, at: &str, body: &str| {
        let at = format!("{}:00Z", at.replace(' ', "T"));
        PrComment {
            author: author.into(),
            author_initials: crate::github::initials(author),
            age: crate::github::ago_at(&at, now),
            at,
            verdict: None,
            body: body.into(),
            location: None,
            bot,
        }
    };
    let thread = |id: &str,
                  path: &str,
                  line: Option<u32>,
                  resolved: bool,
                  outdated: bool,
                  hunk: &str,
                  comments: Vec<PrComment>| Thread {
        id: id.into(),
        path: path.into(),
        line,
        original_line: line.or(Some(7)),
        resolved,
        outdated,
        hunk: hunk.into(),
        comments,
    };
    let p = &mut prs[0];
    p.head_ref = p.head.clone();
    p.comments = vec![
        say(
            "ben",
            false,
            "2026-12-14 09:10",
            "Thanks, this matches what finance asked for. A couple of notes inline.",
        ),
        PrComment {
            verdict: Some(Verdict::Approved),
            ..say(
                "ben",
                false,
                "2026-12-14 15:40",
                "Looks good once the bump lands.",
            )
        },
    ];
    p.threads = vec![
        thread(
            "T1",
            "src/ledger/client.ts",
            Some(31),
            false,
            false,
            "@@ -29,3 +29,4 @@ export class LedgerClient {\n   async post(entry: Entry) {\n-    return this.http.post(entry);\n+    const body = round(entry);\n+    return this.http.post(body);",
            vec![
                say(
                    "ana",
                    false,
                    "2026-12-14 10:02",
                    "This rounds before the tax step, so totals drift by a cent.",
                ),
                say(
                    "you",
                    false,
                    "2026-12-14 11:30",
                    "Fixed in `3f2a1c`: rounding now happens after tax.",
                ),
            ],
        ),
        thread(
            "T2",
            "package.json",
            Some(18),
            false,
            false,
            "@@ -16,3 +16,3 @@\n   \"dependencies\": {\n-    \"decimal.js\": \"10.4.0\",\n+    \"decimal.js\": \"10.4.3\",",
            vec![say(
                "renovate[bot]",
                true,
                "2026-12-14 10:30",
                "decimal.js 10.4.3 is available.",
            )],
        ),
        thread(
            "T3",
            "src/config/ledger.ts",
            Some(10),
            true,
            false,
            "@@ -8,3 +8,3 @@\n-  timeout: 5000,\n+  timeout: 8000,",
            vec![
                say("sam", false, "2026-12-14 12:00", "Why 8 seconds?"),
                say(
                    "priya",
                    false,
                    "2026-12-14 12:20",
                    "The sandbox is slow; production answers in under one.",
                ),
                say("sam", false, "2026-12-14 12:25", "Makes sense."),
            ],
        ),
        thread(
            "T4",
            "test/ledger/client.test.ts",
            Some(88),
            true,
            false,
            "",
            vec![say(
                "ana",
                false,
                "2026-12-14 13:00",
                "Add a negative amount case?",
            )],
        ),
        thread(
            "T5",
            "src/ledger/round.ts",
            None,
            false,
            true,
            "",
            vec![
                say("ben", false, "2026-12-14 13:30", "Old helper."),
                say("priya", false, "2026-12-14 13:45", "Removed."),
            ],
        ),
    ];
    super::workspace::scene_live(s, prs, 1482);
}

/// [`scene_live_threads`] filtered to Unresolved with Hide bots checked.
pub fn scene_live_threads_unresolved(s: &mut State) {
    scene_live_threads(s);
    if let Some(live) = &mut s.github.live {
        live.thread_filter = Filter {
            unresolved: true,
            hide_bots: true,
        };
    }
}

#[cfg(test)]
impl PullRequestsUi {
    /// The file Files shows alone, if any.
    pub(crate) fn focused_file(&self) -> Option<usize> {
        self.focus_file
    }

    /// The reply draft of thread `id`.
    pub(crate) fn reply(&self, id: &str) -> &str {
        self.replies.get(id).map_or("", |e| e.text.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str, resolved: bool, outdated: bool, bot: bool, at: &str) -> Thread {
        Thread {
            id: id.into(),
            path: "a.rs".into(),
            line: Some(3),
            original_line: Some(2),
            resolved,
            outdated,
            hunk: String::new(),
            comments: vec![PrComment {
                author: "x".into(),
                author_initials: "X".into(),
                // The same display text everywhere: order must come from `at`.
                age: "just now".into(),
                at: at.into(),
                verdict: None,
                body: "b".into(),
                location: None,
                bot,
            }],
        }
    }

    #[test]
    fn hunk_tail_ends_at_the_commented_line_with_new_side_numbers() {
        let hunk = "@@ -10,4 +40,5 @@ fn tax()\n a\n-b\n+c\n+d\n e\n\\ No newline at end of file";
        let t = tail(hunk, 4);
        let seen: Vec<_> = t.iter().map(|l| (l.number, l.sign, l.text)).collect();
        assert_eq!(
            seen,
            [
                (None, '-', "b"),
                (Some(41), '+', "c"),
                (Some(42), '+', "d"),
                (Some(43), ' ', "e")
            ]
        );
        assert!(tail("", 4).is_empty());
        assert!(tail("@@ -1 +1 @@", 4).is_empty());
        assert_eq!(
            tail("@@ garbage @@\n+x", 4),
            [HunkLine {
                number: None,
                sign: '+',
                text: "x"
            }]
        );
        assert_eq!(
            tail("+only", 4).len(),
            1,
            "a hunk without a header still shows"
        );
        let huge = format!("@@ -1 +1,1000 @@\n{}", "+x\n".repeat(1000));
        assert_eq!(tail(&huge, 4).last().unwrap().number, Some(1000));
    }

    #[test]
    fn counts_and_filter_follow_the_mock() {
        let threads = [
            thread("1", false, false, false, "1"),
            thread("2", true, false, false, "2"),
            thread("3", false, true, true, "3"),
            thread("4", true, true, false, "4"),
        ];
        assert_eq!(counts(&threads), (1, 1, 2));
        assert_eq!(counts(&[]), (0, 0, 0));
        let unresolved = Filter {
            unresolved: true,
            hide_bots: false,
        };
        let shown_ids = |f| {
            threads
                .iter()
                .filter(|t| shown(f, t))
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown_ids(Filter::default()), ["1", "2", "3", "4"]);
        assert_eq!(shown_ids(unresolved), ["1", "3"]);
        assert_eq!(
            shown_ids(Filter {
                unresolved: false,
                hide_bots: true
            }),
            ["1", "2", "4"]
        );
        assert!(
            threads
                .iter()
                .all(|t| collapsed(t) == (t.resolved || t.outdated))
        );
        let mut gone = thread("5", false, true, false, "5");
        gone.line = None;
        assert_eq!(place(&gone), "a.rs:2");
        gone.original_line = None;
        assert_eq!(place(&gone), "a.rs");
    }

    #[test]
    fn timeline_orders_threads_by_their_first_comment() {
        let mut p = crate::mock::pull_requests().remove(0);
        p.comments = vec![
            thread("c", false, false, false, "2026-12-01T10:00:00Z")
                .comments
                .remove(0),
            thread("c", false, false, true, "2026-12-01T12:00:00Z")
                .comments
                .remove(0),
        ];
        p.threads = vec![
            thread("late", false, false, false, "2026-12-01T13:00:00Z"),
            thread("tie", false, false, false, "2026-12-01T10:00:00Z"),
            thread("empty", false, false, false, ""),
        ];
        p.threads[2].comments.clear();
        let order = |f| {
            items(&p, f)
                .iter()
                .map(|i| match i {
                    Item::Comment(i, _) => format!("c{i}"),
                    Item::Thread(_, t) => t.id.clone(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            order(Filter::default()),
            ["empty", "c0", "tie", "c1", "late"]
        );
        assert_eq!(
            order(Filter {
                unresolved: false,
                hide_bots: true
            }),
            ["empty", "c0", "tie", "late"]
        );
    }

    #[test]
    fn filters_save_per_repository_and_survive_a_bad_file() {
        let dir = std::env::temp_dir().join(format!("slice-thread-filter-{}", std::process::id()));
        let path = dir.join(FILE);
        let on = Filter {
            unresolved: true,
            hide_bots: true,
        };
        save_to(&path, "github.com/a/x".into(), on).unwrap();
        save_to(
            &path,
            "github.com/a/y".into(),
            Filter {
                unresolved: false,
                hide_bots: true,
            },
        )
        .unwrap();
        assert_eq!(read(&path).get("github.com/a/x"), Some(&on));
        save_to(&path, "github.com/a/x".into(), Filter::default()).unwrap();
        assert_eq!(read(&path).len(), 1, "a default filter is not stored");
        fs::write(&path, "{ not json").unwrap();
        assert!(read(&path).is_empty());
        save_to(&path, "github.com/a/x".into(), on).unwrap();
        assert_eq!(
            read(&path).get("github.com/a/x"),
            Some(&on),
            "a bad file is replaced"
        );
        fs::write(&path, r#"{"github.com/a/x":{}}"#).unwrap();
        assert_eq!(
            read(&path).get("github.com/a/x"),
            Some(&Filter::default()),
            "missing fields default"
        );
        assert!(
            fs::read_dir(&dir).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".tmp"))
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
