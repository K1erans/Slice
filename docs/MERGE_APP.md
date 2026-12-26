# The merge App

The merge App is a small GitHub App that runs on a server you own. It reads each repository's shared merge rules in `.github/slice-merge.yml` and merges the pull requests that an automatic rule marks Ready. It keeps working while your laptop is closed and Slice isn't running.

The App runs as the `slice-merge` program, one user service per App. Slice creates the App on GitHub, copies it to your server over SSH, shows its status in the merge queue, and pauses it. The design and its tickets are in [the auto-merge spec](AUTO_MERGE.md).

What the App does on each poll, every 30 seconds by default:

- It reads the rules file and the review settings file from the default branch of every repository it is installed on, except archived ones. GitHub makes those read-only, so the App skips them until a poll finds them unarchived.
- It posts a `Slice merge` check run on each pull request's head commit with the verdict and its reasons.
- It merges a Ready pull request under an automatic rule, with the head commit pinned, then comments on the pull request with what the rule checked. Right before the merge it reads the pull request again and judges it again. It merges only when the same rule is still Ready on the same head and base. Otherwise it logs the merge as cancelled, and the next poll judges the pull request again. When an earlier merge in the same poll cancelled it, the App polls that repository again 2 seconds later instead of waiting for the interval, and up to 3 times more while GitHub is still checking whether the pull request can merge. What remains is the moment between that last read and GitHub handling the merge. In that moment the pinned head covers a push, and GitHub's branch protection covers required checks and required reviews. Another change in that moment, such as a new label, isn't seen. The rules and review settings files are read once per poll, so a change to them applies from the next poll. When GitHub refuses the merge, the App sends it again after 10 minutes, or as soon as the head, the pull request or the base commit changes.
- It asks GitHub to update a branch that is behind its base, but only under an automatic rule that needs zero approvals, and only when being behind is the one thing the verdict waits for.
- It scores the Jev statements of shared rules with its own Typesafe key.
- It writes every verdict change, merge and pause to its decision log.

**Ask me** rules never merge on their own. They show **Merge** in Slice's queue. A shared **Ask me** rule with a Jev statement still needs the App: Slice shows the scores from the App's `Slice merge` check run for the current head, and the statement waits with "Checked by the merge App" until that report arrives.

## Before you start

You need the following:

- A server that stays on and that you reach with `ssh` from this computer. Linux (x86_64 or aarch64) and macOS (Apple silicon) work. The App runs as your own user. It doesn't need root.
- A GitHub account that owns the repositories. For an organization, you must be allowed to create GitHub Apps for it, which owners are.
- A `slice-merge` build for the server's platform that Slice can find. See [Where Slice finds slice-merge](#where-slice-finds-slice-merge).

The App polls GitHub, so the server needs no inbound traffic.

## Set up the App from Slice

1. Open **Settings → Server Apps**.
2. Under **Set up merge App**, type the GitHub user or organization in **Owner**. Slice fills in the connected repository's owner, or your GitHub account.
3. Type the server in **Server**, as you'd give it to `ssh`: `devbox` or `user@host`. **Your servers** lists the hosts of your remote repositories. Click one to fill the field.
4. Click **Create on GitHub**. Slice shows **Getting `<server>` ready** for a few seconds: it checks that the server's service manager answers and that it has room, and copies `slice-merge` there. Then your browser opens GitHub's page for a new App. GitHub creates the App only once the server can run it.
5. On GitHub, check the name and click **Create GitHub App**. Slice names the App `Slice merge (<owner>)`. You can change the name before you create it, for example when GitHub says the name is taken.
6. GitHub sends your browser back to Slice, and the tab says "The merge App is created". Go back to Slice.
7. Wait while Slice shows **Installing the App on `<server>`**. Slice copies `slice-merge` to the server and hands it GitHub's one-time setup code. The server exchanges the code with GitHub for the App and its key, writes the config and starts the service.
8. When Slice shows **`<app>` is set up**, click **Install on repositories**. GitHub's install page opens.
9. On GitHub, choose the repositories the App may merge in, and click **Install**.

If you close GitHub's page by mistake, click **Open GitHub again**. **Cancel** stops the setup. Slice waits for GitHub for up to one hour.

GitHub asks for these permissions when it creates the App:

| Permission | Access |
| --- | --- |
| Contents | Read and write |
| Pull requests | Read and write |
| Checks | Read and write |
| Commit statuses | Read |
| Metadata | Read |

These cover everything the App reads, including the role of approvers past the 100th review (`collaborators/{login}/permission`).

The App is private, so GitHub lets only its owner install it. Set up one App for each user or organization whose repositories it merges.

The App's private key goes from GitHub straight to the server and never reaches this computer. Slice passes only GitHub's one-time setup code to the server, on `slice-merge install`'s standard input over SSH, never in a command line. The code works once, within an hour of creating the App.

