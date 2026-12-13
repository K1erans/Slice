//! Tags (Route::Tags): tags in the middle list (name, short sha, age, "not pushed"),
//! the selected tag's commit, message, tagger and pushed state in the detail pane.
use rune::{El, ScrollSpec, TextEdit, Tx, col, el, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, ControlSize, Dialog, Divider, Field, IconButton, IconButtonVariant, Kit, Select, Spinner,
    TextArea, TextInput,
};

use crate::icons;
use crate::local::{self, Action};
use crate::state::*;
use crate::theme::{colors, size, ty};
use crate::ui;

/// Fake network latency of "Push tag", in seconds.
const PUSH_SECS: f64 = 1.2;

/// How many recent commits the Create tag dialog offers as targets.
const TARGETS: usize = 12;

/// View-local state for this area (embedded in `State`).
#[derive(Default)]
pub struct TagsUi {
    /// Name of the selected tag; `None` selects the first.
    pub selected: Option<String>,
    /// Tag awaiting the "Delete tag" confirmation.
    pub confirm_delete: Option<String>,
    /// Create tag dialog.
    pub create_open: bool,
    pub name: TextEdit,
    pub message: TextEdit,
    /// Target commit SHA; `None` is HEAD (`s.commits[0]`).
    pub target: Option<String>,
    pub target_open: bool,
    /// Tags being pushed and the clock time each push completes.
    pub pushing: Vec<(String, f64)>,
}

fn selected(s: &State) -> Option<usize> {
    let sel = s.tags_ui.selected.as_deref();
    s.tags.iter().position(|t| Some(t.name.as_str()) == sel).or(if s.tags.is_empty() { None } else { Some(0) })
}

fn is_pushing(s: &State, name: &str) -> bool {
    s.tags_ui.pushing.iter().any(|(n, _)| n == name)
}

/// The commit a tag points at: by SHA, else the commit that carries the tag.
fn tag_commit<'a>(s: &'a State, t: &Tag) -> Option<&'a Commit> {
    s.commits.iter().find(|c| c.sha == t.sha).or_else(|| s.commits.iter().find(|c| c.tags.contains(&t.name)))
}

fn short(sha: &str) -> &str {
    &sha[..7.min(sha.len())]
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    create_dialog(s, k, layer);
    delete_dialog(s, k, layer);
    let m = colors();
    let sel = selected(s);
    let list = col()
        .key("tags/list-pane")
        .w(size::LIST_W)
        .h_full()
        .min_h(0.0)
        .fill(m.pane)
        .border_sides([0.0, 1.0, 0.0, 0.0], m.border)
        .child(list_header(s, k))
        .child(tag_list(s, sel, k));
    let detail = match sel {
        Some(i) => detail(s, &s.tags[i], k),
        None => empty(k),
    };
    row().key("tags").grow(1.0).h_full().min_h(0.0).child(list).child(detail)
}

// ---------------------------------------------------------------------------
// Middle list

