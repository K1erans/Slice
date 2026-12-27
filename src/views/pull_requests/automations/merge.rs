//! Merge rules on the Automations page (AM-16, AM-18, AM-19): the shared file's rules and the viewer's personal
//! ones, the merge settings in the rule editor (shared or personal, Ask me or Merge automatically, merge method,
//! approvals, the floor as locked rows), the missing-status warning, and saving: personal rules to this device,
//! shared rules as a commit or a pull request to the default branch after showing the diff ([`save`]).

pub(crate) mod save;
mod settings;
pub(super) mod share;

pub(super) use save::{Canned, poll};

use rune::{El, Tx, col, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Callout, ControlSize, Kit};
use slice_core::rules::{
    Condition, MergeRule, MergeRules, Method, Mode, ParseError, RulesFile, SettingsFile,
};

use super::editor::{self, Editor};
use super::{card, describe, empty_row, section, ui, ui_mut};
use crate::automations::store::same_name;
use crate::automations::{Action, engine, store};
use crate::github::{self, RULES_PATH};
use crate::icons;
use crate::merge_queue::personal;
use crate::state::State;
use crate::theme::{colors, ty};

/// Where a merge rule lives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Scope {
    /// In `.github/slice-merge.yml` on the default branch: the App and Slice both enforce it.
    #[default]
    Shared,
    /// On this device, as Automations are: Ask me only, and only adds steps before the viewer's own Merge click.
    Personal,
}

/// The merge settings of the editor's draft (`Editor.merge`). Name and conditions stay in `Editor.draft`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) scope: Scope,
    pub(super) mode: Mode,
    pub(super) method: Method,
    pub(super) approvals: u32,
    /// The rule as it was before editing, by scope and name; `None` for a new rule.
    pub(super) was: Option<(Scope, String)>,
    /// The shared file's blob when editing started (`Some(None)`: there was no file), the version a shared save
    /// replaces; `None` when the file wasn't read yet.
    pub(super) base: Option<Option<String>>,
}

/// The page's merge rule state (`AutomationsUi.merge`).
#[derive(Default)]
pub(super) struct MergeUi {
    /// The shared save waiting for its choice, or running.
    pub(super) save: Option<save::Save>,
    /// The personal rule whose Delete waits for a confirmation, by name.
    deleting: Option<String>,
    /// The merge rule editor, put aside while the automation editor sets up door statuses (AM-19).
    pub(super) parked: Option<Editor>,
    /// The pull request the last shared save opened, until the page is left.
    opened: Option<(u32, String)>,
    /// Fixed GitHub answers for scenes and tests, which must not call GitHub.
    pub(super) canned: Option<Canned>,
    /// The file a conflicted save asked to read again: its editor follows the newest version once the read lands.
    pub(super) reload: Option<&'static str>,
}

