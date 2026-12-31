# Troubleshooting

[한국어](troubleshooting.ko.md) · [Back to the README](../README.md)

First check **which computer runs the session**. Its tools, accounts and network determine whether the task can run. For a startup problem, check the computer where Momo fails to open. For evidence, see [Logs](#logs).

## First launch and permissions

| Symptom | What to check |
|---|---|
| macOS blocks Momo or the app won't open | Use an Apple silicon Mac with macOS 14 or later. [Verify the download and signature](../SECURITY.md#signing-and-first-launch), copy Momo to Applications and open it there. If macOS warns about the developer, use **System Settings › Privacy & Security › Open Anyway** after verification. |
| Windows blocks setup | Use the x64 installer. It is unsigned. [Check its SHA-256](../SECURITY.md#signing-and-first-launch) first. If SmartScreen offers **More info › Run anyway**, proceed only if policy permits. If blocked, contact your administrator. The desktop needs the WebView2 runtime. |
| A HEIC photo has no thumbnail on Windows | Check that Windows can preview the photo. If needed, install **HEIF Image Extensions** from Microsoft Store. |
| The agent can't see the screen or click on a Mac | In **Settings › Device permissions**, select the Mac running the session. Check **Screen & System Audio Recording** for screenshots and **Accessibility** for clicks and typing. Choose **Allow…** and grant the needed permission on that Mac. |
| Preview can't find a browser | Install Google Chrome, Microsoft Edge or Chromium on the computer running Preview. Reopen Preview. |
| Momo starts in safe mode after repeated failures | Use **Report…** to review the incident. Check the [shell log](#logs) if no window appears. Automatic setup pauses in safe mode. |

### What first launch installs

In the installed app, open **Settings › Updates & about › This computer**. Read the reason beside a failed item and choose **Retry** after correcting it. After three unsuccessful automatic attempts, Momo normally waits 24 hours before trying again. A manual retry skips that wait.

- **Bun and Git.** Momo checks Bun on both platforms. On Windows it also needs Git Bash. If Git is missing, setup verifies a pinned PortableGit download with SHA-256. On macOS, Git is optional and setup can request the Command Line Tools installer.
- **omp.** Setup requires omp if you select it or have no enabled provider CLI or direct API account registered. Momo requires [omp 19.9.0 or newer](../src/shared/omp-minimum.json) for those sessions. For a missing or outdated installation, setup targets the [tested 19.9.1](../src/shared/omp-tested.json) through npm for an npm installation or Bun otherwise. If you set `MOMO_OMP`, check that it points to an existing executable.
- **Other tools.** Setup handles optional tools in the background, including GitHub CLI, Node.js and agent-desktop. Windows may ask for permission during an installation. Tailscale setup starts when you request a connection feature.

[OMP 19.9](https://github.com/can1357/oh-my-pi/releases/tag/v19.9.0) runs image and speech generation through `eval`. If you previously set `generate_image.enabled`, `speechgen.enabled` or per-tool permissions, review `media.enabled` and `tools.approval.media` before generating media. Momo blocks hosted transforms and generic job submissions when it cannot verify that an image request will use the selected pool.

## Sessions, connections and storage

| Symptom | What to check |
|---|---|
| Closing the last window leaves tasks running | Reopen from the Dock or Windows tray. To exit, choose **Quit** or press ⌘Q on macOS. On Windows, **Settings › General › Window › Keep running in the tray when closed** controls this behavior. **Continue interrupted work after relaunch** is on by default. |
| A tab says **Waiting for the session** | Another process still holds that session. After an update, allow the previous process to finish. If you opened the same session in a terminal, close it there. The tab retries when it becomes available. |
| A task paused after sleep or a network outage | Check the host's connection. Momo retries while waiting for the internet. If the agent stopped responding, review **Live log** and use **Restart** on the affected tab. |
| A paired computer is offline or incompatible | Check both computers in `tailscale status`. Keep Momo running and sharing enabled on the host. Compare versions under **Settings › Devices & connections**. For a protocol mismatch, [update both computers](updates.md). See [reconnection and queued messages](remote-devices.md#reconnect-after-an-interruption). |
| The phone won't connect or a file disappeared from a draft | Use the current Mobile web link, check the allowed account and device block list, and approve the connection if required. Temporary uploads expire after 24 hours. Attach the file again. See [Mobile web](mobile-web.md). |
| An update failed or the previous version came back | Check `app-update` in [Logs](#logs). After a failed startup, Momo can restore the previous version and hold the failed update. Choose **Restart & install** to retry. For a GitHub rate limit, wait or check [update authentication](updates.md#github-access-and-diagnostics). |
| Pull requests are unavailable | Open a Git repository and sign in under **Settings › General › GitHub account**. Check `gh auth status` on the computer running Git. |
| Storage is full or a worktree is missing | Check **Settings › Updates & about › Storage & automatic cleanup**. Review **Disk** and **Automatic cleanup** before choosing **Clean up**. Free space and let Momo retry pending saves. Run `momo worktree ps` to locate recent session folders. Cleanup can delete a worktree permanently. |

## Accounts and usage limits

On the session host, open **Settings › Accounts** and check that the intended account is enabled and signed in. Review its usage and reset time. Adding a CLI to PATH alone does not connect an account.

**Account rotation** automatically considers eligible accounts. **Quota rotation** (default) weighs remaining usage and reset times. **Drain rotation** keeps using the current account until it is exhausted or temporarily limited. If none can serve the model, check the configured fallback models, choose another available model or wait for the reset.

**Credit use** is off by default. Where offered, enabling it allows ChatGPT credits or Claude extra usage after the plan limit. API keys can share an organization limit or balance, so a rejected key does not always trigger a switch.

## MCP servers and skills

- In the affected session, open **Settings › Tools & extensions › MCP servers**. If the tab is missing, let the session connect first. Check the server's status and the project or user scope. Use **Activate**, **Turn on** or **Sign in** as offered, then **Test connection**. For bots, check which servers the owner has allowed.
- From a Momo chat, `momo mcp list` shows servers and `momo mcp test NAME` checks one. Replace `NAME` with its listed name. Use **Add server** for a new connection. Keep credentials out of commands and diagnostic reports.
- In **Settings › Tools & extensions › Skills**, select **Refresh skills**, then check the source, scope and enabled state. Use **New managed skill** or the agent's `momo_skill` tool to manage skills. The CLI commands `momo skills list` and `momo skills get TOPIC` read the built-in catalog even with the app closed. Use a listed skill name for `TOPIC`.

## Check a session from the CLI

With Momo running, open its Terminal panel. Use `momo --help` to see the available commands. If the shell cannot find `momo`, invoke the copy supplied by Momo with `"$MOMO_CLI_COMMAND" --help` in a POSIX shell or `& $env:MOMO_CLI_COMMAND --help` in PowerShell.

| Command | What it shows |
|---|---|
| `momo device list` | Paired computers and connection state |
| `momo sessions --scope app` | Sessions in the app. Copy the ID for the next command. |
| `momo state SESSION` | Replace `SESSION` with the ID to see whether the session is starting, working, blocked, idle or stopped. |
| `momo sessions --scope stored --device Studio` | Saved sessions on a paired host. Replace `Studio` with its name or ID. |
| `momo agent-context --json` | Command scopes, flags and exit codes, plus available app actions and devices when connected |

If the control socket failed to start, restart Momo. If tools repeatedly lose their connection **inside a live bot chat**, have the bot use `momo_bot` with `action=restart_self` once. If MCP is unavailable, the bot can run `momo bot restart-self` as a standalone command in that chat. Use the session’s own CLI, for example `"$MOMO_CLI_COMMAND" bot restart-self` in a POSIX shell. This interrupts the turn and reloads only that chat. A permission refusal requires reviewing access.

## Logs

In **Settings › Updates & about › Diagnostics & about**, use **Live log** to search recent events, or **Copy diagnostics › Preview** to inspect the report before copying. It includes versions, setup state and the last 100 runtime log entries with repeats folded. Momo masks sensitive values. Review the result before sharing. For plugin problems, use **Plugin check › Run check** when available.

| Platform | Default profile folder |
|---|---|
| macOS | `~/Library/Application Support/momo/` |
| Windows | `%APPDATA%\momo` |

In that folder, `tauri-shell.jsonl` records desktop startup and `logs/gui-runtime.jsonl` records runtime events. Search for `setup`, `omp-update`, `app-update` or `remote-link`. Raw logs may contain private paths and addresses.

For a session that supports it, choose **Save diagnostic bundle** in its menu or beside **Preview**. The ZIP can include the transcript, subagent conversations and the last model request alongside diagnostics. **Save diagnostic bundle (anonymized)** replaces conversation text with size markers and masks paths. Inspect even an anonymized ZIP before attaching it.

## Still stuck

**Help › Send feedback** drafts a GitHub issue. **Continue on GitHub** sends the draft text to GitHub in the browser address before publication. Remove sensitive details first. You can also [file a bug](https://github.com/seuput-inc/momo/issues/new?template=bug_report.yml) with reproduction steps, Momo and OS versions, `omp --version` if available, and redacted diagnostics. [Report vulnerabilities privately](../SECURITY.md#reporting-a-vulnerability).
