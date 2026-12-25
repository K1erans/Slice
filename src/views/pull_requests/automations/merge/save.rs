//! Saving shared merge rules (AM-18), and the repository's review settings through the same dialog ([`open`], by
//! path): the whole file written again in Slice's layout, shown as a diff against the file as read, then sent as a
//! pull request (the default) or a commit to the default branch. The write and the
//! branch protection check run on their own threads, polled from the frame. A failed save keeps the dialog and the
//! editor's changes, with GitHub's reason.
//!
//! A save replaces the version of the file its editing started from (its blob, or no file for a new one). When the
//! file has changed since, by the merge queue's newer read or by GitHub refusing the write, the dialog says so and
//! offers to reload ([`reload`]) instead of writing over the newer file.

use std::sync::mpsc::{Receiver, TryRecvError, channel};

use rune::{El, ScrollSpec, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, Kit, SegmentedControl, Spinner, TextInput};
use slice_core::rules::{
    self, Condition, MergeRule, MergeRules, RulesFile, SETTINGS_PATH, VERSION,
};
use slice_core::wiki::setup::WIKI_SETUP_PATH;

use super::{branch, same_name};
use crate::github::{RULES_PATH, SaveHow, Saved};
use crate::state::{DiffMode, FileDiff, State};
use crate::theme::{colors, size, ty};
use crate::views::pull_requests::automations::{editor, ui, ui_mut};

/// GitHub's answers in scenes and tests, which must not call GitHub.
#[derive(Clone, Debug)]
pub(in crate::views::pull_requests::automations) struct Canned {
    /// What `base_protected` answers.
    pub protected: Result<bool, String>,
    /// What `save_file` answers.
    pub save: Result<Saved, String>,
}

/// What a save changes in the shared file.
pub(super) enum Change {
    /// `rule` in place of the rule named `was`, or added. `base`: the file's blob when the editor opened
    /// (`Some(None)`: there was no file); `None` when it wasn't read then, and the file as last read counts.
    Put {
        rule: MergeRule,
        was: Option<String>,
        base: Option<Option<String>>,
    },
    /// Removes the rule with this name.
    Remove(String),
    /// Adds a copy of the personal rule (Share this rule).
    Share(MergeRule),
}

/// Whether the default branch takes a direct commit.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Protection {
    Checking,
    Open,
    Protected,
    /// The check failed: Commit stays offered, and GitHub refuses it if the branch is protected after all.
    Unknown,
}

/// The save dialog's state.
pub(in crate::views::pull_requests::automations) struct Save {
    /// The file it writes, from the repository root: [`RULES_PATH`] or [`SETTINGS_PATH`].
    path: &'static str,
    /// The dialog's title ("Save “Docs” to the shared rules").
    title: String,
    /// A gold note above the diff: something the saved file leaves undone.
    warning: Option<String>,
    /// Shares the personal rule of this name: once saved, [`super::share::saved`] settles the personal copy.
    sharing: Option<String>,
    /// The file's new text and the blob it replaces (`None`: creating the file).
    yaml: String,
    blob: Option<String>,
    branch: String,
    diff: FileDiff,
    /// Commit straight to the branch rather than open a pull request.
    commit: bool,
    /// The pull request's title or the commit's message.
    message: TextEdit,
    protection: Protection,
    checking: Option<Receiver<Result<bool, String>>>,
    sending: Option<Receiver<Result<Saved, String>>>,
    error: Option<String>,
    /// The file changed since editing started: saving is off until it is reloaded.
    conflict: bool,
}

/// The order of the file's `when` keys, which `to_yaml` needs conditions in.
fn rank(c: &Condition) -> usize {
    match c {
        Condition::Author(_) => 0,
        Condition::BaseBranch(_) => 1,
        Condition::BranchPattern(_) => 2,
        Condition::Label(_) => 3,
        Condition::LabelAbsent(_) => 4,
        Condition::ChangedPaths(_) => 5,
        Condition::OnlyTouches(_) => 6,
        Condition::NeverTouches(_) => 7,
        Condition::FilesAtMost(_) => 8,
        Condition::SizeUnder(_) => 9,
        Condition::RiskTier(_) => 10,
        Condition::ApprovedBy(_) => 11,
        Condition::NoUnresolvedThreads => 12,
        Condition::ChecksPassed(_) => 13,
        Condition::TwoWayDoorsOnly => 14,
        Condition::DeclaredDoorMatches => 15,
        Condition::BotScore(_) => 16,
        Condition::Jev(_) => 17,
        // The file can't spell these; `to_yaml` says so.
        Condition::Draft(_)
        | Condition::DeclaredDoor(_)
        | Condition::AnyOneWay
        | Condition::DoorsDisagree
        | Condition::AllFilesReviewed
        | Condition::NoUnpublishedComments => 18,
    }
}

