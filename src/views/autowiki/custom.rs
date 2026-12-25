//! AutoWiki custom setup screens (WK-20 to WK-23): custom questions & sections, standing instructions,
//! project notes, Questions for you, copying a setup from another repository, and reviewing/sharing
//! `.github/slice-wiki.yml`.

use std::collections::BTreeMap;

use rune::{El, ScrollSpec, TextEdit, Tx, col, row, spacer, text};
use rune_kit::{
    Button, ButtonVariant, Callout, Checkbox, ControlSize, IconButton, IconButtonVariant, Kit,
    SegmentedControl, TextInput,
};
use slice_core::wiki::setup::{
    self, DEFAULTS, DefaultPage, Note, PageSuggestion, Setup, WIKI_SETUP_PATH,
};
use slice_core::wiki::{GROUPS, OpenQuestion, PageId, QuestionState};

use super::report::card;
use super::{Confirm, Mode, is_narrow, signed, updates};
use crate::autowiki::custom::{self, RepoSetup};
use crate::autowiki::first::First;
use crate::autowiki::now;
use crate::github::RulesRead;
use crate::icons;
use crate::state::State;
use crate::theme::{colors, size, ty};
use crate::ui;

const CONTENT_W: f32 = 760.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CustomTab {
    #[default]
    Questions,
    Instructions,
    Notes,
    Share,
}

#[derive(Default)]
pub struct CustomUi {
    pub tab: CustomTab,
    pub question: TextEdit,
    pub section: TextEdit,
    pub page_title: TextEdit,
    /// When true and a suggestion (or explicit choice) names an existing page, attach there instead of creating a page.
    pub attach_existing: bool,
    pub picked_page: Option<PageId>,
    pub add_error: Option<String>,
    pub instruction: TextEdit,
    pub note: TextEdit,
    /// Inline answer fields for waiting "Questions for you".
    pub answers: BTreeMap<PageId, TextEdit>,
    /// Share dialog toggle: project notes are excluded unless ticked.
    pub include_notes: bool,
    pub share_error: Option<String>,
    pub show_repo_yaml: bool,
    /// Sample sibling setups for scenes/tests.
    pub sample_other_setups: Option<Vec<(String, Setup)>>,
}

/// Opens the AutoWiki setup screen on `tab`.
pub fn open(s: &mut State, tab: CustomTab) {
    s.autowiki_ui.custom.tab = tab;
    s.autowiki_ui.custom.add_error = None;
    s.autowiki_ui.custom.share_error = None;
    s.autowiki_ui.mode = Mode::Setup;
}

/// Leaves the setup screen, returning to the outline if one is open, else to reading the wiki.
pub fn close(s: &mut State) {
    if matches!(s.autowiki.first, First::Planned(_)) {
        s.autowiki_ui.mode = Mode::Run;
    } else {
        s.autowiki_ui.mode = Mode::Read;
    }
}

/// Count of waiting "Questions for you".
pub fn waiting_count(s: &State) -> usize {
    s.autowiki
        .updates
        .questions
        .iter()
        .filter(|q| q.waiting())
        .count()
}

// ---------------------------------------------------------------------------
// Questions for you card (shared between Setup and Updates)

/// Waiting "Questions for you" card; `None` when none are waiting.
pub fn waiting_card(s: &State, k: &Kit) -> Option<El> {
    let waiting: Vec<&OpenQuestion> = s
        .autowiki
        .updates
        .questions
        .iter()
        .filter(|q| q.waiting())
        .collect();
    if waiting.is_empty() {
        return None;
    }
    let m = colors();
    let narrow = is_narrow(s);
    let rows: Vec<El> = waiting
        .into_iter()
        .map(|q| {
            let id = q.id;
            let draft = s
                .autowiki_ui
                .custom
                .answers
                .get(&id)
                .cloned()
                .unwrap_or_default();
            let has_text = !draft.text.trim().is_empty();
            let input = TextInput::new(&draft)
                .label("Answer")
                .placeholder("Your answer becomes a project note…")
                .width(None)
                .on_edit(move |s: &mut State| s.autowiki_ui.custom.answers.entry(id).or_default())
                .on_submit(move |s: &mut State, tx: &mut Tx| submit_answer(s, id, tx))
                .build(k)
                .key(format!("autowiki/custom/ask-input/{id}"));
            let save = Button::new("Save as note")
                .control_size(ControlSize::Small)
                .disabled(!has_text)
                .on_press(move |s: &mut State, tx: &mut Tx| submit_answer(s, id, tx))
                .build(k)
                .key(format!("autowiki/custom/ask-save/{id}"));
            let skip = Button::new("Skip")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .help("Drop this question for good. It won't come back.")
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.autowiki_ui.custom.answers.remove(&id);
                    custom::skip_question(s, id, tx);
                })
                .build(k)
                .key(format!("autowiki/custom/ask-skip/{id}"));
            let mut meta = row().gap(6.0).items_center();
            if let Some(pr) = q.pr {
                meta = meta
                    .child(rune::icon(&icons::GIT_PULL_REQUEST, 12.0).color(m.fg_muted))
                    .child(
                        text(format!("#{pr}"))
                            .font(ty::LABEL_MONO)
                            .color(m.fg_muted),
                    );
            }
            if let Some(page) = q.page.and_then(|pid| s.autowiki.page(pid)) {
                meta = meta.child(
                    text(page.title().to_owned())
                        .font(ty::META)
                        .color(m.fg_muted)
                        .truncate(),
                );
            }
            let controls = if narrow {
                col()
                    .w_full()
                    .gap(8.0)
                    .child(input.w_full())
                    .child(row().gap(8.0).child(save).child(skip))
            } else {
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(input.grow(1.0).shrink().min_w(0.0))
                    .child(save)
                    .child(skip)
            };
            let mut item = col()
                .key(format!("autowiki/custom/ask/{id}"))
                .w_full()
                .px(14.0)
                .py(12.0)
                .gap(8.0);
            if q.pr.is_some() || q.page.is_some() {
                item = item.child(meta);
            }
            item.child(
                text(q.question.clone())
                    .font(ty::LABEL_MEDIUM)
                    .color(m.fg)
                    .wrap()
                    .selectable(true),
            )
            .child(controls)
        })
        .collect();
    Some(
        col()
            .key("autowiki/custom/asking")
            .w_full()
            .gap(10.0)
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(ui::eyebrow("Questions for you"))
                    .children(ui::count_chip(rows.len())),
            )
            .child(card("autowiki/custom/asking/card", rows)),
    )
}

