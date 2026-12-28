//! Root view. The same routes can sit beside a sidebar or icon rail, or below tabs.
//! Popovers, dialogs and toasts mount above the entire window.

use rune::{Chord, Cx, El, KeyEvent, Tx, col, row};

use crate::state::{DiffMode, Layout, PrFilter, Route, State};
use crate::theme;
use crate::views;

/// Headless scenes: `target/debug/slice --snap out.png --scene <name>`.
/// Areas may append their own scenes here (keep names prefixed by area).
pub const SCENES: &[(&str, fn(&mut State))] = &[
    ("changes", |s| s.route = Route::Changes),
    ("history", |s| s.route = Route::History),
    ("branch", |s| s.route = Route::Branch(0)),
    ("branch-other", |s| s.route = Route::Branch(2)),
    ("branch-ahead-no-changes", views::branch::scene_ahead_no_changes),
    ("branch-create-pr", views::branch::scene_create_pr),
    ("branch-has-pr", views::branch::scene_has_pr),
    ("branch-menu", views::branch::scene_menu),
    ("branch-rename", views::branch::scene_rename),
    ("branch-delete", views::branch::scene_delete),
    ("branch-details", views::branch::scene_details),
    ("prs-suggestion", views::pull_requests::scene_suggestion),
    ("prs-tools", views::pull_requests::scene_tools),
    ("prs-custom", views::pull_requests::scene_custom),
    ("prs-tour", views::pull_requests::scene_tour),
    ("prs-stack", views::pull_requests::scene_stack),
    ("prs-semantic", views::pull_requests::scene_semantic),
    ("prs-ask", views::pull_requests::scene_ask),
    ("prs-commits", views::pull_requests::scene_commits),
    ("settings-connectors", views::settings::scene_connectors),
    ("settings-connectors-edit", views::settings::scene_connectors_edit),
    ("prs-tools-send", views::review::dialogs::send::scene_send),
    ("prs-tools-send-again", views::review::dialogs::send::scene_send_again),
    ("prs-tools-send-failed", views::review::dialogs::send::scene_send_failed),
    ("prs-tools-real-summary", views::pull_requests::tools_scenes::summary),
    ("prs-tools-real-running", views::pull_requests::tools_scenes::running),
    ("prs-tools-real-findings", views::pull_requests::tools_scenes::findings),
    ("prs-tools-real-error", views::pull_requests::tools_scenes::error),
    ("prs-tools-real-ask", views::pull_requests::tools_scenes::ask),
    ("prs-tools-real-local", views::pull_requests::tools_scenes::local),
    ("prs-tools-real-commits", views::pull_requests::scene_real_commits),
    ("prs-tools-real-stack", views::pull_requests::scene_real_stack),
    ("auto-merge", |s| s.route = Route::AutoMerge),
    ("prs-all", |s| s.route = Route::PullRequests(PrFilter::All)),
    ("prs-collaboration", |s| {
        s.sidebar_visible = false;
        s.route = Route::PullRequests(PrFilter::All);
    }),
    ("prs-waiting", |s| s.route = Route::PullRequests(PrFilter::WaitingOnYou)),
    ("prs-guide-resume", |s| {
        views::review::scene_ready_pr(s);
        views::review::frame::go(s, views::review::frame::Stop::Card(1), 0);
        s.open_pull_request(1482);
    }),
    ("prs-guide-complete", |s| {
        views::review::scene_ready_pr(s);
        s.review.as_mut().unwrap().reviewed.fill(true);
        s.open_pull_request(1482);
    }),
    ("prs-guide-updated", |s| {
        views::review::scene_ready_pr(s);
        s.review.as_mut().unwrap().files[0].blob = Some("earlier".into());
        s.open_pull_request(1482);
    }),
    ("prs-yours", |s| s.route = Route::PullRequests(PrFilter::Yours)),
    ("prs-files", views::pull_requests::scene_files),
    ("prs-review", views::pull_requests::scene_review),
    ("prs-reviewed", views::pull_requests::scene_reviewed),
    ("prs-empty", views::pull_requests::scene_empty),
    ("split-diff", |s| s.diff_mode = DiffMode::Split),
    ("no-sidebar", |s| s.sidebar_visible = false),
    ("sidebar-repo-picker", views::sidebar::scene_repo_picker),
    ("sidebar-new-branch", views::branch::scene_new_branch),
    ("history-search", views::history::scene_search),
    ("history-no-results", views::history::scene_no_results),
    ("history-unpushed", views::history::scene_unpushed),
    ("history-pushed", views::history::scene_pushed),
    ("history-revert-dialog", views::history::scene_revert_dialog),
    ("history-split", views::history::scene_split),
    ("history-unpushed-only", views::history::scene_unpushed_only),
    ("history-file-search", views::history::scene_file_search),
    ("history-many-files", views::history::scene_many_files),
    ("toolbar-branch-picker", views::toolbar::scene_branch_picker),
    ("toolbar-pushing", views::toolbar::scene_pushing),
    ("toolbar-push-primary", views::toolbar::scene_push_primary),
    ("toolbar-idle", views::toolbar::scene_idle),
    ("toolbar-toast", views::toolbar::scene_toast),
    ("toolbar-fetch-ok", views::toolbar::scene_fetch_ok),
    ("toolbar-fetch-failed", views::toolbar::scene_fetch_failed),
    ("changes-empty", views::changes::scene_empty),
    ("changes-menu", views::changes::scene_menu),
    ("changes-discard-dialog", views::changes::scene_discard_dialog),
    ("changes-commit-ready", views::changes::scene_commit_ready),
    ("changes-split", views::changes::scene_split),
    ("changes-expanded", views::diff::scene_changes_expanded),
    ("changes-expanded-split", views::diff::scene_changes_expanded_split),
    ("prs-line-comment", views::pull_requests::scene_line_comment),
    ("prs-pending", views::pull_requests::scene_pending),
    ("prs-progress", views::pull_requests::scene_progress),
    ("prs-pending-list", views::pull_requests::scene_pending_list),
    ("prs-live-list", views::pull_requests::scene_live_list),
    ("prs-live-checks", views::pull_requests::readiness::scene_checks),
    ("prs-live-ready", views::pull_requests::readiness::scene_ready),
    ("prs-live-reviewed", views::pull_requests::readiness::scene_reviewed),
    ("prs-live-unstable", views::pull_requests::readiness::scene_unstable),
    ("prs-live-blocked", views::pull_requests::readiness::scene_blocked),
    ("prs-live-behind", views::pull_requests::readiness::scene_behind),
    ("prs-live-conflicts", views::pull_requests::readiness::scene_conflicts),
    ("prs-live-draft", views::pull_requests::readiness::scene_draft),
    ("prs-live-checking", views::pull_requests::readiness::scene_checking),
    ("prs-live-stale", views::pull_requests::readiness::scene_stale),
    ("prs-live-threads", views::pull_requests::scene_live_threads),
    ("prs-live-threads-unresolved", views::pull_requests::scene_live_threads_unresolved),
    ("prs-live-suggestion", views::pull_requests::scene_live_suggestion),
    ("prs-live-outdated-note", views::pull_requests::scene_live_outdated_note),
    ("prs-live-open-row", views::pull_requests::scene_open_row),
    ("prs-live-merged", views::pull_requests::scene_merged),
    ("prs-live-wiki", views::pull_requests::scene_wiki_line),
    ("prs-live-checkout-warning", views::pull_requests::scene_checkout_warning),
    // --- review shell (views/review.rs) ---
    ("review", |s| s.route = Route::Review),
    ("review-idle", views::review::scene_idle),
    ("review-fetching", views::review::scene_fetching),
    ("review-generating", views::review::scene_generating),
    ("review-error", views::review::scene_error),
    ("review-ready", views::review::scene_ready_pr),
    ("review-local", views::review::scene_local),
    ("review-done-posted", views::review::scene_done_posted),
    ("review-done-printed", views::review::scene_done_printed),
    ("review-stack-banner", views::review::scene_stack_banner),
    // --- review frame: one screen at a time (views/review/frame.rs) ---
    ("review-briefing", views::review::frame::scene_briefing),
    ("review-briefing-whiteboard", views::review::frame::scene_briefing_whiteboard),
    ("review-briefing-last-review", views::review::frame::scene_briefing_last_review),
    ("review-picker", views::review::frame::scene_picker),
    ("review-oneway-understand", views::review::frame::scene_oneway_understand),
    ("review-oneway-code", views::review::frame::scene_oneway_code),
    ("review-oneway-explain", views::review::frame::scene_oneway_explain),
    ("review-twoway", views::review::frame::scene_twoway),
    ("review-whiteboard-beside-code", views::review::frame::scene_whiteboard_beside_code),
    // --- review chapters (views/review/chapters.rs) ---
    ("review-chapters", views::review::chapters::scene_chapters),
    ("review-line-comment", views::review::chapters::scene_line_comment),
    ("review-range-comment", views::review::chapters::scene_range_comment),
    ("review-chapter-comments", views::review::chapters::scene_chapter_comments),
    ("review-tests-card", views::review::chapters::scene_tests_card),
    ("review-split-diff", views::review::chapters::scene_split_diff),
    ("review-global-comment", views::review::chapters::scene_global_comment),
    ("review-client-code", views::review::chapters::lines::scene_client_code),
    ("review-expanded", views::review::chapters::lines::scene_expanded),
    ("review-drag-range", views::review::chapters::lines::scene_drag_range),
    // --- review whiteboard + deep read (views/review/{whiteboard,deep_read}.rs) ---
    ("review-whiteboard", views::review::whiteboard::scene_whiteboard),
    ("review-quiz", views::review::whiteboard::scene_quiz),
    ("review-quiz-answered", views::review::whiteboard::scene_quiz_answered),
    ("review-misread-confirm", views::review::whiteboard::scene_misread_confirm),
    ("review-deep-read", views::review::deep_read::scene_deep_read),
    ("review-skim", views::review::deep_read::scene_skim),
    ("review-check-answered", views::review::deep_read::scene_check_answered),
    ("review-written-prompt", views::review::deep_read::scene_written_prompt),
    ("review-jev-verdict", views::review::deep_read::scene_jev_verdict),
    // --- review dialogs + memory (views/review/{dialogs,memory}.rs) ---
    ("review-open-pr-dialog", views::review::dialogs::scene_open_pr),
    ("review-open-pr-error", views::review::dialogs::scene_open_pr_error),
    ("review-submit-dialog", views::review::dialogs::scene_submit),
    ("review-submit-request-changes", views::review::dialogs::scene_submit_request_changes),
    ("review-submit-posting", views::review::dialogs::scene_submit_posting),
    ("review-regenerate-dialog", views::review::dialogs::scene_regenerate),
    ("review-carry-over", views::review::memory::scene_carry_over),
    ("review-carry-over-resolved", views::review::memory::scene_carry_over_resolved),
    ("review-carry-over-unsent", views::review::memory::scene_carry_over_unsent),
    ("review-pr-evidence", views::review::dialogs::scene_pr_evidence),
    ("review-posted-nothing-new", views::review::dialogs::scene_posted_nothing_new),
    ("review-posted-followup", views::review::dialogs::scene_posted_followup),
    ("review-followup-dialog", views::review::dialogs::scene_followup_dialog),
    ("review-guide-summary", views::review::job::scene_summary),
    ("review-guide-running", views::review::job::scene_running),
    ("review-guide-error", views::review::job::scene_error),
    ("review-guide-host-signin", views::review::job::scene_host_signin),
    ("review-guide-pr-ready", views::review::job::scene_pr_ready),
    ("review-guide-pr-older-words", views::review::job::scene_pr_older_words),
    ("review-guide-settings", views::settings::scene_guide_real),
    ("review-guide-settings-jev", views::settings::scene_guide_jev),
    ("review-guide-doors", views::review::briefing::scene_guide_doors),
    ("review-guide-jev-off", views::review::deep_read::scene_guide_jev_off),
    ("review-guide-jev-graded", views::review::deep_read::scene_guide_jev_graded),
    ("review-guide-local-paired", views::review::selection::scene_local_paired),
    ("review-guide-pr-paired", views::review::selection::scene_pr_paired),
    ("review-guide-remembered", views::review::job::scene_remembered),
    // --- stashes / tags / conflicts ---
    ("stashes", |s| s.route = Route::Stashes),
    ("tags", |s| s.route = Route::Tags),
    ("conflicts", |s| {
        s.merge = Some(crate::mock::merge_conflicts());
        s.route = Route::Conflicts;
    }),
    ("stashes-selected", views::stashes::scene_selected),
    ("stashes-empty", views::stashes::scene_empty),
    ("stashes-drop-dialog", views::stashes::scene_drop_dialog),
    ("tags-selected", views::tags::scene_selected),
    ("tags-create-dialog", views::tags::scene_create_dialog),
    ("tags-empty", views::tags::scene_empty),
    ("conflicts-partial", views::conflicts::scene_partial),
    ("conflicts-resolved", views::conflicts::scene_resolved),
    ("conflicts-empty", views::conflicts::scene_empty),
    // --- settings / welcome / add repository ---
    ("settings", |s| s.route = Route::Settings(crate::state::SettingsTab::Account)),
    ("welcome", views::welcome::scene_base),
    ("settings-account", views::settings::scene_account),
    ("settings-git", views::settings::scene_git),
    ("settings-guide", views::settings::scene_guide),
    ("settings-appearance", views::settings::scene_appearance),
    ("settings-theme-editor", views::settings::scene_theme_editor),
    ("theme-light", |s| s.settings.theme_id = "slice-light".into()),
    ("theme-sand-history", |s| {
        s.settings.theme_id = "sand".into();
        s.route = Route::History;
    }),
    ("theme-midnight-review", |s| {
        s.settings.theme_id = "midnight".into();
        views::review::scene_idle(s);
    }),
    ("settings-shortcuts", views::settings::scene_shortcuts),
    ("settings-server-apps-empty", views::settings::server_apps::scene_empty),
    ("settings-server-apps-multi", views::settings::server_apps::scene_multi_app),
    ("settings-server-apps-list", views::settings::server_apps::scene_list),
    ("settings-server-apps-api-bot", views::settings::server_apps::scene_api_bot),
    ("settings-server-apps-creating", views::settings::server_apps::scene_creating),
    ("settings-server-apps-deploying", views::settings::server_apps::scene_deploying),
    ("settings-server-apps-done", views::settings::server_apps::scene_done),
    ("settings-server-apps-failed", views::settings::server_apps::scene_failed),
    ("settings-server-apps-current", views::settings::server_apps::scene_current),
    ("settings-server-apps-upgrade", views::settings::server_apps::scene_upgrade),
    ("settings-server-apps-upgrading", views::settings::server_apps::scene_upgrading),
    ("settings-server-apps-upgrade-failed", views::settings::server_apps::scene_upgrade_failed),
    ("settings-server-apps-preparing", views::settings::server_apps::scene_preparing),
    ("settings-server-apps-unfinished", views::settings::server_apps::scene_unfinished),
    ("settings-server-apps-unfinished-lost", views::settings::server_apps::scene_unfinished_lost),
    ("settings-server-apps-failed-kept", views::settings::server_apps::scene_failed_kept),
    ("settings-server-apps-unchecked", views::settings::server_apps::scene_unchecked),
    ("settings-server-apps-replaced", views::settings::server_apps::scene_replaced),
    ("settings-server-apps-replaced-confirm", views::settings::server_apps::scene_replaced_confirm),
    ("settings-server-apps-removed", views::settings::server_apps::scene_removed),
    ("welcome-providers", views::welcome::scene_providers),
    ("welcome-device-code", views::welcome::scene_device_code),
    ("welcome-waiting", views::welcome::scene_waiting),
    ("welcome-choose-repo", views::welcome::scene_choose_repo),
    ("welcome-sign-in-failed", views::welcome::scene_failed),
    ("add-repo-clone", views::add_repo::scene_clone),
    ("add-repo-local-error", views::add_repo::scene_local_error),
    ("add-repo-create", views::add_repo::scene_create),
    ("add-repo-cloning", views::add_repo::scene_cloning),
    ("add-repo-local", views::add_repo::scene_local),
    ("add-repo-remote", views::add_repo::remote::scene_new),
    ("add-repo-remote-looking", views::add_repo::remote::scene_looking),
    ("add-repo-remote-found", views::add_repo::remote::scene_found),
    ("add-repo-remote-dropdown", views::add_repo::remote::scene_dropdown),
    ("add-repo-remote-none", views::add_repo::remote::scene_none),
    ("add-repo-remote-failed", views::add_repo::remote::scene_failed),
    ("settings-remotes", views::settings::remotes::scene),
    ("settings-remotes-empty", views::settings::remotes::scene_empty),
    // --- AutoWiki (views/autowiki.rs) ---
    ("autowiki", |s| s.route = Route::AutoWiki),
    ("autowiki-edit", views::autowiki::scene_edit),
    ("autowiki-preview", views::autowiki::scene_preview),
    ("autowiki-history", views::autowiki::scene_history),
    ("autowiki-new", views::autowiki::scene_new),
    ("autowiki-empty", views::autowiki::scene_empty),
    ("autowiki-search-empty", views::autowiki::scene_search_empty),
    ("autowiki-missing-link", views::autowiki::scene_missing_link),
    ("autowiki-overtaken", views::autowiki::scene_overtaken),
    ("autowiki-start", views::autowiki::setup::scene_start),
    ("autowiki-no-tool", views::autowiki::setup::scene_no_tool),
    ("autowiki-by-hand", views::autowiki::setup::scene_by_hand),
    ("autowiki-planning", views::autowiki::setup::scene_planning),
    ("autowiki-no-plan", views::autowiki::setup::scene_no_plan),
    ("autowiki-setup", views::autowiki::setup::scene_setup),
    ("autowiki-setup-edit", views::autowiki::setup::scene_setup_edit),
    ("autowiki-setup-problem", views::autowiki::setup::scene_setup_problem),
    ("autowiki-writing-first", views::autowiki::progress::scene_writing_first),
    ("autowiki-writing", views::autowiki::progress::scene_writing),
    ("autowiki-writing-read", views::autowiki::progress::scene_writing_read),
    ("autowiki-paused", views::autowiki::progress::scene_paused),
    ("autowiki-elsewhere", views::autowiki::progress::scene_elsewhere),
    ("autowiki-finished", views::autowiki::progress::scene_finished),
    ("autowiki-page", views::autowiki::sources::scene_page),
    ("autowiki-sources", views::autowiki::sources::scene_sources),
    ("autowiki-written-history", views::autowiki::sources::scene_history),
    ("autowiki-updates", views::autowiki::updates::scene_list),
    ("autowiki-updates-current", views::autowiki::updates::scene_nothing_waits),
    ("autowiki-updates-tried", views::autowiki::updates::scene_tried),
    ("autowiki-updates-not-connected", views::autowiki::updates::scene_not_connected),
    ("autowiki-updates-checking", views::autowiki::updates::scene_checking),
    ("autowiki-updates-rebuild-stopped", views::autowiki::updates::scene_rebuild_stopped),
    ("autowiki-updates-due", views::autowiki::updates::scene_due),
    ("autowiki-updates-waiting", views::autowiki::updates::scene_waiting),
    ("autowiki-updates-running", views::autowiki::updates::scene_running),
    ("autowiki-updates-over-limit", views::autowiki::updates::scene_over_limit),
    ("autowiki-updates-blocked", views::autowiki::updates::scene_blocked),
    ("autowiki-updates-rewritten", views::autowiki::updates::scene_rewritten),
    ("autowiki-updates-rebuild", views::autowiki::updates::scene_rebuild),
    ("autowiki-updates-paused", views::autowiki::updates::scene_paused),
    ("autowiki-updates-stopped", views::autowiki::updates::scene_stopped),
    ("autowiki-updates-empty", views::autowiki::updates::scene_empty),
    ("autowiki-updates-failed", views::autowiki::updates::scene_update_failed),
    ("autowiki-updates-elsewhere", views::autowiki::updates::scene_elsewhere),
    ("autowiki-updates-settings", views::autowiki::updates::scene_settings),
    ("autowiki-current", views::autowiki::updates::scene_current),
    ("autowiki-behind", views::autowiki::updates::scene_behind),
    ("autowiki-behind-direct", views::autowiki::updates::scene_behind_direct),
    ("autowiki-failed", views::autowiki::updates::scene_failed),
    ("autowiki-updating", views::autowiki::updates::scene_updating),
    ("autowiki-proposal", views::autowiki::updates::scene_proposal),
    ("autowiki-proposal-several", views::autowiki::updates::scene_proposal_several),
    ("autowiki-proposal-long", views::autowiki::updates::scene_proposal_long),
    ("autowiki-proposal-reject", views::autowiki::updates::scene_proposal_reject),
    ("autowiki-proposal-edit", views::autowiki::updates::scene_proposal_edit),
    ("autowiki-proposal-archive", views::autowiki::updates::scene_proposal_archive),
    ("autowiki-proposed-page", views::autowiki::updates::scene_proposed_page),
    ("autowiki-proposed-page-rejected", views::autowiki::updates::scene_proposed_page_rejected),
    ("autowiki-archived", views::autowiki::updates::scene_archived),
    ("autowiki-update-history", views::autowiki::updates::scene_history),
    ("autowiki-many", views::autowiki::updates::scene_many),
    ("autowiki-custom-questions", views::autowiki::custom::scene_questions),
    ("autowiki-custom-instructions", views::autowiki::custom::scene_instructions),
    ("autowiki-custom-notes", views::autowiki::custom::scene_notes),
    ("autowiki-custom-asking", views::autowiki::custom::scene_asking),
    ("api-bot", views::api_bot::scene),
    ("api-bot-apis", views::api_bot::scene_apis),
    ("api-bot-org", views::api_bot::scene_org),
    ("api-bot-prose", views::api_bot::scene_prose),
    ("api-bot-empty", views::api_bot::scene_empty),
    ("api-bot-editor", views::api_bot::scene_editor),
    ("layout-sidebar", |s| s.settings.layout = Layout::Sidebar),
    ("layout-rail", |s| s.settings.layout = Layout::Rail),
    ("layout-tabs", |s| s.settings.layout = Layout::Tabs),
    ("changes-compact", |s| s.settings.compact_files = true),
    // --- automations (views/pull_requests/automations.rs) ---
    ("automations", views::pull_requests::automations::scene_list),
    ("automations-editor", views::pull_requests::automations::scene_editor),
    ("automations-empty", views::pull_requests::automations::scene_empty),
    ("automations-conditions-all", views::pull_requests::automations::condition_scenes::scene_conditions),
    ("automations-conditions-review", views::pull_requests::automations::condition_scenes::scene_conditions_review),
    ("automations-conditions-bot-score", views::pull_requests::automations::condition_scenes::scene_bot_score),
    ("automations-conditions-jev", views::pull_requests::automations::condition_scenes::scene_conditions_jev),
    // --- live merge queue (views/pull_requests/auto_merge/live.rs) ---
    ("auto-merge-live-mix", views::pull_requests::auto_merge::live_scenes::mix),
    ("auto-merge-live-no-rules", views::pull_requests::auto_merge::live_scenes::no_rules),
    ("auto-merge-live-broken", views::pull_requests::auto_merge::live_scenes::broken),
    ("auto-merge-live-app-running", views::pull_requests::auto_merge::live_scenes::app_running),
    ("auto-merge-live-app-stopped", views::pull_requests::auto_merge::live_scenes::app_stopped),
    ("auto-merge-live-app-paused", views::pull_requests::auto_merge::live_scenes::app_paused),
    ("auto-merge-live-app-paused-updating", views::pull_requests::auto_merge::live_scenes::app_paused_updating),
    ("auto-merge-live-app-none", views::pull_requests::auto_merge::live_scenes::app_none),
    ("auto-merge-live-app-upgrade", views::pull_requests::auto_merge::live_scenes::app_upgrade),
    ("auto-merge-live-app-upgrading", views::pull_requests::auto_merge::live_scenes::app_upgrading),
    ("auto-merge-live-app-log", views::pull_requests::auto_merge::live_scenes::app_log),
    ("auto-merge-live-jev-scored", views::pull_requests::auto_merge::live_scenes::jev_scored),
    ("auto-merge-live-jev-no-key", views::pull_requests::auto_merge::live_scenes::jev_no_key),
    ("auto-merge-live-jev-refused", views::pull_requests::auto_merge::live_scenes::jev_refused),
    ("auto-merge-live-jev-running", views::pull_requests::auto_merge::live_scenes::jev_running),
    ("auto-merge-live-jev-app", views::pull_requests::auto_merge::live_scenes::jev_app),
    ("automations-merge-list", views::pull_requests::automations::scene_merge_list),
    ("automations-merge-editor", views::pull_requests::automations::scene_merge_editor),
    ("automations-merge-warning", views::pull_requests::automations::scene_merge_warning),
    ("automations-merge-save", views::pull_requests::automations::scene_merge_save),
    ("automations-review", views::pull_requests::automations::scene_review),
    ("automations-review-missing", views::pull_requests::automations::scene_review_missing),
    ("automations-review-broken", views::pull_requests::automations::scene_review_broken),
    ("automations-review-editor", views::pull_requests::automations::scene_review_editor),
    ("automations-review-save", views::pull_requests::automations::scene_review_save),
    ("automations-review-conflict", views::pull_requests::automations::scene_review_conflict),
    ("automations-merge-conflict", views::pull_requests::automations::scene_merge_conflict),
    ("automations-merge-bot-template", views::pull_requests::automations::scene_merge_bot_template),
    ("automations-merge-bot-template-broken", views::pull_requests::automations::scene_merge_bot_template_broken),
    ("automations-merge-share", views::pull_requests::automations::scene_merge_share),
    ("automations-merge-share-personal-only", views::pull_requests::automations::scene_merge_share_personal_only),
    ("automations-merge-share-broken", views::pull_requests::automations::scene_merge_share_broken),
    ("automations-merge-share-taken", views::pull_requests::automations::scene_merge_share_taken),
    ("automations-merge-share-save", views::pull_requests::automations::scene_merge_share_save),
    ("automations-merge-sharing", views::pull_requests::automations::scene_merge_sharing),
    ("automations-merge-sharing-editor", views::pull_requests::automations::scene_merge_sharing_editor),
    // --- profiler drawer (views/profiler.rs) ---
    ("profiler", views::profiler::scene),
    ("profiler-flow", views::profiler::scene_flow),
    ("profiler-diffs", views::profiler::scene_diffs),
];

