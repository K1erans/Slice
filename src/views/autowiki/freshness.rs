//! How current a page is, and whose: the mark at the end of its row in the list, the line under its title, and what to
//! do when it is behind, failed or being updated.

use rune::{El, Icon, Span, Tx, col, row, text};
use rune_kit::{Button, ControlSize, Kit, Spinner};
use slice_core::wiki::{Owner, Page, PageId, Proposal, Source};

use super::report::doing as doing_words;
use super::saving::settle;
use super::sources::{self, short, written};
use super::{is_narrow, progress, setup::counted, signed, updates};
use crate::autowiki::update::{self, Freshness};
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui;

/// At most this many pull requests are named in a line; the rest is a number.
const NAMED: usize = 4;

/// The one thing the page list says about a page, the most urgent first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Updating,
    Failed,
    /// Something waits for the person's yes or no.
    Proposal,
    /// A page AutoWiki offers to add waits for it.
    NewPage,
    Behind,
}

impl Mark {
    pub fn words(self) -> &'static str {
        match self {
            Mark::Updating => "Updating",
            Mark::Failed => "Failed",
            Mark::Proposal => "Proposal",
            Mark::NewPage => "New page",
            Mark::Behind => "Behind",
        }
    }

    pub fn view(self, k: &Kit) -> El {
        let m = colors();
        let icon = |i: &'static Icon, color| rune::icon(i, 12.0).color(color);
        let (lead, color) = match self {
            Mark::Updating => (
                Spinner::new().size(11.0).color(m.fg_muted).build(k),
                m.fg_muted,
            ),
            Mark::Failed => (icon(&icons::CIRCLE_ALERT, m.danger), m.danger),
            Mark::Proposal => (icon(&icons::FILE_PEN, m.fg), m.fg),
            Mark::NewPage => (icon(&icons::FILE_PLUS, m.fg), m.fg),
            Mark::Behind => (icon(&icons::HISTORY, m.warning), m.warning),
        };
        row()
            .gap(4.0)
            .items_center()
            .child(lead)
            .child(text(self.words()).font(ty::META).color(color).nowrap())
    }
}

/// What the running update is doing with page `id` now.
fn doing(s: &State, id: PageId) -> Option<&str> {
    let running = s.autowiki.updates.running.as_ref()?;
    let at = running.doing.iter().find(|(page, _)| *page == id);
    at.map(|(_, step)| step.as_str())
}

/// What AutoWiki suggests for `p` and a person can settle. `None`: nothing, or its text has moved on.
pub fn pending(p: &Page) -> Option<&Proposal> {
    let open = p.archived.is_none() && !p.stale();
    p.proposal.as_ref().filter(|_| open)
}

pub fn mark(s: &State, p: &Page) -> Option<Mark> {
    if p.archived.is_some() {
        return None;
    }
    if doing(s, p.id).is_some() {
        return Some(Mark::Updating);
    }
    let waits = pending(p).is_some();
    match s.autowiki.freshness(p) {
        Freshness::Failed(_) => Some(Mark::Failed),
        _ if waits => Some(Mark::Proposal),
        Freshness::Behind { .. } => Some(Mark::Behind),
        Freshness::Current => None,
    }
}

/// "#1524", which opens on GitHub when origin is there.
pub fn pr(s: &State, n: u32, key: &str, k: &Kit) -> El {
    let label = format!("#{n}");
    let words = text(label.clone()).font(ty::LABEL_MONO).color(colors().fg);
    let Some(web) = sources::on_github(s, &Source::PullRequest { number: n }) else {
        return words;
    };
    let line = Span::new(0, label.len()).underline(colors().fg_faint);
    let title = updates::pr_title(s, n).map_or_else(String::new, |t| format!(": {t}"));
    let link = row()
        .key(key.to_owned())
        .role("link")
        .label(format!("Open {label} on GitHub"))
        .help(format!("Open {label} on GitHub{title}"))
        .px(2.0)
        .radius(size::RADIUS_SM)
        .on_press(move |s: &mut State, tx: &mut Tx| sources::browse(s, &web, tx))
        .child(words.spans(vec![line]));
    ui::pressable(link, k)
}

