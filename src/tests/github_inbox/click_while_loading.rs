//! Another PR or filter picked while one is only loading: it opens at once, and the replaced read's answer goes nowhere.
use super::*;
use crate::guide::Side;
use crate::state::{MergeStatus, PrFilter};
use crate::views::pull_requests::send;

/// A test running `body: fn(Opened)` in the fixture with the checkout opened locally: the reads don't care where Git
/// runs.
macro_rules! one {
    ($name:ident, $body:expr) => {
        #[test]
        fn $name() {
            $crate::tests::github_inbox::variant(module_path!(), stringify!($name), false, $body);
        }
    };
}

const ALL: std::ops::RangeInclusive<u32> = 42..=46;

/// The list is #42 to #46, each with its own title and #44 the viewer's own. The read of PR n's detail waits while a
/// file `hold-<n>` exists and a comment while `hold-write` does. `reading-<n>-*` exists while PR n is read and `reads`
/// names each PR read so far.
fn serve() {
    let nodes: Vec<Value> = ALL
        .map(|n| {
            let mut row = pr_42();
            row["number"] = json!(n);
            row["title"] = json!(format!("PR {n}"));
            if n == 44 {
                row["author"]["login"] = json!("tester");
                row["reviewRequests"] = json!({"nodes": []});
            }
            detail(n, |_| {});
            fs::create_dir_all("rest").unwrap();
            let meta = json!({"number": n, "state": "open", "head": {"sha": "@SHA@"}, "base": {"ref": "main"}});
            let file = format!("rest/repos_test_project_pulls_{n}.json");
            fs::write(file, meta.to_string()).unwrap();
            row
        })
        .collect();
    gql(
        "PullRequests",
        json!({"data": {"repository": {"pullRequests": {"nodes": nodes}}}}),
    );
    fs::rename("gh", "gh-real").unwrap();
    script(
        Path::new("gh"),
        r#"#!/bin/sh
case "$5 $6" in "POST repos/"*) while test -f hold-write; do sleep 0.02; done ;; esac
if test "$6" != graphql; then exec ./gh-real "$@"; fi
body="held-body.$$"
cat > "$body"
n=
if grep -q '"query":"query PullRequest(' "$body"; then n=$(sed -n 's/.*"n":\([0-9]*\).*/\1/p' "$body"); fi
if test -n "$n"; then
    : > "reading-$n-$$"
    echo "$n" >> reads
    while test -f "hold-$n"; do sleep 0.02; done
fi
./gh-real "$@" < "$body"
code=$?
rm -f "$body" "reading-$n-$$"
exit $code
"#,
    );
}

/// PR `n` in detail, as `edit` leaves it.
fn detail(n: u32, edit: impl FnOnce(&mut Value)) {
    let mut reply = detail_reply();
    let pr = &mut reply["data"]["repository"]["pullRequest"];
    pr["number"] = json!(n);
    pr["title"] = json!(format!("PR {n}"));
    if n == 44 {
        pr["author"]["login"] = json!("tester");
    }
    edit(pr);
    gql(&format!("PullRequest.{n}"), reply);
}

fn hold(n: impl std::fmt::Display) {
    fs::write(format!("hold-{n}"), "").unwrap();
}

fn release(n: impl std::fmt::Display) {
    fs::remove_file(format!("hold-{n}")).unwrap();
}

/// The PRs being read now.
fn reading() -> Vec<u32> {
    let names = fs::read_dir(".")
        .unwrap()
        .filter_map(|f| f.unwrap().file_name().into_string().ok());
    let mut all: Vec<u32> = names
        .filter_map(|f| f.strip_prefix("reading-")?.split('-').next()?.parse().ok())
        .collect();
    all.sort();
    all
}

/// Each PR read since the last [`forget`], in order.
fn reads() -> Vec<u32> {
    let log = fs::read_to_string("reads").unwrap_or_default();
    log.lines().map(|n| n.parse().unwrap()).collect()
}

fn forget() {
    let _ = fs::remove_file("reads");
}

fn step(rt: &mut Runtime<State>) {
    std::thread::sleep(Duration::from_millis(5));
    rt.frame(0.005);
    assert!(
        reading().len() <= 2,
        "at most one replaced read: {:?}",
        reading()
    );
}

fn until(rt: &mut Runtime<State>, what: &str, done: impl Fn(&Runtime<State>) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(rt) {
        assert!(Instant::now() < end, "stuck waiting until {what}");
        step(rt);
    }
}

