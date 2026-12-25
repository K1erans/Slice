//! How a wiki is kept current: when it updates, what may be saved without asking, its limits, and pausing it. The same
//! choice of when stands in the outline of a first wiki.

use rune::{El, Tx, col, row, text};
use rune_kit::{Kit, NumberField, NumberFieldState, Select, SelectAppearance, Switch};
use slice_core::wiki::setup::{ManagedPages, Updates as When};

use super::super::report::card;
use crate::autowiki::update::{self, Settings};
use crate::state::State;
use crate::theme::{colors, ty};
use crate::ui;

/// The choice of when, in the outline and here.
const WHEN: &str = "autowiki/when";
const MANAGED: &str = "autowiki/updates/managed";

const WHENS: [(When, &str); 4] = [
    (When::AfterMerges, "After merges"),
    (When::Daily, "Daily"),
    (When::Weekly, "Weekly"),
    (When::Manual, "Only when I ask"),
];
const SAVES: [(ManagedPages, &str); 2] = [
    (ManagedPages::Save, "Save automatically"),
    (ManagedPages::Ask, "Ask me first"),
];

/// The controls' own state.
#[derive(Default)]
pub struct Edit {
    open: Option<&'static str>,
    pages: NumberFieldState,
    day: NumberFieldState,
}

/// Has the number fields show the device's limits (the upper bound on this device), unless one is being typed in.
pub fn sync(s: &mut State) {
    let limits = s.autowiki.updates.device_setup.limits;
    let edit = &mut s.autowiki_ui.updates.settings;
    for (field, is) in [
        (&mut edit.pages, limits.pages_per_update),
        (&mut edit.day, limits.updates_per_day),
    ] {
        if !field.edit().focused && field.value() != Some(f64::from(is)) {
            *field = NumberFieldState::new(Some(f64::from(is)));
        }
    }
}

fn change(s: &mut State, tx: &mut Tx, change: impl FnOnce(&mut Settings)) {
    let base = Settings::of(&s.autowiki.updates.device_setup);
    let mut settings = base;
    change(&mut settings);
    if settings != base {
        update::set(s, settings, tx);
    }
}

fn select<T: Copy + PartialEq + 'static>(
    s: &State,
    (key, label, width): (&'static str, &str, f32),
    choices: &'static [(T, &'static str)],
    is: T,
    pick: fn(&mut Settings, T),
    (k, layer): (&Kit, &mut Vec<El>),
) -> El {
    let names: Vec<&str> = choices.iter().map(|(_, name)| *name).collect();
    let current = choices.iter().find(|(value, _)| *value == is);
    fn open(s: &mut State) -> &mut Option<&'static str> {
        &mut s.autowiki_ui.updates.settings.open
    }
    Select::new(key, &names)
        .current(current.map(|(_, name)| *name))
        .label(label)
        .appearance(SelectAppearance::Field)
        .width(width)
        .open(s.autowiki_ui.updates.settings.open == Some(key))
        .on_toggle(move |s: &mut State| {
            let open = open(s);
            *open = if *open == Some(key) { None } else { Some(key) };
        })
        .on_close(|s: &mut State| *open(s) = None)
        .on_choose(move |s: &mut State, name: &str, tx: &mut Tx| {
            *open(s) = None;
            if let Some((value, _)) = choices.iter().find(|(_, n)| *n == name) {
                change(s, tx, |settings| pick(settings, *value));
            }
        })
        .build(k, layer)
}

/// When the wiki updates.
pub fn when(s: &State, width: f32, k: &Kit, layer: &mut Vec<El>) -> El {
    let is = s.autowiki.updates.settings.when;
    let pick = |settings: &mut Settings, when| settings.when = when;
    select(
        s,
        (WHEN, "When to update", width),
        &WHENS,
        is,
        pick,
        (k, layer),
    )
}

fn label(words: &str) -> El {
    text(words.to_owned())
        .font(ty::LABEL_MEDIUM)
        .color(colors().fg)
        .wrap()
}

/// A setting over its control.
fn stacked(words: &str, control: El) -> El {
    col()
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(8.0)
        .child(label(words))
        .child(control)
}

/// A setting beside its control.
fn beside(words: &str, control: El) -> El {
    row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .items_center()
        .child(label(words).grow(1.0).shrink().min_w(0.0))
        .child(control)
}

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let m = colors();
    let u = &s.autowiki.updates;
    let edit = &s.autowiki_ui.updates.settings;
    let width = 234.0;
    let managed = select(
        s,
        (MANAGED, "Pages AutoWiki manages", width),
        &SAVES,
        u.settings.managed,
        |settings, managed| settings.managed = managed,
        (k, layer),
    );
    let number = |state: &NumberFieldState, words: &str, max: f64| {
        NumberField::new(state)
            .label(words)
            .range(1.0..=max)
            .step(1.0)
            .integer()
            .allow_empty(false)
            .stepper(true)
            .width(Some(84.0))
    };
    let pages = number(&edit.pages, "Pages per update", 40.0)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.updates.settings.pages)
        .on_commit_tx(|s: &mut State, n: Option<f64>, tx: &mut Tx| {
            let Some(n) = n else { return };
            change(s, tx, |settings| {
                settings.limits.pages_per_update = n as u32
            });
        })
        .build(k)
        .key("autowiki/updates/pages");
    let day = number(&edit.day, "Updates per day", 24.0)
        .on_edit(|s: &mut State| &mut s.autowiki_ui.updates.settings.day)
        .on_commit_tx(|s: &mut State, n: Option<f64>, tx: &mut Tx| {
            let Some(n) = n else { return };
            change(s, tx, |settings| settings.limits.updates_per_day = n as u32);
        })
        .build(k)
        .key("autowiki/updates/day");
    let paused = u.processed.as_ref().is_some_and(|done| done.paused);
    let pause = Switch::new(paused)
        .label("Pause automatic updates")
        .hide_label()
        .on_toggle_tx(move |s: &mut State, tx: &mut Tx| update::pause(s, !paused, tx))
        .build(k)
        .key("autowiki/updates/pause");
    let yours = col()
        .key("autowiki/updates/yours")
        .w_full()
        .px(14.0)
        .py(12.0)
        .gap(2.0)
        .child(label("Pages a person edited"))
        .child(
            text("AutoWiki always asks first.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap(),
        );
    let mut items = Vec::new();
    if matches!(
        s.autowiki.repo_setup,
        crate::autowiki::custom::RepoSetup::Approved { .. }
    ) {
        items.push(
            text("Schedule and managed pages come from .github/slice-wiki.yml. Your limits below still cap updates.")
                .key("autowiki/updates/repo-note")
                .font(ty::META)
                .color(m.fg_muted)
                .wrap()
                .px(14.0)
                .py(10.0),
        );
    }
    items.extend([
        stacked("When to update", when(s, width, k, layer)),
        stacked("Pages AutoWiki manages", managed),
        yours,
        beside("Ask me above this many pages", pages),
        beside("Automatic updates a day", day),
        beside("Pause automatic updates", pause),
    ]);
    col()
        .key("autowiki/updates/settings")
        .w_full()
        .gap(10.0)
        .child(ui::eyebrow("Settings"))
        .child(card("autowiki/updates/settings/card", items))
}