When a step fails, Slice shows the reason under **Setup stopped**. Click **Try again** to start over with the same owner and server. When GitHub already created the App but the server didn't use its code, Try again installs that App without opening GitHub, for up to an hour, so no second App is created. When the install fails after the server saved the key, Slice keeps the App in the list and shows **`<app>` isn't running yet** with **Finish install**. Fix what the error says, then click Finish install, which runs an upgrade. When GitHub created the App but the key never reached the server, the App can't be finished: Slice shows **`<app>` can't run** with **Forget it**, which removes it from the server and the list. Then delete it on GitHub and set up again.

When the server's answer is lost, for example because the connection dropped, Slice asks the server which Apps it has with `slice-merge apps`. Slice takes an App as the setup's only when the server installed it with this setup's code: install keeps a fingerprint of that code in the App's folder, and Slice compares it with the code it holds. Slice remembers that App with its status. Any other App on the server, such as a teammate's, stays out of Slice's list and replaces nothing. When the server has no such App, the setup stopped and Slice keeps GitHub's code. When Slice can't ask, it says so and keeps the code. Try again with a code kept this way asks that server the same question before it installs. Slice also asks when it was closed during an install, or restarted since: before each install it writes the owner, the server and the code's fingerprint, never the code, to `merge-app-unsure.json` in its config folder, and removes them once it knows how the install ended. When that server can't be asked, setup stops and offers **Set up anyway**, which creates a new App without checking. If the older App is on that server, it keeps running and can merge, and Slice doesn't list it: delete it on GitHub. When the server said it didn't use the code, Try again installs right away.

