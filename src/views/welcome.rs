//! Welcome / first run (`Route::Welcome`, `signed_in == false`): the Mila mark,
//! a mock GitHub device-code sign-in, then choosing a repository (or cloning /
//! adding one through the Add repository dialog). See docs/GUIDED_REVIEW.md
//! "Other pages".
//!
//! `poll` finishes the fake "Waiting for GitHub…" step and drives the Add
//! repository progress; the lead wires it into `state::poll`.

use rune::{Color, El, Icon, ScrollSpec, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, Callout, ControlSize, CopyButton, CopyButtonState, Kit, Spinner};

use crate::icons;
use crate::state::*;
use crate::theme::{self, mila, size, ty};
use crate::ui;
use crate::views::add_repo::{self, AddTab};

/// The mock device code.
pub const DEVICE_CODE: &str = "MILA-4F2K";
/// How long GitHub "takes" to approve.
const APPROVE_SECS: f64 = 2.0;
/// Width of the welcome column.
const COLUMN_W: f32 = 440.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Step {
    /// Sign in or continue locally.
    #[default]
    Start,
    /// The device code is showing.
    Code,
    /// The browser is open; GitHub approves at `due`.
    Waiting { due: f64 },
    /// Signed in (or local only): pick a repository.
    Choose,
    /// The device code expired (or GitHub said no) before sign-in finished.
    Failed,
}

/// View-local state (embedded in `State`).
#[derive(Default)]
pub struct WelcomeUi {
    pub step: Step,
    /// Chose "Continue without signing in".
    pub local_only: bool,
    /// "Copy code" confirmation.
    pub copy: CopyButtonState,
}

// ---------------------------------------------------------------------------
// Actions

/// "Sign in to GitHub": show the device code.
pub fn start_sign_in(s: &mut State) {
    s.welcome_ui.step = Step::Code;
}

/// "Open github.com/login/device": wait for the (mock) approval.
pub fn open_device_page(s: &mut State, tx: &mut Tx) {
    let due = tx.clock() + APPROVE_SECS;
    s.welcome_ui.step = Step::Waiting { due };
    tx.wake_at(due);
}

fn continue_locally(s: &mut State) {
    s.welcome_ui.local_only = true;
    s.welcome_ui.step = Step::Choose;
}

fn back_to_start(s: &mut State) {
    s.welcome_ui = WelcomeUi::default();
}

/// Onboarding done: show the app on the active repository.
pub fn finish(s: &mut State, tx: &mut Tx) {
    s.signed_in = true;
    s.route = Route::Changes;
    let name = s.repo().full_name();
    s.toast(format!("Welcome to Mila. Opened {name}"), false, tx);
}

fn choose_repo(s: &mut State, i: usize, tx: &mut Tx) {
    if i < s.repos.len() {
        s.active_repo = i;
        finish(s, tx);
    }
}

/// Sign out (Settings → Account): back to the Welcome page.
pub fn sign_out(s: &mut State, tx: &mut Tx) {
    s.signed_in = false;
    s.welcome_ui = WelcomeUi::default();
    s.route = Route::Welcome;
    s.toast(format!("Signed out of {}", s.account.host), false, tx);
}

// Wired into `state::poll` by the lead; allowed until then.
/// `AppSpec::poll` part for this area (wire into `state::poll`): completes the
/// mock GitHub approval and drives the Add repository dialog's fake progress.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = add_repo::poll(s, now, tx);
    changed |= s.welcome_ui.copy.poll(now);
    if let Step::Waiting { due } = s.welcome_ui.step {
        if now >= due {
            s.welcome_ui.step = Step::Choose;
            s.welcome_ui.local_only = false;
            let msg = format!("Signed in to {} as {}", s.account.host, s.account.login);
            s.toast(msg, false, tx);
            changed = true;
        } else {
            tx.wake_at(due);
        }
    }
    changed
}

// ---------------------------------------------------------------------------
// View

