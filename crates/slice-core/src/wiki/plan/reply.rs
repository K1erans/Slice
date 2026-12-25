//! The outline job's answer as an [`Outline`]. The answer is untrusted: text is cleaned and capped, only files and
//! default pages that exist are kept, and the limits hold whatever it says.

use super::gather::Repository;
use super::{FEATURE_LIMIT, LeftOut, Outline, PAGE_LIMIT, Planned, id_text};
use crate::job::clean;
use crate::wiki::setup::{DEFAULTS, DefaultId, DefaultPage, Group};
use crate::wiki::{GROUPS, NEW_GROUP, breaks_links, link_name};
use serde_json::Value;
use std::collections::HashSet;

const KIND_MAX: usize = 100;
const TITLE_MAX: usize = 60;
const GROUP_MAX: usize = 40;
const QUESTION_MAX: usize = 300;
const REASON_MAX: usize = 200;
const QUESTION_LIMIT: usize = 6;
const START_LIMIT: usize = 8;

/// `None`: the answer holds no page that can be written.
pub fn outline(
    reply: &Value,
    repository: &Repository,
    off: &[DefaultId],
    custom: &[Group],
) -> Option<Outline> {
    let mut pages = pages(reply, repository, off, custom);
    ensure_custom(&mut pages, custom);
    (!pages.is_empty()).then(|| Outline {
        project_kind: whole_words(&text(reply, "project_kind", usize::MAX), KIND_MAX),
        left_out: left_out(reply, &pages, off),
        pages,
    })
}

fn pages(
    reply: &Value,
    repository: &Repository,
    off: &[DefaultId],
    custom: &[Group],
) -> Vec<Planned> {
    let mut pages: Vec<Planned> = Vec::new();
    let mut names = HashSet::new();
    let mut groups: Vec<String> = GROUPS.map(String::from).to_vec();
    for g in custom {
        let trimmed = g.name.trim();
        if !trimmed.is_empty() && !groups.iter().any(|k| k.eq_ignore_ascii_case(trimmed)) {
            groups.push(trimmed.to_owned());
        }
    }
    let mut features = 0;
    for item in list(reply, "pages") {
        if pages.len() == PAGE_LIMIT {
            break;
        }
        let title = text(item, "title", TITLE_MAX);
        // A default is known by its title too: one switched off can't come back as the project's own page.
        let named = default_named(&title);
        let claimed = default_named(&text(item, "default", TITLE_MAX)).or(named);
        if [claimed, named]
            .iter()
            .flatten()
            .any(|d| off.contains(&d.id))
        {
            continue;
        }
        let usable = |title: &String| !link_name(title).is_empty() && !breaks_links(title);
        let Some(title) = Some(title)
            .filter(usable)
            .or_else(|| claimed?.title.map(String::from))
        else {
            continue;
        };
        let questions = questions(item, claimed);
        let is_feature = claimed.is_some_and(|d| d.id == DefaultId::Features);
        if questions.is_empty()
            || (is_feature && features == FEATURE_LIMIT)
            || !names.insert(link_name(&title))
        {
            continue;
        }
        features += usize::from(is_feature);
        let group = group(item, claimed, &mut groups);
        pages.push(Planned {
            // Only features have several pages; a second page for any other default is the project's own.
            default: claimed
                .map(|d| d.id)
                .filter(|id| is_feature || pages.iter().all(|p| p.default != Some(*id))),
            title,
            group,
            questions,
            start_from: start_from(item, repository),
        });
    }
    pages
}

/// Ensures every custom section/page from the setup is present in the outline with all of its questions,
/// sanitized and kept within [`PAGE_LIMIT`] and [`QUESTION_LIMIT`].
fn ensure_custom(pages: &mut Vec<Planned>, custom: &[Group]) {
    let mut custom_keys = HashSet::new();
    for group in custom {
        let group_name = clean(&group.name, GROUP_MAX);
        if group_name.is_empty() {
            continue;
        }
        for own in &group.pages {
            let title = clean(&own.title, TITLE_MAX);
            let key = link_name(&title);
            if key.is_empty() || breaks_links(&title) {
                continue;
            }
            let own_qs: Vec<String> = own
                .questions
                .iter()
                .map(|q| clean(q, QUESTION_MAX))
                .filter(|q| !q.is_empty())
                .take(QUESTION_LIMIT)
                .collect();
            if own_qs.is_empty() {
                continue;
            }
            custom_keys.insert(key.clone());
            if let Some(existing) = pages.iter_mut().find(|p| link_name(&p.title) == key) {
                existing.group = group_name.clone();
                for q in own_qs {
                    if existing.questions.len() >= QUESTION_LIMIT {
                        break;
                    }
                    if !existing
                        .questions
                        .iter()
                        .any(|have| have.eq_ignore_ascii_case(&q))
                    {
                        existing.questions.push(q);
                    }
                }
            } else {
                let planned = Planned {
                    default: None,
                    title,
                    group: group_name.clone(),
                    questions: own_qs,
                    start_from: Vec::new(),
                };
                if pages.len() < PAGE_LIMIT {
                    pages.push(planned);
                } else if let Some(drop_at) = pages
                    .iter()
                    .rposition(|p| !custom_keys.contains(&link_name(&p.title)))
                {
                    pages.remove(drop_at);
                    pages.push(planned);
                }
            }
        }
    }
}