fn route_label(s: &State) -> String {
    if let Some(live) = &s.github.live {
        if pr_guide_shown(s) {
            return "PR Guide (live)".into();
        }
        return match live.selected {
            Some(n) => format!("PR #{n} · {:?}", s.prs_ui.tab),
            None => format!("PR Inbox ({:?})", live.filter),
        };
    }
    match &s.route {
        Route::History => match &s.history_ui.open {
            Some(sha) => format!("History · {}", &sha[..7.min(sha.len())]),
            None => "History · list".into(),
        },
        Route::PullRequests(f) => match s.selected_pr {
            Some(n) => format!("PR #{n} · {:?}", s.prs_ui.tab),
            None => format!("PRs ({f:?})"),
        },
        other => format!("{other:?}"),
    }
}

fn with_profiler(s: &State, window_w: f32, k: &rune_kit::Kit, shell: El) -> El {
    if !s.profiler_ui.open {
        return shell;
    }
    row()
        .key("shell-with-profiler")
        .w_full()
        .h_full()
        .fill(theme::colors().bg)
        .child(shell.grow(1.0).min_w(0.0).w(0.0))
        .child(views::profiler::view(s, window_w, k))
}

/// The state a real launch starts from: the last repository once onboarding is done, else Welcome.
pub fn launch() -> State {
    let mut state = State::new();
    state.route = Route::Welcome;
    state.accounts = crate::accounts::Accounts::restore();
    if state.accounts.step == crate::accounts::Step::Repository {
        state.local.queue_last_repo();
    }
    state
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let diff_mode = match s.diff_mode {
        DiffMode::Unified => "Unified",
        DiffMode::Split => "Split",
    };
    let _view_guard = crate::profiler::begin_view(route_label(s), diff_mode);
    let win_w = cx.window_size().0;
    // Settings → Appearance: the theme every colour below reads this frame.
    theme::apply(&s.settings.theme().palette);
    // Settings → Appearance: diff font size and whitespace, for every diff this frame.
    views::diff::set_display(s.settings.diff_font_size, s.settings.show_whitespace);
    // macOS traffic lights over the header row: the top-left header pads past them.
    crate::ui::set_window_controls(cx.titlebar_inset());
    let k = theme::kit();
    let m = theme::colors();
    let mut layer: Vec<El> = Vec::new();

    // The connected inbox has its own account, checkout and sync actions.
    if let Some(live) = &s.github.live {
        // A connected PR's guide takes the inbox's place until Back returns to the PR.
        let page = crate::profiler::view_span("page", || {
            if pr_guide_shown(s) {
                views::review::view(s, &k, &mut layer)
            } else if s.route == Route::Automations {
                views::pull_requests::automations::view(s, &k, &mut layer)
            } else if s.route == Route::AutoMerge {
                views::pull_requests::auto_merge::live::view(s, &k, &mut layer)
            } else if views::pull_requests::shows_wiki(s) {
                views::pull_requests::wiki(s, &k, &mut layer)
            } else if matches!(s.route, Route::Settings(_)) {
                // Settings opens over the inbox too (Ctrl+, and the queue's Set up merge App); Done returns to it.
                views::settings::view(s, &k, &mut layer)
            } else {
                views::pull_requests::view(s, live.filter, &k, &mut layer)
            }
        });
        views::pull_requests::controls::dialogs(s, &k, &mut layer);
        layer.push(views::overlays::toasts(s, &k));
        let root = with_profiler(s, win_w, &k, col().key("shell").w_full().h_full().fill(m.bg).child(page));
        return rune_kit::root(root, layer);
    }

    // Welcome takes the whole window.
    if s.route == Route::Welcome {
        let page = views::welcome::view(s, &k, &mut layer);
        views::add_repo::overlays(s, &k, &mut layer);
        layer.push(views::overlays::toasts(s, &k));
        let root = with_profiler(s, win_w, &k, row().key("shell").w_full().h_full().fill(m.bg).child(page));
        return rune_kit::root(root, layer);
    }

    // Pages with their own header (no toolbar) vs. pages under the toolbar.
    let (section, own_header) = crate::profiler::view_span("page", || match s.route {
        Route::Changes => (views::changes::view(s, &k, &mut layer), false),
        Route::History => (views::history::view(s, &k, &mut layer), false),
        Route::Branch(i) => (views::branch::view(s, i, &k, &mut layer), false),
        Route::AutoMerge => (views::pull_requests::auto_merge::queue::view(s, &k, &mut layer), false),
        Route::Automations => (views::pull_requests::automations::view(s, &k, &mut layer), false),
        Route::PullRequests(f) => (views::pull_requests::view(s, f, &k, &mut layer), false),
        Route::Stashes => (views::stashes::view(s, &k, &mut layer), false),
        Route::Tags => (views::tags::view(s, &k, &mut layer), false),
        Route::AutoWiki => (views::autowiki::view(s, &k, &mut layer), false),
        Route::ApiBot => (views::api_bot::view(s, &k, &mut layer), false),
        Route::Conflicts => (views::conflicts::view(s, &k, &mut layer), false),
        Route::Review => (views::review::view(s, &k, &mut layer), true),
        Route::Settings(_) => (views::settings::view(s, &k, &mut layer), true),
        Route::Welcome => unreachable!(),
    });

    let mut main = col().key("main").grow(1.0).min_w(0.0).h_full().min_h(0.0);
    if !own_header {
        main = main.child(crate::profiler::view_span("toolbar", || {
            views::toolbar::view(s, &k, &mut layer)
        }));
    }
    // `min_w(0)` on the page lets it shrink to the window. Without it a page is at least as
    // wide as its widest content, so a long diff line pushes the right edge off-screen.
    let main = main.child(row().key("section").grow(1.0).min_h(0.0).w_full().child(section.min_w(0.0)));

    let tabs = s.settings.layout == Layout::Tabs;
    let mut shell = if tabs { col() } else { row() }.key("shell").w_full().h_full().fill(m.bg);
    if views::sidebar::visible(s) {
        shell = shell.child(crate::profiler::view_span("sidebar", || {
            views::sidebar::view(s, cx.window_size(), &k, &mut layer)
        }));
    }
    shell = shell.child(if tabs { main.h(0.0) } else { main.w(0.0) });

    crate::profiler::view_span("overlays", || {
        views::add_repo::overlays(s, &k, &mut layer);
        crate::local::overlays(s, &k, &mut layer);
        views::pull_requests::controls::dialogs(s, &k, &mut layer);
        layer.push(views::overlays::toasts(s, &k));
    });
    rune_kit::root(with_profiler(s, win_w, &k, shell), layer)
}