/// Long enough for whatever could still land to land.
fn pause(rt: &mut Runtime<State>) {
    for _ in 0..60 {
        step(rt);
    }
}

fn selected(rt: &Runtime<State>) -> Option<u32> {
    rt.state.github.live.as_ref().unwrap().selected
}

/// PR `n` is selected and loaded, and what the page holds is its own.
fn shown(rt: &Runtime<State>, n: u32) -> bool {
    let live = rt.state.github.live.as_ref().unwrap();
    assert!(
        live.prs
            .iter()
            .all(|p| p.title == format!("PR {}", p.number))
    );
    selected(rt) == Some(n)
        && live.sha.is_some()
        && live
            .prs
            .iter()
            .any(|p| p.number == n && !p.files.is_empty())
}

fn files(rt: &Runtime<State>, n: u32) -> usize {
    let live = rt.state.github.live.as_ref().unwrap();
    live.prs.iter().find(|p| p.number == n).unwrap().files.len()
}

fn click(rt: &mut Runtime<State>, n: u32) {
    rt.click(&format!("prs/row/{n}"));
    step(rt);
}

/// Connected with #42 open and nothing running.
fn ready(opened: Opened) -> Runtime<State> {
    serve();
    let mut rt = opened.rt;
    connect(&mut rt);
    after_write::idle(&mut rt);
    forget();
    rt
}

/// Clicks held PR `n` and waits until its read is on its way.
fn start(rt: &mut Runtime<State>, n: u32) {
    hold(n);
    click(rt, n);
    until(rt, "its read runs", |_| reading().contains(&n));
}

one!(another_pr_opens_while_one_loads, another);

fn another(opened: Opened) {
    let mut rt = ready(opened);
    start(&mut rt, 43);
    click(&mut rt, 44);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    assert_eq!(reading(), [43], "one click, without waiting for #43");
    release(43);
    until(&mut rt, "#43's answer is there", |_| reading().is_empty());
    pause(&mut rt);
    assert!(shown(&rt, 44));
    assert_eq!(files(&rt, 43), 0, "#43's answer is dropped");
    assert_eq!(reads(), [43, 44]);
    assert_eq!(rt.state.github.error, None);
}

one!(a_replaced_read_that_fails_says_nothing, replaced_fails);

fn replaced_fails(opened: Opened) {
    let mut rt = ready(opened);
    // Fails after #44 is there, then before it.
    for first in [43, 44] {
        start(&mut rt, 43);
        fs::remove_file("gql/PullRequest.43.json").unwrap();
        gql("PullRequest", json!({"errors": [{"message": "Bad"}]}));
        hold(44);
        click(&mut rt, 44);
        until(&mut rt, "both reads run", |_| reading() == [43, 44]);
        release(first);
        pause(&mut rt);
        assert_eq!(rt.state.github.error, None);
        assert_eq!(selected(&rt), Some(44));
        release(if first == 43 { 44 } else { 43 });
        until(&mut rt, "#44 shows", |rt| {
            shown(rt, 44) && reading().is_empty()
        });
        pause(&mut rt);
        assert!(shown(&rt, 44));
        assert_eq!(rt.state.github.error, None);
        detail(43, |_| {});
        click(&mut rt, 42);
        until(&mut rt, "#42 shows", |rt| shown(rt, 42));
    }
}

one!(the_first_pr_after_connecting_can_be_left, after_connecting);

fn after_connecting(opened: Opened) {
    serve();
    let mut rt = opened.rt;
    hold(42);
    rt.click("prs/connect");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    until(&mut rt, "#42 loads", |_| reading() == [42]);
    click(&mut rt, 44);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    release(42);
    pause(&mut rt);
    assert!(shown(&rt, 44));
}

one!(the_last_of_several_clicks_wins, last_wins);

fn last_wins(opened: Opened) {
    let mut rt = ready(opened);
    // #45 starts as soon as either read ends: the replaced one, then the other.
    for ends in [43, 44] {
        for n in [43, 44] {
            start(&mut rt, n);
        }
        click(&mut rt, 46);
        click(&mut rt, 45);
        pause(&mut rt);
        assert_eq!(reads(), [43, 44], "a third read waits");
        assert_eq!(selected(&rt), Some(45));
        assert!(rt.state.github.busy());
        release(ends);
        until(&mut rt, "#45 shows", |rt| shown(rt, 45));
        let other = if ends == 43 { 44 } else { 43 };
        assert_eq!(reading(), [other]);
        assert_eq!(reads(), [43, 44, 45], "#46 is never read");
        release(other);
        pause(&mut rt);
        assert!(shown(&rt, 45));
        assert_eq!(rt.state.github.error, None);
        click(&mut rt, 42);
        until(&mut rt, "#42 shows", |rt| shown(rt, 42));
        forget();
    }
}