/// The default page called `name`, by its id or its title.
fn default_named(name: &str) -> Option<DefaultPage> {
    let name = link_name(name);
    DEFAULTS.into_iter().find(|d| {
        link_name(&id_text(d.id)) == name || d.title.is_some_and(|t| link_name(t) == name)
    })
}

/// The page's own, or its default's when it gives none.
fn questions(item: &Value, default: Option<DefaultPage>) -> Vec<String> {
    let mut seen = HashSet::new();
    let own: Vec<String> = strings(item, "questions")
        .map(|question| clean(question, QUESTION_MAX))
        .filter(|question| !question.is_empty() && seen.insert(question.to_lowercase()))
        .take(QUESTION_LIMIT)
        .collect();
    match default {
        Some(default) if own.is_empty() => {
            default.questions.iter().map(|q| (*q).to_owned()).collect()
        }
        _ => own,
    }
}

/// The page's group, spelled as in `groups` when it is there already, ignoring case. A new one is added.
fn group(item: &Value, default: Option<DefaultPage>, groups: &mut Vec<String>) -> String {
    let mut group = text(item, "group", GROUP_MAX);
    if group.is_empty() {
        group = default.map_or(NEW_GROUP, |d| d.group).to_owned();
    }
    let lower = group.to_lowercase();
    match groups.iter().find(|known| known.to_lowercase() == lower) {
        Some(known) => known.clone(),
        None => {
            groups.push(group.clone());
            group
        }
    }
}

fn start_from(item: &Value, repository: &Repository) -> Vec<String> {
    let mut seen = HashSet::new();
    strings(item, "start_from")
        .map(|path| path.trim().trim_start_matches("./").trim_end_matches('/'))
        .filter(|path| repository.holds(path) && seen.insert(*path))
        // A name with hidden characters or line breaks isn't worth showing to anyone.
        .filter(|path| clean(path, usize::MAX) == *path)
        .take(START_LIMIT)
        .map(String::from)
        .collect()
}

/// Every default page that is on and not in `pages`, in their usual order. `features` only when the answer says so.
fn left_out(reply: &Value, pages: &[Planned], off: &[DefaultId]) -> Vec<LeftOut> {
    let said: Vec<(DefaultId, String)> = list(reply, "left_out")
        .filter_map(|item| {
            let page = default_named(&text(item, "page", TITLE_MAX))?;
            Some((page.id, text(item, "reason", REASON_MAX)))
        })
        .collect();
    DEFAULTS
        .iter()
        .map(|d| d.id)
        .filter(|id| !off.contains(id) && pages.iter().all(|p| p.default != Some(*id)))
        .filter_map(|page| {
            let reason = said.iter().find(|(id, _)| *id == page).map(|(_, r)| r);
            if reason.is_none() && page == DefaultId::Features {
                return None;
            }
            let reason = reason
                .filter(|reason| !reason.is_empty())
                .map_or("The outline didn't propose it.", String::as_str);
            Some(LeftOut {
                page,
                reason: reason.to_owned(),
            })
        })
        .collect()
}

/// The items of the array `key`; none when there is no such array.
fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn strings<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    list(value, key).filter_map(Value::as_str)
}

/// The string `key` as one clean line of at most `max` characters, "" when there is none.
fn text(value: &Value, key: &str, max: usize) -> String {
    clean(
        value.get(key).and_then(Value::as_str).unwrap_or_default(),
        max,
    )
}

/// `text`, or as many of its first words as fit in `max` characters with a "…" after them.
fn whole_words(text: &str, max: usize) -> String {
    let Some((end, _)) = text.char_indices().nth(max) else {
        return text.to_owned();
    };
    let (last, _) = text[..end].char_indices().next_back().unwrap_or_default();
    // The word that the cut goes through goes too, unless it's all there is.
    let cut = match text[last..].starts_with(' ') {
        true => last,
        false => text[..last].rfind(' ').unwrap_or(last),
    };
    let kept = text[..cut].trim_end_matches(|c: char| c.is_whitespace() || ",;:(-–—".contains(c));
    format!("{kept}…")
}