/// The shared file with `change` made, and the file's text as read.
fn changed(s: &State, change: &Change) -> Result<(MergeRules, String, Option<String>), String> {
    let q = crate::merge_queue::queue(s).ok_or("Connect the pull request inbox.")?;
    let mut file = match &q.file {
        None => {
            return Err("Slice is still reading the shared rules. Try again in a moment.".into());
        }
        Some(RulesFile::Broken(_)) => {
            return Err(format!(
                "Fix {RULES_PATH} on GitHub first. Slice can’t change a file it can’t read."
            ));
        }
        Some(RulesFile::Missing) => MergeRules {
            version: VERSION,
            trusted: Vec::new(),
            rules: Vec::new(),
        },
        Some(RulesFile::Rules(r)) => r.clone(),
    };
    match change {
        Change::Put { rule, was, .. } => {
            let mut rule = rule.clone();
            rule.conditions.sort_by_key(rank);
            match was
                .as_ref()
                .and_then(|w| file.rules.iter().position(|r| same_name(&r.name, w)))
            {
                Some(i) => file.rules[i] = rule,
                None => file.rules.push(rule),
            }
        }
        Change::Remove(name) => file.rules.retain(|r| !same_name(&r.name, name)),
        Change::Share(rule) => {
            let mut rule = rule.clone();
            rule.conditions.sort_by_key(rank);
            file.rules.push(rule);
        }
    }
    let read = q.read.as_ref();
    let old = read.and_then(|r| r.yaml.clone()).unwrap_or_default();
    let blob = read.and_then(|r| r.blob.clone());
    Ok((file, old, blob))
}

/// Opens the save dialog for `change`, or says why it can't. `warning`: a gold note shown above the diff.
pub(super) fn start(s: &mut State, change: Change, warning: Option<String>) -> Result<(), String> {
    let (file, old, latest) = changed(s, &change)?;
    let blob = match &change {
        Change::Put {
            base: Some(base), ..
        } => base.clone(),
        _ => latest,
    };
    let yaml = rules::to_yaml(&file)
        .map_err(|e| format!("Slice can’t write this to the rules file: {e}."))?;
    if yaml == old {
        return Err("Nothing changed in the shared rules.".into());
    }
    let sharing = match &change {
        Change::Share(rule) => Some(rule.name.clone()),
        _ => None,
    };
    let (title, message) = match change {
        Change::Put { rule, .. } => (
            format!("Save “{}” to the shared rules", rule.name),
            format!("Update merge rules: {}", rule.name),
        ),
        Change::Remove(name) => (
            format!("Delete “{name}” from the shared rules"),
            format!("Update merge rules: {name}"),
        ),
        Change::Share(rule) => (
            format!("Share “{}” with the repository", rule.name),
            format!("Share merge rule: {}", rule.name),
        ),
    };
    open(
        s,
        File {
            path: RULES_PATH,
            yaml,
            old,
            blob,
        },
        title,
        message,
        warning,
    );
    if let Some(save) = ui_mut(s).merge.save.as_mut() {
        save.sharing = sharing;
    }
    Ok(())
}

/// A repository file to save: its path, new text, the text as read and the blob it replaces (`None`: creating it).
pub(crate) struct File {
    pub(crate) path: &'static str,
    pub(crate) yaml: String,
    pub(crate) old: String,
    pub(crate) blob: Option<String>,
}

/// Opens the save dialog on `file`'s diff, titled `title`, with `message` as the default pull request title or
/// commit message.
pub(crate) fn open(
    s: &mut State,
    file: File,
    title: String,
    message: String,
    warning: Option<String>,
) {
    let File {
        path,
        yaml,
        old,
        blob,
    } = file;
    let diff = FileDiff::new(path, &crate::views::autowiki::history::unified(&old, &yaml));
    let conflict = current_blob(s, path).is_some_and(|now| now != blob);
    let checking = s.github.live.as_ref().map(|live| {
        let repo = live.repo.clone();
        let canned = ui(s).merge.canned.as_ref().map(|c| c.protected.clone());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(canned.unwrap_or_else(|| {
                if crate::merge_queue::reaches_github() {
                    repo.base_protected()
                } else {
                    Err("Tests don't reach GitHub.".into())
                }
            }));
        });
        rx
    });
    let save = Save {
        message: TextEdit::new(message),
        path,
        title,
        warning,
        sharing: None,
        yaml,
        blob,
        branch: branch(s),
        diff,
        commit: false,
        protection: if checking.is_some() {
            Protection::Checking
        } else {
            Protection::Unknown
        },
        checking,
        sending: None,
        error: None,
        conflict,
    };
    ui_mut(s).merge.save = Some(save);
}