/// The first few of `prs`, and how many more.
pub fn prs(s: &State, prs: &[u32], key: &str, k: &Kit) -> Vec<El> {
    let shown = prs.iter().take(NAMED);
    let mut out: Vec<El> = shown
        .map(|n| pr(s, *n, &format!("{key}/pr/{n}"), k))
        .collect();
    if prs.len() > NAMED {
        let more = format!("and {} more", prs.len() - NAMED);
        out.push(text(more).font(ty::LABEL).color(colors().fg_muted));
    }
    out
}

/// Under the title: whose page it is and the commit it was checked against, then what needs a look. `None` for a page
/// AutoWiki has nothing to do with.
pub fn view(s: &State, p: &Page, k: &Kit) -> Option<El> {
    let state = s.autowiki.freshness(p);
    if !written(p) && state == Freshness::Current && doing(s, p.id).is_none() {
        return None;
    }
    let m = colors();
    // A change that waits for a yes says itself that something is not up to date, and before Slice has looked at what
    // merged nobody knows.
    let current = state == Freshness::Current
        && pending(p).is_none()
        && p.archived.is_none()
        && updates::looked(s);
    let mut line = row()
        .key("autowiki/provenance")
        .w_full()
        .gap(8.0)
        .items_center()
        .flex_wrap();
    if current {
        line = line
            .child(
                row()
                    .key("autowiki/current")
                    .gap(5.0)
                    .items_center()
                    .help("Nothing this page's sources say has changed since it was last checked.")
                    .child(rune::icon(&icons::CIRCLE_CHECK, 14.0).color(m.success))
                    .child(text("Current").font(ty::LABEL).color(m.fg)),
            )
            .child(ui::meta_dot());
    }
    let (words, help) = match p.owner() {
        Owner::AutoWiki => (
            "Managed by AutoWiki",
            "AutoWiki may update this page. Edit it and it becomes yours.",
        ),
        Owner::You => (
            "Your page",
            "A person changed this page, so AutoWiki won't write over it.",
        ),
    };
    line = line.child(text(words).font(ty::LABEL).color(m.fg_muted).help(help));
    // Where they don't fit in one line, each goes below without its dot.
    let narrow = is_narrow(s);
    let mut below = Vec::new();
    if let Some(commit) = &p.baseline {
        let from = read_from(s, commit).key("autowiki/baseline");
        if narrow && current {
            below.push(from);
        } else {
            line = line.child(ui::meta_dot()).child(from);
        }
    }
    if written(p) && p.owner() == Owner::You && p.archived.is_none() {
        let link = hand_back_link(p, k);
        if narrow {
            below.push(link.ml(-4.0).self_start());
        } else {
            line = line.child(ui::meta_dot()).child(link);
        }
    }
    Some(
        col()
            .w_full()
            .gap(12.0)
            .child(col().gap(6.0).child(line).children(below))
            .children(notice(s, p, &state, k)),
    )
}

/// "From main at a1b2c3d".
pub fn read_from(s: &State, commit: &str) -> El {
    let m = colors();
    let processed = s.autowiki.updates.processed.as_ref();
    let branch =
        progress::branch_of(s, commit).or_else(|| processed.map(|done| done.branch.as_str()));
    let from = match branch {
        Some(branch) => format!("From {branch} at"),
        None => "From commit".to_owned(),
    };
    row()
        .gap(5.0)
        .items_center()
        .child(text(from).font(ty::LABEL).color(m.fg_muted))
        .child(
            text(short(commit).to_owned())
                .font(ty::LABEL_MONO)
                .color(m.fg_muted)
                .selectable(true),
        )
}

fn hand_back_link(p: &Page, k: &Kit) -> El {
    const WORDS: &str = "Let AutoWiki manage this page";
    let m = colors();
    let (id, base, title) = (p.id, p.current().id, p.title().to_owned());
    let link = row()
        .key("autowiki/hand-back")
        .role("button")
        .label(WORDS)
        .help("AutoWiki may then save its updates over your text without asking. Your version stays in History.")
        .px(4.0)
        .radius(size::RADIUS_SM)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let by = signed(s);
            let change = move |p: &mut Page| {
                p.hand_back(&by.name, by.at);
                true
            };
            settle(s, id, base, format!("AutoWiki manages {title} now"), change, tx);
        })
        .child(
            text(WORDS)
                .font(ty::LABEL)
                .color(m.fg_muted)
                .spans(vec![Span::new(0, WORDS.len()).underline(m.fg_faint)]),
        );
    ui::pressable(link, k)
}