one!(back_to_a_pr_still_being_read, back_again);

fn back_again(opened: Opened) {
    let mut rt = ready(opened);
    // The PR that loads, clicked again.
    start(&mut rt, 43);
    click(&mut rt, 43);
    start(&mut rt, 44);
    // #44's read is the current one still.
    click(&mut rt, 45);
    click(&mut rt, 44);
    release(44);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    assert_eq!(reads(), [43, 44]);
    release(43);
    until(&mut rt, "#43's read ends", |_| reading().is_empty());

    // #43's was dropped, so it is read again.
    forget();
    start(&mut rt, 43);
    start(&mut rt, 44);
    click(&mut rt, 43);
    release(43);
    until(&mut rt, "#43 shows", |rt| shown(rt, 43));
    assert_eq!(reads(), [43, 44, 43]);
    release(44);
    pause(&mut rt);
    assert!(shown(&rt, 43));
    assert_eq!(rt.state.github.error, None);
}

one!(the_down_key_moves_on_while_a_pr_loads, down);

fn down(opened: Opened) {
    let mut rt = ready(opened);
    click(&mut rt, 42);
    until(&mut rt, "#42 shows", |rt| shown(rt, 42));
    forget();
    ALL.for_each(hold);
    for n in 43..=46 {
        rt.key(KeyEvent {
            key: Key::Down,
            mods: Mods::default(),
        });
        until(&mut rt, "the key selects", |rt| selected(rt) == Some(n));
        for _ in 0..10 {
            step(&mut rt);
        }
    }
    assert_eq!(rt.presented_focus_key(), Some("prs/row/46"));
    ALL.for_each(release);
    until(&mut rt, "#46 shows", |rt| shown(rt, 46));
    assert!(reads().len() <= 3, "{:?}", reads());
}

one!(filters_change_while_a_pr_loads, filters);

fn filters(opened: Opened) {
    let mut rt = ready(opened);
    let filter = |rt: &Runtime<State>| rt.state.github.live.as_ref().unwrap().filter;
    // Ctrl+4: only #44 is the viewer's own.
    start(&mut rt, 43);
    ctrl(&mut rt, '4', false);
    assert!(filter(&rt) == PrFilter::Yours);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    release(43);
    // Ctrl+3: every other one waits on the viewer. #43 is among them, so its read goes on.
    rt.click("sidebar/prs");
    start(&mut rt, 43);
    ctrl(&mut rt, '3', false);
    assert!(filter(&rt) == PrFilter::WaitingOnYou);
    assert_eq!(selected(&rt), Some(43));
    forget();
    release(43);
    until(&mut rt, "#43 shows", |rt| shown(rt, 43));
    assert_eq!(reads(), [0u32; 0]);
    // The Mine tab.
    start(&mut rt, 45);
    rt.click("sidebar/my-prs");
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    release(45);
    // Nothing is pending: no PR is open, and none turns up.
    rt.click("sidebar/prs");
    start(&mut rt, 43);
    rt.click("sidebar/pending-reviews");
    pause(&mut rt);
    assert_eq!(selected(&rt), None);
    assert!(!rt.state.github.busy());
    assert!(rt.find("prs/list-empty").is_some());
    // The same with both reads taken.
    rt.click("sidebar/prs");
    until(&mut rt, "#42 shows", |rt| shown(rt, 42));
    start(&mut rt, 45);
    rt.click("sidebar/pending-reviews");
    pause(&mut rt);
    assert_eq!(selected(&rt), None);
    release(43);
    release(45);
    until(&mut rt, "the reads end", |rt| {
        reading().is_empty() && !rt.state.github.busy()
    });
    pause(&mut rt);
    assert_eq!(selected(&rt), None);
    assert_eq!(rt.state.github.error, None);
    rt.click("sidebar/prs");
    until(&mut rt, "#42 shows", |rt| shown(rt, 42));
}

fn requests() -> Vec<String> {
    let log = fs::read_to_string("requests").unwrap_or_default();
    log.lines().map(String::from).collect()
}