/// The shared rules file as the merge queue last read it.
enum Shared<'a> {
    Loading,
    /// The read failed before any file was read.
    Unread(&'a str),
    Missing,
    Broken(&'a ParseError),
    Rules(&'a MergeRules),
}

fn shared(s: &State) -> Shared<'_> {
    let Some(q) = crate::merge_queue::queue(s) else {
        return Shared::Loading;
    };
    match (&q.file, &q.error) {
        (None, Some(e)) => Shared::Unread(e),
        (None, None) => Shared::Loading,
        (Some(RulesFile::Missing), _) => Shared::Missing,
        (Some(RulesFile::Broken(e)), _) => Shared::Broken(e),
        (Some(RulesFile::Rules(r)), _) => Shared::Rules(r),
    }
}

fn shared_rules(s: &State) -> &[MergeRule] {
    match shared(s) {
        Shared::Rules(r) => &r.rules,
        _ => &[],
    }
}

/// The logins whose Slice statuses count, from the shared file.
pub(super) fn trusted(s: &State) -> Vec<String> {
    match shared(s) {
        Shared::Rules(r) => r.trusted.clone(),
        _ => Vec::new(),
    }
}

/// The default branch a shared repository file lives on, preferring `read`'s recorded branch.
pub(super) fn branch_of(s: &State, read: Option<&github::RulesRead>) -> String {
    match (read, &s.github.live) {
        (Some(r), _) if !r.branch.is_empty() => r.branch.clone(),
        (_, Some(live)) => live.repo.base.clone(),
        _ => "main".into(),
    }
}

/// The default branch the shared rules file lives on.
fn branch(s: &State) -> String {
    branch_of(s, crate::merge_queue::queue(s).and_then(|q| q.read.as_ref()))
}

/// A link to a shared repository file on GitHub, at `line` when given.
pub(super) fn repo_file_url(
    s: &State,
    path: &str,
    read: Option<&github::RulesRead>,
    line: Option<usize>,
) -> Option<String> {
    let live = s.github.live.as_ref()?;
    let at = line.map_or_else(String::new, |l| format!("#L{l}"));
    Some(format!(
        "https://github.com/{}/blob/{}/{path}{at}",
        live.repo.name,
        branch_of(s, read)
    ))
}

/// Danger callout for an unreadable shared YAML file, with an "Open the file on GitHub" action.
pub(super) fn broken_callout(
    key_prefix: &str,
    path: &str,
    url: Option<String>,
    description: String,
    k: &Kit,
) -> El {
    let open = Button::new("Open the file on GitHub")
        .icon(&icons::EXTERNAL_LINK)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if let Some(url) = &url {
                crate::ui::open_url(s, url, tx);
            }
        })
        .build(k)
        .key(format!("{key_prefix}/broken/open"));
    Callout::danger()
        .title(format!("Slice can’t read {path}"))
        .description(description)
        .action(open)
        .build(k)
        .key(format!("{key_prefix}/broken"))
}

/// Neutral callout announcing a pull request opened by saving a shared file.
pub(super) fn opened_callout(
    key_prefix: &str,
    number: u32,
    url: String,
    description: &str,
    on_close: impl Fn(&mut State) + 'static,
    k: &Kit,
) -> El {
    let open = Button::new(format!("Open #{number}"))
        .icon(&icons::EXTERNAL_LINK)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(move |s: &mut State, tx: &mut Tx| crate::ui::open_url(s, &url, tx))
        .build(k)
        .key(format!("{key_prefix}/opened/open"));
    Callout::neutral()
        .icon(&icons::GIT_PULL_REQUEST)
        .title(format!("Your change is in pull request #{number}"))
        .description(description)
        .action(open)
        .on_close(on_close)
        .build(k)
        .key(format!("{key_prefix}/opened"))
}

/// The merge methods the repository allows, in the editor's order.
pub(super) fn methods(s: &State) -> Vec<Method> {
    let allowed = s
        .github
        .live
        .as_ref()
        .map(|l| l.repo.methods.as_slice())
        .unwrap_or(&[]);
    [Method::Squash, Method::Merge, Method::Rebase]
        .into_iter()
        .filter(|m| allowed.contains(&github::Method::from(*m)))
        .collect()
}

/// A merge rule's mode as the editor and the queue name it.
pub(crate) fn mode_label(m: Mode) -> &'static str {
    match m {
        Mode::Ask => "Ask me",
        Mode::Automatic => "Merges automatically",
    }
}

/// "Squash · 1 approval · If base main, label backend".
fn summary(rule: &MergeRule) -> String {
    let approvals = match rule.approvals {
        0 => "No approvals".to_owned(),
        1 => "1 approval".to_owned(),
        n => format!("{n} approvals"),
    };
    let conditions: Vec<String> = rule
        .conditions
        .iter()
        .map(describe::condition)
        .filter(|c| !c.is_empty())
        .collect();
    let when = if rule.conditions.is_empty() {
        "Every pull request".to_owned()
    } else if conditions.is_empty() {
        format!("{} conditions", rule.conditions.len())
    } else {
        format!("If {}", conditions.join(", "))
    };
    format!(
        "{} · {approvals} · {when}",
        github::Method::from(rule.merge_method).label()
    )
}