fn submit_answer(s: &mut State, id: PageId, tx: &mut Tx) {
    let answer = s
        .autowiki_ui
        .custom
        .answers
        .get(&id)
        .map(|e| e.text.clone())
        .unwrap_or_default();
    let by = signed(s).name;
    if custom::answer_question(s, id, &answer, &by, tx) {
        s.autowiki_ui.custom.answers.remove(&id);
    }
}

// ---------------------------------------------------------------------------
// Main Setup screen

pub fn view(s: &State, k: &Kit, _layer: &mut Vec<El>) -> El {
    let m = colors();
    let narrow = is_narrow(s);
    let back_label = if matches!(s.autowiki.first, First::Planned(_)) {
        "Back to outline"
    } else {
        "Back to the wiki"
    };
    let back = Button::new(back_label)
        .icon(&icons::BOOK_TEXT)
        .on_press(close)
        .build(k)
        .key("autowiki/custom/close");
    let heading = col()
        .gap(6.0)
        .child(
            text("AutoWiki setup")
                .font(ty::H1)
                .color(m.fg)
                .role("heading"),
        )
        .child(
            text("Questions AutoWiki answers, standing instructions, project notes, and sharing across repositories.")
                .font(ty::BODY)
                .color(m.fg_muted)
                .wrap(),
        );
    let head = if narrow {
        col()
            .gap(12.0)
            .child(heading.w_full())
            .child(row().child(back))
    } else {
        row()
            .gap(24.0)
            .items_start()
            .child(heading.grow(1.0).shrink().min_w(0.0))
            .child(back)
    };

    let tab_index = match s.autowiki_ui.custom.tab {
        CustomTab::Questions => 0,
        CustomTab::Instructions => 1,
        CustomTab::Notes => 2,
        CustomTab::Share => 3,
    };
    let tabs = if narrow {
        let items = [
            (CustomTab::Questions, "Questions"),
            (CustomTab::Instructions, "Instructions"),
            (CustomTab::Notes, "Notes"),
            (CustomTab::Share, "Share"),
        ];
        row()
            .key("autowiki/custom/tabs")
            .w_full()
            .gap(4.0)
            .flex_wrap()
            .children(items.into_iter().enumerate().map(|(i, (tab, label))| {
                let active = s.autowiki_ui.custom.tab == tab;
                Button::new(label)
                    .variant(if active {
                        ButtonVariant::Neutral
                    } else {
                        ButtonVariant::Ghost
                    })
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| {
                        s.autowiki_ui.custom.tab = tab;
                    })
                    .build(k)
                    .key(format!("autowiki/custom/tab/{i}"))
            }))
    } else {
        SegmentedControl::new(
            &["Questions", "Instructions", "Notes", "Share"],
            Some(tab_index),
        )
        .label("Setup section")
        .as_tabs()
        .width(None)
        .on_pick(|s: &mut State, i: usize, _: &mut Tx| {
            s.autowiki_ui.custom.tab = match i {
                0 => CustomTab::Questions,
                1 => CustomTab::Instructions,
                2 => CustomTab::Notes,
                _ => CustomTab::Share,
            };
        })
        .build(k)
        .key("autowiki/custom/tabs")
    };

    let tab_body = match s.autowiki_ui.custom.tab {
        CustomTab::Questions => questions_tab(s, k),
        CustomTab::Instructions => instructions_tab(s, k),
        CustomTab::Notes => notes_tab(s, k),
        CustomTab::Share => share_tab(s, k),
    };

    let mut content = col()
        .w_full()
        .max_w(CONTENT_W)
        .gap(20.0)
        .child(head.w_full());
    if let Some(banner) = repo_setup_banner(s, k) {
        content = content.child(banner);
    }
    content = content.child(tabs).child(tab_body);

    col()
        .key("autowiki/custom")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .child(
            col()
                .w_full()
                .px(size::DETAIL_PX)
                .pt(size::DETAIL_PT)
                .pb(48.0)
                .child(content),
        )
}

