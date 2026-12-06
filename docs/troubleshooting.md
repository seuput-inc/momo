# Troubleshooting

[한국어](troubleshooting.ko.md) · [Back to the README](../README.md)

| Symptom | What to check |
|---|---|
| macOS says the app is from an "unidentified developer" | Expected. The build is signed with a self-signed certificate and is not notarized by Apple. Close the warning, then within about an hour open **System Settings › Privacy & Security**, click **Open Anyway**, enter your password and click **Open**. Right-click → Open no longer skips this on macOS 15 and later. See [Signing and first launch](../SECURITY.md#signing-and-first-launch). |
| Windows SmartScreen blocks the installer | The installer is unsigned. At **Windows protected your PC**, choose **More info → Run anyway**. If **Smart App Control** blocks it, there is no per-app exception. If a company policy blocks it, ask your administrator. |
| Momo does not open on macOS 13 or older | Momo 0.132.0 and later need macOS 14 or newer. |
| After an update the previous version is back | The new version did not install completely or did not start, so the previous one was restored. That version is not installed automatically again: **Restart & install** tries it once more, and a newer release replaces it. The `app-update` lines of the [log](#logs) say what happened. |
| A HEIC photo does not open on Windows | Install Microsoft's **HEIF Image Extensions** from the Microsoft Store. |
| I closed the window but the app is still running | By design. Closing the last window only hides it, and running tasks continue. On macOS click the Dock icon; on Windows use the tray icon or start the app again. Quit with ⌘Q, the menu, or the tray menu. With **Continue interrupted work after relaunch** on (the default) it quits without asking and the tasks continue on the next launch; with it off, it asks first if tasks are running. To quit on close on Windows, turn off **Keep running in the tray when closed** in **Settings › General**. A window that is not the last one closes normally. |
| "omp not found" | Open the setup screen or **Settings › Updates & about › This computer**, read the reason, and press **Try again**. If you installed omp yourself, check `omp --version` in a terminal. If it lives somewhere unusual, set the `MOMO_OMP` environment variable to the executable's path. |
| "omp is too old" | Momo installs the omp it was tested with by itself, at that exact version, and runs that one: through npm for an omp npm installed, else with Bun. An older omp that another tool installed (Homebrew, mise) stays where it is, untouched. If the install failed, the setup screen says why and **Retry** runs it again. omp 18.18.9 or newer is required. |
| The app update fails with "rate limit exceeded" | Try again in a minute. An optional GitHub token raises the limit: `GH_TOKEN`, `gh auth login`, or the **GitHub token (optional)** field in **Settings › Updates & about**. See [Updates](updates.md). |
| Pull request features don't work | Open a Git repository, then sign in under **Settings › General › GitHub account** (or check that `gh auth status` shows you signed in). |
| Connecting to another computer says its Momo version is incompatible | The two computers run versions whose connection protocol differs. Update both with **Check for Updates…** in the app menu (or **Settings › Updates & about**), then connect again. **Settings › Devices & connections** names the version each connected computer runs. See [Remote devices](remote-devices.md). |
| A connected computer keeps dropping, or comes back slowly | Momo reconnects by itself: at once when this computer wakes, unlocks, gets its network back or its window comes to the front, and when Tailscale shows the other computer again; every second while the other computer's Momo restarts (an update); otherwise after a wait that grows to 30 seconds. "Reconnecting…" shows only after the link has been down for a few seconds, and work on the other computer keeps running meanwhile. If it never comes back, check that both computers show in `tailscale status` and that the other one runs Momo with sharing on. The `remote-link` lines of the [log](#logs) say when the link dropped and why, each attempt, and how long the outage lasted. |
| A connected computer's tab says "The device running this session is offline" while that computer shows connected | Pressing **Connect** again for a computer that was already connected (Settings › Devices & connections, or an agent's reconnect) left the open tabs on the old connection in Momo 0.61.0 and earlier. Update Momo; until then close the tab and open the session again from the sidebar. If it stays after that, press **Copy diagnostics** in Settings › Updates & about and send it with the report. |
| A task stopped after the computer slept or the network dropped | Momo waits for the connection and retries by itself. Press **Cancel** to stop waiting. |
| A tab shows "Waiting for the session" | That session is still open in another omp process: one you run in a terminal, or Momo's previous launch still closing after an update. Opening it in two places at once would split it into two files, so the tab waits and opens it by itself the moment the other one lets go; a turn the restart cut off then continues. A message you send meanwhile waits and goes out once it opens (up to 2 minutes). If it stays, close the session in the other omp (or quit that omp). **Restart** waits again. |
| Computer use asked for permission on macOS | Computer use is on by default. In Settings › Device permissions, select the Mac and check **Accessibility** and **Screen & System Audio Recording**. Choose **Allow…**, then turn on Momo in the pane that opens on that Mac. A step that failed for a missing permission shows the same button. Turn computer use off for a session with `/computer off`. |
| An MCP server is off, or its tools are missing | **Settings › Tools & extensions › MCP servers** says why on the server's row, with the fix beside it. A server found only in another tool's config (Codex, Claude Code, Cursor…) has **Use in omp**, which copies that one server into omp's own config; one turned off has **Turn on**; one marked **Sign-in needed** has **Sign in**, which opens the sign-in page on the device you are using (if the page then shows a code, paste it into the box Momo opens). Open sessions pick the change up by themselves: there is no need to restart them or to sign in from `omp` in a terminal. |
| A worktree folder of an agent or Autopilot session is gone, or the disk filled up | Momo keeps the disk it fills in check by itself, once a day: worktrees idle for 3 days lose only what tools make again (build output, installed dependencies). Whole worktrees go only by **Settings › Updates & about › This computer › Automatic cleanup** (merged, unchanged, finished automation and released worker workspaces; never one with uncommitted or unpushed work, ignored files such as `.env`, an open tab or a running agent), or when you delete one in **Resources › Storage**. A deletion is real: nothing is saved first, a merged branch goes with it and an unmerged branch stays. The first run after the update only lists what it would delete. Worktrees an earlier Momo saved are still in **Saved worktrees** in the **Work tree** view, which puts one back with **Restore**. **Settings › Updates & about › This computer › Disk** shows what is in use and has **Clean up**. |

## Install by hand

Momo installs Bun, omp and Git (on Windows) on first launch. To do it yourself:

```bash
curl -fsSL https://bun.sh/install | bash        # Windows: powershell -c "irm bun.sh/install.ps1 | iex"
bun install -g @oh-my-pi/pi-coding-agent
omp --version
```

## What first launch installs

| Item | How |
|---|---|
| Bun (required) | Bun's official install script, into `~/.bun`. No administrator rights. |
| omp (required) | `bun install -g @oh-my-pi/pi-coding-agent@<version>`, the omp this Momo was tested with, also when the omp it found is older than 18.18.9; for an omp npm installed, `npm install -g --prefix <its prefix> @oh-my-pi/pi-coding-agent@<version>` instead. Momo never runs `omp update` here, because that installs the newest omp whatever its major version. |
| Git for Windows (Windows, required) | Uses an existing install; otherwise a pinned PortableGit release, verified by SHA-256, unpacked under `%LOCALAPPDATA%\momo\tools\git`. No administrator rights. |
| Git (macOS, optional) | `xcode-select --install`. |
| GitHub CLI, Node.js (optional) | macOS: Homebrew if present, otherwise a checksum-verified archive in Momo's tools folder. Windows: `winget`, which may ask Windows for permission. |

Required items finish first; optional ones install in the background. Status and **Try again** are in **Settings › Updates & about › This computer**.

## Logs

| Log | Where |
|---|---|
| Momo's own errors and restart decisions | `~/Library/Application Support/momo/logs/gui-runtime.jsonl` (Windows: `%APPDATA%\momo\logs\gui-runtime.jsonl`) |
| omp's log | `~/.omp/logs/` (Windows: `%USERPROFILE%\.omp\logs\`) |

**Help › Send feedback** in the sidebar drafts a GitHub issue and can attach the recent Momo errors (never session content). Nothing is sent while you write it; **Continue on GitHub** opens the draft in your browser, which hands its text to GitHub in the page address, so review it there before you post.

**Settings › Updates & about › Copy diagnostics** puts the versions (with those of the paired computers connected now, never their names), how the window draws (software rendering, Reduce motion), the setup state and the last 100 entries of Momo's log (a repeated line shows once, with its count) on the clipboard with secrets, addresses and your user folder hidden (**Preview** shows exactly what is copied; nothing is uploaded). Prefer it to the raw files, which can hold file paths, addresses and other details of your machine: remove anything private before you paste lines from them.

When one session misbehaves, **Save diagnostic bundle** in that session's menu (right-click its row, or the row's ⋯) writes a zip of its transcript, its subagents' transcripts and the last request it sent, plus the **Copy diagnostics** text, to a place you pick. Secrets, addresses and your user folder are hidden in every file, but the bundle still holds the conversation; **Save diagnostic bundle (anonymized)** (or holding Option/Alt) turns the conversation's text into size markers and its paths into mock ones, keeping metadata such as model names and timings. Nothing is uploaded: read the zip before you attach it to an issue.

## Still stuck

Open an [issue](https://github.com/seuput-inc/momo/issues) with the steps to reproduce, `omp --version` and the **Copy diagnostics** text (or the Momo version, your OS and the relevant lines of the [logs](#logs)).
