//! The outline as a person edits it: its rows, what is wrong with one, what switching pages off means for the setup,
//! and how long the pages may take. Pure.

use super::Row;
use slice_core::wiki::plan::{JobKind, JobUse, Outline, Planned};
use slice_core::wiki::setup::{DEFAULTS, DefaultId, DefaultPage};
use slice_core::wiki::{GROUPS, breaks_links, link_name};

/// Fewer pages than this say too little about how long one takes.
const ENOUGH: usize = 5;

/// What the row of a page switched off in the setup says.
const SWITCHED_OFF: &str = "Switched off in this wiki's setup.";

/// The outline's pages, then the default pages it left out and those switched `off`, each group's together. `taken`:
/// the wiki already has a page with this title.
pub fn rows(outline: Outline, off: &[DefaultId], taken: impl Fn(&str) -> bool) -> Vec<Row> {
    let mut rows: Vec<Row> = outline
        .pages
        .into_iter()
        .map(|plan| Row {
            on: !taken(&plan.title),
            plan,
            left_out: None,
        })
        .collect();
    let left_out = outline.left_out.into_iter().map(|l| (l.page, l.reason));
    let switched_off = off.iter().map(|id| (*id, SWITCHED_OFF.to_owned()));
    for (id, why) in left_out.chain(switched_off) {
        if rows.iter().any(|r| r.plan.default == Some(id)) {
            continue;
        }
        let page = default_page(id);
        rows.push(Row {
            on: false,
            plan: Planned {
                default: Some(id),
                // One page about all of them, when the outline found no feature worth a page of its own.
                title: page.title.unwrap_or("Features").into(),
                group: page.group.into(),
                questions: page.questions.iter().map(|q| (*q).to_owned()).collect(),
                start_from: Vec::new(),
            },
            left_out: Some(why),
        });
    }
    let mut groups: Vec<String> = GROUPS.iter().map(|g| (*g).to_owned()).collect();
    for row in &rows {
        if !groups.contains(&row.plan.group) {
            groups.push(row.plan.group.clone());
        }
    }
    rows.sort_by_key(|row| groups.iter().position(|g| *g == row.plan.group));
    rows
}

pub fn default_page(id: DefaultId) -> &'static DefaultPage {
    DEFAULTS
        .iter()
        .find(|page| page.id == id)
        .expect("every id has a page")
}

/// What the page answers, without blank lines and spaces around it.
pub fn questions(plan: &Planned) -> impl Iterator<Item = String> {
    let trimmed = plan.questions.iter().map(|q| q.trim());
    trimmed.filter(|q| !q.is_empty()).map(str::to_owned)
}

/// Why row `i` can't be written. Nothing is wrong with a row that is off. `taken`: the title, as it stands there, of
/// the page here that has this name.
pub fn error<'a>(
    rows: &[Row],
    i: usize,
    taken: impl Fn(&str) -> Option<&'a str>,
) -> Option<String> {
    let row = rows.get(i).filter(|row| row.on)?;
    let title = row.plan.title.trim();
    let name = link_name(title);
    if title.is_empty() {
        return Some("A page needs a title".into());
    }
    if breaks_links(title) {
        return Some("Titles can't contain [[, ]] or |".into());
    }
    if name.is_empty() {
        return Some("A title needs a letter or a digit".into());
    }
    if let Some(other) = taken(title) {
        return Some(format!("You already have a page named {other}."));
    }
    let twin = rows
        .iter()
        .enumerate()
        .any(|(j, other)| j != i && other.on && link_name(&other.plan.title) == name);
    if twin {
        return Some("Another page in this outline has this title".into());
    }
    let asks = questions(&row.plan).next().is_some();
    (!asks).then(|| "A page needs a question".into())
}

/// The setup's `off` list once `rows` are confirmed. A default page goes in when the person switched off every page
/// proposed for it, and comes out when one is on. One the outline left out, or whose title is `taken`, stays as it was.
pub fn off(rows: &[Row], before: &[DefaultId], taken: impl Fn(&str) -> bool) -> Vec<DefaultId> {
    let mut off = before.to_vec();
    for page in &DEFAULTS {
        let mut mine = rows.iter().filter(|r| r.plan.default == Some(page.id));
        if mine.clone().any(|r| r.on) {
            off.retain(|id| *id != page.id);
        } else if mine.clone().next().is_some()
            && mine.all(|r| r.left_out.is_none() && !taken(&r.plan.title))
            && !off.contains(&page.id)
        {
            off.push(page.id);
        }
    }
    off
}

/// Seconds a page takes, its reason check included: a quick one and a slow one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    quick: u64,
    slow: u64,
}

impl Pace {
    /// From the jobs of each run. `None`: too few pages to say.
    pub fn of<'a>(runs: impl IntoIterator<Item = &'a [JobUse]>) -> Option<Pace> {
        let mut pages: Vec<u64> = runs.into_iter().flat_map(page_secs).collect();
        pages.sort_unstable();
        // Nearest rank: the smallest value that `percent` of the pages don't exceed.
        let at = |percent: usize| pages[(pages.len() * percent).div_ceil(100) - 1];
        (pages.len() >= ENOUGH).then(|| Pace {
            quick: at(25),
            slow: at(75),
        })
    }

    /// Minutes for `pages`, written two at once.
    pub fn minutes(self, pages: usize) -> Option<(u32, u32)> {
        let turns = pages.div_ceil(crate::slots::MAX_RUNNING) as u64;
        let minutes = |secs: u64| {
            let all = secs.saturating_mul(turns).div_ceil(60).max(1);
            u32::try_from(all).unwrap_or(u32::MAX)
        };
        (pages > 0).then(|| (minutes(self.quick), minutes(self.slow)))
    }
}

/// How long each page of a run took. A page's jobs stand together: the page job, tried again when it failed, then its
/// reason checks. A page that never got to its reason check doesn't count.
fn page_secs(jobs: &[JobUse]) -> Vec<u64> {
    let mut pages = Vec::new();
    // The page jobs since the last page, whether the next one would be their second try, and whether the last job
    // was a reason check.
    let (mut writing, mut retry, mut checking) = (0, false, false);
    for job in jobs {
        match job.kind {
            JobKind::Outline | JobKind::Judge | JobKind::Edit => {}
            JobKind::Page => {
                writing = if retry { writing } else { 0 } + job.secs;
                retry = !retry && !job.ok;
                checking = false;
            }
            JobKind::ReasonCheck if checking => {
                if let Some(page) = pages.last_mut() {
                    *page += job.secs;
                }
            }
            JobKind::ReasonCheck => {
                pages.push(writing + job.secs);
                retry = false;
                checking = true;
            }
        }
    }
    pages
}