// ---------------------------------------------------------------------------
// Untrusted repository setup review banner

fn repo_setup_banner(s: &State, k: &Kit) -> Option<El> {
    let m = colors();
    match &s.autowiki.repo_setup {
        RepoSetup::Pending {
            read,
            setup,
            changed,
            ..
        } => {
            let title = if *changed {
                format!("{WIKI_SETUP_PATH} changed on {}", read.branch)
            } else {
                format!("Review {WIKI_SETUP_PATH} from {}", read.branch)
            };
            let device = &s.autowiki.updates.device_setup;
            let eff = setup::effective(device, Some(setup));
            let capped = eff.limits != setup.limits;
            let mut summary = format!(
                "{}, {}, {}. \
                 A repository setup comes from the repository, so review it before use.",
                count_word(setup.groups.len(), "custom section", "custom sections"),
                count_word(setup.instructions.len(), "instruction", "instructions"),
                count_word(setup.notes.len(), "project note", "project notes"),
            );
            if capped {
                summary.push_str(&format!(
                    " Its limits are capped at your device limits ({} pages/update, {} updates/day).",
                    eff.limits.pages_per_update, eff.limits.updates_per_day
                ));
            }
            let approve = Button::new("Use repository setup")
                .icon(&icons::CHECK)
                .on_press(custom::approve_repo_setup);
            let keep = Button::new("Keep my device setup")
                .variant(ButtonVariant::Neutral)
                .on_press(custom::dismiss_repo_setup)
                .build(k)
                .key("autowiki/custom/repo/dismiss");
            let toggle = Button::new(if s.autowiki_ui.custom.show_repo_yaml {
                "Hide file"
            } else {
                "Inspect file"
            })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| {
                s.autowiki_ui.custom.show_repo_yaml = !s.autowiki_ui.custom.show_repo_yaml;
            })
            .build(k)
            .key("autowiki/custom/repo/inspect");
            let mut actions = row().gap(8.0).flex_wrap().items_center();
            actions = actions
                .child(
                    ui::primary_when_actionable(approve, true, k)
                        .key("autowiki/custom/repo/approve"),
                )
                .child(keep)
                .child(toggle);
            let mut box_col = col()
                .key("autowiki/custom/repo/pending")
                .w_full()
                .px(14.0)
                .py(14.0)
                .gap(10.0)
                .radius(size::RADIUS_LG)
                .border(1.0, m.warning)
                .fill(m.surface)
                .child(text(title).font(ty::LABEL_SEMIBOLD).color(m.fg).wrap())
                .child(text(summary).font(ty::LABEL).color(m.fg_muted).wrap());
            if s.autowiki_ui.custom.show_repo_yaml
                && let Some(yaml) = &read.yaml
            {
                box_col = box_col.child(
                    col()
                        .w_full()
                        .max_h(180.0)
                        .px(10.0)
                        .py(10.0)
                        .radius(size::RADIUS_MD)
                        .fill(m.pane)
                        .border(1.0, m.border)
                        .scroll(ScrollSpec::default())
                        .child(
                            text(yaml.clone())
                                .font(ty::META_MONO)
                                .color(m.fg)
                                .wrap()
                                .selectable(true),
                        ),
                );
            }
            Some(box_col.child(actions))
        }
        RepoSetup::Approved { read, setup, .. } => {
            let toggle = Button::new(if s.autowiki_ui.custom.show_repo_yaml {
                "Hide file"
            } else {
                "Inspect file"
            })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(|s: &mut State| {
                s.autowiki_ui.custom.show_repo_yaml = !s.autowiki_ui.custom.show_repo_yaml;
            })
            .build(k)
            .key("autowiki/custom/repo/inspect-approved");
            let keep = Button::new("Switch back to my device setup")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(custom::dismiss_repo_setup)
                .build(k)
                .key("autowiki/custom/repo/switch-device");
            let summary = format!(
                "{}, {}, {}. Update limits stay capped at your device's limits, and your device notes stay active.",
                count_word(setup.groups.len(), "custom section", "custom sections"),
                count_word(setup.instructions.len(), "instruction", "instructions"),
                count_word(setup.notes.len(), "project note", "project notes"),
            );
            let mut box_col = col()
                .key("autowiki/custom/repo/approved")
                .w_full()
                .px(14.0)
                .py(12.0)
                .gap(8.0)
                .radius(size::RADIUS_LG)
                .border(1.0, m.border)
                .fill(m.surface)
                .child(
                    text(format!("Using {WIKI_SETUP_PATH} from {}", read.branch))
                        .font(ty::LABEL_SEMIBOLD)
                        .color(m.fg)
                        .wrap(),
                )
                .child(text(summary).font(ty::LABEL).color(m.fg_muted).wrap());
            if s.autowiki_ui.custom.show_repo_yaml
                && let Some(yaml) = &read.yaml
            {
                box_col = box_col.child(
                    col()
                        .w_full()
                        .max_h(180.0)
                        .px(10.0)
                        .py(10.0)
                        .radius(size::RADIUS_MD)
                        .fill(m.pane)
                        .border(1.0, m.border)
                        .scroll(ScrollSpec::default())
                        .child(
                            text(yaml.clone())
                                .font(ty::META_MONO)
                                .color(m.fg)
                                .wrap()
                                .selectable(true),
                        ),
                );
            }
            Some(
                box_col.child(
                    row()
                        .gap(8.0)
                        .flex_wrap()
                        .items_center()
                        .child(keep)
                        .child(toggle),
                ),
            )
        }
        RepoSetup::Broken { why, .. } => Some(
            Callout::danger()
                .title(format!("{WIKI_SETUP_PATH} can't be read"))
                .description(format!(
                    "{why}. Using this device's setup until the file is fixed."
                ))
                .build(k)
                .key("autowiki/custom/repo/broken"),
        ),
        RepoSetup::Unread
        | RepoSetup::Missing
        | RepoSetup::Dismissed { .. }
        | RepoSetup::Error(_) => None,
    }
}