pub fn view(s: &State, k: &Kit, layer: &mut Vec<El>) -> El {
    let _ = layer;
    let m = mila();
    let ui = &s.welcome_ui;
    let card = match ui.step {
        Step::Start => start_card(k),
        Step::Code => code_card(s, k, false),
        Step::Waiting { .. } => code_card(s, k, true),
        Step::Choose => choose_card(s, k),
        Step::Failed => failed_card(k),
    };
    // Uneven rhythm: the mark sits close to the hero, the stepper breathes, the card follows.
    let column = col()
        .key("welcome/column")
        .w(COLUMN_W)
        .items_center()
        .child(mark(64.0))
        .child(
            col()
                .w_full()
                .pt(16.0)
                .gap(8.0)
                .items_center()
                .child(text("Welcome to Mila").font(ty::DISPLAY).color(m.fg))
                .child(
                    text("A git client that walks you through every change, chapter by chapter: the heart of it first, then its effects, then the glue.")
                        .font(ty::BODY)
                        .color(m.fg_muted)
                        .wrap()
                        .align(rune::Align::Center)
                        .w_full(),
                ),
        )
        .child(row().pt(32.0).child(steps(ui)))
        .child(col().w_full().pt(16.0).gap(16.0).items_center().child(card).children(footer(s, k)));
    // Centred in the window (a little above the middle), scrolling when the window is short.
    col()
        .key("welcome")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(m.bg)
        .scroll(ScrollSpec::default())
        .child(col().w_full().grow(1.0).pt(32.0).pb(96.0).center().child(column))
}

/// The Mila logo.
pub fn mark(d: f32) -> El {
    crate::ui::logo(d).key("welcome/mark")
}

/// "1 Sign in — 2 Choose a repository".
fn steps(ui: &WelcomeUi) -> El {
    let m = mila();
    let choosing = ui.step == Step::Choose;
    let dot = |n: &str, active: bool, done: bool| {
        let (fill, fg) = if active {
            (m.fg, m.bg)
        } else if done {
            (m.success, m.bg)
        } else {
            (m.muted, m.fg_muted)
        };
        let inner: El = if done {
            rune::icon(&icons::CHECK, 12.0).color(fg)
        } else {
            text(n.to_owned()).font(rune::tok::TextStyle::new(11.0, 600.0)).color(fg)
        };
        row().size(20.0, 20.0).radius(10.0).fill(fill).center().child(inner)
    };
    let label = |t: &str, active: bool| {
        text(t.to_owned()).font(if active { ty::LABEL_MEDIUM } else { ty::LABEL }).color(if active { m.fg } else { m.fg_muted })
    };
    let first = if ui.local_only { "Sign in (skipped)" } else { "Sign in to GitHub" };
    row()
        .key("welcome/steps")
        .gap(12.0)
        .center_y()
        .child(dot("1", !choosing, choosing && !ui.local_only))
        .child(label(first, !choosing))
        .child(row().w(32.0).h(1.0).fill(m.border_strong))
        .child(dot("2", choosing, false))
        .child(label("Choose a repository", choosing))
}

fn card(key: &str) -> El {
    let m = mila();
    col().key(key.to_owned()).w_full().padding(24.0).gap(16.0).radius(size::RADIUS_LG).fill(m.surface).border(1.0, m.border)
}

fn start_card(k: &Kit) -> El {
    let m = mila();
    card("welcome/start")
        .items_center()
        .child(
            text("Sign in to see your pull requests, review requests and repositories on GitHub.")
                .font(ty::LABEL)
                .color(m.fg_muted)
                .wrap()
                .align(rune::Align::Center)
                .w_full(),
        )
        .child(
            Button::new("Sign in to GitHub")
                .variant(ButtonVariant::Contrast)
                .icon(&icons::LOG_IN)
                .control_size(ControlSize::Large)
                .on_press(start_sign_in)
                .build(&theme::cherry_kit(k))
                .key("welcome/sign-in")
                .w_full(),
        )
}

