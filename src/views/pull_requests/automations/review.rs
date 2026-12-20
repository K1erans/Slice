//! The repository's review settings on the Automations page: `.github/slice-review.yml` as the merge queue last read
//! it, and its editor. Sensitive paths, Jev skips, and each review bot's score template, tried live on the bot's
//! recent posts (AM-17). Saved as a commit or a pull request through the merge rules' save dialog, after its diff.
//!
//! Without the file shared verdicts use the built-in settings, as the merge App does, while personal rules,
//! Automations and AI review use this device's sensitive paths (the page's last section); the section says so and
//! offers to create the file. A broken file shows its line and can't be edited here until it is fixed on GitHub.

use rune::{El, TextEdit, Tx, col, row, text};
use rune_kit::{
    Button, ButtonVariant, Callout, ControlSize, IconButton, IconButtonVariant, Kit, TextArea,
    TextInput,
};
use slice_core::rules::{
    self, BotTemplate, ParseError, ReviewSettings, SETTINGS_PATH, SettingsFile,
};

use super::merge::save as save_dialog;
use super::{bots, card, section, ui, ui_mut};
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};

/// The section's state (`AutomationsUi.review`).
#[derive(Default)]
pub(super) struct ReviewUi {
    /// The settings being edited; `None` while the section only shows them.
    draft: Option<Draft>,
    /// The pull request the last save opened, until the page is left.
    opened: Option<(u32, String)>,
    /// Stands in for a field whose bot was removed (a stale handler).
    spare: TextEdit,
}

/// The editor's fields.
struct Draft {
    /// Sensitive-path globs, one per line.
    sensitive: TextEdit,
    /// Jev skip globs, one per line.
    jev: TextEdit,
    bots: Vec<BotDraft>,
    /// The repository has no file yet: saving creates it.
    creating: bool,
    /// The file's text when editing started, and its blob (`None`: there was no file). Saving replaces exactly
    /// this version, so a teammate's newer commit is never written over.
    old: String,
    blob: Option<String>,
    /// Why the last save couldn't start.
    error: Option<String>,
}

struct BotDraft {
    login: TextEdit,
    find: TextEdit,
}

/// The review settings file as the merge queue last read it.
enum Read<'a> {
    Loading,
    /// The read failed before any file was read.
    Unread(&'a str),
    Missing,
    Broken(&'a ParseError),
    Settings(&'a ReviewSettings),
}

fn read(s: &State) -> Read<'_> {
    let Some(q) = crate::merge_queue::queue(s) else {
        return Read::Loading;
    };
    match (&q.settings, &q.error) {
        (None, Some(e)) => Read::Unread(e),
        (None, None) => Read::Loading,
        (Some(SettingsFile::Missing), _) => Read::Missing,
        (Some(SettingsFile::Broken(e)), _) => Read::Broken(e),
        (Some(SettingsFile::Settings(r)), _) => Read::Settings(r),
    }
}

fn draft(s: &State) -> Option<&Draft> {
    ui(s).review.draft.as_ref()
}

fn draft_mut(s: &mut State) -> Option<&mut Draft> {
    ui_mut(s).review.draft.as_mut()
}

// ---------------------------------------------------------------------------
// Editing and saving

/// Opens the editor on the settings in force: the file's, or for a new file this device's sensitive paths.
pub(super) fn edit(s: &mut State, tx: &mut Tx) {
    let (settings, creating) = match read(s) {
        Read::Settings(settings) => (settings.clone(), false),
        Read::Missing => (crate::merge_queue::review_settings(s), true),
        _ => return,
    };
    let read = crate::merge_queue::queue(s).and_then(|q| q.settings_read.as_ref());
    let old = read.and_then(|r| r.yaml.clone()).unwrap_or_default();
    let blob = read.and_then(|r| r.blob.clone());
    let lines = |list: &[String]| TextEdit::new(list.join("\n"));
    let draft = Draft {
        sensitive: lines(&settings.sensitive),
        jev: lines(&settings.jev_skip),
        bots: settings
            .bots
            .iter()
            .map(|b| BotDraft {
                login: TextEdit::new(&b.login),
                find: TextEdit::new(&b.find),
            })
            .collect(),
        creating,
        old,
        blob,
        error: None,
    };
    ui_mut(s).review.draft = Some(draft);
    bots::want(s, tx);
}

/// Drops the editor and its edits.
pub(super) fn cancel(s: &mut State) {
    ui_mut(s).review.draft = None;
}

fn add_bot(s: &mut State) {
    if let Some(d) = draft_mut(s) {
        d.bots.push(BotDraft {
            login: TextEdit::default(),
            find: TextEdit::default(),
        });
    }
}

fn remove_bot(s: &mut State, i: usize) {
    if let Some(d) = draft_mut(s)
        && i < d.bots.len()
    {
        d.bots.remove(i);
    }
}

/// Non-empty lines, trimmed, each once.
fn globs(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !out.iter().any(|g| g == line) {
            out.push(line.to_owned());
        }
    }
    out
}