// ---------------------------------------------------------------------------
// Tab 1: Questions & sections

fn questions_tab(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui_state = &s.autowiki_ui.custom;
    let narrow = is_narrow(s);
    let q_text = ui_state.question.text.trim();
    let suggestion = (!q_text.is_empty()).then(|| setup::suggest_page(q_text, &s.autowiki.pages));
    let suggested_existing = match &suggestion {
        Some(PageSuggestion::Existing(id)) => s.autowiki.page(*id),
        _ => None,
    };
    let suggested_new = match &suggestion {
        Some(PageSuggestion::New { title, group }) => Some((title.clone(), group.clone())),
        _ => None,
    };

    let q_input = TextInput::new(&ui_state.question)
        .label("New question")
        .placeholder("e.g. What prevents an unsafe PR from merging?")
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.custom.question)
        .on_submit(submit_custom_question)
        .build(k)
        .key("autowiki/custom/question-input");

    let hint_text = match (suggested_existing, &suggested_new) {
        (Some(page), _) => format!("Suggested page: {} ({})", page.title(), page.group),
        (None, Some((title, group))) => format!("Suggested new page: {title} (under {group})"),
        _ => "Leave page title blank to use the suggestion, or pick a section and title.".into(),
    };

    let attach_toggle = suggested_existing.map(|page| {
        let label = format!("Add to existing page “{}”", page.title());
        Checkbox::new(ui_state.attach_existing)
            .label(label)
            .on_toggle(|s: &mut State| {
                s.autowiki_ui.custom.attach_existing = !s.autowiki_ui.custom.attach_existing;
            })
            .build(k)
            .key("autowiki/custom/attach-existing")
    });

    let section_input = TextInput::new(&ui_state.section)
        .label("Section")
        .placeholder("Section (e.g. Safety)")
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.custom.section)
        .build(k)
        .key("autowiki/custom/section-input");
    let title_input = TextInput::new(&ui_state.page_title)
        .label("Page title")
        .placeholder("Page title (optional)")
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.custom.page_title)
        .build(k)
        .key("autowiki/custom/title-input");

    let place_fields = if narrow {
        col()
            .w_full()
            .gap(8.0)
            .child(section_input.w_full())
            .child(title_input.w_full())
    } else {
        row()
            .w_full()
            .gap(8.0)
            .child(section_input.grow(1.0).shrink().min_w(0.0))
            .child(title_input.grow(1.0).shrink().min_w(0.0))
    };

    let can_add = !q_text.is_empty();
    let add_btn = Button::new("Add question")
        .icon(&icons::PLUS)
        .disabled(!can_add)
        .on_press(submit_custom_question)
        .build(k)
        .key("autowiki/custom/add-question");

    let mut composer = col()
        .key("autowiki/custom/composer")
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .child(text("Add a question").font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(q_input.w_full())
        .child(text(hint_text).font(ty::META).color(m.fg_muted).wrap());
    if let Some(toggle) = attach_toggle {
        composer = composer.child(toggle);
    }
    if !(ui_state.attach_existing && suggested_existing.is_some()) {
        composer = composer.child(place_fields);
    }
    if let Some(err) = &ui_state.add_error {
        composer = composer.child(text(err.clone()).font(ty::LABEL).color(m.danger).wrap());
    }
    composer = composer.child(row().child(add_btn));

    let active_repo = matches!(s.autowiki.repo_setup, RepoSetup::Approved { .. });
    let setup = if active_repo {
        &s.autowiki.updates.setup
    } else {
        &s.autowiki.updates.device_setup
    };
    let mut custom_rows: Vec<El> = Vec::new();
    if active_repo {
        custom_rows.push(
            text(format!(
                "Active custom questions from {WIKI_SETUP_PATH} (switch back to your device setup above to edit on this device):"
            ))
            .key("autowiki/custom/sections-repo-note")
            .font(ty::META)
            .color(m.fg_muted)
            .wrap()
            .px(14.0)
            .py(10.0),
        );
    }
    for group in &setup.groups {
        for page in &group.pages {
            for (qi, question) in page.questions.iter().enumerate() {
                let mut item = row()
                    .key(format!("autowiki/custom/q-row/{}/{qi}", page.title))
                    .w_full()
                    .px(14.0)
                    .py(10.0)
                    .gap(10.0)
                    .items_start()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(
                                text(question.clone())
                                    .font(ty::LABEL_MEDIUM)
                                    .color(m.fg)
                                    .wrap(),
                            )
                            .child(
                                text(format!("{} · {}", group.name, page.title))
                                    .font(ty::META)
                                    .color(m.fg_muted)
                                    .wrap(),
                            ),
                    );
                if !active_repo {
                    let t = page.title.clone();
                    let q = question.clone();
                    let remove = IconButton::new(&icons::X)
                        .label(format!("Remove question: {question}"))
                        .variant(IconButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            custom::remove_custom_question(s, &t, &q, tx);
                        })
                        .build(k)
                        .key(format!("autowiki/custom/remove-q/{}/{qi}", page.title));
                    item = item.child(remove);
                }
                custom_rows.push(item);
            }
        }
    }
    if custom_rows.is_empty() {
        custom_rows.push(
            text("No custom questions yet. Add one above to create a custom section or extend an existing page.")
                .key("autowiki/custom/sections-empty")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .px(14.0)
                .py(12.0),
        );
    }

    let default_rows: Vec<El> = DEFAULTS
        .iter()
        .map(|d| default_row(d, !setup.off.contains(&d.id), narrow, k))
        .collect();

    let mut out = col().w_full().gap(20.0);
    if let Some(ask) = waiting_card(s, k) {
        out = out.child(ask);
    }
    out.child(card("autowiki/custom/composer-card", [composer]))
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(ui::eyebrow("Your sections and questions"))
                .child(card("autowiki/custom/sections-card", custom_rows)),
        )
        .child(
            col()
                .w_full()
                .gap(10.0)
                .child(ui::eyebrow("Default questions"))
                .child(card("autowiki/custom/defaults-card", default_rows)),
        )
}