/// The guide page of a connected pull request is showing: it draws and takes keys in the
/// connected inbox's shell.
fn pr_guide_shown(s: &State) -> bool {
    s.route == Route::Review
        && views::review::job::shown(s)
            .is_some_and(|x| matches!(x.target, crate::guide::ReviewTarget::PullRequest(_)))
}

fn chord(spec: &str) -> Chord {
    Chord::parse(spec).expect("valid chord")
}

/// Global shortcuts (Ctrl where the Mac design shows ⌘). Returns true if handled.
/// Areas expose the handlers; this only routes keys to them.
pub fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let is = |spec: &str| chord(spec).matches(ev);
    // Profiler drawer toggles from any screen (including Welcome, History, and the live inbox).
    if is("mod+shift+i") || is("f12") {
        views::profiler::toggle(s);
        return true;
    }
    if s.route == Route::Welcome {
        if is("mod+q") {
            crate::accounts::cancel(s, tx);
            tx.quit();
            return true;
        }
        return false;
    }
    if s.github.live.is_some() || s.github.dialog.is_some() || s.github.busy() {
        if is("mod+q") {
            tx.quit();
        } else if pr_guide_shown(s)
            && s.github.dialog.is_none()
            && !is("mod+shift+d")
            && views::review::on_key(s, ev, tx)
        {
            // The guide page took it; keys it leaves go on to the inbox's shortcuts below.
        } else if views::pull_requests::shows_wiki(s)
            && s.github.dialog.is_none()
            && views::autowiki::on_key(s, ev, tx)
        {
            // So did AutoWiki, whose edits don't wait for GitHub.
        } else if s.github.live.is_some() && !s.github.held() && s.github.dialog.is_none() {
            if is("mod+3") || is("mod+4") {
                views::pull_requests::filter(s, if is("mod+3") { PrFilter::WaitingOnYou } else { PrFilter::Yours }, tx);
            } else if is("mod+r") {
                views::pull_requests::guided::shortcut(s, tx);
            } else if is("mod+p") {
                views::pull_requests::ask_push(s);
            } else if is("mod+shift+d") {
                s.toggle_diff_mode();
            } else {
                return false;
            }
        } else {
            return false;
        }
        return true;
    }
    if s.local.confirmation.is_some() || s.add_repo_ui.open {
        return false;
    }
    // The Auto-merge page is about GitHub's pull requests: syncing the checkout waits for Changes.
    if s.is_local() && s.route == Route::AutoMerge && (is("mod+p") || is("mod+shift+p") || is("mod+shift+t")) {
        s.toast("Open Changes to sync the local repository.", false, tx);
        return true;
    }
    if is("mod+1") {
        tx.instant();
        s.navigate(Route::Changes);
    } else if is("mod+2") {
        tx.instant();
        s.navigate(Route::History);
    } else if is("mod+3") {
        tx.instant();
        views::pull_requests::filter(s, PrFilter::WaitingOnYou, tx);
    } else if is("mod+4") {
        tx.instant();
        views::pull_requests::filter(s, PrFilter::Yours, tx);
    } else if is("mod+backslash") {
        views::sidebar::set_visible(s, !views::sidebar::visible(s));
    } else if is("mod+shift+d") {
        s.toggle_diff_mode();
    } else if is("mod+t") {
        views::sidebar::open_repo_picker(s, tx);
    } else if is("mod+b") {
        views::branch::show_branches(s, tx);
    } else if is("mod+shift+n") {
        views::branch::start_new_branch(s, tx);
    } else if is("mod+shift+p") {
        views::toolbar::pull(s, tx);
    } else if is("mod+p") {
        views::toolbar::push(s, tx);
    } else if is("mod+shift+t") {
        views::toolbar::fetch(s, tx);
    } else if is("mod+enter") && (!s.is_local() || s.route == Route::Changes) {
        views::changes::commit(s, tx);
    } else if is("mod+r") {
        if s.is_local() {
            crate::local::refresh(s,tx);
        } else if matches!(s.route,Route::PullRequests(_)) {
            views::pull_requests::guided::shortcut(s, tx);
        } else if s.review.is_some() || s.changes.is_empty() {
            s.navigate(Route::Review);
        } else {
            views::review::start(s, crate::guide::ReviewTarget::LocalChanges, tx);
        }
    } else if is("mod+comma") {
        views::settings::open(s, crate::state::SettingsTab::Account);
    } else if is("mod+q") {
        tx.quit();
    } else if s.route == Route::Review {
        // J / K or ] / [ chapter, H / L or the arrows screen, W whiteboard,
        // Esc back. `review::on_key` keeps typing away from these keys.
        return views::review::on_key(s, ev, tx);
    } else if s.route == Route::History {
        // Esc back to the list, J / K older / newer commit; never while typing.
        return views::history::on_key(s, ev, tx);
    } else if s.route == Route::AutoWiki {
        // E edit, H history, / find, Ctrl+S save, Esc cancel; never while typing.
        return views::autowiki::on_key(s, ev, tx);
    } else {
        return false;
    }
    true
}