/// Why `find` can't be a bot template, in slice-core's words ("the template needs exactly one {n}"): the check the
/// settings parser runs ([`rules::bot::validate`]), so the editor never accepts a template the file refuses.
fn template_problem(find: &str) -> Option<String> {
    rules::bot::validate(find).err()
}

/// The draft as settings, or what to fix first. Blank bot rows are left out.
fn settings_of(d: &Draft) -> Result<ReviewSettings, String> {
    let mut bots: Vec<BotTemplate> = Vec::new();
    for b in &d.bots {
        let (login, find) = (b.login.text.trim(), b.find.text.trim());
        if login.is_empty() && find.is_empty() {
            continue;
        }
        if login.is_empty() {
            return Err(format!("Add the bot's login for the template “{find}”."));
        }
        if find.is_empty() {
            return Err(format!(
                "Add the text {login}'s score sits in, with {{n}} for the score."
            ));
        }
        if let Some(why) = template_problem(find) {
            return Err(format!("{login}'s template won't work: {why}."));
        }
        if bots
            .iter()
            .any(|t| t.login.trim().eq_ignore_ascii_case(login))
        {
            return Err(format!(
                "{login} is listed twice. Keep one template for it."
            ));
        }
        bots.push(BotTemplate {
            login: login.to_owned(),
            find: find.to_owned(),
        });
    }
    Ok(ReviewSettings {
        sensitive: globs(&d.sensitive.text),
        jev_skip: globs(&d.jev.text),
        bots,
    })
}

/// Opens the save dialog with the diff against the file as editing started, or says why it can't. The dialog says
/// when the file has changed since.
pub(super) fn save(s: &mut State) {
    let Some(d) = draft(s) else { return };
    let (creating, old, blob) = (d.creating, d.old.clone(), d.blob.clone());
    let checked = settings_of(d).and_then(|settings| {
        rules::settings_to_yaml(&settings)
            .map_err(|e| format!("Slice can’t write these settings: {e}."))
    });
    let result = checked.and_then(|yaml| {
        if yaml == old {
            return Err("Nothing changed in the review settings.".into());
        }
        let (title, message) = if creating {
            (
                "Add review settings to the repository",
                "Add Slice review settings",
            )
        } else {
            ("Save the review settings", "Update Slice review settings")
        };
        save_dialog::open(
            s,
            save_dialog::File {
                path: SETTINGS_PATH,
                yaml,
                old,
                blob,
            },
            title.into(),
            message.into(),
            None,
        );
        Ok(())
    });
    if let Some(d) = draft_mut(s) {
        d.error = result.err();
    }
}

/// For scenes: adds a bot row holding `login` and `find`, and a line to the sensitive paths when given.
pub(super) fn scene_change(s: &mut State, login: &str, find: &str, sensitive: Option<&str>) {
    if let Some(d) = draft_mut(s) {
        d.bots.push(BotDraft {
            login: TextEdit::new(login),
            find: TextEdit::new(find),
        });
        if let Some(glob) = sensitive {
            let text = format!("{}\n{glob}", d.sensitive.text);
            d.sensitive = TextEdit::new(text);
        }
    }
}

/// The save landed: the editor closes. A commit is read back with the queue's next read.
pub(super) fn saved(s: &mut State) {
    ui_mut(s).review.draft = None;
}

/// The save opened pull request `number`.
pub(super) fn opened(s: &mut State, number: u32, url: String) {
    ui_mut(s).review.opened = Some((number, url));
}