fn count_word(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("{n} {one}")
    } else {
        format!("{n} {many}")
    }
}

fn default_row(d: &DefaultPage, on: bool, narrow: bool, k: &Kit) -> El {
    let m = colors();
    let id = d.id;
    let title = d.title.unwrap_or("One page per main feature");
    let check = Checkbox::new(on)
        .label(title)
        .on_toggle_tx(move |s: &mut State, tx: &mut Tx| {
            custom::toggle_default(s, id, tx);
        })
        .build(k)
        .key(format!("autowiki/custom/default/{title}"));
    let desc = text(d.questions.join(" "))
        .font(ty::META)
        .color(m.fg_muted)
        .wrap();
    if narrow {
        col()
            .w_full()
            .px(14.0)
            .py(8.0)
            .gap(4.0)
            .child(check)
            .child(desc.pl(24.0))
    } else {
        row()
            .w_full()
            .px(14.0)
            .py(8.0)
            .gap(10.0)
            .items_start()
            .child(check)
            .child(col().grow(1.0).shrink().min_w(0.0).pt(2.0).child(desc))
    }
}

fn submit_custom_question(s: &mut State, tx: &mut Tx) {
    let q = s.autowiki_ui.custom.question.text.trim().to_owned();
    if q.is_empty() {
        return;
    }
    let suggestion = setup::suggest_page(&q, &s.autowiki.pages);
    let existing_page = if s.autowiki_ui.custom.attach_existing {
        match suggestion {
            PageSuggestion::Existing(id) => Some(id),
            _ => s.autowiki_ui.custom.picked_page,
        }
    } else {
        None
    };
    let (default_title, default_group) = match suggestion {
        PageSuggestion::New { title, group } => (title, group),
        PageSuggestion::Existing(id) if existing_page.is_some() => s
            .autowiki
            .page(id)
            .map(|p| (p.title().to_owned(), p.group.clone()))
            .unwrap_or_else(|| ("Custom page".into(), GROUPS[1].into())),
        PageSuggestion::Existing(_) => match setup::suggest_page(&q, &[]) {
            PageSuggestion::New { title, group } => (title, group),
            PageSuggestion::Existing(_) => ("Custom page".into(), GROUPS[1].into()),
        },
    };
    let section = {
        let typed = s.autowiki_ui.custom.section.text.trim();
        if typed.is_empty() {
            default_group
        } else {
            typed.to_owned()
        }
    };
    let title = {
        let typed = s.autowiki_ui.custom.page_title.text.trim();
        if typed.is_empty() {
            default_title
        } else {
            typed.to_owned()
        }
    };
    let by = signed(s);
    match custom::add_custom_question(s, &section, &title, &q, existing_page, by, tx) {
        Ok(()) => {
            s.autowiki_ui.custom.question.clear();
            s.autowiki_ui.custom.page_title.clear();
            s.autowiki_ui.custom.add_error = None;
        }
        Err(err) => {
            s.autowiki_ui.custom.add_error = Some(err);
        }
    }
}