fn list_header(s: &State, k: &Kit) -> El {
    let m = colors();
    let label = match s.tags.len() {
        0 => "No tags".to_owned(),
        1 => "1 tag".to_owned(),
        n => format!("{n} tags"),
    };
    row()
        .key("tags/header")
        .w_full()
        .h(size::PANE_HEADER_H)
        .pl(16.0)
        .pr(8.0)
        .center_y()
        .border_sides([0.0, 0.0, 1.0, 0.0], m.border)
        .child(text(label).font(ty::LABEL_MEDIUM).color(m.fg).grow(1.0))
        .child(
            IconButton::new(&icons::PLUS)
                .variant(IconButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .label("Create tag")
                .on_press(open_create)
                .build(k)
                .key("tags/new"),
        )
}

fn tag_list(s: &State, sel: Option<usize>, k: &Kit) -> El {
    let rows: Vec<El> = s.tags.iter().enumerate().map(|(i, t)| tag_row(s, i, t, Some(i) == sel, k)).collect();
    ui::pages_listbox("tags/list", "Tags")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(8.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .children(rows)
}

/// Two-line row: tag icon + name (+ "Not pushed") / short sha · age.
fn tag_row(s: &State, i: usize, t: &Tag, selected: bool, k: &Kit) -> El {
    let m = colors();
    let mut top = row()
        .w_full()
        .gap(6.0)
        .center_y()
        .child(rune::icon(&icons::TAG, 12.0).color(m.fg_muted))
        .child(text(t.name.clone()).font(ty::LABEL_MONO).color(m.fg).truncate().grow(1.0));
    if is_pushing(s, &t.name) {
        top = top.child(Spinner::new().size(12.0).color(m.fg_muted).build(k));
    } else if !s.is_local() && !t.pushed {
        top = top.child(
            row()
                .key(format!("tags/tag/{i}/unpushed"))
                .gap(4.0)
                .center_y()
                .label("Not pushed")
                .child(rune::icon(&icons::ARROW_UP, 12.0).color(m.warning))
                .child(text("Not pushed").font(ty::META).color(m.fg_muted)),
        );
    }
    let bottom = row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(text(short(&t.sha).to_owned()).font(ty::META_MONO).color(m.fg_muted))
        .child(spacer())
        .child(text(t.age.clone()).font(ty::META).color(m.fg_muted));
    let name = t.name.clone();
    let row_el = col()
        .key(format!("tags/tag/{i}"))
        .label(t.name.clone())
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(2.0)
        .on_press(move |s: &mut State| s.tags_ui.selected = Some(name.clone()))
        .child(top)
        .child(bottom);
    ui::pages_list_option(row_el, k, selected)
}

// ---------------------------------------------------------------------------
// Detail

fn empty(k: &Kit) -> El {
    let m = colors();
    let action = Button::new("Create tag")
        .variant(ButtonVariant::Neutral)
        .icon(&icons::PLUS)
        .on_press(open_create)
        .build(k)
        .key("tags/empty-create");
    col().key("tags/empty-pane").grow(1.0).min_w(0.0).h_full().fill(m.bg).child(ui::empty_state(
        "tags/empty",
        ui::EmptyKind::Detail,
        &icons::TAG,
        "No tags yet",
        "Tags mark a commit, usually a release. Create one on any recent commit.",
        Some(action),
    ))
}

fn detail(s: &State, t: &Tag, k: &Kit) -> El {
    let m = colors();
    let body = col()
        .key(format!("tags/detail/{}", t.name))
        .w_full()
        .px(size::DETAIL_PX)
        .pt(size::DETAIL_PT)
        .pb(40.0)
        .gap(16.0)
        .child(header(s, t))
        .child(actions(s, t, k))
        .child(Divider::horizontal().build(k))
        .child(ui::eyebrow("Commit"))
        .child(commit_card(s, t, k))
        .child(ui::eyebrow("Message"))
        .child(if t.message.is_empty() {
            text("Lightweight tag: no message.").font(ty::BODY).color(m.fg_muted)
        } else {
            text(t.message.clone()).font(ty::BODY).color(m.fg).wrap()
        });
    col()
        .key("tags/detail")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .child(col().key("tags/detail-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec::default()).child(body))
}

fn header(s: &State, t: &Tag) -> El {
    let m = colors();
    // While pushing, only the Push button says "Pushing…"; the header keeps the fact.
    let state = if s.is_local() {
        text("Local tag").font(ty::LABEL).color(m.fg_muted)
    } else if t.pushed {
        row()
            .gap(4.0)
            .center_y()
            .child(rune::icon(&icons::CLOUD, 13.0).color(m.success))
            .child(text("On origin").font(ty::LABEL).color(m.success))
    } else {
        row()
            .gap(4.0)
            .center_y()
            .child(rune::icon(&icons::ARROW_UP, 13.0).color(m.warning))
            .child(text("Not pushed").font(ty::LABEL).color(m.warning))
    };
    let initials = tagger_initials(s, &t.tagger);
    let meta = row()
        .key("tags/detail/meta")
        .w_full()
        .gap(8.0)
        .pt(4.0)
        .center_y()
        .child(ui::avatar(&initials, 20.0, true))
        .child(text(if t.tagger.is_empty() { "Lightweight tag".into() } else { format!("Tagged by {}", t.tagger) }).font(ty::LABEL_MEDIUM).color(m.fg))
        .child(dot())
        .child(text(t.age.clone()).font(ty::LABEL).color(m.fg_muted))
        .child(dot())
        .child(state);
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .gap(10.0)
                .center_y()
                .min_w(0.0)
                .child(rune::icon(&icons::TAG, 18.0).color(m.fg_muted))
                .child(text(t.name.clone()).font(ty::TITLE_MONO).color(m.fg).truncate().shrink().min_w(0.0)),
        )
        .child(meta)
}

/// Push tag (when not on origin), Copy name, Delete. All secondary.
fn actions(s: &State, t: &Tag, k: &Kit) -> El {
    let mut r = row().w_full().gap(8.0).center_y().flex_wrap();
    if !t.pushed {
        let pushing = is_pushing(s, &t.name);
        let name = t.name.clone();
        r = r.child(
            Button::new(if pushing { "Pushing…" } else { "Push tag" })
                .icon(&icons::CLOUD_UPLOAD)
                .disabled(pushing)
                .on_press(move |s: &mut State, tx: &mut Tx| push(s, &name, tx))
                .build(k)
                .key("tags/push"),
        );
    }
    let copy = t.name.clone();
    let del = t.name.clone();
    r.child(
        Button::new("Copy name")
            .icon(&icons::COPY)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.copy(copy.clone());
                s.toast(format!("Copied {copy}"), false, tx);
            })
            .build(k)
            .key("tags/copy"),
    )
    .child(spacer())
    .child(
        Button::new("Delete…")
            .variant(ButtonVariant::Ghost)
            .icon(&icons::TRASH_2)
            .on_press(move |s: &mut State| s.tags_ui.confirm_delete = Some(del.clone()))
            .build(k)
            .key("tags/delete"),
    )
}

/// The tagged commit as a card (summary, author, sha, Show in History), or just the
/// SHA when the commit isn't in the loaded history.
fn commit_card(s: &State, t: &Tag, k: &Kit) -> El {
    let m = colors();
    let card = row()
        .key("tags/commit")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .center_y()
        .radius(size::RADIUS_LG)
        .border(1.0, m.border)
        .fill(m.surface);
    let Some(c) = tag_commit(s, t) else {
        if s.is_local() {
            return card.child(col().min_w(0.0).grow(1.0).gap(4.0)
                .child(text(t.sha.clone()).font(ty::MONO).color(m.fg).truncate().selectable(true))
                .child(text("Outside the loaded history.").font(ty::META).color(m.fg_muted)));
        }
        return card
            .child(rune::icon(&icons::GIT_COMMIT_HORIZONTAL, 16.0).color(m.fg_muted))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(t.sha.clone()).font(ty::MONO).color(m.fg).truncate())
                    .child(text("This commit isn't loaded yet. Fetch origin to bring it in.").font(ty::META).color(m.fg_muted)),
            )
            .child(
                Button::new("Fetch origin")
                    .variant(ButtonVariant::Ghost)
                    .icon(&icons::REFRESH_CW)
                    .on_press(crate::views::toolbar::fetch)
                    .build(k)
                    .key("tags/fetch"),
            );
    };
    let sha = c.sha.clone();
    card.child(ui::avatar(&c.author_initials, 24.0, true))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(c.summary.clone()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(text(format!("{} · {}", c.author, c.age)).font(ty::META).color(m.fg_muted))
                        .child(text(c.short_sha().to_owned()).font(ty::META_MONO).color(m.fg_muted)),
                ),
        )
        .child(
            Button::new("Show in History")
                .variant(ButtonVariant::Ghost)
                .on_press(move |s: &mut State| {
                    s.history_ui.search.clear();
                    s.history_ui.selected = Some(sha.clone());
                    s.navigate(Route::History);
                })
                .build(k)
                .key("tags/show-commit"),
        )
}

