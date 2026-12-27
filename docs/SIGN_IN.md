# Sign in to Slice

On first launch, Slice walks you through three steps. You can use Git without connecting any accounts.

1. **GitHub**. Sign in to browse your GitHub repositories or choose **Continue without signing in**.
2. **Providers**. Connect Codex with ChatGPT, Claude Code, or both. With both connected, choose your **Preferred provider**. Select **Continue** or **Skip for now**.
3. **Repository**. Open a local checkout, clone a repository, create one, or select **Try the demo workspace** for sample data.

Use **Back** or select a step in the header to revisit a choice. During sign-in, use **Cancel** to return to that step.

## Connect an account

Install the command-line tool for each account you want to connect. Choose a sign-in button on Welcome or in **Settings → Account**. If Slice finds an existing session, check the account or sign-in method and select **Connect**.

- **Sign in with GitHub** uses [GitHub CLI](https://cli.github.com/manual/gh_auth_login) for GitHub.com. For a new session, copy the code and select **Open GitHub**. Enter the code on [GitHub’s device page](https://github.com/login/device) and approve GitHub CLI. Return to Slice to set up providers or skip ahead to your repositories. Cloning uses your Git credentials. Open **Pull requests** and connect a checkout separately to use the live inbox.
- **Sign in with ChatGPT** uses [Codex](https://developers.openai.com/codex/cli/reference/). Follow the browser prompts. Codex reports the sign-in method, so Slice can confirm ChatGPT access but cannot show which ChatGPT account owns it. If Codex uses an API key, change the sign-in method in Codex before you retry.
- **Sign in with Claude Code** uses [Claude Code](https://code.claude.com/docs/en/cli-reference). Follow the prompts from Claude Code. If your organization requires interactive sign-in, use the terminal and retry in Slice.

If the browser fails to open, cancel the attempt. Run the matching command in your terminal and retry in Slice. Use `gh auth login --hostname github.com`, `codex login` or `claude auth login`.

## Manage your connections

The first coding tool you connect becomes your preferred provider. You can change this during setup or use **Set as preferred** in **Settings → Account**. Signing in never starts a review or sends source code. The demo review tools still use sample results.

Slice saves your onboarding choice, account labels and preference in `connections.json` in its configuration directory. The tools manage credentials. On restart, Slice checks your saved sessions. If you quit during provider setup, Slice resumes that step. After that, launches go straight to the repository you had open last, or to the repository picker if there isn't one or it can't open. If a tool reports a different identity, reconnect to confirm it.

**Disconnect** forgets one connection. **Sign out** forgets all Slice connections and returns to Welcome. Both leave your tools signed in and preserve your repositories and Git identity. The [Mac updater](MACOS.md) needs no sign-in.

## Check a live connection

Use an account you control and a trusted checkout. Connect one provider, open the checkout and check **Settings → Account**. Quit Slice and reopen it. Confirm the same connection appears in the repository picker. Disconnect it in Slice and verify the tool still reports a signed-in session with `gh auth status`, `codex login status` or `claude auth status`.