/// A bordered line about the page: what is going on, and what to do about it.
fn notice(s: &State, p: &Page, state: &Freshness, k: &Kit) -> Option<El> {
    let m = colors();
    if p.archived.is_some() {
        return None;
    }
    if let Some(step) = doing(s, p.id) {
        let words = col()
            .gap(1.0)
            .child(
                text("AutoWiki is updating this page")
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg)
                    .wrap(),
            )
            .child(
                text(doing_words(step))
                    .font(ty::META)
                    .color(m.fg_muted)
                    .truncate(),
            );
        let spinner = Spinner::new().size(14.0).color(m.fg_muted).build(k);
        return Some(boxed("autowiki/updating", spinner, words, None, false));
    }
    let (key, icon, words, again) = match state {
        Freshness::Current => return None,
        Freshness::Behind {
            prs: behind,
            direct,
        } => {
            let words = behind_words(behind.len(), *direct);
            let words = row()
                .gap(6.0)
                .items_center()
                .flex_wrap()
                .child(
                    text(words)
                        .font(ty::LABEL)
                        .color(m.fg)
                        .wrap()
                        .shrink()
                        .min_w(0.0),
                )
                .children(prs(s, behind, "autowiki/behind", k));
            (
                "autowiki/behind",
                ui::icon(&icons::HISTORY, m.warning),
                words,
                "Update now",
            )
        }
        Freshness::Failed(why) => {
            let words = col()
                .gap(1.0)
                .child(
                    text("This page couldn't be updated")
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .wrap(),
                )
                .child(
                    text(why.clone())
                        .font(ty::LABEL)
                        .color(m.fg_muted)
                        .wrap()
                        .selectable(true),
                );
            (
                "autowiki/failed",
                ui::icon(&icons::CIRCLE_ALERT, m.danger),
                words,
                "Try again",
            )
        }
    };
    let button = update_button(s, again, &format!("{key}/update"), k);
    Some(boxed(key, icon, words, Some(button), is_narrow(s)).on_mount(sources::find_github))
}

/// What touched the page's sources: this many merged pull requests, and commits pushed without one.
fn behind_words(prs: usize, direct: bool) -> String {
    let merged = counted(prs, "merged change");
    match (prs, direct) {
        (0, _) => "Commits pushed without a pull request touch this page's sources".to_owned(),
        (1, false) => format!("{merged} touches this page's sources"),
        (_, false) => format!("{merged} touch this page's sources"),
        (_, true) => {
            format!("{merged} and commits pushed without a pull request touch this page's sources")
        }
    }
}

/// `lead`, `words` and what to do, in a hairline box. The button goes below where there is no room beside.
pub fn boxed(key: &str, lead: El, words: El, action: Option<El>, narrow: bool) -> El {
    let m = colors();
    let (beside, below) = if narrow {
        (None, action)
    } else {
        (action, None)
    };
    row()
        .key(key.to_owned())
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .items_start()
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface)
        .child(row().h(28.0).items_center().child(lead))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .min_h(28.0)
                .justify_center()
                .items_start()
                .gap(8.0)
                .child(words.w_full())
                .children(below),
        )
        .children(beside)
}

/// **Update now** or **Try again**: off with the reason while an update can't start.
pub fn update_button(s: &State, words: &str, key: &str, k: &Kit) -> El {
    let cannot = updates::cannot_start(s);
    let help = match &cannot {
        Some(why) => why.clone(),
        None => "Check the wiki against everything that merged".to_owned(),
    };
    Button::new(words)
        .icon(&icons::REFRESH_CW)
        .control_size(ControlSize::Small)
        .disabled(cannot.is_some())
        .help(help)
        .on_press(update::now)
        .build(k)
        .key(key.to_owned())
}

#[cfg(test)]
mod tests {
    use super::behind_words;

    #[test]
    fn commits_without_a_pull_request_are_named_too() {
        assert_eq!(
            behind_words(0, true),
            "Commits pushed without a pull request touch this page's sources"
        );
        assert_eq!(
            behind_words(2, true),
            "2 merged changes and commits pushed without a pull request touch this page's sources"
        );
        assert_eq!(
            behind_words(1, false),
            "1 merged change touches this page's sources"
        );
    }
}
