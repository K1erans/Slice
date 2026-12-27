//! Share this rule: a personal merge rule copied, as it is, into the shared rules file through the usual save (the
//! file's diff, then a commit or a pull request). A commit removes the personal copy at once. A pull request marks it
//! "Sharing in pull request #n" until the default branch's file holds a rule of its name
//! ([`crate::merge_queue::settle_shares`]); if the pull request closes unmerged, the mark clears and the rule stays
//! personal. One way only: a shared rule becomes personal by deleting it and adding it again.

use rune::{El, Tx, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit};
use slice_core::rules::MergeRule;

use super::{Scope, Settings, Shared, rule_of, save, shared, shared_rules};
use crate::automations::store::same_name;
use crate::automations::{engine, store};
use crate::github::{RULES_PATH, Saved};
use crate::icons;
use crate::merge_queue::personal;
use crate::state::State;
use crate::theme::{colors, ty};
use crate::views::pull_requests::automations::describe::{self, Target};
use crate::views::pull_requests::automations::editor::Editor;
use crate::views::pull_requests::automations::{ui, ui_mut};

/// Where Share this rule stands for the personal rule the editor holds.
pub(super) enum Status {
    /// It can be shared: this copy goes into the shared file.
    Ready(MergeRule),
    /// It can't, and why.
    Blocked(String),
    /// A pull request is sharing it.
    Sharing { pr: u32, url: String },
}

/// Share this rule's state, when the editor holds a saved personal rule.
pub(super) fn status(s: &State, ed: &Editor, m: &Settings) -> Option<Status> {
    let (Scope::Personal, name) = m.was.as_ref()? else {
        return None;
    };
    let rule = personal(s).into_iter().find(|r| same_name(&r.name, name))?;
    if let Some(mark) = engine::rules(s).share_of(&rule.name) {
        return Some(Status::Sharing {
            pr: mark.pr,
            url: mark.url.clone(),
        });
    }
    Some(match blocked(s, ed, m, &rule) {
        Some(why) => Status::Blocked(why),
        None => Status::Ready(rule),
    })
}

/// Why `rule` can't be shared, if it can't.
fn blocked(s: &State, ed: &Editor, m: &Settings, rule: &MergeRule) -> Option<String> {
    if rule_of(ed, m) != *rule {
        return Some("Save your changes first, then share the rule.".into());
    }
    let target = Target::Merge {
        personal: false,
        mode: rule.mode,
    };
    let personal_only: Vec<&str> = rule
        .conditions
        .iter()
        .filter(|c| !describe::allowed(c, target))
        .map(describe::kind)
        .collect();
    match personal_only.as_slice() {
        [] => {}
        [one] => {
            return Some(format!(
                "{one} only works in personal rules. Remove it to share this rule."
            ));
        }
        [first @ .., last] => {
            return Some(format!(
                "{} and {last} only work in personal rules. Remove them to share this rule.",
                first.join(", ")
            ));
        }
    }
    match shared(s) {
        Shared::Loading => return Some("Slice is still reading the shared rules.".into()),
        Shared::Unread(_) => {
            return Some("Slice couldn’t read the shared rules. Refresh, then try again.".into());
        }
        Shared::Broken(_) => {
            return Some(format!(
                "Slice can’t read {RULES_PATH}, so it can’t add rules to it. Fix the file on GitHub first."
            ));
        }
        Shared::Missing | Shared::Rules(_) => {}
    }
    shared_rules(s)
        .iter()
        .any(|r| same_name(&r.name, &rule.name))
        .then(|| {
            format!(
                "A shared rule is already named “{}”. Rename this one to share it.",
                rule.name.trim()
            )
        })
}

/// Share this rule in the editor: the save dialog with the rule added to the shared file, or the reason it can't.
fn share(s: &mut State) {
    let Some(ed) = ui(s).editor.as_ref() else {
        return;
    };
    let Some(m) = ed.merge.clone() else { return };
    let done = match status(s, ed, &m) {
        Some(Status::Ready(rule)) => {
            let warning = super::no_template(s, &rule.conditions);
            save::start(s, save::Change::Share(rule), warning)
        }
        Some(Status::Blocked(why)) => Err(why),
        Some(Status::Sharing { .. }) | None => return,
    };
    if let Err(why) = done
        && let Some(ed) = ui_mut(s).editor.as_mut()
    {
        ed.error = Some(why);
    }
}

/// The shared save of personal rule `name` landed. A commit put it on the default branch, so the personal copy goes
/// now; a pull request marks it until the default branch holds it.
pub(super) fn saved(s: &mut State, name: &str, saved: &Saved, tx: &mut Tx) {
    let mut rules = engine::rules(s).clone();
    rules.shares.retain(|m| !same_name(&m.rule, name));
    match saved {
        Saved::Committed { .. } => rules.merge.retain(|r| !same_name(&r.name, name)),
        Saved::Opened { number, url } => rules.shares.push(store::Share {
            rule: name.to_owned(),
            pr: *number,
            url: url.clone(),
            missing: false,
        }),
    }
    match engine::save_rules(s, rules) {
        Ok(()) => crate::merge_queue::recompute(s),
        Err(why) => s.toast(why, true, tx),
    }
}