/// Initials for a tagger: as History shows them for that author, else the account's,
/// else the first letter.
fn tagger_initials(s: &State, tagger: &str) -> String {
    if let Some(c) = s.commits.iter().find(|c| c.author == tagger) {
        return c.author_initials.clone();
    }
    if s.account.login == tagger {
        return s.account.initials.clone();
    }
    tagger.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default()
}

/// 3pt separator dot for meta lines.
fn dot() -> El {
    el().size(3.0, 3.0).radius(1.5).fill(colors().fg_faint)
}

// ---------------------------------------------------------------------------
// Dialogs

/// "abc1234  Summary" labels of the commits a new tag can point at (HEAD first).
fn target_labels(s: &State) -> Vec<String> {
    s.commits.iter().take(TARGETS).map(|c| format!("{}  {}", c.short_sha(), c.summary)).collect()
}

/// The chosen target commit (HEAD by default).
fn target(s: &State) -> Option<&Commit> {
    let t = s.tags_ui.target.as_deref();
    s.commits.iter().find(|c| Some(c.sha.as_str()) == t).or_else(|| s.commits.first())
}

/// Why the typed tag name can't be used (`None`: it can).
fn name_error(s: &State) -> Option<String> {
    let name = s.tags_ui.name.text.trim();
    if name.is_empty() {
        None
    } else if name.chars().any(char::is_whitespace) {
        Some("Tag names can't contain spaces".into())
    } else if s.tags.iter().any(|t| t.name == name) {
        Some(format!("A tag named {name} already exists"))
    } else {
        None
    }
}