// ---------------------------------------------------------------------------
// The missing door status (AM-19)

/// A condition that reads a trusted `Slice / door` status.
pub(super) fn needs_door(conditions: &[Condition]) -> bool {
    conditions.iter().any(|c| {
        matches!(
            c,
            Condition::TwoWayDoorsOnly | Condition::DeclaredDoorMatches
        )
    })
}

fn posts_door(r: &crate::automations::Rule) -> bool {
    r.actions.contains(&Action::PublishDoor)
}

/// An enabled automation here publishes door statuses.
fn door_posted(s: &State) -> bool {
    engine::rules(s)
        .rules
        .iter()
        .any(|r| r.enabled && posts_door(r))
}

/// A shared rule with these conditions would wait forever for a status nobody here posts.
fn door_missing(s: &State, scope: Scope, conditions: &[Condition]) -> bool {
    scope == Scope::Shared && needs_door(conditions) && !door_posted(s)
}

/// Turns on an automation that publishes door statuses, or opens the automation editor on a new one that runs a
/// Guided review and then publishes its door. The merge editor waits behind it and comes back when it closes.
fn set_up_door(s: &mut State, tx: &mut Tx) {
    let off = engine::rules(s)
        .rules
        .iter()
        .find(|r| posts_door(r))
        .map(|r| r.id.clone());
    if let Some(id) = off {
        super::set_enabled(s, &id, true, tx);
        return;
    }
    let mut draft = store::new_rule("Publish door status");
    draft.enabled = true;
    draft.actions.retain(|a| matches!(a, Action::Run { .. }));
    draft.actions.push(Action::PublishDoor);
    let ui = ui_mut(s);
    ui.open = None;
    ui.merge.parked = ui.editor.take().filter(|ed| ed.merge.is_some());
    ui.editor = Some(Editor::new(draft, true));
}

fn door_action(s: &State) -> &'static str {
    if engine::rules(s).rules.iter().any(posts_door) {
        "Turn on door status"
    } else {
        "Set up door status"
    }
}

/// The gold callout in the editor.
pub(super) fn door_callout(s: &State, k: &Kit) -> El {
    let setup = Button::new(door_action(s))
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(set_up_door)
        .build(k)
        .key("automations/merge/warning/setup");
    Callout::warning()
        .title("This rule needs a door status")
        .description(
            "It waits for a trusted Slice / door status on each pull request, and none of your automations \
             posts one. Add an automation that runs a Guided review and publishes its door. A status counts \
             only when a maintainer or a login listed under trusted posts it.",
        )
        .action(setup)
        .build(k)
        .key("automations/merge/warning")
}

// ---------------------------------------------------------------------------
// Opening, changing and saving

/// Opens the editor on merge rule `i` of `scope`, or on a new merge rule.
pub(super) fn open(s: &mut State, which: Option<(Scope, usize)>) {
    let personal = personal(s);
    let base = crate::merge_queue::queue(s)
        .and_then(|q| q.read.as_ref())
        .map(|r| r.blob.clone());
    let found = which.and_then(|(scope, i)| {
        let list = match scope {
            Scope::Shared => shared_rules(s),
            Scope::Personal => &personal,
        };
        list.get(i).map(|r| (scope, r.clone()))
    });
    let settings = match &found {
        Some((scope, r)) => Settings {
            scope: *scope,
            mode: r.mode,
            method: r.merge_method,
            approvals: r.approvals,
            was: Some((*scope, r.name.clone())),
            base: base.clone(),
        },
        None => Settings {
            // A file Slice can't read can't take a new rule.
            scope: match shared(s) {
                Shared::Missing | Shared::Rules(_) => Scope::Shared,
                _ => Scope::Personal,
            },
            mode: Mode::Ask,
            method: methods(s).first().copied().unwrap_or_default(),
            approvals: 1,
            was: None,
            base,
        },
    };
    let (name, conditions) = found.map_or_else(Default::default, |(_, r)| (r.name, r.conditions));
    let mut draft = store::new_rule(&name);
    draft.conditions = conditions;
    draft.actions.clear();
    let mut ed = Editor::new(draft, settings.was.is_none());
    ed.merge = Some(settings);
    let ui = ui_mut(s);
    ui.open = None;
    ui.editor = Some(ed);
}