/// The blob of `path` as last read (`Some(None)`: no file); `None` before any read.
fn current_blob(s: &State, path: &str) -> Option<Option<String>> {
    if path == WIKI_SETUP_PATH {
        return match &s.autowiki.repo_setup {
            crate::autowiki::custom::RepoSetup::Unread
            | crate::autowiki::custom::RepoSetup::Error(_) => None,
            crate::autowiki::custom::RepoSetup::Missing => Some(None),
            other => Some(other.blob()),
        };
    }
    let q = crate::merge_queue::queue(s)?;
    let read = if path == SETTINGS_PATH {
        q.settings_read.as_ref()
    } else {
        q.read.as_ref()
    };
    read.map(|r| r.blob.clone())
}

/// GitHub refused a write because the file isn't the version it replaces: a stale blob (409), or a file created
/// meanwhile where the save meant to create it (422, "sha" wasn't supplied).
fn changed_meanwhile(error: &str, creating: bool) -> bool {
    error.contains("(HTTP 409)") || (creating && error.contains("\"sha\" wasn't supplied"))
}

/// Reload in the conflict callout: closes the dialog and reads the file again. The review settings editor reopens
/// on the newest file, its edits dropped; the merge rule editor keeps its rule and saves against the newest file,
/// whose diff the next save shows.
fn reload(s: &mut State, tx: &mut Tx) {
    let Some(save) = ui_mut(s).merge.save.take() else {
        return;
    };
    if save.path == WIKI_SETUP_PATH {
        crate::autowiki::custom::refresh_repo_setup(s, tx);
        return;
    }
    if save.path == SETTINGS_PATH {
        super::super::review::cancel(s);
    }
    ui_mut(s).merge.reload = Some(save.path);
    crate::merge_queue::refreshed(s);
}

/// Once the read [`reload`] asked for has landed: the editor follows the newest file. True when it did.
fn reloaded(s: &mut State, tx: &mut Tx) -> bool {
    let Some(path) = ui(s).merge.reload else {
        return false;
    };
    if crate::merge_queue::queue(s).is_some_and(crate::merge_queue::MergeQueue::reading) {
        return false;
    }
    ui_mut(s).merge.reload = None;
    if path == SETTINGS_PATH {
        super::super::review::edit(s, tx);
        return true;
    }
    let now = current_blob(s, path);
    if let Some(ed) = ui_mut(s).editor.as_mut()
        && let Some(m) = ed.merge.as_mut()
    {
        m.base = now;
        ed.error = None;
    }
    true
}

fn send(s: &mut State) {
    let Some(live) = &s.github.live else { return };
    let repo = live.repo.clone();
    let canned = ui(s).merge.canned.as_ref().map(|c| c.save.clone());
    let Some(save) = ui_mut(s).merge.save.as_mut() else {
        return;
    };
    let message = save.message.text.trim().to_owned();
    if message.is_empty() || save.sending.is_some() || save.conflict {
        return;
    }
    let how = if save.commit && save.protection != Protection::Protected {
        SaveHow::Commit { message }
    } else {
        SaveHow::PullRequest {
            title: message,
            body: if save.path == SETTINGS_PATH {
                format!("Changes `{SETTINGS_PATH}` from Slice's review settings.")
            } else if save.path == WIKI_SETUP_PATH {
                format!("Updates `{WIKI_SETUP_PATH}` from Slice's AutoWiki setup.")
            } else {
                format!("Changes `{}` from Slice's merge rule editor.", save.path)
            },
        }
    };
    let (path, yaml, blob) = (save.path, save.yaml.clone(), save.blob.clone());
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ =
            tx.send(canned.unwrap_or_else(|| {
                if crate::merge_queue::reaches_github() {
                    repo.save_file(path, &yaml, blob.as_deref(), &how)
                } else {
                    Err("Tests don't reach GitHub.".into())
                }
            }));
    });
    save.sending = Some(rx);
    save.error = None;
}