Slice remembers the Apps it set up in `merge-apps.json` in Slice's config folder, `~/.config/slice`. When that file can't be read, **Settings → Server Apps** says so, and Slice moves it to `merge-apps.json.broken` before it next saves the list. Each App in **Your merge Apps** shows its owner, its server and its status, with **Pause everything**, **Install on repositories** and **Set up again**. When the App runs another build than Slice, **Upgrade** comes first. When it runs this build but its service isn't running, for example after you closed an unfinished setup, **Finish install** comes first instead: it runs an upgrade, which writes a missing service and starts it. An App that a later setup replaced shows a **Replaced** badge and **Stop and remove from server…** instead. An App whose status can't be read also offers **Stop and remove from server…**. See [Set up again](#set-up-again).

## What lands on the server

Slice puts everything under your home folder. `<app>` is the App's name on GitHub in lowercase, such as `slice-merge-kk`.

| What | Where |
| --- | --- |
| The program, shared by every Slice server App (`slice-app merge`, `slice-app api`, …) | `~/.local/share/slice/app/slice-app` |
| The App's folder (mode 0700) | `~/.config/slice-merge/apps/<app>/`, or under `$XDG_CONFIG_HOME` when it is set |
| Config | `config.json` in the App's folder |
| Private key (mode 0600) | `app.pem` in the App's folder |
| Webhook secret (mode 0600) | `webhook-secret` in the App's folder |
| State: pause, decision log, last poll, Jev cache, when the App first saw each head (`heads.json`) | `~/.local/state/slice-merge/apps/<app>/`, or under `$XDG_STATE_HOME` when it is set |
| Linux service | `slice-merge-<app>.service` in `~/.config/systemd/user/` |
| macOS service | `dev.slice.merge.<app>` in `~/Library/LaunchAgents/dev.slice.merge.<app>.plist`, with its output in `service.log` in the state folder |

One server can run several Apps, for example one for your user and one for an organization. Each App has its own folder, state folder and service. All of them use the same program. When an upgrade changes the program, every App whose service is running restarts. A stopped App stays stopped.

To move an App to another server, stop it on the old server before you copy anything, so that the two servers never run it at once:

1. On the old server, run `~/.local/share/slice/merge/slice-merge --app <app> uninstall`. It stops and disables the App's service, deletes its service file, and moves the App's folder to `removed/<app>-<time>/` in `~/.config/slice-merge` (or `$XDG_CONFIG_HOME/slice-merge`), where `<time>` is the Unix time. It prints that path. It also says to delete the App on GitHub. Don't, because you are moving the App. The state folder stays where it is. Nothing is deleted.
2. Copy the moved folder to the App's folder on the new server and the state folder to its state folder, at the places in the table above for that server: `~/.config/slice-merge/apps/<app>/` and `~/.local/state/slice-merge/apps/<app>/`, or under `$XDG_CONFIG_HOME` and `$XDG_STATE_HOME` when the new server sets them. Keep each file's mode, as `rsync -a` does. `config.json` names files by their full paths. Correct every one that differs on the new server: `key_path`, `secret_path`, `state_dir`, and any you added yourself, such as `jev_key_path`, and copy the files they name.
3. Copy a `slice-merge` build for the new server's platform there (see [Build slice-merge](#build-slice-merge)) and run `./slice-merge --app <app> upgrade`. It installs itself as `~/.local/share/slice/merge/slice-merge`, then writes and starts the App's service, as in [Upgrade the App](#upgrade-the-app). On Linux it also asks for linger. When the server doesn't allow that, turn linger on yourself (see below).

The App merges nothing between steps 1 and 3. A pause carries over, because you copy the state folder after the old App stopped.

The state folder holds when the App first saw each pull request's head (`heads.json`). Without it, the App counts every open pull request's head as first seen at its next poll, so bot comments already posted on those pull requests stop counting until the bot posts again, which bots usually do on the next push. Reviews, check runs and statuses on the head keep counting. See [Bot scores need a check suite on the head](#bot-scores-need-a-check-suite-on-the-head).

The App refuses to start when `app.pem` or the webhook secret can be read by other users. Fix that with `chmod 600 <file>`.

### Keep the App running after you log out (Linux)

A `systemd --user` service stops when your last session on the server ends, unless your user has linger turned on. Slice runs `loginctl enable-linger` during setup. Some servers don't allow that without root. Then the App's status ends with "It stops when you log out of `<server>`". Run this on the server to fix it:

	sudo loginctl enable-linger $USER

## Check the App's status

The merge queue (**Collaboration → Auto-merge**) shows the App that serves the connected repository's owner, under the queue's description. For example:

- "Merge App: running on devbox, last poll 12 s ago."
- "Merge App on devbox is stopped."
- "Merge App on devbox hasn't polled for 6 min: `<the last error>`."

Slice reads the status when this page opens and again on every inbox refresh while it shows. Without an App for the owner, the line says that automatic rules don't merge yet, with **Set up merge App**.

On the server, the same sentence comes from:

	~/.local/share/slice/merge/slice-merge --app <app> status

Add `--json` for the full status as one line of JSON.

## Pause the App

A pause takes effect before the App's next merge. A merge the App has decided on but not yet sent is cancelled.

From Slice:

- In the merge queue, click **Pause this repository** or **Pause everything**. A banner shows who paused it and when. Click **Resume** or **Resume everything** in the banner to undo it.
- In **Settings → Server Apps**, click **Pause everything** on the App. Click **Resume everything** to undo it.

By default a paused App also stops updating branches. To keep pull requests up to date with their base while nothing merges, turn on **Keep updating branches** next to the pause buttons before you pause. The switch is off when Slice starts. The banner, or the paused line in Settings, says when a pause keeps updating branches.

Slice records your GitHub login as the person who paused. Connect GitHub in Slice to pause or resume, from the queue or from Settings.

From a terminal on the server:

	~/.local/share/slice/merge/slice-merge --app <app> pause acme/slice --by kk
	~/.local/share/slice/merge/slice-merge --app <app> pause --all --by kk
	~/.local/share/slice/merge/slice-merge --app <app> pause --all --by kk --keep-updating-branches
	~/.local/share/slice/merge/slice-merge --app <app> resume acme/slice --by kk
	~/.local/share/slice/merge/slice-merge --app <app> resume --all --by kk

Without `--by`, the App records `$USER`. While a repository is paused, its check runs say so, and the App merges nothing there. It updates no branch either, unless the pause was made with `--keep-updating-branches`. Then the check run's title reads "Paused by kk, still updating branches", and its summary adds "Branches are still brought up to date." When everything and a repository are both paused, the pause of everything decides, except that branches are updated only when both pauses keep updating them. `slice-merge status` lists each pause and whether it keeps updating branches. `pause.json` and `status --json` store it as `keep_updating_branches`. The field is left out when it is off, so older pause files still load. In Slice, the Keep updating branches switch is kept per App. An App too old to know the flag makes Slice say to upgrade it first, then pause again.

`--app <app>` picks the App. You can leave it out when the server runs one App.

## Read the decision log

The App logs every verdict change, merge, branch update, pause, resume and error.

In Slice, click **History** in the merge queue. A panel opens on the right with the newest 200 entries for the connected repository, newest first. A merge lists each condition its rule met, the same lines as the [merge comment](#what-the-app-posts-when-it-merges).

From a terminal on the server, print the log as JSON lines, for one repository or for all of them:

	~/.local/share/slice/merge/slice-merge --app <app> log acme/slice
	~/.local/share/slice/merge/slice-merge --app <app> log

The log is capped in size and survives restarts.

## What the App posts when it merges

When GitHub confirms a merge, the App posts one comment on the pull request:

	**Auto-merged** by Slice merge under rule **Docs** (squash, at 4f2a1c9).

	- ✓ Open and not a draft
	- ✓ Not from a fork
	- ✓ No conflicts, and branch protection is satisfied
	- ✓ Required checks passed
	- ✓ No changes requested
	- ✓ Not labelled do-not-merge
	- ✓ Only touches docs/** or **/*.md

It names the rule, the merge method and the head commit, then lists each floor item, the approvals when the rule needs any, and each condition the rule met. The App comments once per merge. It doesn't comment when GitHub refuses the merge, when the head moves during the merge, or when a pause cancels it. When GitHub refuses the comment, the App logs the error and doesn't try again. The rule's name and each line show as written: the App escapes Markdown in them, so `docs/**` isn't bold and `@name` mentions no one. When the lines would pass GitHub's length limit for a comment, the last line says how many were left out. The App's **Pull requests: read and write** permission covers the comment.

## Set up the App from a terminal


`slice-merge setup` does what Slice does, on the server itself. Use it when you prefer SSH or don't run Slice.

1. Copy a `slice-merge` build for the server's platform to the server. See [Build slice-merge](#build-slice-merge).
2. Connect with a port forward, so that a browser on your computer reaches the server's setup page:

		ssh -L 8765:127.0.0.1:8765 devbox

3. Run setup with the same port:

		./slice-merge setup --port 8765 --owner acme --org

   Leave out `--org` for a user account. Without `--owner`, setup asks for the owner on the terminal. Without `--port`, it picks a free port and prints the `ssh -L` line to use.
4. Open the URL that setup prints in your browser, then create the App on GitHub as in [Set up the App from Slice](#set-up-the-app-from-slice).
5. Setup installs the App and its service, then prints the status and the install page. Open the install page and choose the repositories.

Before setup spends GitHub's code, it checks the paths, that the service manager answers, and that there is room for the program. When an install fails after the code is spent, `slice-merge install` prints `{"code_spent":true,"app":…,"app_id":…,"key_saved":…}` on standard output, so Slice can keep the App. `key_saved` is true when the App's key and `config.json` are on the server, and only then does Slice offer **Finish install**.

`slice-merge apps` prints the Apps installed on the server as JSON: `[{"app":…,"app_id":…,"code_fingerprint":…}]`. It lists every App folder whose `config.json` holds an App ID. `code_fingerprint` is the BLAKE3 hash, in hex, of the GitHub code the App was installed with. `slice-merge install` writes it to the file `installed` in the App's folder, next to `config.json`. It is `null` for an App an older build installed. Slice uses it when an install's answer is lost. Slice runs it from the build it just uploaded, so an older `slice-merge` on the server doesn't stop the check.

## Upgrade the App

Slice shows each App's build next to its own: in **Settings → Server Apps** next to the App's name, and in the queue's App line. A release of Slice and the `slice-merge` it carries share one build, the release workflow's run number and commit. "App build 413, same as Slice" means there is nothing to do. When a side has no build, such as a development build or a server from before builds were reported, that side shows its version string instead: "App 0.1.0 · Slice build 413", or "App 0.1.0, same as Slice" when neither has a build and the versions match.

Slice offers Upgrade when the App's version or build differs from its own, older or newer. A build that only one side reports counts as a difference. Then the line turns gold, for example "App build 412 · Slice build 413", and Slice shows **Upgrade to build 413** in Settings and **Upgrade** in the queue.

Upgrade needs no code from GitHub and changes nothing on GitHub. Over SSH, Slice uploads the `slice-app` binary it carries to the server's staging folder, with the same check as setup, and runs `slice-app merge --app <name> upgrade`. That command:

1. installs itself as `~/.local/share/slice/app/slice-app` when its bytes differ from the one there, and keeps the previous program as `slice-app.prev`;
2. deletes its own staging folder, and any other that nothing changed for two hours;
3. rewrites any legacy standalone `slice-merge` or `slice-api` service unit to point to `slice-app <subcommand>` (saving the old unit file for rollback);
4. restarts the service of the App it was asked for (writing and starting a missing one), and restarts every other running Slice App across all families on that server while leaving stopped Apps stopped;
5. watches every previously-running service and the requested App for about 15 seconds, rolling back both the binary and any migrated units if a service fails to stay up;
6. prints the App's status, which Slice shows.

When a watched service stops or keeps restarting, the upgrade puts the previous program back, restarts those services, and fails with "The new build didn't keep `<app>` running (…), so the previous build is back."

Upgrade never touches an App's key, `config.json` or state folder, and it changes a service file only to write a missing one. If the App's own service won't restart, Upgrade shows that error, and the new program stays installed. Another App's restart error is printed on the server only. When the App's `config.json` is broken, Upgrade still installs the program, restarts the services and deletes those staging folders, then shows the config error.

While an upgrade runs, **Set up again** and **Create on GitHub** are off, so two installs never race on one server.

## Set up again

**Set up again** in **Settings → Server Apps**, or `slice-merge setup` on the server, creates a new GitHub App. It gets a new name on GitHub, its own folder, state folder and service, and the current program. To move the program alone to a new build, use [Upgrade](#upgrade-the-app) instead. The fields you added to the old App's `config.json` (`interval_secs`, `jev_key_path`, `webhook`, `api_url` and `jev_url`) stay with the old App. Add them to the new App's `config.json`, and turn on its webhook on GitHub again if you used one. Running setup again for an App of the same name keeps those fields and upgrades that App in place.

Slice lists the old App as **Replaced** under the new one: "Replaced by `<new app>`, but it still runs on `<server>` and can merge. Stop it there, then delete it on GitHub." Until you remove it, the old App keeps merging. Setup for the same App name replaces that App's entry in place.

To take the old App off the server, click **Stop and remove from server…** on its row and confirm. Slice then:

1. pauses everything on that App;
2. runs `slice-merge --app <app> uninstall` on the server, which stops and disables the service, deletes the service file, and moves the App's folder, key included, to `~/.config/slice-merge/removed/<app>-<time>`. The state folder stays;
3. forgets the App.

Then delete the App on GitHub: **Developer settings → GitHub Apps → `<app>` → Advanced**. Slice's note after the removal says the same.

To remove an App from a terminal on the server, pause it, then run:

	~/.local/share/slice/merge/slice-merge --app <app> uninstall

`uninstall` always needs `--app`. It works when the App's `config.json` is broken or gone: it removes the service and moves any folder aside. It exits with code 3 only when the server has neither the App's folder nor its service. On macOS, when `launchctl bootout` fails, `uninstall` asks `launchctl print`. It goes on only when the agent isn't loaded, and otherwise stops with the error and keeps the agent's file.

## Turn on webhooks

Webhooks are optional. Each delivery wakes the poller for its repository, so merges happen in seconds instead of at the next poll. The poll still reads everything from GitHub, so a missed delivery costs at most one interval. Turn them on only when the server can take HTTPS traffic from GitHub.

1. Put a reverse proxy with HTTPS in front of a local port, for example Caddy with `reverse_proxy 127.0.0.1:8787`.
2. Add a `webhook` block to the App's `config.json`. `secret_path` is the file setup wrote:

	```json
	"webhook": {
		"listen": "127.0.0.1:8787",
		"secret_path": "/home/you/.config/slice-merge/apps/<app>/webhook-secret"
	}
	```

3. Restart the service: `systemctl --user restart slice-merge-<app>` on Linux, or `launchctl kickstart -k gui/$(id -u)/dev.slice.merge.<app>` on macOS.
4. On GitHub, open the App's settings. Under **Webhook**, select **Active** and enter the proxy's public URL. Keep the secret that is already there. It is the one in `webhook-secret`.
5. Under **Permissions & events**, subscribe to the events that should wake the App: Pull request, Pull request review, Check run, Check suite, Status and Push.

The App rejects deliveries without a valid signature and ignores duplicates.

## Where Slice finds slice-merge

Slice needs a `slice-merge` build for the server's platform. It looks in these places, in order:

1. Built into Slice. The Mac release build carries `slice-merge` for all three platforms, built by the release workflow.
2. `~/.config/slice/merge-app/<platform>/slice-merge`, in Slice's config folder.
3. `merge-app/<platform>/slice-merge` next to the `slice` program.
4. `slice-merge` next to `slice`, when the server has the same platform as this computer. A development build puts it there after `cargo build -p slice-merge`.

`<platform>` is `linux-x86_64`, `linux-aarch64` or `macos-aarch64`. When Slice finds no build, its error names the folder to put one in.

## Build slice-merge

For a Linux server, build a static musl binary:

	cargo build --locked --release -p slice-merge --target x86_64-unknown-linux-musl

If the build stops because `x86_64-linux-musl-gcc` is missing, use the system `gcc`:

	CC_x86_64_unknown_linux_musl=gcc cargo build --locked --release -p slice-merge --target x86_64-unknown-linux-musl

For aarch64, use [cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild):

	cargo zigbuild --locked --release -p slice-merge --target aarch64-unknown-linux-musl

The binary is `target/<arch>-unknown-linux-musl/release/slice-merge`. Copy it to `~/.config/slice/merge-app/linux-<arch>/slice-merge`. For a macOS server, run `cargo build --locked --release -p slice-merge` on a Mac and copy `target/release/slice-merge` to `~/.config/slice/merge-app/macos-aarch64/slice-merge`.

## Write merge rules

The App and Slice read the same rules from `.github/slice-merge.yml` on the default branch. A rules file on another branch has no effect. Edit the rules in Slice under **Automations → Merge rules**, or by hand. [The spec's rules file](AUTO_MERGE.md#rules-file) has a full example.

A personal merge rule lives on your device. To move it into the shared file, open it in the editor and click **Share this rule**. Slice shows the diff, then commits the file or opens a pull request. After a commit, Slice removes the personal copy. After a pull request, the personal rule stays, marked "Sharing in pull request #n", until the default branch's file holds a rule of that name. See [Share a personal rule](AUTO_MERGE.md#share-a-personal-rule).

	version: 1
	trusted: [kk]
	rules:
	  - name: Docs
	    mode: automatic
	    merge_method: squash
	    approvals: 0
	    when:
	      only_touches: ["docs/**", "**/*.md"]

Each rule has these fields:

| Field | Meaning |
| --- | --- |
| `name` | Unique in the file. Reasons and the log name the rule by it. |
| `mode` | `automatic`: the App merges when the rule is Ready. `ask`: Slice shows **Merge** and you click it. When a pull request matches several rules, the verdict closest to merging counts: Ready, then Waiting, then Blocked. Between two Ready rules, the automatic one wins; any other tie goes to the rule listed first. |
| `merge_method` | `squash` (the default), `merge` or `rebase`, limited to what the repository allows. |
| `approvals` | Approvals needed. Zero is allowed. Automatic rules count only approvals of the head commit. `ask` rules follow GitHub's review decision. |
| `when` | Conditions. All of them must hold. Without `when`, the rule applies to every pull request. A `when` with nothing under it (`when:` or `when: {}`) is an error: "when needs conditions; leave it out to apply to every pull request". |

`trusted` lists the people, besides maintainers, whose Slice statuses count for door conditions.

### The floor

Every rule also needs the floor, which you can't remove:

- The pull request isn't a draft and isn't from a fork.
- GitHub reports it as mergeable: no conflicts, and branch protection is satisfied.
- Required checks passed on the head.
- Nobody has an outstanding request for changes.
- It has no `do-not-merge` label.
- Automatic rules only: it doesn't change `.github/slice-merge.yml`, `.github/slice-review.yml`, a file under `.github/workflows/` or a CODEOWNERS file, by its new or old path, in any case. Such a pull request is Blocked with "Changes the merge rules (.github/slice-merge.yml): merge it in Slice or on GitHub", so it can't loosen the rules that judge it.

For required checks, as for `checks_passed`, the worst result counts when runs of one name come from different check suites or Apps. A re-run in the same suite replaces the earlier run.

The App reads up to 3,000 changed files per pull request, as many as GitHub lists. When a pull request changes more, the path, size, risk and Jev conditions and the rules-file floor item are Blocked with "Too many changed files to read", in the App and in Slice.

### Conditions

| Key | Holds when |
| --- | --- |
| `author` | The author is one of the listed logins. |
| `base_branch` | The base branch matches the glob. |
| `head_branch` | The head branch matches the glob. |
| `label` | The pull request has every listed label. |
| `label_absent` | The pull request has none of the listed labels. Case is ignored. |
| `touches` | Any changed file matches one of the globs. |
| `only_touches` | Every changed file matches one of the globs. |
| `never_touches` | No changed file matches any of the globs. Case is ignored, so `src/auth/**` catches `src/Auth/x.cs`. |
| `files_at_most` | At most this many files changed. Every changed file counts. |
| `lines_under` | Fewer than this many lines changed. Lock files, such as `Cargo.lock`, don't count. Minified and bundled files and source maps count. |
| `risk_tier` | Slice's risk tier is one of `trivial`, `lite` and `full`. Lock files don't count toward its size. A change that touches a sensitive path from the [review settings](#review-settings) is `full`, including the old path of a renamed file, in any case. |
| `approved_by` | One of the listed logins approved. |
| `no_unresolved_threads: true` | No review thread is unresolved. |
| `checks_passed` | Every named check passed on the head. A pending check is Waiting. A failed, cancelled or missing check is Blocked. When runs of one name come from different check suites or Apps, the worst result counts. |
| `doors: two_way_only` | Slice's door assessment says every change is a two-way door. |
| `declared_door_matches: true` | The door the author declared matches Slice's assessment. |
| `bot_score` | A bot's newest score for the head is at least `at_least`. `from` is the bot's login. The bot's template is in the [review settings](#review-settings). Without one, the condition is Blocked. A pull request comment that names commits, with a commit link or a full SHA, counts only for a head it names. When a post holds the template more than once, its last match counts. Across posts, the newest post wins. |
| `jev` | Every chunk of the changed code is within the bound of each statement: `{ statement, at_least }` or `{ statement, at_most }`, from 0 to 1. See [Jev statements](#jev-statements). |

Door conditions count a `Slice / door` status only from a maintainer or someone in `trusted`. Renamed files count under both paths.

### Globs match whole path segments

`*` matches within one segment, `?` one character, and `**` any number of segments. A pattern without a wildcard matches only a file with exactly that path.

Write `migrations/**` for everything under a folder. A pattern without a wildcard names one file, so a bare `migrations` would protect nothing under the folder. In `only_touches` and `never_touches`, Slice and the App refuse a name with no wildcard and no dot inside its last part, such as `migrations` or `Dockerfile`. A dot at the start or end doesn't count, so `.github` and `.env` are refused too. The error says to write `migrations/**` for the folder or `**/migrations` for a file of that name, such as `.github/**` or `**/.env`. They also refuse `migrations/` and `./migrations/**`, with an error that says what to write instead.

Matching is case-sensitive, except in `never_touches` and the sensitive paths, which ignore case.

### Bot scores need a check suite on the head

A bot score counts from a review on the head, a check run or commit status on the head, or a pull request comment edited after the head arrived. A comment that names commits, with a commit link or a full SHA, also has to name the head. A bot that started on an older commit can post after a new push. If its comment names that older commit, it doesn't count. A comment that names no commit counts on its edit time alone. To date the head, the App uses the later of two times: when GitHub created the head's first check suite, and when the App first saw the head on the pull request. It keeps that first sight in `heads.json` in its state folder and publishes it in its check run. It forgets a repository's heads only after a poll in which every installation listed its repositories, so a failed listing never resets them. Slice uses the later of GitHub's time (the first check suite, or a force push) and the App's first sight from its `Slice merge` check run.

GitHub creates check suites on each push for every installed GitHub App with checks permission on the repository. The merge App has that permission, so a repository with the merge App installed always has one. Without such an App, a score in a comment never counts, and the condition stays Waiting with "`<bot>` hasn't scored the latest push yet".

GitHub records no push time for a fast-forward. Without a running merge App, Slice has only GitHub's time, so a head that arrived by fast-forward can look older than it is, and a bot comment edited before the push can still count in Slice. Only the App merges on its own, and its first sight closes that gap.

After you upgrade to an App that records first sight, open pull requests count from the upgraded App's first poll. A bot score posted before the upgrade stops counting until the bot posts again. Those pull requests wait. They never merge early. The same happens when the App's state folder is lost or `heads.json` can't be read: bot comments already posted on open pull requests count again only when the bot posts again, usually after a new push. Copy the state folder when you move the App to another server.

### Jev statements

A `jev` condition asks Jev whether a statement is true of each chunk of the changed code. Write the statement the positive way, and use `at_most` for something that must not be true:

	jev:
	  - { statement: "makes network calls", at_most: 0.3 }

TypeSafe's guidance for Jev is to ask the positive form and treat a low score as a pass, because negative wording such as "makes no network calls" reads less reliably. A statement takes exactly one of `at_least` or `at_most`. Neither or both is an error that names the line. Start at 0.7 for a statement that should be true and at 0.3 for one that should be false, as TypeSafe suggests. The rule editor offers **should be true** or **should be false** next to the statement, with the number beside it, and starts at those values.

Jev conditions work in automatic rules as well as in **Ask me** rules. Before you save an automatic rule with a Jev condition, update Slice, then upgrade the merge App with **Upgrade** or `slice-merge --app <name> upgrade` (see [Upgrade the App](#upgrade-the-app)). An older App refuses the whole rules file, so until it is upgraded every pull request is Blocked with the rules file's error, "Jev conditions are allowed only in Ask me rules until the Jev check is proven", naming the line. An older Slice shows that error above its queue, but it doesn't stop the upgraded App.

- `at_least` holds when every chunk scores at or above the number. The reason names the lowest chunk.
- `at_most` holds when every chunk scores at or below the number. The reason names the highest chunk: "“makes network calls”: src/net.rs:5-7 scored 0.92, must be at most 0.3".

A chunk is a changed range widened to the block between blank lines around it, at most 120 lines. Lock files and files that match `jev.skip` in the review settings are left out. Minified files, bundles and source maps are read. Changed lines are judged by their new version. A block of lines that a change only removes, with nothing but blank lines in its place, is judged by the removed lines and their context, read at the merge base. That holds in a file that adds code elsewhere too, so a deleted check is judged even when the same file gains new code. These make the condition Blocked:

- a changed file that Jev can't read, such as a binary, naming the file;
- a chunk longer than 24,000 characters, naming the chunk;
- a statement with nothing to read: "Jev has nothing to read for “…”";
- more changed files than GitHub lists: "Too many changed files to read". Jev isn't asked;
- on the App, more scores for one head than its Jev cache keeps (20,000, statements times chunks): "Jev can't read this much changed code at once (2100 chunks for 12 statements): leave it out with jev.skip in .github/slice-review.yml". Jev isn't asked, since a restart would buy again the scores the cache couldn't keep.

Every Jev call asks the model `jev-1.16.0`, TypeSafe's long-term support release: the App, Slice's personal rules, and guided review. Scores are cached by statement, chunk text and model, so a new model asks again.

Who asks Jev depends on the rule:

- **Shared rules:** the App asks, with its own Typesafe key from `jev_key_path`. Without a key, every Jev condition waits with "Jev isn't set up on the server". The App never asks about a pull request from a fork, because no rule can merge one: its Jev conditions wait with "Jev doesn't score pull requests from forks", with or without a key, or say "Too many changed files to read" past GitHub's limit. Slice shows the App's result from its `Slice merge` check run for the current head. Until that report arrives, or when it is for another head or from an App Slice doesn't trust, the statement waits with "Checked by the merge App". Slice trusts the merge App it set up for the owner, or any GitHub App except GitHub Actions when it set up none.
- **Personal rules:** Slice asks, with the key connected in **Settings → Guided review → Connect Jev**. It asks only for pull requests where that personal rule is one of your steps, each time one gets a new head, and reads every head's files again when the review settings change which files Jev skips. Scores are cached on this device in `jev-scores.json` in Slice's config folder (mode 0600), so reopening a pull request or restarting Slice asks nothing again. The step shows each statement with the chunk that decides it and its score. A statement a shared rule that applies to the pull request also names is the App's to score; its line is marked "Scored by the merge App". **Re-run** shows when Slice scores at least one of the step's statements, and asks again for the current head without the cache. After a run that failed partway, it keeps the scores that run got and asks only for the rest. Without a key, the step waits with a link to Settings. A refused key says so. A rate limit or another error waits until **Re-run** or a new head. If GitHub won't give the pull request's merge base, the step says Slice couldn't read where the pull request branches from, and tries again on the next refresh or **Re-run**.

### When the rules file is broken

A missing, unreadable or wrong-version rules file stops all merges in that repository. Unreadable includes a folder, a symlink, a file over 1 MiB and a file that isn't UTF-8. The error shows on every pull request's `Slice merge` check run and above Slice's queue. Errors name the file and the line. Slice still reads the other facts about each pull request.

## Review settings

Merge rules say only what a merge needs. How reviewers look at code is in `.github/slice-review.yml`, read from the default branch by the App and by Slice:

	risk:
	  sensitive: ["**/auth/**", "migrations/**"]
	jev:
	  skip: ["vendor/**"]
	bots:
	  "greptile-apps[bot]": { find: "Confidence score: {n}/5" }

| Key | Meaning |
| --- | --- |
| `risk.sensitive` | Globs that make a change Full risk. They ignore case, apply to every changed file, lock files included, and match a renamed file's old path too. Left out, the built-in list applies: `**/auth/**`, `**/crypto/**`, `**/security/**` and `**/*secret*`. `[]` means nothing is sensitive. |
| `jev.skip` | Globs of files Jev leaves out, such as vendored binaries. Lock files are always left out. |
| `bots.<login>.find` | Where the bot's score sits in its posts: a template with exactly one `{n}` and at least two other characters, one a letter or digit, such as `"Confidence score: {n}/5"`. A `-` right before `{n}` is refused, and so is a digit, or a point and a digit, right after it (`{n}.0/5`). The `{n}` can't sit in anything a post is read without. Markdown, spacing and case don't matter. Slice and the App read a post as GitHub shows it, and leave out what GitHub doesn't show as the bot's own words: code, quotes, struck text, image alt text, link reference definitions and link titles, HTML comments, footnotes nothing refers to, HTML tag attributes (block tags separate words; other tags join them, as on GitHub), and `<blockquote>`, `<q>`, `<pre>`, `<code>`, `<kbd>`, `<samp>`, `<del>`, `<s>` and `<strike>` elements, each up to where GitHub ends it (an unclosed `<q>` or `<del>` ends with its paragraph). They do read `<details>` and `<template>`, and read `<script>`, `<style>` and `<textarea>` tags and their content as the text GitHub shows. A match needs a character that isn't a letter or a digit, or the start or end of the text, on both sides, so `{n}/5` doesn't read "4/50". A negative number is no score. |

Every section is optional. Edit the file in Slice under **Automations → Review settings**, which shows the diff and then commits the file or opens a pull request, or edit it by hand.

- Without the file, shared rules use the built-in settings: the built-in sensitive paths, no Jev skips and no bot templates. That holds in the App and in Slice's queue. Your personal rules, Automations and AI review use the sensitive paths saved on your device for the repository instead.
- An empty file, or one with only comments, `---` or `~`, means the built-in settings.
- With the file, its settings win in the App, the queue, Automations and AI review.
- A broken or unreadable file stops every merge in the repository, as a broken rules file does. The error and its line show on every `Slice merge` check run, which names `.github/slice-review.yml`. Automations and AI review then use the built-in settings.