/// Why condition kinds in the draft don't fit its settings, if one doesn't. The editor shows it while it holds.
pub(super) fn misfit(ed: &Editor) -> Option<String> {
    let target = describe::target(ed);
    let (c, why) = ed
        .draft
        .conditions
        .iter()
        .find_map(|c| Some((c, describe::not_allowed(c, target)?)))?;
    Some(match c {
        // An author can be fixed in place: type the logins.
        Condition::Author(_) => why,
        _ => format!("{why} Remove it to save this rule."),
    })
}

/// Changes the draft's merge settings. A personal rule is always Ask me.
pub(super) fn set(s: &mut State, f: impl FnOnce(&mut Settings)) {
    editor::change(s, |ed| {
        if let Some(m) = ed.merge.as_mut() {
            f(m);
            if m.scope == Scope::Personal {
                m.mode = Mode::Ask;
            }
        }
    });
}

/// The draft as a merge rule, conditions as typed.
fn rule_of(ed: &Editor, m: &Settings) -> MergeRule {
    let mut conditions = ed.draft.conditions.clone();
    for (c, t) in conditions.iter_mut().zip(&ed.texts) {
        editor::apply_text(c, &t.text);
    }
    MergeRule {
        name: ed.name.text.trim().to_owned(),
        mode: if m.scope == Scope::Personal {
            Mode::Ask
        } else {
            m.mode
        },
        merge_method: m.method,
        approvals: m.approvals,
        conditions,
    }
}

/// The editor's draft as a merge rule, when it is one.
pub(super) fn draft_rule(ed: &Editor) -> Option<MergeRule> {
    ed.merge.as_ref().map(|m| rule_of(ed, m))
}

/// Why the editor's saved personal rule can't be saved while a pull request shares it: the personal copy goes when
/// that pull request merges, and edits made now with it. Delete stays allowed, and clears the mark.
pub(super) fn sharing_lock(s: &State, m: &Settings) -> Option<String> {
    let (Scope::Personal, name) = m.was.as_ref()? else {
        return None;
    };
    let mark = engine::rules(s).share_of(name)?;
    Some(format!(
        "Being shared in pull request #{}. Change it there, or here once it merges.",
        mark.pr
    ))
}

/// Why the merge draft can't be saved yet, if it can't.
fn problem(s: &State, ed: &Editor, m: &Settings) -> Option<String> {
    if let Some(why) = sharing_lock(s, m) {
        return Some(why);
    }
    let name = ed.name.text.trim();
    if name.is_empty() {
        return Some("Name the merge rule.".into());
    }
    if !methods(s).contains(&m.method) {
        return Some("Pick a merge method this repository allows.".into());
    }
    let personal = personal(s);
    let others = match m.scope {
        Scope::Shared => shared_rules(s),
        Scope::Personal => &personal,
    };
    let was = m
        .was
        .as_ref()
        .filter(|(scope, _)| *scope == m.scope)
        .map(|(_, n)| n.as_str());
    let taken = others
        .iter()
        .any(|r| same_name(&r.name, name) && !was.is_some_and(|w| same_name(w, &r.name)));
    if taken {
        let place = match m.scope {
            Scope::Shared => "shared",
            Scope::Personal => "personal",
        };
        return Some(format!(
            "Another {place} rule is named “{name}”. Pick another name."
        ));
    }
    misfit(ed).or_else(|| editor::condition_problem(ed, s))
}