/// Leaving the page forgets the editor and the opened pull request notice.
pub(super) fn shown(s: &mut State) {
    let review = &mut ui_mut(s).review;
    review.draft = None;
    review.opened = None;
}

// ---------------------------------------------------------------------------
// View

fn file_url(s: &State, line: Option<usize>) -> Option<String> {
    let live = s.github.live.as_ref()?;
    let read = crate::merge_queue::queue(s).and_then(|q| q.settings_read.as_ref());
    let branch = read
        .map(|r| r.branch.clone())
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| live.repo.base.clone());
    let at = line.map_or_else(String::new, |l| format!("#L{l}"));
    Some(format!(
        "https://github.com/{}/blob/{branch}/{SETTINGS_PATH}{at}",
        live.repo.name
    ))
}

fn open_link(s: &mut State, url: &str, tx: &mut Tx) {
    if tx.open_url(url).is_err() {
        s.toast(
            "Slice couldn’t open the link. Copy it into your browser.",
            true,
            tx,
        );
    }
}

fn branch(s: &State) -> String {
    let read = crate::merge_queue::queue(s).and_then(|q| q.settings_read.as_ref());
    match (read, &s.github.live) {
        (Some(r), _) if !r.branch.is_empty() => r.branch.clone(),
        (_, Some(live)) => live.repo.base.clone(),
        _ => "main".into(),
    }
}

/// A muted line with an icon: reading, or the file missing.
fn notice_row(key: &str, icon: &'static rune::Icon, title: Option<&str>, body: String) -> El {
    let m = colors();
    let mut words = col().grow(1.0).shrink().min_w(0.0).gap(2.0);
    if let Some(title) = title {
        words = words.child(text(title).font(ty::LABEL_MEDIUM).color(m.fg));
    }
    words = words.child(
        text(body)
            .font(if title.is_some() { ty::META } else { ty::LABEL })
            .color(m.fg_muted)
            .wrap()
            .w_full(),
    );
    row()
        .key(key.to_owned())
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(12.0)
        .child(crate::ui::icon(icon, m.fg_muted).mt(2.0))
        .child(words)
}

/// One labelled row of the settings as read: what it is on the left, the values on the right.
fn shown_row(key: &str, title: &str, hint: &str, values: El) -> El {
    let m = colors();
    row()
        .key(key.to_owned())
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(16.0)
        .child(
            col()
                .w(220.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg))
                .child(text(hint).font(ty::META).color(m.fg_muted).wrap().w_full()),
        )
        .child(col().grow(1.0).shrink().min_w(0.0).gap(4.0).child(values))
}

/// Globs as one wrapped mono line, or a muted word when there are none.
fn glob_list(key: &str, list: &[String], none: &str) -> El {
    let m = colors();
    if list.is_empty() {
        return text(none.to_owned())
            .key(key.to_owned())
            .font(ty::LABEL)
            .color(m.fg_faint);
    }
    text(list.join("   "))
        .key(key.to_owned())
        .font(ty::LABEL_MONO)
        .color(m.fg)
        .wrap()
        .w_full()
}

/// The settings as read from the file.
fn settings_card(settings: &ReviewSettings) -> El {
    let m = colors();
    let bots = if settings.bots.is_empty() {
        col().child(
            text("None. A merge rule's bot score needs its bot's template here.")
                .key("automations/review/bots/none")
                .font(ty::LABEL)
                .color(m.fg_faint)
                .wrap()
                .w_full(),
        )
    } else {
        let mut c = col().w_full().gap(6.0);
        for (i, b) in settings.bots.iter().enumerate() {
            c = c.child(
                col()
                    .key(format!("automations/review/bots/{i}"))
                    .w_full()
                    .gap(0.0)
                    .child(
                        text(b.login.clone())
                            .font(ty::LABEL_MEDIUM)
                            .color(m.fg)
                            .truncate(),
                    )
                    .child(
                        text(b.find.clone())
                            .font(ty::META_MONO)
                            .color(m.fg_muted)
                            .wrap()
                            .w_full(),
                    ),
            );
        }
        c
    };
    card(vec![
        shown_row(
            "automations/review/sensitive",
            "Sensitive paths",
            "A change touching one is Full risk.",
            glob_list(
                "automations/review/sensitive/value",
                &settings.sensitive,
                "None: no path makes a change Full risk.",
            ),
        ),
        shown_row(
            "automations/review/jev",
            "Jev skips",
            "Files Jev leaves out of its reading.",
            glob_list("automations/review/jev/value", &settings.jev_skip, "None"),
        ),
        shown_row(
            "automations/review/bots",
            "Review bots",
            "Where each bot's score sits in its posts.",
            bots,
        ),
    ])
}