// ---------------------------------------------------------------------------
// Tab 2: Standing instructions

fn instructions_tab(s: &State, k: &Kit) -> El {
    let m = colors();
    let narrow = is_narrow(s);
    let ui_state = &s.autowiki_ui.custom;
    let can_add = !ui_state.instruction.text.trim().is_empty();
    let input = TextInput::new(&ui_state.instruction)
        .label("Standing instruction")
        .placeholder("e.g. Write for developers who don't know Rust.")
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.custom.instruction)
        .on_submit(submit_instruction)
        .build(k)
        .key("autowiki/custom/instruction-input");
    let add = Button::new("Add instruction")
        .icon(&icons::PLUS)
        .disabled(!can_add)
        .on_press(submit_instruction)
        .build(k)
        .key("autowiki/custom/add-instruction");
    let add_row = if narrow {
        col()
            .w_full()
            .gap(8.0)
            .child(input.w_full())
            .child(row().child(add))
    } else {
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(input.grow(1.0).shrink().min_w(0.0))
            .child(add)
    };
    let composer = col()
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .child(
            text("Standing instructions")
                .font(ty::LABEL_SEMIBOLD)
                .color(m.fg),
        )
        .child(
            text("Shape tone, audience and focus for every page. Instructions never turn off source or reason checks, and never overwrite pages you edited.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
        .child(add_row);

    let active_repo = matches!(s.autowiki.repo_setup, RepoSetup::Approved { .. });
    let list = &s.autowiki.updates.device_setup.instructions;
    let mut rows: Vec<El> = Vec::new();
    if active_repo {
        rows.push(
            text(format!(
                "Active instructions from {WIKI_SETUP_PATH} (switch back to your device setup above to use your own list):"
            ))
            .key("autowiki/custom/instructions-repo-note")
            .font(ty::META)
            .color(m.fg_muted)
            .wrap()
            .px(14.0)
            .py(10.0),
        );
        for (i, item) in s.autowiki.updates.setup.instructions.iter().enumerate() {
            rows.push(
                text(item.clone())
                    .key(format!("autowiki/custom/repo-instruction/{i}"))
                    .font(ty::LABEL)
                    .color(m.fg)
                    .wrap()
                    .selectable(true)
                    .px(14.0)
                    .py(10.0),
            );
        }
        if s.autowiki.updates.setup.instructions.is_empty() {
            rows.push(
                text(format!("{WIKI_SETUP_PATH} sets no standing instructions."))
                    .key("autowiki/custom/repo-instruction-empty")
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .px(14.0)
                    .py(10.0),
            );
        }
    } else {
        rows.extend(list.iter().enumerate().map(|(i, item)| {
            let remove = IconButton::new(&icons::X)
                .label(format!("Remove instruction: {item}"))
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    custom::remove_instruction(s, i, tx);
                })
                .build(k)
                .key(format!("autowiki/custom/remove-instruction/{i}"));
            row()
                .key(format!("autowiki/custom/instruction-row/{i}"))
                .w_full()
                .px(14.0)
                .py(10.0)
                .gap(10.0)
                .items_center()
                .child(
                    text(item.clone())
                        .font(ty::LABEL)
                        .color(m.fg)
                        .wrap()
                        .selectable(true)
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(remove)
        }));
        if rows.is_empty() {
            rows.push(
                text("No standing instructions yet.")
                    .key("autowiki/custom/instructions-empty")
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .px(14.0)
                    .py(12.0),
            );
        }
    }

    let can_rewrite = !s.autowiki.pages.is_empty() && updates::cannot_start(s).is_none();
    let rewrite = Button::new("Rewrite with new instructions")
        .icon(&icons::REFRESH_CW)
        .disabled(!can_rewrite)
        .help("Changing instructions applies to new text. Press this to rewrite existing pages with them.")
        .on_press(|s: &mut State| {
            s.autowiki_ui.confirm = Some(Confirm::Rebuild);
        })
        .build(k)
        .key("autowiki/custom/rewrite");

    let rewrite_note = text(
        "New text follows your instructions right away. Existing pages stay as they are until rewritten.",
    )
    .font(ty::META)
    .color(m.fg_muted)
    .wrap();
    let rewrite_bar = if narrow {
        col()
            .w_full()
            .gap(8.0)
            .child(row().child(rewrite))
            .child(rewrite_note)
    } else {
        row()
            .w_full()
            .gap(12.0)
            .items_center()
            .child(rewrite)
            .child(rewrite_note.grow(1.0).shrink().min_w(0.0))
    };

    col()
        .w_full()
        .gap(20.0)
        .child(card("autowiki/custom/instructions-add", [composer]))
        .child(card("autowiki/custom/instructions-list", rows))
        .child(rewrite_bar)
}

fn submit_instruction(s: &mut State, tx: &mut Tx) {
    let text = s.autowiki_ui.custom.instruction.text.clone();
    if custom::add_instruction(s, &text, tx) {
        s.autowiki_ui.custom.instruction.clear();
    }
}