/// The editor's Saved line for a saved personal rule: the scope control with Share this rule (or the pull request
/// sharing it) beside it, and the note under them.
pub(super) fn scope_control(s: &State, status: Status, scope: El, k: &Kit) -> (El, String) {
    let (button, note) = match status {
        Status::Ready(_) => (
            Button::new("Share this rule")
                .icon(&icons::GIT_MERGE)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(share)
                .build(k),
            format!(
                "Only on this device. Share it to copy it into {RULES_PATH} for the merge App and your team. \
                 This personal copy goes once the shared one is on {}.",
                super::branch(s)
            ),
        ),
        Status::Blocked(why) => (
            Button::new("Share this rule")
                .icon(&icons::GIT_MERGE)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .disabled(true)
                .help(why.clone())
                .build(k),
            format!("Only on this device. {why}"),
        ),
        Status::Sharing { pr, url } => (
            Button::new(format!("Open #{pr}"))
                .icon(&icons::EXTERNAL_LINK)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| crate::ui::open_url(s, &url, tx))
                .build(k),
            format!(
                "Sharing in pull request #{pr}. Slice removes this personal copy once the pull request merges."
            ),
        ),
    };
    let control = row()
        .gap(10.0)
        .center_y()
        .child(scope)
        .child(button.key("automations/merge/share"));
    (control, note)
}

/// "Sharing in pull request #n" under a personal rule's summary in the list, with a link to it.
pub(super) fn mark_line(s: &State, key: &str, name: &str, k: &Kit) -> Option<El> {
    let mark = engine::rules(s).share_of(name)?;
    let m = colors();
    let url = mark.url.clone();
    Some(
        row()
            .key(format!("{key}/sharing"))
            .gap(6.0)
            .center_y()
            .pt(2.0)
            .child(crate::ui::icon(&icons::GIT_PULL_REQUEST, m.fg_muted))
            .child(
                text(format!("Sharing in pull request #{}", mark.pr))
                    .font(ty::META)
                    .color(m.fg_muted)
                    .truncate()
                    .shrink()
                    .min_w(0.0),
            )
            .child(
                Button::new(format!("Open #{}", mark.pr))
                    .icon(&icons::EXTERNAL_LINK)
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State, tx: &mut Tx| crate::ui::open_url(s, &url, tx))
                    .build(k)
                    .key(format!("{key}/sharing/open")),
            ),
    )
}

// ---------------------------------------------------------------------------
// Scenes

/// A personal rule a shared file can hold: only docs, no approvals.
fn docs_rule() -> MergeRule {
    MergeRule {
        name: "Docs only".into(),
        mode: slice_core::rules::Mode::Ask,
        merge_method: slice_core::rules::Method::Squash,
        approvals: 0,
        conditions: vec![slice_core::rules::Condition::OnlyTouches(vec![
            "docs/**".into(),
            "*.md".into(),
        ])],
    }
}

/// The merge list with a second personal rule, "Docs only", that can be shared.
fn with_docs_rule(s: &mut State) {
    super::super::scene_merge_list(s);
    let mut stored = engine::rules(s).clone();
    stored.merge.push(docs_rule());
    let _ = engine::save_rules(s, stored);
}

/// The editor on the personal rule "Docs only": Share this rule ready.
pub fn scene_merge_share(s: &mut State) {
    with_docs_rule(s);
    super::open(s, Some((Scope::Personal, 1)));
}

/// The editor on the personal rule "Read it myself", which uses personal-only conditions: Share this rule disabled.
pub fn scene_merge_share_personal_only(s: &mut State) {
    with_docs_rule(s);
    super::open(s, Some((Scope::Personal, 0)));
}

/// The shared rules file is broken: Share this rule disabled.
pub fn scene_merge_share_broken(s: &mut State) {
    scene_merge_share(s);
    let yaml = "version: 1\nrules:\n  - name: x\n    mode: ask\n    approvals: 1\n    whne: {}\n";
    if let (Err(e), Some(live)) = (
        slice_core::rules::parse(yaml, Default::default()),
        s.github.live.as_mut(),
    ) {
        live.merge.file = Some(slice_core::rules::RulesFile::Broken(e));
    }
}

/// A shared rule already named "docs ONLY": Share this rule disabled.
pub fn scene_merge_share_taken(s: &mut State) {
    scene_merge_share(s);
    if let Some(slice_core::rules::RulesFile::Rules(file)) =
        s.github.live.as_mut().and_then(|l| l.merge.file.as_mut())
    {
        file.rules.push(MergeRule {
            name: " docs ONLY".into(),
            ..docs_rule()
        });
    }
}

/// The save dialog sharing "Docs only": the whole file's diff with the rule added.
pub fn scene_merge_share_save(s: &mut State) {
    scene_merge_share(s);
    share(s);
}

/// "Docs only" is being shared in pull request #1490: the mark in the list.
pub fn scene_merge_sharing(s: &mut State) {
    with_docs_rule(s);
    let mut stored = engine::rules(s).clone();
    stored.shares.push(store::Share {
        rule: "Docs only".into(),
        pr: 1490,
        url: "https://github.com/acme/slice/pull/1490".into(),
        missing: false,
    });
    let _ = engine::save_rules(s, stored);
}

/// The editor on "Docs only" while pull request #1490 shares it: Save is off, with the reason.
pub fn scene_merge_sharing_editor(s: &mut State) {
    scene_merge_sharing(s);
    super::open(s, Some((Scope::Personal, 1)));
}