/// A text area for one glob list in the editor.
fn glob_area(
    key: &str,
    label: &str,
    placeholder: &str,
    edit: &TextEdit,
    field: fn(&mut Draft) -> &mut TextEdit,
    k: &Kit,
) -> El {
    TextArea::new(edit)
        .label(label.to_owned())
        .placeholder(placeholder.to_owned())
        .spellcheck(false)
        .width(None)
        .rows(3)
        .on_edit(move |s: &mut State| {
            let review = &mut ui_mut(s).review;
            match review.draft.as_mut() {
                Some(d) => field(d),
                None => &mut review.spare,
            }
        })
        .build(k)
        .key(key.to_owned())
}

/// The heading over one part of the editor.
fn field_head(title: &str, hint: &str) -> El {
    let m = colors();
    col()
        .w_full()
        .gap(0.0)
        .child(text(title).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(text(hint).font(ty::META).color(m.fg_muted).wrap().w_full())
}

/// Bot `i`'s login or template field.
fn bot_field(i: usize, find: bool) -> impl Fn(&mut State) -> &mut TextEdit + Clone + 'static {
    move |s: &mut State| {
        let review = &mut ui_mut(s).review;
        match review.draft.as_mut().and_then(|d| d.bots.get_mut(i)) {
            Some(b) if find => &mut b.find,
            Some(b) => &mut b.login,
            None => &mut review.spare,
        }
    }
}

fn prefix(label: &str) -> El {
    text(label.to_owned())
        .font(ty::LABEL)
        .color(colors().fg_muted)
}

/// One bot's login, template and live test.
fn bot_row(s: &State, i: usize, b: &BotDraft, k: &Kit) -> El {
    let m = colors();
    let key = format!("automations/review/edit/bot/{i}");
    let login = TextInput::new(&b.login)
        .label("Bot login")
        .placeholder("greptile-apps[bot]")
        .spellcheck(false)
        .width(None)
        .leading(prefix("Bot"))
        .on_edit(bot_field(i, false))
        .build(k)
        .key(format!("{key}/login"));
    let find = TextInput::new(&b.find)
        .label("Template")
        .placeholder("Confidence score: {n}/5")
        .spellcheck(false)
        .width(None)
        .leading(prefix("Find"))
        .on_edit(bot_field(i, true))
        .build(k)
        .key(format!("{key}/find"));
    let remove = IconButton::new(&icons::X)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label("Remove this bot")
        .on_press(move |s: &mut State| remove_bot(s, i))
        .build(k)
        .key(format!("{key}/remove"));
    col()
        .key(key.clone())
        .w_full()
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(size::RADIUS_MD)
        .fill(m.bg)
        .border(1.0, m.border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(col().w(240.0).shrink().min_w(0.0).child(login))
                .child(col().grow(1.0).shrink().min_w(0.0).child(find))
                .child(remove),
        )
        .child(live_test(s, &key, b))
}

