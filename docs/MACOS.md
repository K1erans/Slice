# Install Slice on an Apple Silicon Mac

You need macOS 14 or later.

1. Download [Slice.dmg](https://github.com/K1erans/Slice/releases/latest/download/Slice.dmg).
2. Open it and drag **Slice** to **Applications**.
3. Open Slice.

Releases are signed with a Developer ID and notarized by Apple, so macOS opens them without a security warning. Local Git needs Apple's Command Line Tools: run `git --version` in Terminal and accept the prompt if there is one. Pull requests and API Bot also need [GitHub CLI](https://cli.github.com/), signed in with `gh auth login`.

## Get updates

Open **Settings → Updates** to see the build number and commit. Slice checks on launch and hourly, with retries after failures. **Check now** starts a manual check and downloads an available update even when automatic checks are paused. Keep Slice open until the new build shows as ready. Quit normally and reopen it. Slice waits for you to quit.

Updates work when Slice is `/Applications/Slice.app` or `~/Applications/Slice.app`, with that exact name. If several accounts on the Mac share a copy, only the account that installed it updates it. They need no GitHub sign-in, because the repository and its releases are public. If the repository becomes private, installed copies stop updating.

Every push to `main` that changes more than documentation publishes a release. Slice compares GitHub's SHA-256 digest with the download, then checks the app identity, version, commit, architecture, and that it carries Slice's Developer ID signature.

## Move from an older private build

Builds from before notarized releases update themselves once more through GitHub CLI, using the workflow's artifact. The update after that is the first notarized one. To skip ahead, or to move from `~/Applications` to `/Applications`:

1. Quit Slice.
2. Move `~/Applications/Slice.app` and the hidden `~/Applications/.Slice-previous.app` to the Trash.
3. Install from the disk image as above.

Settings stay in `~/.config/slice`.

## Crash logs

When something in Slice crashes, it saves a log in `~/Library/Logs/Slice` with the build, the error and where in the code it happened. Open the folder from **Settings → Updates → Crash logs**. Slice keeps the newest 20 and never sends them anywhere. A log can hold a file name or a line of text from your repository, so read it before you share it.

If Slice closed and left no log, look for a report that starts with `slice` in Console → Crash Reports. macOS writes those itself.

## Recover a previous build

Slice verifies the installation after replacing the app and restores the previous bundle if validation fails. A successful update keeps the previous version next to the app as `.Slice-previous.app`.

To restore it, quit all copies of Slice. In the Applications folder, press **Command + Shift + .** to show hidden files. Move the current app aside and rename the backup to `Slice.app`. Pause automatic updates in Settings until the next fix. You can also reinstall any earlier build from the [releases](https://github.com/K1erans/Slice/releases).

## How a release is made

The [Mac workflow](../.github/workflows/macos.yml) builds and tests an ad-hoc signed app on every pull request and push. On `main`, a separate `release` job runs [release.sh](../scripts/macos/release.sh), which signs that app, builds `Slice.dmg`, has Apple notarize it and publishes both files. It compiles and runs no project code while it holds the keys.

The keys are secrets of the `release` environment, which only `main` can use:

| Secret | What it is |
| --- | --- |
| `APPLE_CERTIFICATE_P12` | The Developer ID Application certificate and key, base64. Expires 3 January 2028. |
| `APPLE_CERTIFICATE_PASSWORD` | The password of that file |
| `APPLE_API_KEY_P8`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID` | The App Store Connect team key used for notarization |

A renewed certificate must stay on team `LM9GGH782W`. The updater refuses any other team.