/// Save in the editor: a personal rule goes to this device; a shared one opens the save dialog with the file's diff.
pub(super) fn save(s: &mut State, tx: &mut Tx) {
    let Some(ed) = ui(s).editor.as_ref() else {
        return;
    };
    let Some(m) = ed.merge.clone() else { return };
    let checked = problem(s, ed, &m).map_or_else(|| Ok(rule_of(ed, &m)), Err);
    let was = m.was.filter(|(scope, _)| *scope == m.scope).map(|(_, n)| n);
    let base = m.base;
    let done = checked.and_then(|rule| {
        let warning = no_template(s, &rule.conditions);
        match m.scope {
            Scope::Personal => save_personal(s, rule, was, warning, tx),
            Scope::Shared => save::start(s, save::Change::Put { rule, was, base }, warning),
        }
    });
    if let Err(why) = done
        && let Some(ed) = ui_mut(s).editor.as_mut()
    {
        ed.error = Some(why);
    }
}

/// What a rule with `conditions` lacks in the review settings: [`template_warning`] for its first bot score that has
/// one. Said on save.
pub(super) fn no_template(s: &State, conditions: &[Condition]) -> Option<String> {
    conditions.iter().find_map(|c| match c {
        Condition::BotScore(score) => template_warning(s, &score.from),
        _ => None,
    })
}

/// Why a bot score reading `from` stays Blocked, said in its row and on save: the review settings file as read has no
/// template for it (or there is no file), or Slice can't read the file. `None` while the file isn't read yet.
pub(super) fn template_warning(s: &State, from: &str) -> Option<String> {
    let from = from.trim();
    if from.is_empty() {
        return None;
    }
    match crate::merge_queue::queue(s)?.settings.as_ref()? {
        SettingsFile::Settings(settings) if settings.template(from).is_some() => None,
        SettingsFile::Settings(_) | SettingsFile::Missing => Some(no_template_words(from)),
        SettingsFile::Broken(_) => Some(format!(
            "Slice can’t read {}, so this rule stays Blocked until the file is fixed.",
            slice_core::rules::SETTINGS_PATH
        )),
    }
}

/// "No template for greptile-apps[bot] in .github/slice-review.yml. …"
pub(super) fn no_template_words(login: &str) -> String {
    format!(
        "No template for {login} in {}. This rule stays Blocked until one is added.",
        slice_core::rules::SETTINGS_PATH
    )
}

/// Writes the personal rules with `rule` in place of `was` (or added) and judges the queue again. `warning`: said
/// with the toast.
fn save_personal(
    s: &mut State,
    rule: MergeRule,
    was: Option<String>,
    warning: Option<String>,
    tx: &mut Tx,
) -> Result<(), String> {
    let mut rules = engine::rules(s).clone();
    match was.and_then(|w| rules.merge.iter().position(|r| same_name(&r.name, &w))) {
        Some(i) => rules.merge[i] = rule,
        None => rules.merge.push(rule),
    }
    engine::save_rules(s, rules)?;
    crate::merge_queue::recompute(s);
    editor::close(s);
    match warning {
        Some(warning) => s.toast(format!("Merge rule saved. {warning}"), false, tx),
        None => s.toast("Merge rule saved", false, tx),
    }
    Ok(())
}

fn delete(s: &mut State, scope: Scope, name: String, tx: &mut Tx) {
    match scope {
        Scope::Personal => ui_mut(s).merge.deleting = Some(name),
        Scope::Shared => {
            if let Err(why) = save::start(s, save::Change::Remove(name), None) {
                s.toast(why, true, tx);
            }
        }
    }
}