/// The template tried on the bot's posts on each recent pull request, as merge rules read them: the score in its
/// newest post the template matches ("#142: 4"), or "#137: no match" when none does.
fn live_test(s: &State, key: &str, b: &BotDraft) -> El {
    let m = colors();
    let key = format!("{key}/test");
    let bots = &ui(s).bots;
    let (from, find) = (b.login.text.trim(), b.find.text.trim());
    let says = |message: String| {
        text(message)
            .key(format!("{key}/note"))
            .font(ty::META)
            .color(m.fg_muted)
            .wrap()
            .w_full()
    };
    let c = col().key(key.clone()).w_full().gap(4.0);
    if bots.loading() {
        return c.child(says(format!(
            "Reading bot posts on the last {} pull requests…",
            bots::RECENT
        )));
    }
    if let Some(e) = &bots.error {
        return c.child(
            text(format!("Couldn't read recent bot posts: {e}"))
                .key(format!("{key}/note"))
                .font(ty::META)
                .color(m.danger)
                .wrap()
                .w_full(),
        );
    }
    if bots.posts.is_none() {
        return c.child(says(
            "The template is tried on recent posts once they're read.".into(),
        ));
    }
    if from.is_empty() {
        let known: Vec<String> = bots.logins().into_iter().map(|(l, _)| l).take(3).collect();
        return c.child(says(if known.is_empty() {
            "Type the bot's login to try the template on its recent posts.".into()
        } else {
            format!(
                "Type the bot's login to try the template on its recent posts. Bots here lately: {}.",
                known.join(", ")
            )
        }));
    }
    if !bots.logins().iter().any(|(l, _)| l.eq_ignore_ascii_case(from)) {
        return c.child(says(format!(
            "{from} hasn't posted on the last {} pull requests. The template still works once it does.",
            bots::RECENT
        )));
    }
    if find.is_empty() {
        return c.child(says(
            "Type the text around the score, with {n} where it goes, to try it on these posts."
                .into(),
        ));
    }
    if let Some(why) = template_problem(find) {
        return c.child(says(format!("The template won't work: {why}.")));
    }
    let mut c = c.child(
        text(format!("What merge rules read from {from}'s recent posts"))
            .font(ty::META)
            .color(m.fg_muted),
    );
    for (pr, found) in bots.scores(from, find) {
        let (icon, color, line) = match found {
            Some(n) => (&icons::CIRCLE_CHECK, m.success, format!("#{pr}: {n}")),
            None => (&icons::MINUS, m.fg_faint, format!("#{pr}: no match")),
        };
        c = c.child(
            row()
                .gap(6.0)
                .center_y()
                .child(rune::icon(icon, 14.0).color(color))
                .child(
                    text(line)
                        .key(format!("{key}/{pr}"))
                        .font(ty::LABEL)
                        .color(if found.is_some() { m.fg } else { m.fg_muted }),
                ),
        );
    }
    c
}

/// The editor in place of the settings card.
fn editor_card(s: &State, d: &Draft, k: &Kit) -> El {
    let m = colors();
    let mut bots = col().w_full().gap(8.0).child(field_head(
        "Review bots",
        "Where each bot's score sits in its posts. Put {n} where the score goes; markdown, spacing and case don't \
         matter. Merge rules read a bot's score with its template.",
    ));
    for (i, b) in d.bots.iter().enumerate() {
        bots = bots.child(bot_row(s, i, b, k));
    }
    bots = bots.child(
        row().w_full().child(
            Button::new("Add bot")
                .icon(&icons::PLUS)
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(add_bot)
                .build(k)
                .key("automations/review/edit/add-bot"),
        ),
    );
    let lead = match &d.error {
        Some(e) => text(e.clone())
            .key("automations/review/edit/error")
            .font(ty::LABEL)
            .color(m.danger)
            .wrap()
            .grow(1.0)
            .shrink()
            .min_w(0.0),
        None => text(format!(
            "Saving shows the change to {SETTINGS_PATH} first, then commits it or opens a pull request."
        ))
        .font(ty::META)
        .color(m.fg_muted)
        .wrap()
        .grow(1.0)
        .shrink()
        .min_w(0.0),
    };
    let footer = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(lead)
        .child(
            Button::new("Cancel")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(cancel)
                .build(k)
                .key("automations/review/edit/cancel"),
        )
        .child(
            crate::ui::primary_when_actionable(
                Button::new(if d.creating {
                    "Create file…"
                } else {
                    "Save…"
                })
                .control_size(ControlSize::Small)
                .on_press(save),
                true,
                k,
            )
            .key("automations/review/edit/save"),
        );
    let body = col()
        .key("automations/review/edit")
        .w_full()
        .px(16.0)
        .py(16.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(field_head(
                    "Sensitive paths",
                    "One glob per line. A pull request that changes a match is Full risk.",
                ))
                .child(glob_area(
                    "automations/review/edit/sensitive",
                    "Sensitive paths",
                    "**/auth/**",
                    &d.sensitive,
                    |d| &mut d.sensitive,
                    k,
                )),
        )
        .child(
            col()
                .w_full()
                .gap(8.0)
                .child(field_head(
                    "Jev skips",
                    "One glob per line. Jev leaves matching files out, so a vendored binary doesn't block it.",
                ))
                .child(glob_area(
                    "automations/review/edit/jev",
                    "Jev skips",
                    "vendor/**",
                    &d.jev,
                    |d| &mut d.jev,
                    k,
                )),
        )
        .child(bots)
        .child(footer);
    card(vec![body])
}

