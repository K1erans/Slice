# The merge App

The merge App is a small GitHub App that runs on a server you own. It reads each repository's shared merge rules in `.github/slice-merge.yml` and merges the pull requests that an automatic rule marks Ready. It keeps working while your laptop is closed and Slice isn't running.

The App runs as the `slice-merge` program, one user service per App. Slice creates the App on GitHub, copies it to your server over SSH, shows its status in the merge queue, and pauses it. The design and its tickets are in [the auto-merge spec](AUTO_MERGE.md).

What the App does on each poll, every 30 seconds by default:

- It reads the rules file from the default branch of every repository it is installed on.
- It posts a `Slice merge` check run on each pull request's head commit with the verdict and its reasons.
- It merges a Ready pull request under an automatic rule, with the head commit pinned.
- For rules that need zero approvals, it asks GitHub to update a branch that is behind its base.
- It writes every verdict change, merge and pause to its decision log.

**Ask me** rules never merge on their own. They show **Merge** in Slice's queue.

## Before you start

You need the following:

- A server that stays on and that you reach with `ssh` from this computer. Linux (x86_64 or aarch64) and macOS (Apple silicon) work. The App runs as your own user. It doesn't need root.
- A GitHub account that owns the repositories. For an organization, you must be allowed to create GitHub Apps for it, which owners are.
- A `slice-merge` build for the server's platform that Slice can find. See [Where Slice finds slice-merge](#where-slice-finds-slice-merge).

The App polls GitHub, so the server needs no inbound traffic.

## Set up the App from Slice

1. Open **Settings → Merge App**.
2. Under **Set up merge App**, type the GitHub user or organization in **Owner**. Slice fills in the connected repository's owner, or your GitHub account.
3. Type the server in **Server**, as you'd give it to `ssh`: `devbox` or `user@host`. **Your servers** lists the hosts of your remote repositories. Click one to fill the field.
4. Click **Create on GitHub**. Your browser opens GitHub's page for a new App.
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

The App is private, so GitHub lets only its owner install it. Set up one App for each user or organization whose repositories it merges.

The App's private key goes from GitHub straight to the server and never reaches this computer. Slice passes only GitHub's one-time setup code to the server, on `slice-merge install`'s standard input over SSH, never in a command line. The code works once, within an hour of creating the App.

When a step fails, Slice shows the reason under **Setup stopped**. Click **Try again** to start over with the same owner and server.

Slice remembers the Apps it set up in `merge-apps.json` in Slice's config folder, `~/.config/slice`. When that file can't be read, **Settings → Merge App** says so, and Slice moves it to `merge-apps.json.broken` before it next saves the list. Each App in **Your merge Apps** shows its owner, its server and its status, with **Pause everything**, **Install on repositories** and **Set up again**.

## What lands on the server

Slice puts everything under your home folder. `<app>` is the App's name on GitHub in lowercase, such as `slice-merge-kk`.

| What | Where |
| --- | --- |
| The program, shared by every App | `~/.local/share/slice/merge/slice-merge` |
| The App's folder (mode 0700) | `~/.config/slice-merge/apps/<app>/`, or under `$XDG_CONFIG_HOME` when it is set |
| Config | `config.json` in the App's folder |
| Private key (mode 0600) | `app.pem` in the App's folder |
| Webhook secret (mode 0600) | `webhook-secret` in the App's folder |
| State: pause, decision log, last poll, Jev cache | `~/.local/state/slice-merge/apps/<app>/`, or under `$XDG_STATE_HOME` when it is set |
| Linux service | `slice-merge-<app>.service` in `~/.config/systemd/user/` |
| macOS service | `dev.slice.merge.<app>` in `~/Library/LaunchAgents/dev.slice.merge.<app>.plist`, with its output in `service.log` in the state folder |

One server can run several Apps, for example one for your user and one for an organization. Each App has its own folder, state folder and service. All of them use the same program. When an upgrade changes the program, every App's service restarts.

The App refuses to start when `app.pem` or the webhook secret can be read by other users. Fix that with `chmod 600 <file>`.

### Keep the App running after you log out (Linux)

A `systemd --user` service stops when your last session on the server ends, unless your user has linger turned on. Slice runs `loginctl enable-linger` during setup. Some servers don't allow that without root. Then the App's status ends with "It stops when you log out of `<server>`". Run this on the server to fix it:

	sudo loginctl enable-linger $USER

## Check the App's status

The merge queue (**Collaboration → Auto-merge**) shows the App that serves the connected repository's owner, under the queue's description. For example:

- "Merge App: running on devbox, last poll 12 s ago."
- "Merge App on devbox is stopped."
- "Merge App on devbox hasn't polled for 6 min: `<the last error>`."

Slice reads the status again on every inbox refresh. Without an App for the owner, the line says that automatic rules don't merge yet, with **Set up merge App**.

On the server, the same sentence comes from:

	~/.local/share/slice/merge/slice-merge --app <app> status

Add `--json` for the full status as one line of JSON.

## Pause the App

A pause takes effect before the App's next merge. A merge the App has decided on but not yet sent is cancelled.