/// Takes finished checks and saves. True when something changed on screen.
pub(crate) fn poll(
    s: &mut State,
    now: f64,
    tx: &mut Tx,
) -> bool {
    let reloaded = reloaded(s, tx);
    let Some(save) = ui_mut(s).merge.save.as_mut() else {
        return reloaded;
    };
    let mut changed = reloaded;
    if let Some(rx) = &save.checking {
        match rx.try_recv() {
            Ok(answer) => {
                save.protection = match answer {
                    Ok(true) => Protection::Protected,
                    Ok(false) => Protection::Open,
                    Err(_) => Protection::Unknown,
                };
                if save.protection == Protection::Protected {
                    save.commit = false;
                }
                save.checking = None;
                changed = true;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                save.protection = Protection::Unknown;
                save.checking = None;
                changed = true;
            }
        }
    }
    let answer = match save.sending.as_ref().map(Receiver::try_recv) {
        Some(Ok(answer)) => Some(answer),
        Some(Err(TryRecvError::Disconnected)) => {
            Some(Err("The save stopped before GitHub answered.".into()))
        }
        Some(Err(TryRecvError::Empty)) | None => None,
    };
    if save.checking.is_some() || (save.sending.is_some() && answer.is_none()) {
        tx.wake_at(now + 0.1);
    }
    let Some(answer) = answer else { return changed };
    save.sending = None;
    let (branch, path, saved_yaml) = (save.branch.clone(), save.path, save.yaml.clone());
    let shared = save.sharing.clone();
    let saved = match answer {
        Err(e) if changed_meanwhile(&e, save.blob.is_none()) => {
            save.conflict = true;
            return true;
        }
        Err(e) => {
            save.error = Some(e);
            return true;
        }
        Ok(saved) => saved,
    };
    let ui = ui_mut(s);
    ui.merge.save = None;
    let canned = ui.merge.canned.is_some();
    if path == WIKI_SETUP_PATH {
        crate::autowiki::custom::shared_saved(s, &saved_yaml, &saved, tx);
        match saved {
            Saved::Opened { number, .. } => {
                s.toast(format!("Opened pull request #{number}"), false, tx);
            }
            Saved::Committed { .. } => {
                s.toast(format!("Committed to {branch}"), false, tx);
            }
        }
        return true;
    }
    if path == SETTINGS_PATH {
        super::super::review::saved(s);
    } else if ui.editor.as_ref().is_some_and(|ed| ed.merge.is_some()) {
        editor::close(s);
    }
    if let Some(rule) = shared {
        super::share::saved(s, &rule, &saved, tx);
    }
    match saved {
        Saved::Opened { number, url } if path == SETTINGS_PATH => {
            s.toast(format!("Opened pull request #{number}"), false, tx);
            super::super::review::opened(s, number, url);
        }
        Saved::Opened { number, url } => {
            s.toast(format!("Opened pull request #{number}"), false, tx);
            ui_mut(s).merge.opened = Some((number, url));
        }
        Saved::Committed { .. } => {
            s.toast(format!("Committed to {branch}"), false, tx);
            // The file on the branch changed: read it again (scenes have nothing to read).
            if !canned {
                crate::merge_queue::refreshed(s);
            }
        }
    }
    true
}

/// The diff's height: what the window leaves after the dialog's other parts.
fn diff_h(s: &State) -> f32 {
    (ui(s).height - 430.0).clamp(120.0, 400.0)
}

fn how_line(save: &Save, k: &Kit) -> El {
    let m = colors();
    let branch = &save.branch;
    let what = if save.path == SETTINGS_PATH {
        "settings"
    } else if save.path == WIKI_SETUP_PATH {
        "wiki setup"
    } else {
        "rules"
    };
    let mut c = SegmentedControl::new(
        &["Open a pull request", &format!("Commit to {branch}")],
        Some(usize::from(save.commit)),
    )
    .label("How to save")
    .fit()
    .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
        if let Some(save) = ui_mut(s).merge.save.as_mut()
            && save.sending.is_none()
        {
            save.commit = i == 1 && save.protection != Protection::Protected;
        }
    });
    let note = match save.protection {
        Protection::Protected => {
            let why = format!("{branch} is protected, so changes go through a pull request.");
            c = c
                .segment_state(1, rune_kit::State::Disabled)
                .help(1, why.clone());
            why
        }
        Protection::Checking => format!("Checking whether {branch} is protected…"),
        _ if save.commit => format!("Commits straight to {branch}. The {what} change right away."),
        _ => format!(
            "Opens a pull request into {branch} from a new branch. The {what} change when it merges."
        ),
    };
    col()
        .w_full()
        .gap(6.0)
        .child(c.build(k).key("automations/merge/save/how"))
        .child(
            text(note)
                .key("automations/merge/save/how-note")
                .font(ty::META)
                .color(m.fg_muted)
                .wrap()
                .w_full(),
        )
}