/// What sits above the card: a broken file, a read that failed, a pull request a save opened.
fn notices(s: &State, k: &Kit) -> Vec<El> {
    let mut out = Vec::new();
    match read(s) {
        Read::Broken(e) => {
            let url = file_url(s, Some(e.line));
            let open = Button::new("Open the file on GitHub")
                .icon(&icons::EXTERNAL_LINK)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    if let Some(url) = &url {
                        open_link(s, url, tx);
                    }
                })
                .build(k)
                .key("automations/review/broken/open");
            out.push(
                Callout::danger()
                    .title(format!("Slice can’t read {SETTINGS_PATH}"))
                    .description(format!(
                        "Line {}: {}. Every pull request a shared rule covers is blocked until the file is fixed on \
                         GitHub, and Slice can’t edit it until then. Meanwhile Automations and the review tools use \
                         Slice’s built-in sensitive paths.",
                        e.line, e.message
                    ))
                    .action(open)
                    .build(k)
                    .key("automations/review/broken"),
            );
        }
        Read::Unread(e) => out.push(
            Callout::warning()
                .title("Slice couldn’t read the review settings")
                .description(e.to_owned())
                .build(k)
                .key("automations/review/unread"),
        ),
        _ => {}
    }
    if let Some((n, url)) = &ui(s).review.opened {
        let url = url.clone();
        let open = Button::new(format!("Open #{n}"))
            .icon(&icons::EXTERNAL_LINK)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(move |s: &mut State, tx: &mut Tx| open_link(s, &url, tx))
            .build(k)
            .key("automations/review/opened/open");
        out.push(
            Callout::neutral()
                .icon(&icons::GIT_PULL_REQUEST)
                .title(format!("Your change is in pull request #{n}"))
                .description("The review settings change once it merges.")
                .action(open)
                .on_close(|s: &mut State| ui_mut(s).review.opened = None)
                .build(k)
                .key("automations/review/opened"),
        );
    }
    out
}

/// The Review settings section.
pub(super) fn section_view(s: &State, k: &Kit) -> El {
    let editing = draft(s);
    let trailing = match (read(s), editing) {
        (Read::Settings(_), None) => Some(
            Button::new("Edit")
                .icon(&icons::PENCIL)
                .variant(ButtonVariant::Neutral)
                .on_press(edit)
                .build(k)
                .key("automations/review/edit-button"),
        ),
        (Read::Missing, None) => Some(
            Button::new("Create the file")
                .icon(&icons::FILE_PLUS)
                .variant(ButtonVariant::Neutral)
                .on_press(edit)
                .build(k)
                .key("automations/review/create"),
        ),
        _ => None,
    };
    let body = match (read(s), editing) {
        (Read::Settings(_) | Read::Missing, Some(d)) => Some(editor_card(s, d, k)),
        (Read::Settings(settings), None) => Some(settings_card(settings)),
        (Read::Missing, None) => Some(card(vec![notice_row(
            "automations/review/missing",
            &icons::FILE,
            Some("This repository has no review settings file yet"),
            format!(
                "Until {SETTINGS_PATH} is on {}, shared rules and the merge App use Slice’s built-in sensitive \
                 paths, and your personal rules, Automations and AI review use this device’s, set at the bottom of \
                 this page. With the file, everyone reads the same settings.",
                branch(s)
            ),
        )])),
        (Read::Loading, _) => Some(card(vec![notice_row(
            "automations/review/loading",
            &icons::HISTORY,
            None,
            format!("Reading the review settings from {}…", branch(s)),
        )])),
        // The callout says it all.
        (Read::Broken(_) | Read::Unread(_), _) => None,
    };
    let content = col()
        .w_full()
        .gap(10.0)
        .children(notices(s, k))
        .children(body);
    section(
        "automations/review",
        "Review settings",
        &format!(
            "How reviewers read this repository: which paths are sensitive, which files Jev skips and where each \
             review bot's score sits. Saved in {SETTINGS_PATH}, so the merge App and your team use them too."
        ),
        trailing,
        content,
    )
}