/// Neither a click, a filter nor a key moves off #42.
fn stays(rt: &mut Runtime<State>) {
    if rt.find("prs/row/43").is_some() {
        click(rt, 43);
    }
    ctrl(rt, '4', false);
    rt.update(|s, tx| crate::views::pull_requests::filter(s, PrFilter::Pending, tx));
    step(rt);
    let live = rt.state.github.live.as_ref().unwrap();
    assert_eq!(
        live.selected,
        Some(42),
        "during {:?}",
        rt.state.github.progress
    );
    assert!(live.filter == PrFilter::All);
}

one!(a_write_and_its_reload_are_never_replaced, during_write);

fn during_write(opened: Opened) {
    let mut rt = ready(opened);
    hold("write");
    hold(42);
    rt.update(|s, tx| send(s, 42, github::Action::Comment("Hi".into()), tx));
    pause(&mut rt);
    stays(&mut rt);
    release("write");
    until(&mut rt, "#42 is read again", |_| reading() == [42]);
    stays(&mut rt);
    release(42);
    until(&mut rt, "#42 shows", |rt| shown(rt, 42));
    assert_eq!(reads(), [42]);
    assert_eq!(requests(), ["POST repos/test/project/issues/42/comments"]);
}

one!(refresh_and_check_out_are_never_replaced, during_jobs);

fn during_jobs(opened: Opened) {
    let mut rt = ready(opened);
    fs::write("hold-PullRequests", "").unwrap();
    rt.click("prs/refresh");
    pause(&mut rt);
    stays(&mut rt);
    fs::remove_file("hold-PullRequests").unwrap();
    until(&mut rt, "#42 shows", |rt| {
        shown(rt, 42) && !rt.state.github.busy()
    });
    assert_eq!(reads(), [42]);

    fs::rename("git", "git-real").unwrap();
    script(
        Path::new("git"),
        "#!/bin/sh\nwhile test -f hold-git; do sleep 0.02; done\nexec ./git-real \"$@\"\n",
    );
    hold("git");
    rt.click("prs/check-out");
    pause(&mut rt);
    assert_eq!(rt.state.github.progress, Some("Checking out…"));
    stays(&mut rt);
    release("git");
    settle(&mut rt);
    assert_eq!(reads(), [42]);
}

one!(no_write_goes_out_while_a_read_runs, write_during_read);

fn write_during_read(opened: Opened) {
    let mut rt = ready(opened);
    let say = |rt: &mut Runtime<State>, n: u32| {
        rt.update(|s, tx| send(s, n, github::Action::Comment("Hi".into()), tx));
        pause(rt);
    };
    // One read, then two, then two with a third PR waiting.
    start(&mut rt, 43);
    say(&mut rt, 43);
    say(&mut rt, 42);
    start(&mut rt, 45);
    say(&mut rt, 45);
    say(&mut rt, 43);
    click(&mut rt, 46);
    say(&mut rt, 46);
    say(&mut rt, 45);
    assert_eq!(requests(), [""; 0]);
    release(45);
    until(&mut rt, "#46 shows", |rt| shown(rt, 46));
    // Only the replaced read runs: the comment waits for it, then goes to the PR on screen.
    assert_eq!(reading(), [43]);
    say(&mut rt, 45);
    assert!(!rt.state.github.busy(), "#45 isn't open");
    say(&mut rt, 46);
    assert_eq!(rt.state.github.progress, Some("Sending to GitHub…"));
    assert_eq!(requests(), [""; 0]);
    release(43);
    until(&mut rt, "it is sent", |rt| !rt.state.github.busy());
    assert_eq!(requests(), ["POST repos/test/project/issues/46/comments"]);
    assert!(shown(&rt, 46));
}

one!(disconnecting_drops_a_replaced_read, disconnects);

fn disconnects(opened: Opened) {
    let mut rt = ready(opened);
    start(&mut rt, 43);
    click(&mut rt, 44);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    rt.click("prs/disconnect");
    pause(&mut rt);
    assert!(rt.state.github.live.is_none() && !rt.state.github.busy());
    connect(&mut rt);
    release(43);
    until(&mut rt, "#43's answer is there", |_| reading().is_empty());
    pause(&mut rt);
    assert!(shown(&rt, 42));
    assert_eq!(files(&rt, 43), 0);
    assert_eq!(rt.state.github.error, None);
}

one!(only_the_pr_that_opened_is_asked_about_again, asked_again);