// ---------------------------------------------------------------------------
// Tab 3: Project notes

fn notes_tab(s: &State, k: &Kit) -> El {
    let m = colors();
    let narrow = is_narrow(s);
    let ui_state = &s.autowiki_ui.custom;
    let can_add = !ui_state.note.text.trim().is_empty();
    let input = TextInput::new(&ui_state.note)
        .label("Project note")
        .placeholder("e.g. Slice is for developers who review changes made by AI agents.")
        .width(None)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.custom.note)
        .on_submit(submit_note)
        .build(k)
        .key("autowiki/custom/note-input");
    let add = Button::new("Add note")
        .icon(&icons::PLUS)
        .disabled(!can_add)
        .on_press(submit_note)
        .build(k)
        .key("autowiki/custom/add-note");
    let add_row = if narrow {
        col()
            .w_full()
            .gap(8.0)
            .child(input.w_full())
            .child(row().child(add))
    } else {
        row()
            .w_full()
            .gap(8.0)
            .items_center()
            .child(input.grow(1.0).shrink().min_w(0.0))
            .child(add)
    };
    let composer = col()
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .child(text("Project notes").font(ty::LABEL_SEMIBOLD).color(m.fg))
        .child(
            text("Hold what the code can't say: who the product is for or why a decision was made. Notes count as sources, and AutoWiki asks you if a merge contradicts one.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
        .child(add_row);

    let device_notes = &s.autowiki.updates.device_setup.notes;
    let effective_notes = &s.autowiki.updates.setup.notes;
    let mut rows: Vec<El> = Vec::new();
    for (ei, note) in effective_notes.iter().enumerate() {
        let device_idx = device_notes
            .iter()
            .position(|d| d.text.trim() == note.text.trim());
        let meta = if device_idx.is_some() {
            format!("Note from {}, {}", note.by, note.on)
        } else {
            format!(
                "Note from {}, {} · from {WIKI_SETUP_PATH}",
                note.by, note.on
            )
        };
        let mut line = row()
            .key(format!("autowiki/custom/note-row/{ei}"))
            .w_full()
            .px(14.0)
            .py(10.0)
            .gap(10.0)
            .items_start()
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(note.text.clone())
                            .font(ty::LABEL)
                            .color(m.fg)
                            .wrap()
                            .selectable(true),
                    )
                    .child(text(meta).font(ty::META).color(m.fg_muted)),
            );
        if let Some(i) = device_idx {
            let remove = IconButton::new(&icons::X)
                .label("Remove project note")
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    custom::remove_note(s, i, tx);
                })
                .build(k)
                .key(format!("autowiki/custom/remove-note/{i}"));
            line = line.child(remove);
        }
        rows.push(line);
    }
    if rows.is_empty() {
        rows.push(
            text("No project notes yet.")
                .key("autowiki/custom/notes-empty")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .px(14.0)
                .py(12.0),
        );
    }

    col()
        .w_full()
        .gap(20.0)
        .child(card("autowiki/custom/notes-add", [composer]))
        .child(card("autowiki/custom/notes-list", rows))
}

fn submit_note(s: &mut State, tx: &mut Tx) {
    let text = s.autowiki_ui.custom.note.text.clone();
    let by = signed(s).name;
    if custom::add_note(s, &text, &by, tx) {
        s.autowiki_ui.custom.note.clear();
    }
}

// ---------------------------------------------------------------------------
// Tab 4: Copy & share setup