fn delete_personal(s: &mut State, tx: &mut Tx) {
    let Some(name) = ui_mut(s).merge.deleting.take() else {
        return;
    };
    let mut rules = engine::rules(s).clone();
    rules.merge.retain(|r| !same_name(&r.name, &name));
    rules.shares.retain(|m| !same_name(&m.rule, &name));
    if super::save(s, rules, tx) {
        crate::merge_queue::recompute(s);
        s.toast("Merge rule deleted", false, tx);
    }
}

/// The rule column's merge settings and floor, in place of When and Then.
pub(super) fn settings(s: &State, ed: &Editor, m: &Settings, k: &Kit) -> El {
    settings::view(s, ed, m, k)
}

/// The floor every merge rule keeps, as locked rows.
pub(super) fn floor() -> El {
    settings::floor()
}

/// A link to the rules file on GitHub, at `line` when given.
fn file_url(s: &State, line: Option<usize>) -> Option<String> {
    repo_file_url(
        s,
        RULES_PATH,
        crate::merge_queue::queue(s).and_then(|q| q.read.as_ref()),
        line,
    )
}

// ---------------------------------------------------------------------------
// The page's section

fn rule_row(s: &State, scope: Scope, i: usize, rule: &MergeRule, k: &Kit) -> El {
    let m = colors();
    let place = match scope {
        Scope::Shared => "shared",
        Scope::Personal => "personal",
    };
    let key = format!("automations/merge/{place}/{i}");
    let badge = match scope {
        Scope::Shared => Badge::new("Shared").variant(BadgeVariant::Neutral),
        Scope::Personal => Badge::new("Personal").variant(BadgeVariant::Subtle),
    };
    let name = rule.name.clone();
    let mut info = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .gap(8.0)
                .center_y()
                .min_w(0.0)
                .child(
                    text(rule.name.clone())
                        .font(ty::LABEL_MEDIUM)
                        .color(m.fg)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(badge.build(k).key(format!("{key}/scope")))
                .child(ui_meta(mode_label(rule.mode)).key(format!("{key}/mode"))),
        )
        .child(
            text(summary(rule))
                .key(format!("{key}/summary"))
                .font(ty::META)
                .color(m.fg_muted)
                .truncate(),
        );
    if scope == Scope::Personal
        && let Some(mark) = share::mark_line(s, &key, &rule.name, k)
    {
        info = info.child(mark);
    }
    if door_missing(s, scope, &rule.conditions) {
        info = info.child(
            row()
                .key(format!("{key}/warning"))
                .gap(6.0)
                .center_y()
                .pt(2.0)
                .child(crate::ui::icon(&icons::CIRCLE_ALERT, m.warning))
                .child(
                    text("Needs a door status, and none of your automations posts one.")
                        .font(ty::META)
                        .color(m.warning)
                        .truncate()
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    Button::new(door_action(s))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(set_up_door)
                        .build(k)
                        .key(format!("{key}/setup")),
                ),
        );
    }
    row()
        .key(key.clone())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(14.0)
        .center_y()
        .child(crate::ui::icon(
            if scope == Scope::Shared {
                &icons::GIT_MERGE
            } else {
                &icons::USER
            },
            m.fg_muted,
        ))
        .child(info)
        .child(
            Button::new("Edit")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| open(s, Some((scope, i))))
                .build(k)
                .key(format!("{key}/edit")),
        )
        .child(
            Button::new("Delete")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| delete(s, scope, name.clone(), tx))
                .build(k)
                .key(format!("{key}/delete")),
        )
}

fn ui_meta(words: &str) -> El {
    row()
        .gap(8.0)
        .center_y()
        .child(crate::ui::meta_dot())
        .child(
            text(words.to_owned())
                .font(ty::META)
                .color(colors().fg_muted),
        )
}

/// Reading the file. No spinner: the first read can take a while, and the page shouldn't animate meanwhile.
fn loading_row(s: &State) -> El {
    let m = colors();
    row()
        .key("automations/merge/loading")
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .center_y()
        .child(crate::ui::icon(&icons::HISTORY, m.fg_muted))
        .child(
            text(format!("Reading the shared rules from {}…", branch(s)))
                .font(ty::LABEL)
                .color(m.fg_muted),
        )
}

