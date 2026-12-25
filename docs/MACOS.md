# Install Slice on an Apple Silicon Mac

Use macOS 14 or later and an account with read access to the private Slice repository on GitHub. Slice arrives ready to run. You do not need Rust or the full Xcode app.

**Moving from a build with the previous bundle identifier?** Quit the app and install the new build manually once. Move any existing `Slice.app` and hidden `.Slice-previous.app` backup out of `~/Applications` first. The new updater only accepts bundles with the `io.github.K1erans.Slice` identifier.

**Updates stopped with "GitHub returned incomplete or unexpected build information"?** Builds 4 and earlier check the repository's old name, so they cannot update since the rename to Slice. Install build 6 or later manually once. Later builds identify the repository by its ID and keep updating after a rename.

Settings now live in `~/.config/slice` by default. To keep your preferences, copy the contents of your previous configuration directory into the new folder before first launch. Select your theme again in Settings → Appearance and check your automatic update preference in Settings → Updates.

## Install once

1. In Terminal, run `git --version`. If macOS prompts you to install Command Line Tools, complete that step for local Git.
2. Install [GitHub CLI](https://cli.github.com/) in the default Homebrew location with `brew install gh`. If you already have it, run `gh auth status`. To sign in, run `gh auth login --hostname github.com` and use an account with access to the repository and its Actions artifacts.
3. In the repository’s **Actions** tab, open the latest successful **Slice for Mac** run on `main`. Download **Slice-macOS-arm64**. Expand the downloaded ZIP and then **Slice.zip** to get **Slice.app**.
4. In Finder, choose **Go → Home**. Create an **Applications** folder there if needed. Move **Slice.app** into that folder. The updater expects `~/Applications/Slice.app` with that exact name.
5. Open Slice. These private builds are ad-hoc signed and lack Apple notarization. If macOS asks you to confirm the developer, verify the build came from this repository. Follow [Apple’s instructions](https://support.apple.com/en-us/102445) for opening a trusted app in **System Settings → Privacy & Security**. Leave Gatekeeper enabled.

## Get updates

Open **Settings → Updates** to see the build number and commit. Slice checks on launch and hourly, with retries after failures. **Check now** starts a manual check and downloads an available update even when automatic checks are paused. Keep Slice open until the new build shows as ready. Quit normally and reopen it. Slice waits for you to quit.

Only successful pushes to `main` from this repository’s macOS workflow qualify. Slice compares GitHub’s authenticated SHA-256 digest with the download, then checks the app identity, version, commit, architecture, and code signature. Anyone able to change this workflow on `main` can distribute updates. The GitHub CLI handles authentication independently of the pull request inbox.

When offline, keep using the installed version. If the check fails, verify that `gh auth status` shows the right GitHub.com account. Ensure GitHub CLI is in `/opt/homebrew/bin`, `/usr/local/bin`, or `/usr/bin`. Then choose **Check now**. If the latest artifact expired, the next push to `main` that changes more than documentation produces a new build.

## Recover a previous build

Slice verifies the installation after replacing the app and restores the previous bundle if validation fails. A successful update keeps the previous version in the same folder as the app.

| Installed app | Backup |
| --- | --- |
| `~/Applications/Slice.app` | `.Slice-previous.app` |

To restore a backup, quit all copies of Slice. In the Applications folder under Home, press **Command + Shift + .** to show hidden files. Move the current app aside and rename the matching backup to the original app filename. Pause automatic updates in Settings until the next fix. You can also reinstall from a known good build. Neither operation requires removing repositories or app settings.
