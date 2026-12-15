//! Open any PR of the connected repository by number or URL, Open on GitHub, and Check
//! out. Closed and merged PRs open read-only (`super::writable`).
use rune::{El, Tx, col, row, text};
use rune_kit::{Button, IconButton, IconButtonVariant, Kit};

use super::workspace;
use crate::state::{PrFilter, PrState, PullRequest, State};
use crate::theme::{colors, ty};
use crate::{icons, ui};

/// What a search query names.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Lookup {
    /// PR `N` of the connected repository.
    Number(u32),
    /// A PR URL of another repository, as `owner/repo`.
    Elsewhere(String),
}

/// `#N`, `N` or `https://github.com/<owner>/<repo>/pull/N[/…][?…][#…]` (owner and repo in
/// any case), with surrounding whitespace trimmed. `repo` is the connected `owner/repo`.
/// Anything else, including 0 and numbers past `u32`, names nothing.
pub(super) fn parse(query: &str, repo: &str) -> Option<Lookup> {
    let query = query.trim();
    if let Some(n) = query.strip_prefix('#') {
        return number(n).map(Lookup::Number);
    }
    if let Some(n) = number(query) {
        return Some(Lookup::Number(n));
    }
    const PREFIX: &str = "https://github.com/";
    let rest = query
        .get(PREFIX.len()..)
        .filter(|_| query[..PREFIX.len()].eq_ignore_ascii_case(PREFIX))?;
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/');
    let (owner, name, pull) = (parts.next()?, parts.next()?, parts.next()?);
    let n = number(parts.next()?)?;
    let segment = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    };
    if !segment(owner) || !segment(name) || pull != "pull" {
        return None;
    }
    let slug = format!("{owner}/{name}");
    Some(if slug.eq_ignore_ascii_case(repo) {
        Lookup::Number(n)
    } else {
        Lookup::Elsewhere(slug)
    })
}

fn number(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|&n| n > 0)
}

/// The PR number the search offers to open: named by the query and not among `list`.
fn offered(s: &State, list: &[&PullRequest]) -> Option<Result<u32, String>> {
    let live = s.github.live.as_ref()?;
    match parse(&s.github.search.text, &live.repo.name)? {
        Lookup::Number(n) if list.iter().any(|p| p.number == n) => None,
        Lookup::Number(n) => Some(Ok(n)),
        Lookup::Elsewhere(slug) => Some(Err(slug)),
    }
}

/// The search's own row: "Open #N", or why a URL offers nothing.
pub(super) fn search_row(s: &State, list: &[&PullRequest], k: &Kit) -> Option<El> {
    let m = colors();
    let n = match offered(s, list)? {
        Ok(n) => n,
        Err(slug) => {
            return Some(
                text(format!("That PR belongs to {slug}"))
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap()
                    .padding(12.0)
                    .key("prs/open-elsewhere"),
            );
        }
    };
    let repo = s.github.live.as_ref().map_or("", |l| l.repo.name.as_str());
    let hint = s
        .github
        .progress
        .map_or_else(|| format!("Load it from {repo}"), str::to_owned);
    let e = row()
        .key("prs/open-number")
        .label(format!("Open #{n}"))
        .items_start()
        .gap(8.0)
        .w_full()
        .px(8.0)
        .py(8.0)
        .child(
            row()
                .h(20.0)
                .center()
                .child(ui::icon(&icons::SEARCH, m.fg_muted)),
        )
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(format!("Open #{n}"))
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg),
                )
                .child(text(hint).font(ty::META).color(m.fg_muted).truncate()),
        );
    Some(
        ui::pages_list_option(e, k, false)
            .press_on_return()
            .on_press(move |s: &mut State, tx: &mut Tx| workspace::open(s, n, tx)),
    )
}

/// Whether the search shows its own row, so the list isn't "empty".
pub(super) fn offers(s: &State, list: &[&PullRequest]) -> bool {
    offered(s, list).is_some()
}

/// Enter in the search box opens the offered PR.
pub(super) fn submit(s: &mut State, tx: &mut Tx) {
    let filter = super::current_filter(s).unwrap_or(PrFilter::All);
    let list = super::listed(s, filter);
    if let Some(Ok(n)) = offered(s, &list) {
        workspace::open(s, n, tx);
    }
}

/// Whether the repository's own writes (push, create) show: not beside a read-only PR.
pub(super) fn branch_writable(s: &State) -> bool {
    let Some(live) = &s.github.live else {
        return true;
    };
    live.prs
        .iter()
        .find(|p| Some(p.number) == live.selected)
        .is_none_or(|p| super::writable(s, p))
}

/// The branch Check out lands on.
fn branch(p: &PullRequest) -> String {
    if p.fork {
        format!("pr/{}", p.number)
    } else {
        p.head_ref.clone()
    }
}