/// Keycap labels for the shortcuts above, for `Keybind` / button shortcuts.
/// Kept complete even where a label is not shown yet.
#[allow(dead_code)]
pub mod keys {
    pub const CHANGES: &str = "Ctrl 1";
    pub const HISTORY: &str = "Ctrl 2";
    pub const WAITING_PRS: &str = "Ctrl 3";
    pub const YOUR_PRS: &str = "Ctrl 4";
    pub const TOGGLE_SIDEBAR: &str = "Ctrl \\";
    pub const SWITCH_REPO: &str = "Ctrl T";
    pub const BRANCHES: &str = "Ctrl B";
    pub const NEW_BRANCH: &str = "Ctrl ⇧ N";
    pub const PUSH: &str = "Ctrl P";
    pub const PULL: &str = "Ctrl ⇧ P";
    pub const FETCH: &str = "Ctrl ⇧ T";
    pub const COMMIT: &str = "Ctrl ↵";
    pub const DIFF_MODE: &str = "Ctrl ⇧ D";
    pub const REVIEW: &str = "Ctrl R";
    pub const SETTINGS: &str = "Ctrl ,";
    pub const PROFILER: &str = "Ctrl ⇧ I";
    // AutoWiki page keys (`views::autowiki::on_key`).
    pub const AUTOWIKI_EDIT: &str = "E";
    pub const AUTOWIKI_HISTORY: &str = "H";
    pub const AUTOWIKI_FIND: &str = "/";
    pub const AUTOWIKI_SAVE: &str = "Ctrl S";
    pub const AUTOWIKI_CANCEL: &str = "Esc";
}