fn share_tab(s: &State, k: &Kit) -> El {
    let m = colors();
    let ui_state = &s.autowiki_ui.custom;
    let others = ui_state
        .sample_other_setups
        .clone()
        .unwrap_or_else(|| custom::other_setups(s));

    let mut copy_rows: Vec<El> = vec![
        col()
            .w_full()
            .px(14.0)
            .py(14.0)
            .gap(4.0)
            .child(
                text("Copy setup from another repository")
                    .font(ty::LABEL_SEMIBOLD)
                    .color(m.fg),
            )
            .child(
                text("Brings over custom questions, instructions and update settings. Project notes stay behind because they belong to one repository.")
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap(),
            ),
    ];
    if others.is_empty() {
        copy_rows.push(
            text("No other repositories on this computer have a saved AutoWiki setup yet.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .px(14.0)
                .py(12.0),
        );
    } else {
        for (i, (label, setup)) in others.into_iter().enumerate() {
            let name = label.clone();
            let chosen = setup.clone();
            let summary = format!(
                "{} · {}",
                count_word(setup.groups.len(), "section", "sections"),
                count_word(setup.instructions.len(), "instruction", "instructions"),
            );
            let btn = Button::new("Copy setup")
                .icon(&icons::COPY)
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    custom::copy_setup_from(s, &chosen, &name, tx);
                })
                .build(k)
                .key(format!("autowiki/custom/copy/{i}"));
            copy_rows.push(
                row()
                    .w_full()
                    .px(14.0)
                    .py(10.0)
                    .gap(10.0)
                    .items_center()
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .gap(2.0)
                            .child(text(label).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                            .child(text(summary).font(ty::META).color(m.fg_muted)),
                    )
                    .child(btn),
            );
        }
    }

    let include_notes = Checkbox::new(ui_state.include_notes)
        .label("Include project notes")
        .on_toggle(|s: &mut State| {
            s.autowiki_ui.custom.include_notes = !s.autowiki_ui.custom.include_notes;
        })
        .build(k)
        .key("autowiki/custom/share-notes");
    let share_btn = Button::new("Share with the repository")
        .icon(&icons::GIT_PULL_REQUEST)
        .on_press(|s: &mut State, tx: &mut Tx| {
            let include = s.autowiki_ui.custom.include_notes;
            match custom::share_setup(s, include, tx) {
                Ok(()) => s.autowiki_ui.custom.share_error = None,
                Err(why) => s.autowiki_ui.custom.share_error = Some(why),
            }
        })
        .build(k)
        .key("autowiki/custom/share-btn");

    let mut share_card = col()
        .w_full()
        .px(14.0)
        .py(14.0)
        .gap(10.0)
        .child(
            text(format!("Share with the repository ({WIKI_SETUP_PATH})"))
                .font(ty::LABEL_SEMIBOLD)
                .color(m.fg)
                .wrap(),
        )
        .child(
            text("Saves this setup to the default branch through a previewed commit or pull request. Teammates review it before Slice uses it, and it can never raise limits above a person's device limits.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        )
        .child(include_notes)
        .child(row().gap(8.0).items_center().child(share_btn));
    if let Some(err) = &ui_state.share_error {
        share_card = share_card.child(text(err.clone()).font(ty::LABEL).color(m.danger).wrap());
    }
    if let Some((number, url)) = &s.autowiki_ui.shared_pr {
        let open_url = url.clone();
        share_card = share_card.child(
            row()
                .gap(6.0)
                .items_center()
                .child(
                    text(format!("Shared in pull request #{number}"))
                        .font(ty::LABEL)
                        .color(m.fg_muted),
                )
                .child(spacer())
                .child(
                    Button::new("Open on GitHub")
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            if tx.open_url(&open_url).is_err() {
                                s.toast("Couldn't open the browser.", true, tx);
                            }
                        })
                        .build(k)
                        .key("autowiki/custom/shared-pr"),
                ),
        );
    }

    col()
        .w_full()
        .gap(20.0)
        .child(card("autowiki/custom/copy-card", copy_rows))
        .child(card("autowiki/custom/share-card", [share_card]))
}

// ---------------------------------------------------------------------------
// Scenes (for snaps & every_scene_fits)

fn sample_setup() -> Setup {
    let mut s = Setup::default();
    let _ = setup::add_question(
        &mut s,
        "Safety",
        "Merging safely",
        "What prevents an unsafe PR from merging?",
    );
    let _ = setup::add_question(
        &mut s,
        "Safety",
        "Merging safely",
        "What happens when the rules file can't be read?",
    );
    setup::add_instruction(&mut s, "Write for developers who don't know Rust.");
    setup::add_instruction(&mut s, "Use British English.");
    setup::add_note(
        &mut s,
        Note {
            text: "Slice is for developers who review changes made by AI agents.".into(),
            by: "kk".into(),
            on: "2026-12-23".into(),
        },
    );
    s
}

fn scene_base(s: &mut State, tab: CustomTab) {
    updates::scene_list(s);
    let setup = sample_setup();
    s.autowiki.updates.device_setup = setup.clone();
    s.autowiki.updates.setup = setup;
    open(s, tab);
}

pub fn scene_questions(s: &mut State) {
    scene_base(s, CustomTab::Questions);
    s.autowiki_ui.custom.question = TextEdit::new("How does Guided review pick chapters?");
}

pub fn scene_instructions(s: &mut State) {
    scene_base(s, CustomTab::Instructions);
}

pub fn scene_notes(s: &mut State) {
    scene_base(s, CustomTab::Notes);
}

pub fn scene_asking(s: &mut State) {
    scene_base(s, CustomTab::Questions);
    let at = now();
    s.autowiki.updates.questions = vec![
        OpenQuestion {
            id: PageId(901),
            pr: Some(1524),
            question: "PR #1524 raised the ledger timeout to 8 seconds without saying why. Do you know?"
                .into(),
            page: Some(crate::mock_autowiki::updates::GETTING_STARTED),
            at: at - 600,
            state: QuestionState::Waiting,
        },
        OpenQuestion {
            id: PageId(902),
            pr: Some(1529),
            question: "PR #1529 added a fallback queue. Does this replace the project note about single-queue ordering?"
                .into(),
            page: None,
            at: at - 120,
            state: QuestionState::Waiting,
        },
    ];
    let mut repo = sample_setup();
    repo.limits.pages_per_update = 20;
    let yaml = setup::to_yaml(&repo).unwrap();
    let hash = setup::hash(&yaml);
    s.autowiki.repo_setup = RepoSetup::Pending {
        read: RulesRead {
            branch: "main".into(),
            yaml: Some(yaml),
            blob: Some("abc123".into()),
        },
        setup: repo,
        hash,
        changed: false,
    };
}
