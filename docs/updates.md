# Updates

[한국어](updates.ko.md) · [Back to the README](../README.md)

Everything updates itself. Nothing here needs an account.

## Momo

Use **Check for Updates…** in the app menu or **Settings › Updates & about**. On macOS, keep the app in a writable place such as the Applications folder; a restart is then all an update takes.

With **Continue interrupted work after relaunch** on (the default), restarting for an update does not ask: running tasks pick up on the first launch after the update. With it off, a dialog asks first when tasks are running.

When an install starts (**Restart & install**, or **Now** on the automatic notice), the sidebar and Settings read **Installing update X…** and the buttons wait: Momo closes by itself, installs and opens again, and a second click starts nothing. On Windows the window stays usable while the installer starts, which can take a few seconds while Windows scans the new setup file.

**Install updates automatically** (Settings › Updates & about, on by default) installs a downloaded update and restarts by itself. With **Continue interrupted work after relaunch** on, it restarts as soon as no question or approval waits for you and nothing is compacting: a running task continues after the relaunch. With that setting off, or after you press **Later**, it waits for a quiet moment instead: no tab running a turn, no question waiting, and either the window out of focus or no input for 2 minutes. A minute before restarting, one quiet line in the sidebar and in Settings says so, with **Now** and **Later**; it is never a dialog. Drafts and your window layout come back as after any restart. Where Momo cannot replace itself (a read-only location or App Translocation), the switch is disabled and says why; move the app to the Applications folder.

When an update installs on a restart (**Restart & install**, **Now**, or the automatic restart) and the new version does not install completely or does not start, the previous version comes back by itself, and that version is not installed automatically again: **Restart & install** tries it once more, and a newer release replaces it. On macOS, an update installed as you quit Momo is not checked for a failed start. Momo 0.132.0 and later need macOS 14 or newer.

No GitHub account or token is needed: the repository is public, the app reads its GitHub releases directly, and it checks each download against the SHA-512 in the release metadata.

If you hit GitHub's rate limit often, you can **optionally** give the app a token. It only raises the limit; updates work without one. The app looks in this order:

1. The `GH_TOKEN` or `GITHUB_TOKEN` environment variable
2. The GitHub CLI login (`gh auth login`)
3. A [token](https://github.com/settings/tokens) saved in the **GitHub token (optional)** field of **Settings › Updates & about**, stored encrypted with the OS secure storage

## omp

omp updates itself. While Momo is open it asks `omp update --check` at launch and every 4 hours for the newest omp, in the registry you installed omp from, and updates the omp Momo runs, never another copy earlier on your `PATH`.

- **Within the major version Momo was tested with.** A newer omp of that major (18.x for an Momo tested with 18) installs on its own at its next check, at exactly that version. A new major version (18 → 19) is held: **Settings › Updates & about › This computer** says so, and **Update now** installs it. (A stricter mode, in which only versions GitHub's runners have tested against your Momo release install, of any major, is being tried and is off by default.)
- **Installed the way you installed it.** An omp installed with Bun or npm is updated by Momo to the exact version it picked, with Bun or that npm. An omp installed any other way (Homebrew, mise, the standalone build) is not updated on its own; **Update now** runs that omp's own `omp update`, which installs the newest omp whatever its major version.
- **omp's own auto-update is left as you set it** in the default mode; the stricter mode turns it off while it keeps omp current and back on when it stops, unless you changed it yourself in between.
- **If you run an omp Momo has not checked** (one you updated yourself), Momo keeps it and does not move it back. The same row says that it has not passed Momo's checks and that some features may not work.
- **Your work is not interrupted.** A running omp keeps the code it already loaded. Idle tabs restart on the new omp right away; busy tabs restart after their task finishes. Session history and drafts stay.
- **A quiet notice.** One "omp updated" notification when it finishes. If the new omp lacks a feature Momo uses, a warning names the feature.
- **On failure** the reason is kept in **Settings › Updates & about › This computer** and the next check tries again, backing off if the network keeps failing. On Windows, a locked omp file can make the install fail; the next check retries.
- **To turn it off or run it by hand,** use the **Keep tools up to date** switch (on by default; it covers omp, the tool CLIs and extensions) and the **Update now** button in the same place, or run `omp update` in a terminal. With the switch off, Momo installs no omp update at all until you press **Update now**.
- **What was installed, and when,** is in the `omp-update` lines of the [log](troubleshooting.md#logs): each check with the installed, newest and tested versions, a version held back, and each install's start and end with what started it (launch, scheduled, repair, manual or setup).
- **Remote devices update themselves.** A connected computer's omp is updated by that computer's Momo, never by this one.
- Development and test runs never update automatically.

## Tool CLIs

The command-line tools of your connected accounts (Claude Code, Codex CLI, Gemini CLI, Cursor Agent, GitHub Copilot CLI, the GitHub CLI) and the Node.js Momo installed also stay current: at launch and every 4 hours.

- **Only what is installed.** Momo never installs one, never uses administrator rights, and leaves a copy the operating system owns, another app ships inside its bundle, or an administrator-only folder owns. A copy installed some other way (a version manager, one you placed yourself) is listed with the reason it is left alone.
- **Updated by what owns it:** its own updater, npm or Bun, Homebrew, winget, or Momo's tools folder. A tool that is running updates at the next check after it quits.
- **To turn it off or run it by hand,** use the **Keep tools up to date** switch (on by default) and the per-tool **Update now** buttons in **Settings › Updates & about › This computer**. Failures are listed there and retried at the next check.
- **Remote devices update themselves.**

## Plugins, marketplaces, skills and MCP servers

Extensions omp loads stay current too: at launch and every 4 hours while Momo is open. Only what is installed is updated; nothing new is installed and no config file is edited.

- **Marketplaces** refresh their catalog. **Plugins** installed from a marketplace, npm or git update the way omp upgrades them.
- **Pinned versions are left alone.** An npm plugin installed as `pkg@1.2.3` (an exact version or a range), a git plugin pinned to a commit or version tag, an MCP server run as `pkg@1.2.3`, and a plugin linked from a local folder only report that a newer version exists.
- **Skills** update only when installed from the skills registry. A plugin's skills follow that plugin; plain local files show "local, not updated". New versions that carry scripts need your approval, so they are not installed automatically.
- **MCP servers:** unpinned `npx`, `bunx` and `uvx` packages fetch the latest on every start. Executables installed globally with `npm`, `bun`, `brew`, `pipx`, `uv` or `pip` update through the tool that installed them; installs that need system or administrator rights are left alone. Momo never edits MCP config files.
- **Your work is not interrupted.** Idle tabs reload the way `/reload-plugins` does; busy tabs wait for their turn to end. An update that could break a running MCP server waits until it stops.
- **To turn it off or run it by hand,** use the **Keep tools up to date** switch (on by default) and the per-item **Update now** buttons in **Settings › Updates & about › This computer › Extensions**. Failures and skips are listed there too.
- **Remote devices update themselves.**