/// GitHub is still working out whether #43 and #44 can merge.
fn asked_again(opened: Opened) {
    let mut rt = ready(opened);
    for n in [43, 44] {
        detail(n, |pr| pr["mergeStateStatus"] = json!("UNKNOWN"));
    }
    start(&mut rt, 43);
    click(&mut rt, 44);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    detail(44, |pr| pr["mergeStateStatus"] = json!("CLEAN"));
    release(43);
    until(&mut rt, "#43's answer is there", |_| reading().is_empty());
    forget();
    rt.frame(2.5);
    until(&mut rt, "#44 is settled", |rt| {
        let live = rt.state.github.live.as_ref().unwrap();
        let row = live.prs.iter().find(|p| p.number == 44).unwrap();
        row.readiness.as_ref().unwrap().status == MergeStatus::Clean
    });
    for _ in 0..50 {
        rt.frame(0.1);
        step(&mut rt);
    }
    assert_eq!(reads(), [44]);
}

/// How #42 is left before its files are back.
#[derive(Clone, Copy, PartialEq)]
enum Leave {
    /// Another PR is clicked while it loads.
    Clicked,
    /// Its read fails, then another PR is clicked.
    Failed,
    /// Refresh lands right after the last key, before the text is saved, and another PR is clicked.
    Refreshed,
}

/// An unsent line comment on #42 whose rows lost their files to a refresh, left as `leave` says, then a restart.
fn draft(opened: Opened, leave: Leave, suggestion: &str) {
    let mut rt = ready(opened);
    let kind = |rt: &mut Runtime<State>, text: &str| {
        rt.update(|s, _| {
            s.prs_ui.line_draft = Some(LineDraft {
                number: 42,
                file: "test.rs".into(),
                side: Side::Additions,
                start: 1,
                end: 1,
            });
            s.prs_ui.line_text.replace_text(text);
            *s.prs_ui.suggestion_draft() = Some(rune::TextEdit::new(suggestion));
        });
    };
    if leave == Leave::Refreshed {
        hold(42);
        fs::write("hold-PullRequests", "").unwrap();
        rt.click("prs/refresh");
        step(&mut rt);
        kind(&mut rt, "Half a comment");
        fs::remove_file("hold-PullRequests").unwrap();
        until(&mut rt, "#42 loads", |_| reading() == [42]);
    } else {
        kind(&mut rt, "Half a comment");
        run(&mut rt, 1.5);
        click(&mut rt, 43);
        until(&mut rt, "#43 shows", |rt| shown(rt, 43));
        rt.frame(61.0);
        after_write::idle(&mut rt);
        assert_eq!(files(&rt, 42), 0, "the refresh dropped them");
        if leave == Leave::Failed {
            fs::rename("gql/PullRequest.42.json", "kept").unwrap();
            gql("PullRequest", json!({"errors": [{"message": "Bad"}]}));
            click(&mut rt, 42);
            until(&mut rt, "it fails", |rt| rt.state.github.error.is_some());
            fs::rename("kept", "gql/PullRequest.42.json").unwrap();
        } else {
            start(&mut rt, 42);
        }
    }
    click(&mut rt, 44);
    until(&mut rt, "#44 shows", |rt| shown(rt, 44));
    if leave != Leave::Failed {
        release(42);
    }
    rt.click("prs/disconnect");
    settle(&mut rt);
    rt.click("prs/connect");
    settle(&mut rt);
    rt.click("prs/confirm/confirm");
    settle(&mut rt);
    assert!(shown(&rt, 42));
    assert_eq!(rt.state.github.error, None);
    let ui = &rt.state.prs_ui;
    assert_eq!(ui.line_text.text, "Half a comment");
    assert!(ui.line_draft.is_some(), "it keeps its lines");
    assert_eq!(ui.suggestion_text(), Some(suggestion));
}

one!(a_line_draft_survives_leaving_before_it_loads, |o| draft(
    o,
    Leave::Clicked,
    "newer"
));
one!(a_deletion_survives_leaving_before_it_loads, |o| draft(
    o,
    Leave::Clicked,
    ""
));
one!(a_line_draft_survives_a_failed_load, |o| draft(
    o,
    Leave::Failed,
    "newer"
));
one!(a_deletion_survives_a_failed_load, |o| draft(
    o,
    Leave::Failed,
    ""
));
one!(a_line_draft_typed_as_a_refresh_lands_survives, |o| draft(
    o,
    Leave::Refreshed,
    "newer"
));
one!(a_deletion_typed_as_a_refresh_lands_survives, |o| draft(
    o,
    Leave::Refreshed,
    ""
));