fn can_create(s: &State) -> bool {
    !s.tags_ui.name.text.trim().is_empty() && name_error(s).is_none() && target(s).is_some()
}

fn create_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let ui = &s.tags_ui;
    if !ui.create_open {
        return;
    }
    let err = name_error(s);
    let name = Field::new()
        .label("Name")
        .control(
            TextInput::new(&ui.name)
                .label("Tag name")
                .placeholder("v2.32.0")
                .width(None)
                .autofocus()
                .invalid(err.is_some())
                .on_edit(|s: &mut State| &mut s.tags_ui.name)
                .on_submit(create)
                .build(k)
                .key("tags/create/name"),
        )
        .suffix("No spaces. Usually a version, like v2.32.0.")
        .error_opt(err)
        .build(k);

    let labels = target_labels(s);
    let current = target(s).map(|c| format!("{}  {}", c.short_sha(), c.summary));
    let commit = Field::new()
        .label("Target commit")
        .control(
            Select::new("tags/create/target", &labels)
                .current(current.as_deref())
                .label("Target commit")
                .appearance(rune_kit::SelectAppearance::Field)
                .fill()
                .open(ui.target_open)
                .on_toggle(|s: &mut State| s.tags_ui.target_open = !s.tags_ui.target_open)
                .on_close(|s: &mut State| s.tags_ui.target_open = false)
                .on_choose(|s: &mut State, v: &str, _: &mut Tx| {
                    let short = v.split_whitespace().next().unwrap_or_default().to_owned();
                    s.tags_ui.target = s.commits.iter().find(|c| c.sha.starts_with(&short)).map(|c| c.sha.clone());
                    s.tags_ui.target_open = false;
                })
                .build(k, layer),
        )
        .suffix(if labels.is_empty() { "Create a commit before tagging." } else { "Defaults to HEAD, the newest commit on this branch." })
        .build(k);

    let message = Field::new()
        .label("Message")
        .control(
            TextArea::new(&ui.message)
                .label("Message")
                .placeholder("Optional. A message makes this an annotated tag.")
                .width(None)
                .rows(3)
                .on_edit(|s: &mut State| &mut s.tags_ui.message)
                .build(k)
                .key("tags/create/message"),
        )
        .build(k);

    let close = |s: &mut State| {
        s.tags_ui.create_open = false;
        s.tags_ui.target_open = false;
    };
    let footer = row()
        .gap(8.0)
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("tags/create/cancel"))
        .child({
            // Use the accent only once the tag can be created; until then a plain, disabled button.
            let b = Button::new("Create tag").on_press(create);
            if can_create(s) {
                b.variant(ButtonVariant::Contrast).build(&crate::theme::primary_kit(k))
            } else {
                b.variant(ButtonVariant::Neutral).disabled(true).build(k)
            }
            .key("tags/create/confirm")
        });
    Dialog::new("tags/create-dialog", "Create tag")
        .description(format!("Tag a commit on {}. Tags stay local until you push them.", s.branch().name))
        .width(520.0)
        .fit()
        .open(true)
        .on_close(close)
        .child(col().w_full().px(16.0).pt(4.0).pb(16.0).gap(16.0).child(name).child(commit).child(message))
        .footer(footer)
        .build(k, layer);
}

