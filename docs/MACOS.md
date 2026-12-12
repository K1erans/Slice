# Install Mila on an Apple Silicon Mac

Use macOS 14 or later and an account with read access to [Mila’s private builds](https://github.com/K1erans/mila/actions/workflows/macos.yml). Mila arrives ready to run. You do not need Rust or the full Xcode app.

## Install once

1. In Terminal, run `git --version`. If macOS prompts you to install Command Line Tools, complete that step for local Git.
2. Install [GitHub CLI](https://cli.github.com/) in the default Homebrew location with `brew install gh`. If you already have it, run `gh auth status`. To sign in, run `gh auth login --hostname github.com` and use an account with access to the repository and its Actions artifacts.
3. Open the latest successful **Mila for Mac** run on `main`. Download **Mila-macOS-arm64**. Expand the downloaded ZIP and then **Mila.zip** to get **Mila.app**.
4. In Finder, choose **Go → Home**. Create an **Applications** folder there if needed. Move **Mila.app** into that folder. The updater expects `~/Applications/Mila.app` with that exact name.
5. Open Mila. These private builds are ad-hoc signed and lack Apple notarization. If macOS asks you to confirm the developer, verify the build came from this repository. Follow [Apple’s instructions](https://support.apple.com/en-us/102445) for opening a trusted app in **System Settings → Privacy & Security**. Leave Gatekeeper enabled.

## Get updates

Open **Settings → Updates** to see the build number and commit. Mila checks on launch and hourly, with retries after failures. **Check now** starts a manual check and downloads an available update even when automatic checks are paused. Keep Mila open until the new build shows as ready. Quit normally and reopen it. Mila waits for you to quit.

Only successful pushes to `main` from this repository’s macOS workflow qualify. Mila compares GitHub’s authenticated SHA-256 digest with the download, then checks the app identity, version, commit, architecture, and code signature. Anyone able to change this workflow on `main` can distribute updates. The GitHub CLI handles authentication independently of the pull request inbox.

When offline, keep using the installed version. If the check fails, verify that `gh auth status` shows the right GitHub.com account. Ensure GitHub CLI is in `/opt/homebrew/bin`, `/usr/local/bin`, or `/usr/bin`. Then choose **Check now**. If the latest artifact expired, a new push to `main` produces a new build.

## Recover a previous build

Mila verifies the installation after replacing the app and restores the previous bundle if validation fails. A successful update keeps the previous app at `~/Applications/.Mila-previous.app`. To restore it yourself, quit all copies of Mila. In the Applications folder under Home, press **Command + Shift + .** to show hidden files. Move the current app aside and rename **.Mila-previous.app** to **Mila.app**. Pause automatic updates in Settings until the next fix. You can also reinstall from a known good build. Neither operation requires removing repositories or app settings.