fn code_card(s: &State, k: &Kit, waiting: bool) -> El {
    let m = mila();
    let code = row()
        .key("welcome/code")
        .w_full()
        .h(64.0)
        .radius(size::RADIUS_MD)
        .fill(m.bg)
        .border(1.0, m.border_strong)
        .center()
        .child(
            text(DEVICE_CODE)
                .font(rune::tok::TextStyle::new(28.0, 500.0).lh(36.0).family(rune::tok::Family::Mono).tracking(3.0))
                .color(m.fg),
        );
    let copy = CopyButton::new(DEVICE_CODE)
        .show_label(true)
        .label("Copy code")
        .copied_label("Copied")
        .bind(&s.welcome_ui.copy, |s: &mut State| &mut s.welcome_ui.copy)
        .build(k)
        .key("welcome/copy-code");
    let cancel = Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(back_to_start).build(k).key("welcome/cancel");

    // One action row in both steps; only its right end changes: the cherry button while
    // GitHub is waiting on you, a spinner once it's GitHub's turn.
    let lead: El = if waiting {
        row()
            .key("welcome/waiting-row")
            .gap(8.0)
            .center_y()
            .child(Spinner::new().size(16.0).color(m.fg_muted).build(k))
            .child(text("Waiting for GitHub…").font(ty::LABEL_MEDIUM).color(m.fg))
    } else {
        Button::new("Open GitHub")
            .variant(ButtonVariant::Contrast)
            .icon(&icons::EXTERNAL_LINK)
            .on_press(open_device_page)
            .build(&theme::cherry_kit(k))
            .key("welcome/open-device")
    };
    let actions = row().w_full().gap(8.0).center_y().child(cancel).child(rune::spacer()).child(copy).child(lead);

    card(if waiting { "welcome/waiting" } else { "welcome/device-code" })
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("Enter this code on GitHub").font(ty::ROW_TITLE).color(m.fg))
                .child(
                    text(if waiting {
                        "Approve Mila in your browser. This page continues by itself."
                    } else {
                        "Open github.com/login/device and enter it there to connect Mila to your account. Mila never sees your password."
                    })
                    .font(ty::LABEL)
                    .color(m.fg_muted)
                    .wrap()
                    .w_full(),
                ),
        )
        .child(code)
        .child(actions)
}

/// Sign-in didn't finish: say why, and offer the one way forward.
fn failed_card(k: &Kit) -> El {
    card("welcome/failed")
        .child(
            Callout::warning()
                .title("Sign-in didn't finish")
                .description(format!(
                    "The code {DEVICE_CODE} expired before GitHub approved it. Codes last 15 minutes. Get a new code and try again."
                ))
                .build(k)
                .key("welcome/failed-callout"),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(Button::new("Cancel").variant(ButtonVariant::Ghost).on_press(back_to_start).build(k).key("welcome/failed-cancel"))
                .child(rune::spacer())
                .child(
                    Button::new("Get a new code")
                        .variant(ButtonVariant::Contrast)
                        .icon(&icons::REFRESH_CW)
                        .on_press(start_sign_in)
                        .build(&theme::cherry_kit(k))
                        .key("welcome/new-code"),
                ),
        )
}

fn choose_card(s: &State, k: &Kit) -> El {
    let m = mila();
    let a = &s.account;
    let who: El = if s.welcome_ui.local_only {
        row()
            .gap(8.0)
            .center_y()
            .child(ui::icon(&icons::FOLDER, m.fg_muted))
            .child(text("Not signed in · local repositories only").font(ty::LABEL).color(m.fg_muted))
    } else {
        row()
            .gap(8.0)
            .center_y()
            .child(ui::avatar(&a.initials, 20.0, true))
            .child(text(format!("Signed in as {} on {}", a.login, a.host)).font(ty::LABEL).color(m.fg_muted))
            .child(ui::icon(&icons::CIRCLE_CHECK, m.success))
    };

    let mut list = col().key("welcome/repos").w_full().role("list").gap(2.0);
    for (i, r) in s.repos.iter().enumerate() {
        list = list.child(
            pick_row(k, &format!("welcome/repo/{i}"), ui::avatar(&r.initial(), 24.0, false), &r.full_name(), Some(&r.host))
                .on_press(move |s: &mut State, tx: &mut Tx| choose_repo(s, i, tx)),
        );
    }
    let actions = col()
        .w_full()
        .gap(2.0)
        .pt(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], m.border)
        .child(
            pick_row(k, "welcome/clone", tile(&icons::CLOUD_DOWNLOAD), "Clone a repository", None)
                .on_press(|s: &mut State, tx: &mut Tx| add_repo::open_tab(s, AddTab::Clone, true, tx)),
        )
        .child(
            pick_row(k, "welcome/add-local", tile(&icons::FOLDER_OPEN), "Add a local repository", None)
                .on_press(|s: &mut State, tx: &mut Tx| add_repo::open_tab(s, AddTab::Local, true, tx)),
        );

    card("welcome/choose-repo")
        .gap(12.0)
        .child(
            col()
                .w_full()
                .gap(4.0)
                .child(text("Open one to start").font(ty::ROW_TITLE).color(m.fg))
                .child(who),
        )
        .child(list)
        .child(actions)
}

fn tile(i: &'static Icon) -> El {
    let m = mila();
    row().size(24.0, 24.0).radius(size::RADIUS_SM).fill(m.muted).center().child(ui::icon(i, m.fg_muted))
}