fn delete_dialog(s: &State, k: &Kit, layer: &mut Vec<El>) {
    let Some(name) = s.tags_ui.confirm_delete.clone() else { return };
    let Some(t) = s.tags.iter().find(|t| t.name == name) else { return };
    let close = |s: &mut State| s.tags_ui.confirm_delete = None;
    let footer = row()
        .gap(8.0)
        .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(close).build(k).key("tags/delete/cancel"))
        .child(
            Button::new("Delete tag")
                .variant(ButtonVariant::Danger)
                .on_press(delete)
                .build(k)
                .key("tags/delete/confirm"),
        );
    let detail = if s.is_local() {
        format!("Remove {name} from this repository? Remote tags will be preserved.")
    } else if t.pushed {
        format!("{name} will be removed from this repository. The tag on origin stays until you delete it there.")
    } else {
        format!("{name} will be removed from this repository. It was never pushed.")
    };
    Dialog::new("tags/delete-dialog", format!("Delete {name}?"))
        .description(detail)
        .width(440.0)
        .fit()
        .open(true)
        .on_close(close)
        .footer(footer)
        .build(k, layer);
}

// ---------------------------------------------------------------------------
// Actions (mock)

/// Open the Create tag dialog, fresh, targeting HEAD.
pub fn open_create(s: &mut State) {
    let ui = &mut s.tags_ui;
    ui.create_open = true;
    ui.target_open = false;
    ui.name.clear();
    ui.message.clear();
    ui.target = None;
}

/// Create the tag from the dialog (no-op while the name is invalid).
fn create(s: &mut State, tx: &mut Tx) {
    if !can_create(s) {
        return;
    }
    let Some(c) = target(s) else { return };
    let (sha, short_sha) = (c.sha.clone(), c.short_sha().to_owned());
    let name = s.tags_ui.name.text.trim().to_owned();
    if s.is_local() {
        let message = s.tags_ui.message.text.trim().to_owned();
        s.tags_ui.create_open = false;
        s.tags_ui.target_open = false;
        return local::dispatch(s, Action::Tag(name, sha, message), tx);
    }
    let tag = Tag {
        name: name.clone(),
        sha: sha.clone(),
        message: s.tags_ui.message.text.trim().to_owned(),
        tagger: s.account.login.clone(),
        age: "just now".into(),
        pushed: false,
    };
    s.tags.insert(0, tag);
    if let Some(c) = s.commits.iter_mut().find(|c| c.sha == sha) {
        c.tags.push(name.clone());
    }
    s.tags_ui.create_open = false;
    s.tags_ui.target_open = false;
    s.tags_ui.selected = Some(name.clone());
    s.toast(format!("Created tag {name} on {short_sha}"), false, tx);
}

/// Push one tag (mock): "Pushing…", completed by [`poll`].
pub fn push(s: &mut State, name: &str, tx: &mut Tx) {
    if is_pushing(s, name) || !s.tags.iter().any(|t| t.name == name && !t.pushed) {
        return;
    }
    if let Some(t) = &s.local.target {
        let Some(remote) = &t.remote else {
            return s.toast("Configure a remote before pushing tags.", true, tx);
        };
        let message = format!("Push tag {name} to {remote}?");
        return local::confirm(s, Action::PushTag(name.into()), message);
    }
    let due = tx.clock() + PUSH_SECS;
    s.tags_ui.pushing.push((name.to_owned(), due));
    tx.wake_at(due);
}