/// The file changed since editing started: what that means here, and Reload.
fn conflict_callout(save: &Save, k: &Kit) -> El {
    let reload = Button::new("Reload")
        .icon(&crate::icons::REFRESH_CW)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press(reload)
        .build(k)
        .key("automations/merge/save/conflict/reload");
    let after = if save.path == SETTINGS_PATH {
        "Reload to edit the newest version. Your edits here are dropped."
    } else if save.path == WIKI_SETUP_PATH {
        "Reload to read the newest file from GitHub, then review your share diff again."
    } else {
        "Reload to read the newest version, then review your change again. Your rule keeps its edits."
    };
    let what = if save.blob.is_none() {
        format!("{} now exists on {}, so Slice won’t create it over the top.", save.path, save.branch)
    } else {
        format!("{} on {} isn’t the version you started from, so Slice won’t write over it.", save.path, save.branch)
    };
    Callout::warning()
        .title("The file changed since you started editing")
        .description(format!("{what} {after}"))
        .action(reload)
        .build(k)
        .key("automations/merge/save/conflict")
}

/// Shows the save dialog only when an open save targets `path`.
pub(crate) fn dialog_for_path(s: &State, path: &str, k: &Kit, layer: &mut Vec<El>) {
    if ui(s).merge.save.as_ref().is_some_and(|save| save.path == path) {
        dialog(s, k, layer);
    }
}

pub(crate) fn dialog(
    s: &State,
    k: &Kit,
    layer: &mut Vec<El>,
) {
    let Some(save) = &ui(s).merge.save else {
        return;
    };
    let m = colors();
    let diff = col()
        .key("automations/merge/save/diff")
        .w_full()
        .min_w(0.0)
        .max_h(diff_h(s))
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .clip_rounded(size::RADIUS_LG)
        .scroll(ScrollSpec::default())
        .child(crate::views::diff::file_diff(
            s,
            "automations/merge/save/file",
            &save.diff,
            DiffMode::Unified,
            k,
        ));
    let message = TextInput::new(&save.message)
        .label(if save.commit {
            "Commit message"
        } else {
            "Pull request title"
        })
        .width(None)
        .on_edit(|s: &mut State| {
            &mut ui_mut(s)
                .merge
                .save
                .as_mut()
                .expect("the save dialog is open")
                .message
        })
        .build(k)
        .key("automations/merge/save/message");
    let sending = save.sending.is_some();
    let lead = match (&save.error, sending) {
        (_, true) => row()
            .gap(8.0)
            .center_y()
            .child(Spinner::new().size(14.0).color(m.fg_muted).build(k))
            .child(text("Saving to GitHub…").font(ty::LABEL).color(m.fg_muted)),
        (Some(e), false) => text(e.clone())
            .key("automations/merge/save/error")
            .font(ty::LABEL)
            .color(m.danger)
            .wrap(),
        (None, false) => text(format!("Based on {} as Slice last read it.", save.path))
            .font(ty::META)
            .color(m.fg_muted)
            .wrap(),
    };
    let confirm = if save.commit {
        format!("Commit to {}", save.branch)
    } else {
        "Open pull request".to_owned()
    };
    let warning = save.warning.as_ref().map(|w| {
        rune_kit::Callout::warning()
            .description(w.clone())
            .build(k)
            .key("automations/merge/save/warning")
    });
    let mut dialog = crate::ui::confirm_dialog(
        "automations/merge/save",
        save.title.clone(),
        confirm,
        crate::ui::ConfirmTone::Primary,
    )
    .width(760.0)
    .description(format!(
        "Slice writes {} on {} again in its own layout. Comments in the file aren't kept.",
        save.path, save.branch
    ));
    if let Some(warning) = warning {
        dialog = dialog.child(warning);
    }
    if save.conflict {
        dialog = dialog.child(conflict_callout(save, k));
    }
    dialog
        .child(diff)
        .child(how_line(save, k))
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(
                    text(if save.commit {
                        "Commit message"
                    } else {
                        "Pull request title"
                    })
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg),
                )
                .child(message),
        )
        .footer_lead(lead)
        .enabled(!sending && !save.conflict && !save.message.text.trim().is_empty())
        .on_confirm(send)
        .build(
            |s| {
                let ui = ui_mut(s);
                // A write already sent can't be called back: wait for its answer.
                if ui.merge.save.as_ref().is_some_and(|x| x.sending.is_none()) {
                    ui.merge.save = None;
                }
            },
            k,
            layer,
        );
}