fn pick_row(k: &Kit, key: &str, lead: El, title: &str, meta: Option<&str>) -> El {
    let m = mila();
    let r = row()
        .key(key.to_owned())
        .label(title.to_owned())
        .w_full()
        .h(if meta.is_some() { 44.0 } else { 36.0 })
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(size::RADIUS_MD)
        .fill(Color::TRANSPARENT)
        .hover_fill(m.hover)
        .press_fill(m.muted)
        .focusable(true)
        .press_on_return()
        .child(lead)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .child(text(title.to_owned()).font(ty::LABEL_MEDIUM).color(m.fg).truncate())
                .children(meta.map(|t| text(t.to_owned()).font(ty::META).color(m.fg_muted).truncate())),
        )
        .child(ui::icon(&icons::CHEVRON_RIGHT, m.fg_faint));
    k.focus_ring(r, 2.0, 0.0)
}

/// Below the card: "Continue without signing in" on the first step.
fn footer(s: &State, k: &Kit) -> Option<El> {
    let m = mila();
    match s.welcome_ui.step {
        Step::Start => Some(
            col()
                .key("welcome/footer")
                .gap(2.0)
                .items_center()
                .child(
                    Button::new("Continue without signing in")
                        .variant(ButtonVariant::Ghost)
                        .on_press(continue_locally)
                        .build(k)
                        .key("welcome/local-only"),
                )
                .child(text("Local repositories only. You can sign in later in Settings.").font(ty::META).color(m.fg_muted)),
        ),
        Step::Choose if s.welcome_ui.local_only => Some(
            Button::new("Sign in to GitHub instead")
                .variant(ButtonVariant::Ghost)
                .on_press(start_sign_in)
                .build(k)
                .key("welcome/sign-in-instead"),
        ),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Scenes

fn scene_base(s: &mut State) {
    s.signed_in = false;
    s.route = Route::Welcome;
    s.welcome_ui = WelcomeUi::default();
}

pub fn scene_device_code(s: &mut State) {
    scene_base(s);
    s.welcome_ui.step = Step::Code;
}

pub fn scene_waiting(s: &mut State) {
    scene_base(s);
    s.welcome_ui.step = Step::Waiting { due: f64::MAX };
}

pub fn scene_choose_repo(s: &mut State) {
    scene_base(s);
    s.welcome_ui.step = Step::Choose;
}

/// The device code expired before GitHub approved it.
pub fn scene_failed(s: &mut State) {
    scene_base(s);
    s.welcome_ui.step = Step::Failed;
}

#[cfg(test)]
mod tests {
    use rune::{App, Env, Runtime, Tx};

    use super::*;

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
    fn sign_in_completes_after_time_passes() {
        let mut rt = app();
        scene_base(&mut rt.state);
        run(&mut rt, 0.2);
        rt.click("welcome/sign-in");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.welcome_ui.step, Step::Code);
        rt.click("welcome/open-device");
        run(&mut rt, 0.2);
        let Step::Waiting { due } = rt.state.welcome_ui.step else { panic!("waiting for GitHub") };

        // Not yet approved before `due`.
        let mut tx = Tx::default();
        poll(&mut rt.state, due - 0.5, &mut tx);
        assert!(matches!(rt.state.welcome_ui.step, Step::Waiting { .. }));

        // After ~2 s GitHub "approves" (driven by the real poll when it is wired, or here).
        run(&mut rt, 2.5);
        let mut tx = Tx::default();
        poll(&mut rt.state, due + 0.1, &mut tx);
        run(&mut rt, 0.2);
        assert_eq!(rt.state.welcome_ui.step, Step::Choose);
        assert!(!rt.state.welcome_ui.local_only);

        // Choosing a repo completes onboarding.
        rt.click("welcome/repo/2");
        run(&mut rt, 0.2);
        assert!(rt.state.signed_in);
        assert_eq!(rt.state.route, Route::Changes);
        assert_eq!(rt.state.active_repo, 2);
    }

    #[test]
    fn a_failed_sign_in_offers_a_new_code() {
        let mut rt = app();
        scene_failed(&mut rt.state);
        run(&mut rt, 0.2);

        rt.click("welcome/new-code");
        run(&mut rt, 0.2);
        assert_eq!(rt.state.welcome_ui.step, Step::Code);
    }

    #[test]
    fn continue_without_signing_in_is_local_only() {
        let mut rt = app();
        scene_base(&mut rt.state);
        run(&mut rt, 0.2);
        rt.click("welcome/local-only");
        run(&mut rt, 0.2);
        assert!(rt.state.welcome_ui.local_only);
        assert_eq!(rt.state.welcome_ui.step, Step::Choose);
    }
}