/// What sits above the list: a file Slice can't read, a read that failed, a pull request a save opened.
fn notices(s: &State, k: &Kit) -> Vec<El> {
    let mut out = Vec::new();
    match shared(s) {
        Shared::Broken(e) => out.push(broken_callout(
            "automations/merge",
            RULES_PATH,
            file_url(s, Some(e.line)),
            format!(
                "Line {}: {}. Every pull request is blocked until the file is fixed on GitHub, and Slice \
                 can’t change shared rules until then.",
                e.line, e.message
            ),
            k,
        )),
        Shared::Unread(e) => out.push(
            Callout::warning()
                .title("Slice couldn’t read the shared rules")
                .description(e.to_owned())
                .build(k)
                .key("automations/merge/unread"),
        ),
        _ => {}
    }
    if let Some((n, url)) = &ui(s).merge.opened {
        out.push(opened_callout(
            "automations/merge",
            *n,
            url.clone(),
            "The shared rules change once it merges.",
            |s: &mut State| ui_mut(s).merge.opened = None,
            k,
        ));
    }
    out
}

/// The Merge rules section: shared rules, then personal ones.
pub(super) fn section_view(s: &State, k: &Kit) -> El {
    let mut rows = Vec::new();
    match shared(s) {
        Shared::Loading => rows.push(loading_row(s)),
        Shared::Missing => rows.push(empty_row(
            "automations/merge/empty",
            "No shared merge rules yet. Shared rules live in .github/slice-merge.yml, so the merge App and your \
             team follow them too.",
        )),
        Shared::Rules(r) if r.rules.is_empty() => rows.push(empty_row(
            "automations/merge/empty",
            "No shared merge rules yet.",
        )),
        Shared::Rules(r) => rows.extend(r.rules.iter().enumerate().map(|(i, r)| rule_row(s, Scope::Shared, i, r, k))),
        Shared::Broken(_) | Shared::Unread(_) => {}
    }
    rows.extend(
        personal(s)
            .iter()
            .enumerate()
            .map(|(i, r)| rule_row(s, Scope::Personal, i, r, k)),
    );
    if rows.is_empty() {
        rows.push(empty_row(
            "automations/merge/empty",
            "No personal merge rules yet.",
        ));
    }
    let add = Button::new("Add merge rule")
        .icon(&icons::PLUS)
        .variant(ButtonVariant::Neutral)
        .on_press(|s: &mut State| open(s, None))
        .build(k)
        .key("automations/merge/add");
    let content = col()
        .w_full()
        .gap(10.0)
        .children(notices(s, k))
        .child(card(rows));
    section(
        "automations/merge",
        "Merge rules",
        "When a pull request is ready to merge. Shared rules are saved in the repository, so the merge App and your \
         team follow them; personal ones stay on this device and add your own steps before you click Merge.",
        Some(add),
        content,
    )
}

/// The page's merge dialogs: the personal Delete confirmation and the shared save.
pub(super) fn dialogs(s: &State, k: &Kit, layer: &mut Vec<El>) {
    save::dialog(s, k, layer);
    let Some(name) = &ui(s).merge.deleting else {
        return;
    };
    crate::ui::confirm_dialog(
        "automations/merge/delete",
        "Delete merge rule?",
        "Delete",
        crate::ui::ConfirmTone::Danger,
    )
    .description(format!(
        "“{name}” no longer adds steps before you merge. It was saved only on this device."
    ))
    .on_confirm(delete_personal)
    .build(|s| ui_mut(s).merge.deleting = None, k, layer);
}

/// Leaving the page forgets the opened pull request notice.
pub(super) fn shown(s: &mut State) {
    ui_mut(s).merge.opened = None;
}