/// Complete due tag pushes. Wire into `state::poll`: `changed |= views::tags::poll(s, now, tx);`
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.is_local() { return false; }
    let (done, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut s.tags_ui.pushing).into_iter().partition(|(_, due)| now >= *due);
    s.tags_ui.pushing = waiting;
    for (name, _) in &done {
        if let Some(t) = s.tags.iter_mut().find(|t| &t.name == name) {
            t.pushed = true;
        }
        s.toast(format!("Pushed tag {name} to origin"), false, tx);
    }
    !done.is_empty()
}

/// Confirmed Delete: remove the tag and its pill on the commit.
fn delete(s: &mut State, tx: &mut Tx) {
    let Some(name) = s.tags_ui.confirm_delete.take() else { return };
    if s.is_local() {
        return local::dispatch(s, Action::DeleteTag(name), tx);
    }
    s.tags.retain(|t| t.name != name);
    s.tags_ui.pushing.retain(|(n, _)| n != &name);
    for c in &mut s.commits {
        c.tags.retain(|t| t != &name);
    }
    if s.tags_ui.selected.as_deref() == Some(name.as_str()) {
        s.tags_ui.selected = None;
    }
    s.toast(format!("Deleted tag {name}"), false, tx);
}

// ---------------------------------------------------------------------------
// Headless scenes (registered in `app::SCENES`)

/// A pushed, annotated tag selected (the `tags` scene already shows the unpushed one).
pub fn scene_selected(s: &mut State) {
    s.route = Route::Tags;
    s.tags_ui.selected = s.tags.iter().find(|t| t.pushed && !t.message.is_empty()).map(|t| t.name.clone());
}

/// Create tag dialog with a duplicate name typed (validation error shown).
pub fn scene_create_dialog(s: &mut State) {
    s.route = Route::Tags;
    open_create(s);
    s.tags_ui.name = TextEdit::new("v2.31.0");
}

/// No tags: the empty state.
pub fn scene_empty(s: &mut State) {
    s.route = Route::Tags;
    s.tags.clear();
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime, TextEdit};

    use crate::state::State;

    fn app() -> Runtime<State> {
        let mut rt = App::new(crate::spec()).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt
    }

    fn run(rt: &mut Runtime<State>, secs: f64) {
        for _ in 0..(secs * 60.0).ceil() as usize {
            rt.frame(1.0 / 60.0);
        }
    }

    #[test]
    fn create_tag_validates_and_adds() {
        let mut rt = app();
        super::scene_selected(&mut rt.state);
        run(&mut rt, 0.1);
        rt.click("tags/new");
        run(&mut rt, 0.3);
        assert!(rt.state.tags_ui.create_open);
        let n = rt.state.tags.len();

        for bad in ["v2.31.0", "release candidate", ""] {
            rt.state.tags_ui.name = TextEdit::new(bad);
            run(&mut rt, 0.1);
            rt.click("tags/create/confirm");
            run(&mut rt, 0.2);
            assert_eq!(rt.state.tags.len(), n, "{bad:?} is rejected");
        }
        assert!(super::name_error(&rt.state).is_none(), "empty name shows no error");

        rt.state.tags_ui.name = TextEdit::new("v2.33.0");
        run(&mut rt, 0.1);
        rt.click("tags/create/confirm");
        run(&mut rt, 0.2);
        let s = &rt.state;
        assert_eq!(s.tags.len(), n + 1);
        let t = &s.tags[0];
        assert_eq!(t.name, "v2.33.0");
        assert_eq!(t.sha, s.commits[0].sha, "defaults to HEAD");
        assert!(!t.pushed);
        assert!(s.commits[0].tags.contains(&"v2.33.0".to_owned()));
        assert!(!s.tags_ui.create_open);
    }

    #[test]
    fn delete_tag_after_confirmation() {
        let mut rt = app();
        super::scene_selected(&mut rt.state);
        run(&mut rt, 0.1);
        let n = rt.state.tags.len();
        rt.click("tags/delete");
        run(&mut rt, 0.3);
        rt.click("tags/delete/confirm");
        run(&mut rt, 0.3);
        assert_eq!(rt.state.tags.len(), n - 1);
    }
}
