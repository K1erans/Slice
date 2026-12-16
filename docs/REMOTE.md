# Remote repositories

A remote repository is a Git checkout on another computer, the repository host. Slice opens it over SSH and runs every read and write on the host. Use a remote repository when a coding agent works on another machine and you review its work from your Mac. Changes, History, Branches, Stashes, Tags, Conflicts, Review and Pull requests work the same way as for a local repository. You can also clone or create a repository on the host from Slice.

Slice calls the system `ssh` client with your own SSH configuration, keys and agent. On the host, Slice runs a small helper program, the Slice server, which does the Git work and runs the harness. Push, pull and fetch use the host's Git credentials, so your keys stay on your Mac.

## Which account each action uses

Each action runs on one computer and uses the credentials there. "This computer" is the one that runs the Slice app.

| Action | Local repository | Remote repository |
| --- | --- | --- |
| GitHub API: the pull request list, reviews, comments, merge, close and **Create PR** | The GitHub account connected to Slice, through the GitHub CLI (`gh`) on this computer | The same account on this computer. Slice names the repository in each request and never runs `gh` on the host. |
| Git push, fetch, pull and clone, including the push before **Create PR** | This computer's Git credentials | The host's Git credentials |
| Harness (Codex or Claude Code) | This computer's sign-in | The host's sign-in |

GitHub stays a connection on this computer. Slice doesn't sign in to GitHub on a host.

## Set up a repository host

The host must run Linux on x86_64 or arm64 (aarch64), or macOS on Apple silicon, and have Git installed. You need SSH access to the host with a key, not a password.

1. Make sure `ssh <host>` logs you in from Terminal without a password prompt. Any host alias from `~/.ssh/config` works.
2. If your key has a passphrase, add it to the SSH agent with `ssh-add --apple-use-keychain ~/.ssh/id_ed25519`. Slice cannot type a passphrase for you.
3. Connect once in Terminal with `ssh <host>` and confirm the host key fingerprint. Slice refuses a host whose key is unknown or has changed. A changed key gets its own message: check with whoever runs the host before you edit `~/.ssh/known_hosts`.
4. In Slice, open the repository picker, choose **Add repository…** and select the **Open remote** tab. On the welcome screen, choose **Open a remote repository** instead.
5. Enter the host as your SSH configuration names it, for example `devbox`.
6. Choose what to do on the host:
	- **Open**: enter the absolute path of the checkout on the host, for example `/home/me/project`.
	- **Clone**: enter the repository URL and the folder on the host to clone into. The host clones with its own Git credentials.
	- **Create**: enter the name, the location on the host and the optional README, ignore template and licence. The first branch uses the default branch from Settings.

Paths on the host must be absolute. Slice doesn't expand `~` on the host.

The repository appears in the recent list with its host. Use the toolbar refresh button or Ctrl+R to load changes made on the host. Slice does not watch the host for changes.

### Use a Mac as a repository host

A Mac host must have Apple silicon. Slice refuses an Intel Mac.

1. On the Mac, open **System Settings → General → Sharing** and turn on **Remote Login**. You can use Tailscale SSH instead. On a Mac, Tailscale SSH needs the open-source `tailscaled` variant of Tailscale.
2. Install Git on the Mac, for example with `xcode-select --install`.
3. Set up SSH access from this computer as for any other host.