/// A live PR header's actions: Check out (writes nothing to GitHub, so read-only PRs keep
/// it) and Open on GitHub.
pub(super) fn actions(s: &State, p: &PullRequest, narrow: bool, k: &Kit) -> El {
    let n = p.number;
    let branch = branch(p);
    let check_out = move |s: &mut State, tx: &mut Tx| workspace::check_out(s, n, false, tx);
    let busy = s.github.busy();
    let button = if narrow {
        IconButton::new(&icons::GIT_BRANCH)
            .label(format!("Check out {branch}"))
            .disabled(busy)
            .on_press(check_out)
            .build(k)
    } else {
        Button::new("Check out branch")
            .icon(&icons::GIT_BRANCH)
            .help(format!("Switch to {branch}"))
            .disabled(busy)
            .on_press(check_out)
            .build(k)
    };
    row()
        .key("prs/actions")
        .gap(4.0)
        .items_center()
        .child(button.key("prs/check-out"))
        .child(
            IconButton::new(&icons::EXTERNAL_LINK)
                .variant(IconButtonVariant::GhostMuted)
                .label("Open on GitHub")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    let Some(url) = s.github.live.as_ref().map(|l| l.repo.url(n)) else {
                        return;
                    };
                    if tx.open_url(&url).is_err() {
                        s.toast(
                            "Slice couldn’t open the link. Copy it into your browser.",
                            true,
                            tx,
                        );
                    }
                })
                .build(k)
                .key("prs/open-github"),
        )
}

/// The warning before checking out over uncommitted changes.
pub(super) fn warning(files: usize) -> String {
    if files == 1 {
        "You have 1 changed file. Git carries it to the PR branch, or stops if it conflicts.".into()
    } else {
        format!(
            "You have {files} changed files. Git carries them to the PR branch, or stops if they conflict."
        )
    }
}

/// The Check out confirmation for PR `n` over `files` changed files.
pub(super) fn dialog(s: &State, n: u32, files: usize) -> Option<ui::ConfirmDialog> {
    let live = s.github.live.as_ref()?;
    let p = live.prs.iter().find(|p| p.number == n)?;
    Some(
        ui::confirm_dialog(
            "prs/confirm",
            format!("Check out {}?", branch(p)),
            "Check out",
            ui::ConfirmTone::Primary,
        )
        .description(format!(
            "{}\n{}",
            super::place(&live.repo.location),
            warning(files)
        )),
    )
}

// ----- Scenes

/// The search names #7, which isn't listed: the list offers "Open #7".
pub fn scene_open_row(s: &mut State) {
    super::scene_live_list(s);
    s.github.search = rune::TextEdit::new("#7");
}

/// A merged PR opened by number: read-only.
pub fn scene_merged(s: &mut State) {
    super::scene_live_list(s);
    let live = s.github.live.as_mut().unwrap();
    let mut p = live.prs[1].clone();
    p.number = 1450;
    p.state = PrState::Merged;
    p.review_requested = false;
    p.readiness = None;
    live.prs.push(p);
    live.selected = Some(1450);
}

/// Check out over two changed files asks first.
pub fn scene_checkout_warning(s: &mut State) {
    super::scene_live_list(s);
    s.github.dialog = Some(workspace::Dialog::CheckOut(1482, 2));
}

#[cfg(test)]
mod tests {
    use super::{Lookup, parse};

    const REPO: &str = "test/project";

    #[test]
    fn numbers_name_a_pr_of_this_repository() {
        for (query, n) in [
            ("#42", 42),
            ("42", 42),
            ("  #7 ", 7),
            ("\t7\n", 7),
            ("#4294967295", u32::MAX),
            ("007", 7),
        ] {
            assert_eq!(parse(query, REPO), Some(Lookup::Number(n)), "{query:?}");
        }
    }

    #[test]
    fn urls_of_this_repository_name_its_pr() {
        for url in [
            "https://github.com/test/project/pull/42",
            "https://github.com/test/project/pull/42/",
            "https://github.com/test/project/pull/42/files",
            "https://github.com/test/project/pull/42/commits/abc",
            "https://github.com/test/project/pull/42?w=1",
            "https://github.com/test/project/pull/42#discussion_r1",
            "https://github.com/test/project/pull/42/files?diff=split#top",
            "https://github.com/Test/PROJECT/pull/42",
            "HTTPS://GitHub.com/test/project/pull/42",
            "  https://github.com/test/project/pull/42  ",
        ] {
            assert_eq!(parse(url, REPO), Some(Lookup::Number(42)), "{url}");
        }
    }

    #[test]
    fn a_url_of_another_repository_names_it() {
        assert_eq!(
            parse("https://github.com/other/repo/pull/3", REPO),
            Some(Lookup::Elsewhere("other/repo".into()))
        );
        assert_eq!(
            parse("https://github.com/test/project-two/pull/3", REPO),
            Some(Lookup::Elsewhere("test/project-two".into()))
        );
    }

    #[test]
    fn garbage_names_nothing() {
        let huge = "9".repeat(400);
        for query in [
            "",
            "   ",
            "#",
            "#0",
            "0",
            "#-1",
            "-1",
            "+1",
            "#+1",
            "#4294967296",
            "4294967296",
            huge.as_str(),
            "# 7",
            "4 2",
            "#7a",
            "##7",
            "#٣",
            "fix 42",
            "http://github.com/test/project/pull/42",
            "https://gitlab.com/test/project/pull/42",
            "https://github.com.evil.example/test/project/pull/42",
            "https://www.github.com/test/project/pull/42",
            "github.com/test/project/pull/42",
            "https://github.com/test/project/pull/",
            "https://github.com/test/project/pull/0",
            "https://github.com/test/project/pull/abc",
            "https://github.com/test/project/pull/4294967296",
            "https://github.com/test/project/issues/42",
            "https://github.com/test/project/pulls/42",
            "https://github.com/test/pull/42",
            "https://github.com//project/pull/42",
            "https://github.com/te st/project/pull/42",
            "https://github.com/test/project/pull/42 extra",
            "https://github.com",
            "https://github.co",
            "https://githüb.com/test/project/pull/42",
        ] {
            assert_eq!(parse(query, REPO), None, "{query:?}");
        }
    }
}