From Slice:

- In the merge queue, click **Pause this repository** or **Pause everything**. A banner shows who paused it and when. Click **Resume** or **Resume everything** in the banner to undo it.
- In **Settings → Merge App**, click **Pause everything** on the App. Click **Resume everything** to undo it.

Slice records your GitHub login as the person who paused. Connect GitHub in Slice to pause or resume, from the queue or from Settings.

From a terminal on the server:

	~/.local/share/slice/merge/slice-merge --app <app> pause acme/slice --by kk
	~/.local/share/slice/merge/slice-merge --app <app> pause --all --by kk
	~/.local/share/slice/merge/slice-merge --app <app> resume acme/slice --by kk
	~/.local/share/slice/merge/slice-merge --app <app> resume --all --by kk

Without `--by`, the App records `$USER`. While a repository is paused, its check runs say so, and the App merges nothing and updates no branch there.

`--app <app>` picks the App. You can leave it out when the server runs one App.

## Read the decision log

The App logs every verdict change, merge, branch update, pause, resume and error.

In Slice, click **History** in the merge queue. A panel opens on the right with the newest 200 entries for the connected repository, newest first.

From a terminal on the server, print the log as JSON lines, for one repository or for all of them:

	~/.local/share/slice/merge/slice-merge --app <app> log acme/slice
	~/.local/share/slice/merge/slice-merge --app <app> log

The log is capped in size and survives restarts.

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

## Upgrade the App

Run the setup again. In Slice, click **Set up again** on the App in **Settings → Merge App**. On the server, run `slice-merge setup` again.

The upgrade replaces the program, key and service, and keeps the state folder. It keeps the fields you added to `config.json`: `interval_secs`, `jev_key_path`, `webhook`, `api_url` and `jev_url`. In Slice, setting up again for the same owner replaces that owner's entry.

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

1. Built into Slice. Release builds don't include it yet.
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
| `mode` | `automatic`: the App merges when the rule is Ready. `ask`: Slice shows **Merge** and you click it. When a pull request matches both kinds, automatic wins. |
| `merge_method` | `squash` (the default), `merge` or `rebase`, limited to what the repository allows. |
| `approvals` | Approvals needed. Zero is allowed. Automatic rules count only approvals of the head commit. `ask` rules follow GitHub's review decision. |
| `when` | Conditions. All of them must hold. Without `when`, the rule applies to every pull request. |

`trusted` lists the people, besides maintainers, whose Slice statuses count for door conditions.

### The floor

Every rule also needs the floor, which you can't remove:

- The pull request isn't a draft and isn't from a fork.
- GitHub reports it as mergeable: no conflicts, and branch protection is satisfied.
- Required checks passed on the head.
- Nobody has an outstanding request for changes.
- It has no `do-not-merge` label.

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
| `never_touches` | No changed file matches any of the globs. |
| `files_at_most` | At most this many files changed. Lock and generated files don't count. |
| `lines_under` | Fewer than this many lines changed. Lock and generated files don't count. |
| `risk_tier` | Slice's risk tier is one of `trivial`, `lite` and `full`. |
| `approved_by` | One of the listed logins approved. |
| `no_unresolved_threads: true` | No review thread is unresolved. |
| `checks_passed` | Every named check passed on the head. A pending check is Waiting. A failed, cancelled or missing check is Blocked. |
| `doors: two_way_only` | Slice's door assessment says every change is a two-way door. |
| `declared_door_matches: true` | The door the author declared matches Slice's assessment. |
| `bot_score` | A bot's newest score for the head is at least `at_least`. `from` is the bot's login. `find` is a template with exactly one `{n}`, such as `"Confidence score: {n}/5"`. |
| `jev` | Every function-sized chunk of the changed code scores at least `at_least` (0 to 1) for each `statement`. Allowed only in `ask` rules for now. |

Door conditions count a `Slice / door` status only from a maintainer or someone in `trusted`. Renamed files count under both paths.

### Globs match whole path segments

`*` matches within one segment, `?` one character, and `**` any number of segments. A pattern without a wildcard matches only a file with exactly that path.

Write `migrations/**` for everything under a folder. A bare `migrations` matches only a file named `migrations` at the top of the repository, so `never_touches: ["migrations"]` lets a pull request that changes `migrations/0042_drop_users.sql` merge. Slice refuses `migrations/` and `./migrations/**` with an error that says what to write instead, but it can't tell a bare folder name from a file name.

### Bot scores need a check suite on the head

A bot score counts from a review on the head, a check run or commit status on the head, or a pull request comment edited after the head arrived. To date the head, Slice and the App use the time GitHub created the head's first check suite. GitHub creates check suites on each push for every installed GitHub App with checks permission on the repository. The merge App has that permission, so a repository with the merge App installed always has one. Without such an App, a score in a comment never counts, and the condition stays Waiting with "`<bot>` hasn't scored the latest push yet".

### When the rules file is broken

A missing, unreadable or wrong-version rules file stops all merges in that repository. The error shows on every pull request's `Slice merge` check run and above Slice's queue. Errors name the line.