If Slice is installed in `~/Applications` on the Mac, Slice can use it as the Slice server, so nothing else has to be installed there. See [Where the Slice server comes from on the host](#where-the-slice-server-comes-from-on-the-host). Slice looks only in the Applications folder in your home folder, not in `/Applications`.

### Reach a home or cloud machine with Tailscale

Tailscale needs no router or firewall changes to reach a machine at home or in a private cloud network. Install Tailscale on the Mac and on the host, and enable an SSH server on the host. Then use the host's Tailscale name as the host, for example `devbox`. Slice has no Tailscale code. It uses Tailscale only through `ssh`.

### Reach a host through a Cloudflare Tunnel

If the host's SSH server sits behind a Cloudflare Tunnel, add a `ProxyCommand` for it to `~/.ssh/config`:

```
Host devbox
	HostName ssh.example.com
	User me
	ProxyCommand cloudflared access ssh --hostname %h
```

Run `ssh devbox` once in Terminal, then enter `devbox` as the host in Slice.

## What happens on first connect

Slice runs a probe on the host. The probe prints a fixed marker line and then the output of `uname -sm`, and Slice reads only what follows the marker, so a login banner can't confuse it. The output picks the host's platform. Slice then starts a Slice server on the host, as described in the next section. When it uploads one, it installs it in `~/.local/share/slice/server/<build-id>/` on the host. The build ID is the BLAKE3 hash of the Slice server binary, so each Slice build has its own folder. Later connections reuse the installed Slice server. After a Slice update, the next connection installs the new Slice server next to the old one. You can delete old build ID folders.

The host does not need network access for the install. Slice sends the Slice server through the SSH connection.

The Slice server writes a fixed marker before its first reply. Slice skips everything before the marker, up to 64 KiB, so a banner from the host's login shell doesn't break the connection. A host that prints more than that before the server gets its own message, and Slice doesn't reinstall for it.

If the connection drops, for example when your Mac sleeps, Slice shows "Lost connection to <host>." and keeps the last state on screen. If the host stops answering, Slice shows "<host> didn't answer in time. Refresh to reconnect." Use Refresh to reconnect.

## Where the Slice server comes from on the host

Slice starts the first of these that works:

1. The Slice server that this Slice installed earlier under `~/.local/share/slice/server/<build-id>/`. Slice tries it only when it carries a Slice server for the host's platform, because the build ID is that binary's hash. The `Hello` reply must carry the same build ID.
<!-- Pending the user's decision Q1 (Slice.app as the Slice server). Drop this item if Q1 is (b). -->
2. On a Mac host, the Slice app at `~/Applications/Slice.app`. Slice runs `~/Applications/Slice.app/Contents/MacOS/slice --slice-server-stdio`, which serves like the Slice server. Slice accepts it when its `Hello` reply reports the same protocol version. The build ID is not compared. If the app is missing, another version, or fails the folder checks in rule 7 of the security checklist, Slice moves on to the next item. The app stops a second after the connection closes, so a Slice app too old to serve isn't left running. If the app can't serve and there's no upload to fall back to, the message says why: unsafe folders, another version, or an app too old to serve.
3. An upload of the Slice server this Slice carries for the host's platform, installed as described in [What happens on first connect](#what-happens-on-first-connect). If the new install still reports another build ID, or stops before it answers, Slice reinstalls once and then fails.

The order is `choose` in `src/remote/servers.rs`. If a Mac host has no compatible Slice app and this Slice carries no macOS Slice server, Slice says to install Slice on the Mac or to put a macOS Slice server in the manual install folder.

## Where Slice finds the Slice server to upload

Each host platform has a folder name: `linux-x86_64`, `linux-aarch64` or `macos-aarch64`.

The Mac release build carries the Slice servers for all three platforms inside the `slice` program. The workflow builds the Linux ones first, builds the macOS one natively on its Apple silicon runner, and then builds `slice` with the cargo feature `embedded-server`, which reads `target/server/<platform>/slice-server` at build time. Slice.app gets no new files, so the updater's file list stays the same. A Linux development build carries no macOS Slice server.

Slice looks for the Slice server for the host's platform in this order and uploads the first one it finds:

1. The copy built into `slice`.
2. `<Slice config dir>/server/<platform>/slice-server` on your computer. The Slice config dir is `$SLICE_CONFIG_DIR`, else `$XDG_CONFIG_HOME/slice`, else `~/.config/slice`.
3. `server/<platform>/slice-server` in the folder that holds the `slice` executable.
4. `slice-server` next to the `slice` executable, for a host with the same platform as your computer.

The list is `candidates` in `src/remote/servers.rs`.

## Install the Slice server by hand

A Slice build without the built-in Slice servers, such as a development build, needs a Slice server on your computer. Slice uploads it from there on the next connection.

1. Build the Slice server for the host's platform.
	- For a Linux host, replace `<arch>` with `x86_64` or `aarch64`:

		```
		cargo build --locked --release -p slice-server --target <arch>-unknown-linux-musl
		```

	- For a Mac host, build on an Apple silicon Mac with `cargo build --locked --release -p slice-server`.
2. Copy the built binary to `<Slice config dir>/server/<platform>/slice-server`. The Linux binary is `target/<arch>-unknown-linux-musl/release/slice-server`. The macOS binary is `target/release/slice-server`. If Slice finds no Slice server, its message names this path.
3. Open the remote repository again.

## AI features run on the repository host

Any Slice feature that reads code with AI runs its harness on the computer that holds the repository. For a remote repository, that computer is the repository host. The Slice server runs the harness there, and Slice never copies the repository's files to this computer for it. Every new AI feature must follow this rule.

For a remote repository, **Settings → Account** and the **Providers** step show the host's Codex and Claude Code status, labelled `On <host>`. GitHub stays this computer's connection. The preferred harness is one setting for every repository. Slice checks the host's harnesses the first time a repository on that host opens in a session, on Refresh, and after a sign-in on the host. Slice looks for `codex` and `claude` on the host in the `PATH` of the SSH session, then in `~/.local/bin`, `/opt/homebrew/bin`, `/usr/local/bin`, `/usr/bin` and `/bin`.

### Sign in to a harness on the host

- **Codex**: choose **Sign in**. Slice runs `codex login --device-auth` on the host and shows the sign-in link and code. Choose **Open link** to open the link in this computer's browser, then enter the code. Slice continues when the sign-in on the host finishes.
- **Claude Code**: the Claude Code CLI has no sign-in that works without a browser on the host. When you choose **Sign in**, Slice shows the command `claude auth login` and runs nothing. Run it on the host in a terminal, then choose **Refresh**.

If a Codex sign-in on the host fails, Slice shows `codex login --device-auth` to run on the host in a terminal.

## Limits in this version

- Repository hosts must run Linux or macOS on Apple silicon. Intel Macs are not supported.
- Claude Code sign-in on a host needs a terminal on the host.
- Slice has no host key dialog yet. Trust a host key in Terminal first. An in-app dialog is planned.
- Refresh is manual. Slice reloads after its own actions and when you choose Refresh.

## Security checklist

Every change to remote repositories must keep these rules. Each row names the code that enforces the rule and the test that checks it. App tests are in the `slice` package. `slice_core` tests run with `cargo test --locked -p slice-core`. The opt-in ssh tests run with `SLICE_SSH_E2E=1 cargo test --locked ssh -- --test-threads=1`.

| Rule | Enforced in | Tested by |
| --- | --- | --- |
| 1. No user data in a remote command line. Every remote command is a constant `sh -c '<script>'` from a fixed set: probe, install, run and run app. The probe prints the fixed marker `SLICE-PROBE-1`. Run app holds only the constant path `$HOME/Applications/Slice.app/Contents/MacOS/slice` and the flag `--slice-server-stdio`. The only value in any script is a hex build ID, which only a hash can make. Paths, file names, branch names, messages, clone URLs, repository names and descriptions travel only inside protocol frames. | `command`, `BuildId` and `APP` in `src/remote/script.rs` | `remote::tests::remote_scripts_hold_no_quotes_and_only_a_checked_build_id`. `remote::tests::a_remote_repository_works_end_to_end_over_a_fake_ssh`, `local::remote_tests::a_remote_repository_opened_in_the_dialog_works_like_a_local_one` and the opt-in ssh tests stage and commit a file named `$(touch PWNED); x`, create a branch named `topic;touch${IFS}PWNED`, and check that no `PWNED` file appears. The app tests create the branch first and commit on it; the client tests commit first and then create the branch. `local::remote_tests::create_on_a_host_makes_the_first_commit_on_the_default_branch_and_names_stay_data` creates a repository on the host with a hostile name and description and checks that no `PWNED` file appears. |
| 2. Hosts are validated, and `--` comes before the host. `Host::parse` allows only ASCII letters, digits and `. - _ @ : [ ] %`, at most 255 characters, and no `-` at the start of the host or right after `@`, for typed hosts and for entries in `repositories.json`. Shell characters such as `;`, `$` and `` ` `` never reach ssh, which before OpenSSH 9.6 puts the host into a user's `ProxyCommand %h` unchanged. | `Host::parse` in `src/remote.rs`, `args` in `src/remote/ssh.rs` | `remote::tests::host_rejects_what_ssh_could_misread`, including the host `-oProxyCommand=touch X` with no file created. `remote::tests::host_allows_only_letters_digits_and_a_few_marks` and `remote::tests::host_accepts_names_users_and_addresses`. `views::add_repo::remote::tests::invalid_hosts_and_paths_say_why_inline_and_start_nothing`. `remote::tests::ssh_gets_every_hardening_option_and_the_host_after_double_dash` checks `--` before the host. |
| 3. Host keys are strict. Slice passes `-o StrictHostKeyChecking=yes -o BatchMode=yes` and never accepts a key by itself. | `HARDENING` and `args` in `src/remote/ssh.rs` | `remote::tests::ssh_gets_every_hardening_option_and_the_host_after_double_dash` |
| 4. Agent, X11 and port forwarding are off. Slice passes `-o ForwardAgent=no -o ForwardX11=no -o ClearAllForwardings=yes`. | `HARDENING` and `args` in `src/remote/ssh.rs` | `remote::tests::ssh_gets_every_hardening_option_and_the_host_after_double_dash` |
| 5. Replies are untrusted. A reply frame whose length is above `MAX_FRAME` or that fails to parse ends the connection, and so does a reply of the wrong type. On the host, an answer too large for a frame, or one that can't be encoded (such as a non-UTF-8 path), is sent as an error reply instead, so the connection stays. So does a reply that fails the checks in `src/remote/reply.rs`: every commit sha, tag sha, `Stats` key and non-empty `Target.head` must be 40 or 64 hex characters, `current` must index `branches`, the root must be an absolute path, line counts, including each snapshot commit's stats, must stay below 2^31, and every hunk must start inside its file. For the newer requests, the `Prepare` path must be absolute. A `Checkout` must have an absolute path, an empty head or a sha, and an origin, push URL and branch of at most 4096 characters with no control characters. A `Harness` account label must be at most 200 characters with no control characters. A sign-in link must start with `https://`, be at most 2048 characters and hold no whitespace or control characters, and a sign-in code must be 4 to 16 characters of `A-Z`, `0-9` and `-`. A `Prompt` reply to any request but `SignIn` ends the connection. The diff view also never expands a gap past the end of a file (`base_lines`), and `Commit::short_sha` cuts by characters. The client never uses a path from a reply for a filesystem call. All direct file work happens in `slice_core` on the host. Diff previews are budgeted by their JSON-encoded size, so even when every budgeted category is full the snapshot still fits in one frame: 512 KiB per file and 2 MiB per category (untracked, staged, unstaged, tip commit, all stash previews together, merge conflicts). A path in preview text never contains a line break. | `read_frame` and `write_frame` in `crates/slice-core/src/protocol.rs`, `Client::request` and `Client::stream` in `src/remote.rs`, `check` in `src/remote/reply.rs`, the reader thread in `Connection::start` in `src/remote/connection.rs`, `reply` in `crates/slice-core/src/protocol.rs`. File work in `slice_core::read`, `slice_core::actions`, `slice_core::worktree` and `slice_core::inbox`. | `remote::tests::a_garbled_reply_frame_ends_the_connection`, `remote::tests::an_oversized_reply_length_ends_the_connection`, `remote::tests::a_reply_to_another_request_ends_the_connection`. In `slice_core`: `protocol::tests::oversized_frames_are_refused_both_ways`, `protocol::tests::a_garbled_envelope_closes_the_connection` and `protocol::tests::an_answer_too_large_for_a_frame_goes_out_as_an_error`, `protocol::tests::an_answer_that_cant_be_encoded_goes_out_as_an_error`, `read::tests::control_byte_changes_in_every_category_fit_one_frame` and `read::tests::renamed_path_with_a_line_break_stays_one_line_of_preview`. `remote::tests::a_reply_with_a_sha_that_isnt_hex_ends_the_connection`, `remote::tests::a_reply_with_shas_that_arent_hex_in_stats_ends_the_connection`, `remote::tests::a_reply_with_hunks_past_the_file_ends_the_connection`, `remote::tests::a_reply_with_absurd_line_counts_or_a_relative_root_ends_the_connection`, `remote::tests::a_hunk_past_the_end_of_its_file_never_grows_the_base`, `remote::tests::a_short_sha_never_splits_a_character`. `remote::tests::a_bad_interim_reply_ends_the_connection` and `remote::tests::an_interim_reply_to_an_ordinary_request_ends_the_connection` cover the `Prompt` checks. No test yet sends a bad `Prepare`, `Checkout` or `Harness` reply. |
| 6. Slice neither creates nor uses an SSH control socket, and a stalled connection ends. Slice passes `-o ControlMaster=no -o ControlPath=none -o ControlPersist=no`, so a `ControlPath` in the user's config can't route Slice through an existing master connection (`ssh -G` shows `controlpath none`), and runs one `ssh` process per repository host. `-o ServerAliveInterval=15 -o ServerAliveCountMax=3` end a half-open link. A request that isn't answered in time, its write included, ends the connection with "<host> didn't answer in time. Refresh to reconnect.", and Refresh starts a new one. A sign-in on the host has 16 minutes instead. Requests are written by one writer thread, so no caller blocks on a full pipe. The upload's timeout covers the whole upload. | `HARDENING` in `src/remote/ssh.rs`, one `Client` per host from `Client::get` in `src/remote.rs`, `SIGN_IN_WAIT` and `Client::stream` in `src/remote.rs`, `Connection::call` and its writer thread in `src/remote/connection.rs`, `ssh::once` | `remote::tests::ssh_gets_every_hardening_option_and_the_host_after_double_dash`, `remote::tests::one_client_per_host`, `remote::tests::a_request_that_times_out_ends_the_connection_so_refresh_reconnects`, `remote::tests::a_server_that_stops_reading_cant_block_callers_past_their_timeout`, `remote::tests::an_upload_the_host_never_reads_times_out` |
| 7. The Slice server lives in a folder only you can write. Slice creates `~/.local/share/slice/server/<build-id>/` under `umask 077`, one folder at a time: each existing folder is checked by name before anything is created or entered below it. The upload carries its POSIX `cksum` line, and the host installs it only when `cksum` of the written file matches, so a cut-off or altered upload is deleted and nothing is installed. Every script refuses a `$HOME` that isn't a full path. It refuses to install or run when that folder, the `server` and `slice` folders above it or the server file belongs to another user, is a symlink, or is group or world writable. Both scripts then enter the build folder, check it again and use only paths inside it, so a folder above `slice` that someone else can rename can't swap the server after the checks. The `Hello` reply must carry the expected build ID, or Slice reinstalls once and then fails. An installed server that stops before its marker is also reinstalled once. Each install problem has its own exit status and message: 4 for a folder that belongs to someone else or others can write, 5 when the server can't be written, 6 for a cut-off upload, 7 for a folder Slice can't write, 8 for a file where a folder should be, 9 when `$HOME` isn't a full path. <!-- Pending Q1: drop the rest of this cell and its tests if Q1 is (b). --> The Slice app on a Mac gets the same checks for `~/Applications`, `Slice.app`, `Contents`, `MacOS` and `slice`: each is checked by name, entered and checked again. Its `Hello` reply must carry the same protocol version. | The install, run and run app scripts in `src/remote/script.rs`, `choose` in `src/remote/servers.rs`, and `Client::start` in `src/remote.rs` | `remote::tests::a_server_folder_others_can_write_is_refused`, `remote::tests::a_parent_folder_others_can_write_is_refused`, `remote::tests::remote_scripts_hold_no_quotes_and_only_a_checked_build_id`, `remote::tests::a_damaged_install_is_replaced_once`, `remote::tests::an_upload_that_is_cut_off_or_altered_is_never_installed`, `remote::tests::a_symlinked_build_folder_or_an_unsafe_one_above_it_is_refused_before_anything_is_written`, `remote::tests::a_home_that_isnt_a_full_path_is_refused_by_every_script`, `remote::tests::a_slice_app_that_never_answers_is_stopped_once_the_client_gives_up`, `remote::tests::a_server_that_never_matches_fails_after_one_reinstall`, `remote::tests::server_choice_prefers_the_installed_build_then_the_slice_app_then_an_upload`, `remote::tests::a_slice_app_others_can_write_or_a_symlinked_one_never_runs`, `remote::tests::a_mac_with_slice_serves_from_the_app_without_an_upload`, `remote::tests::a_mac_with_another_version_of_slice_gets_an_upload_or_one_sentence` |
| 8. The Slice server sets its own Git environment and stops Git when the connection ends. Every Git call goes through `isolate` in `crates/slice-core/src/command.rs`, with the 120-second timeout and process group kill (a direct `killpg` call, so the host needs no `kill` program). On stdin EOF, `slice_core::protocol::serve` exits, kills every running Git process group and stops every running sign-in. | `isolate`, `run` and `Children` in `crates/slice-core/src/command.rs`, `serve` in `crates/slice-core/src/protocol.rs` | `protocol::tests::closing_the_input_stops_running_git`, `command::tests::a_process_group_is_killed_quietly_without_a_kill_program` and `protocol::tests::closing_the_connection_stops_a_running_sign_in` in `slice_core` |
| 9. A login banner can't change what Slice reads. The probe's output counts only after its last marker line. The Slice server writes a newline and then `MARKER` before its first frame (`announce`); the newline isn't part of the marker, so a banner that ends in part of the marker can't complete it early, and the client skips everything before it. Output without the marker within `MARKER_WITHIN` (64 KiB) ends the connection. | `PROBED` and `probed` in `src/remote/script.rs`, `MARKER`, `MARKER_WITHIN`, `serve_stdio` and `skip_to_marker` in `crates/slice-core/src/protocol.rs`, the reader thread in `Connection::start` in `src/remote/connection.rs` | `remote::tests::the_probe_reads_only_what_follows_its_marker`, `remote::tests::a_login_banner_neither_breaks_the_connection_nor_forces_a_reupload`. In `slice_core`: `protocol::tests::a_banner_before_the_marker_is_skipped`, `protocol::tests::a_banner_that_ends_in_most_of_the_marker_cant_start_the_protocol_early`, `protocol::tests::a_banner_of_exactly_the_limit_still_reaches_the_server` and `protocol::tests::output_without_the_marker_is_refused_within_the_limit` |
| 10. `Prepare`, `Checkout` and `Push` run on the host with `slice_core` code. `Prepare` clones or creates through `Open::prepare`, the same code as for a local repository. `Push` re-reads the checkout on the host and pushes only when its path, origin, push URL, branch and head all equal what the client read. The push is `git push --no-force --no-follow-tags --` through `slice_core::git`, so rule 8 applies. `Prepare` refuses a destination that isn't absolute and an invalid branch name before it makes anything. It claims the folder with one `create_dir`, so of two Prepares into one folder only one proceeds, and on failure it removes the folder and any parents it made, except when only the first commit failed. `Checkout` refuses a non-UTF-8 path, an origin or push URL with a control character, and more than one push URL. `BranchPatch` refuses a base that starts with `-`. | `Open::prepare` in `crates/slice-core/src/worktree.rs`, `read` and `push` in `crates/slice-core/src/inbox.rs`, `answer` in `crates/slice-core/src/protocol.rs`, `Repo::connect` and `Repo::apply` in `src/github.rs` | `local::remote_tests::clone_on_a_host_opens_the_clone_and_refuses_an_existing_destination`, `local::remote_tests::create_on_a_host_makes_the_first_commit_on_the_default_branch_and_names_stay_data`, `views::add_repo::remote::tests::clone_and_create_say_what_is_wrong_and_start_nothing`, `tests::github_inbox::connected_pr_actions_on_a_remote_repository`. In `slice_core`: `worktree::tests::two_prepares_into_one_folder_never_both_succeed_or_leave_a_failure_behind`, `a_relative_or_tilde_destination_is_refused_and_makes_nothing`, `a_create_with_an_invalid_branch_makes_no_folder_and_can_be_retried`, `a_failed_prepare_leaves_no_folder_and_no_new_parents`, `inbox::tests::a_checkout_with_two_push_urls_or_a_line_break_in_its_url_is_refused`, `inbox::tests::an_origin_that_looks_like_an_option_is_pushed_to_as_a_url`, `read::tests::branch_patch_base_is_never_an_option`. No test yet changes the checkout on the host between the read and the push. |
| 11. Harness sign-in output is untrusted text. The Slice server relays only lines that `classify` turns into an `https://` link or a one-time code, and the client checks each again (rule 5). A line with any control character other than a tab, a final carriage return or one of the few colour codes Codex uses relays nothing, and nor does any later line of that sign-in, because such a character can hide, move or overwrite what a terminal shows. So do bidi controls, zero-width characters and line separators. Standard output and standard error are read separately, so a hiding line on one is not always seen before a link on the other; Slice still shows the link as plain ASCII before anything opens it. Slice shows them as plain text and opens only a link that passed that check (`Prompt::valid`). Only `Harness` and `SignIn` run a harness, and one sign-in runs at a time per connection. `Cancel` stops the sign-in's whole process group. | `classify` in `crates/slice-core/src/harness.rs`, `serve` in `crates/slice-core/src/protocol.rs`, `prompt` in `src/remote/reply.rs`, `Prompt::valid` in `crates/slice-core/src/harness.rs`, `open_host_link` in `src/accounts.rs` | In `slice_core`: `harness::tests::classify_finds_https_links_and_strips_trailing_punctuation`, `harness::tests::classify_never_calls_another_scheme_a_link`, `harness::tests::classify_finds_one_time_codes`, `harness::tests::classify_ignores_lines_without_a_code_token`, `harness::tests::sign_in_reads_coloured_output_and_nothing_after_a_line_that_could_hide_text`, `protocol::tests::sign_in_relays_links_and_codes_then_its_result`, `protocol::tests::a_sign_in_that_prints_only_plain_http_relays_nothing`, `protocol::tests::cancel_stops_the_sign_in_and_its_process_group`, `protocol::tests::answer_leaves_harness_requests_to_serve`. App: `accounts::tests::a_host_sign_in_shows_its_link_and_code_and_opens_the_link`, `accounts::tests::host_server::host_server_non_https_link_is_never_offered`, `accounts::tests::host_server::host_server_cancel_stops_the_sign_in`, `remote::tests::cancelling_a_stream_sends_cancel_and_returns_at_once` |
| 12. Harness processes follow fixed rules on both computers. Slice and the Slice server find `codex` and `claude` only on absolute search paths. Relative `PATH` entries are skipped. They run them with a cleared environment that keeps a fixed allowlist, `/` as the working directory, stdin closed, separate 64 KiB bounds on stdout and stderr, and their own process group, which is killed when the run ends: on cancel or timeout, and after a normal exit too, except for a sign-in on this computer that opens the browser, whose group is left alone after a normal exit so the browser stays open. A child that starts its own session (`setsid`) escapes the group kill. A status check has 20 seconds and a sign-in 15 minutes (30 seconds with test fixtures). Tests use fixture folders only and never fall back to installed tools. | `Tools::command`, `system` and `run` in `crates/slice-core/src/harness/process.rs`, `Tools::status` and `Tools::sign_in` in `crates/slice-core/src/harness.rs` | In `slice_core`: `harness::tests::a_missing_tool_is_not_installed_and_never_falls_back_to_this_computer`, `harness::tests::a_hung_or_noisy_status_check_ends_quickly_without_its_output`, `harness::tests::cancelling_a_sign_in_stops_it_and_its_helpers`, `harness::tests::a_cli_that_exits_leaves_no_background_children_behind`, `harness::tests::a_browser_sign_in_that_ends_by_itself_leaves_the_browser_it_opened`, `harness::tests::a_failed_sign_in_names_the_terminal_command_and_not_the_output`. App: `accounts::cli::tests::output_limits_and_closed_streams_do_not_hang`, `accounts::cli::tests::a_fixture_with_no_executables_cannot_fall_back_to_installed_tools`. No test runs `system`, because tests never reach installed tools. |
