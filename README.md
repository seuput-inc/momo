<div align="center">

**English** · [한국어](README.ko.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="resources/brand/wordmark-dark.svg">
  <img src="resources/brand/wordmark-light.svg" alt="Momo" height="64">
</picture>

**Run AI agents in parallel and review their work in one desktop app for macOS and Windows.**

<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-mac-arm64.dmg"><img src="resources/brand/download-macos.svg" alt="Download for macOS (Apple Silicon)" width="280" height="64"></a>
<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-windows-setup.exe"><img src="resources/brand/download-windows.svg" alt="Download for Windows (x64)" width="280" height="64"></a>

[![Latest release](https://img.shields.io/github/v/release/seuput-inc/momo?style=flat-square&color=F5654D)](https://github.com/seuput-inc/momo/releases/latest)
![macOS and Windows](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Windows-F5654D?style=flat-square)
[![Apache-2.0 license](https://img.shields.io/badge/license-Apache--2.0-F5654D?style=flat-square)](LICENSE)

<sub>English &amp; Korean UI · Powered by Rust (<code>momo-core</code> + Tauri 2) · Open source under Apache-2.0</sub>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/hero-dark.webp">
  <img src="docs/media/hero.webp" alt="A Momo session with a question, parallel tasks and the Work Board" width="880">
</picture>

<sub>Example workspace with synthetic project data.</sub>

</div>

## Choose a runtime for each tab

Run **Claude Code**, **Codex**, **Antigravity**, **Direct API** and the optional [`omp`](https://github.com/can1357/oh-my-pi) side by side. Pick a runtime and model in the composer. Direct API connects to OpenAI, Anthropic, Gemini, OpenRouter or your own OpenAI-compatible endpoint.

## Follow the work in chat

- **Work Card** — Follow each step on a Manus-style vertical timeline. A single-line pill pairs the tool with its action. Expand an edit to review the diff in an inline drawer. By default, the collapsed card shows the latest three steps and a faded half-row of the previous step, updating as work progresses.
- **Inline visuals** — Agents can combine 34 [`momo_ui` components](resources/gui-bridge/modes/a2ui-catalog.json) directly in a reply, including `Diagram` (Mermaid or SVG), `Media`, `File`, `Diff`, `Chart`, `Table`, `Stat`, `Model3D` and `ImageCompare`, a before/after slider. Each visual sits in the conversation without an extra frame around the group.
- **Questions and bot cards** — Pick an option or type an answer in chat. In group chats, answer questions from local and paired bots above the message box. Bot notes, handoffs and automation results share the same layout. Permission requests use a separate approval card. When a bot requests a group move, the card appears on the original computer even if the bot manager is closed.
- **Attachments** — Pick, paste or drop a file to add a removable filename chip. Long paths stay out of the draft unless you type them. You can send a file on its own.

## Arrange your workspace

Drag the top tabs to reorder them. Bot home and page tabs show each bot’s avatar and a spinner while it works. Replies leave tabs in place, and Momo restores the order after a restart or reconnect. Split chats, files, terminals and previews into rows or columns. Use separate Git worktrees for parallel edits.

<table>
<tr>
<td width="50%" valign="top"><b>Work Board</b><br>See which workers are running, which questions need you and what changed across sessions.<br><a href="docs/media/split-board.webp"><img src="docs/media/split-board.webp" alt="Split sessions with the Work Board" width="100%"></a></td>
<td width="50%" valign="top"><b>Right panel</b><br>Open Work, Explorer, Agents, Source Control, Checks, Terminal or Preview beside a project chat.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/files-dark.webp"><img src="docs/media/files.webp" alt="Project files beside a conversation" width="100%"></picture></td>
</tr>
</table>

Preview uses an installed browser, looking for Chrome, Edge and Chromium in that order. Idle tabs can sleep to free memory, and Momo can resume interrupted work after a restart.

## Keep project notes in a home repo

Open **Home repo** in the desktop sidebar to connect a private GitHub repository you can write to or create a new one. If the firewall blocks an existing repository, the curator can connect a sanitized private copy while leaving the original intact. Paired computers check their own GitHub access before connecting.

Keep decisions, playbooks and fixes in Markdown. Press ⌘E (Ctrl+E on Windows) to switch between reading, editing and a split live preview. Complete headings and tags, link mentions and explore the graph by project or around one document. Press ⌘K (Ctrl+K on Windows) to filter and preview results ranked by text and links.

Momo reindexes only the sections you change. Agents use the index to find relevant notes. From the first successful check in a regular chat, bot chat or worker session, Momo can extract a fix from a Korean or English answer. The curator checks proposals for sensitive information and processes a batch after three proposals or ten minutes. Momo saves fixes verified in two separate runs as reusable skills.

Review five health indicators in the **Inbox**. See why proposals dropped out, when the curator will run next and how many votes are in. Choose **Repair documents** or let the curator work when idle. Use **Undo** to reverse a change without losing its history. The curator uses local rules by default. To enable AI, choose a model under **Settings › Orchestration › Home repo curator**. For read-only access from another agent, choose **Copy external MCP config** in the home repo menu.

## Delegate to bots

**Living-Face** bots show their status through animated expressions. Open **Items**, **Chats** or **Settings** beside a bot chat. Chat, previews and speech hide repeated or punctuated `NO_REPLY` markers while keeping the text before them.

- **Parallel work** — Bots track tasks on the Work Board with `momo_item` and delegate independent tasks to multiple workers. Schedule one-off or recurring runs with `momo_schedule` while Momo is open on the selected device.
- **Local memory** — Save project decisions with `momo_memory`. With `momo_recall`, a bot can find messages and links across its own sessions, excluding hidden and deleted chats.
- **Skills and MCP** — Bots can turn repeated successes into skills and refine them using version history and outcomes (`momo_skill`). All runtimes share Momo’s own skill store and MCP server configuration.

The five [bundled packs](resources/momo-builtin/builtin-packs.json) are [pstack](resources/momo-builtin/pstack/), [ECC](resources/momo-builtin/ecc/), [Ponytail](resources/momo-builtin/ponytail/), [Interfaces](resources/momo-builtin/interfaces/) and [Matt Pocock](resources/momo-builtin/matt/). Momo also includes [app and mobile emulator skills](resources/momo-builtin/skills/) and [formal verification](resources/momo-builtin/formal/).

## Models, accounts and costs

- **Model picker** — Browse by provider. Each model appears once, even when several accounts or runtimes offer it.
- **Quota and failover** — Momo rotates accounts based on remaining quota and reset times. You can also keep using one until it runs out. Model pools distribute work by role, remaining quota and load. Configure automatic failover per role to switch models on quota limits or service errors.
- **API cost estimates** — Provider-reported costs take priority, including $0. Otherwise Momo estimates what subscription and CLI tokens would cost at published API rates for [129 models from `pi-catalog`](native/momo/crates/agent/src/agent/api-prices.json), including cache reads and writes. Partial totals start with `~`. An unknown cost appears as `—`.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/models-dark.webp">
  <img src="docs/media/models.webp" alt="Model settings, accounts and usage limits" width="680">
</picture>

## Work across devices

<table>
<tr>
<td width="65%" valign="top"><b>Windows and remote computers</b><br>Run a project in a registered WSL distribution on Windows. Connect to <a href="docs/remote-devices.md">another computer</a> running Momo over your own Tailscale network.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/devices-dark.webp"><img src="docs/media/devices.webp" alt="Device and connection settings" width="100%"></picture></td>
<td width="35%" valign="top"><b>Mobile web (beta)</b><br><a href="docs/mobile-web.md">Enable Mobile web</a> to steer sessions from your phone with an allowed Tailscale account. Off by default.<br><a href="docs/media/phone.webp"><img src="docs/media/phone.webp" alt="A session in a phone browser" width="65%"></a></td>
</tr>
</table>

## Install and first launch

Download the installer above and [verify its SHA-256](SECURITY.md#signing-and-first-launch) against the release before opening it.

- **macOS 14+ (Apple Silicon)** — Open `momo-mac-arm64.dmg` and drag Momo to Applications. Momo is self-signed and has no Apple notarization. If macOS blocks the first launch, dismiss the warning and choose **System Settings → Privacy & Security → Open Anyway**.
- **Windows 10/11 x64** — Run `momo-windows-setup.exe`. The installer is unsigned. If SmartScreen warns you, choose **More info → Run anyway** for the verified download. Smart App Control can block installation and has no per-app exception.

Sign in to your CLI or add a Direct API key. OMP sessions require [omp 19.9.0 or newer](src/shared/omp-minimum.json) and Bun 1.4.4 or newer. Momo installs the [tested omp version](src/shared/omp-tested.json) as needed. Review tool permissions before opening a project. Your runtime and connected services may receive prompts, attachments and tool results.

### Local data

| Platform | App data | User configuration | Git worktrees |
|---|---|---|---|
| macOS | `~/Library/Application Support/momo` | `~/.momo` | `~/momo/workspaces` |
| Windows | `%APPDATA%\momo` | `%USERPROFILE%\.momo` | `%USERPROFILE%\momo\workspaces` |

User configuration includes `skills/`, `bots/` and MCP server settings in `mcp.json`. Projects can also provide `.momo/skills/` and `.momo/mcp.json`. To keep new worktrees, check records and Cargo builds on another drive, see [external development storage](.momo/rules/control-tools.md#external-development-storage-1425).

## Build from source

Install Git, Bun and the [pinned Rust toolchain](native/momo/rust-toolchain.toml). On Windows, enable Developer Mode and follow the [Windows setup guide](docs/windows-dev.md) for MSVC and symlinks.

```bash
git clone -c core.symlinks=true https://github.com/seuput-inc/momo.git
cd momo
bun install --frozen-lockfile
bun run dev
```

`bun run dev` prepares the native binaries and Tauri host as needed, starts the renderer with hot reload and uses a separate `momo-dev` profile.

The release workflow builds the Windows `agentctl` test executable once. Ten parallel groups verify its SHA-256 digest before testing. Six Windows app test groups prepare during the build, and service tests start as soon as their executable is ready. On macOS, Clippy checks native build targets and tests in parallel. The target check precedes the packaged app smoke test, and the test code check precedes the signed app update check. After the memory upgrade check, the Tauri host and Preview tests run in parallel. Windows `agentctl` and three macOS Rust test groups each save their incremental compilation data before cleanup.

- [Rust workspace](native/momo/Cargo.toml) (`bun run build:native`) — `momo-agent`, `momo-agentctl`, `momo-base`, `momo-checks`, `momo-cli`, `momo-core`, `momo-remote`, `momo-services`, `momo-shellenv`, `momo-sysproxy`.
- [Separate Tauri build](native/momo/crates/tauri-shell/Cargo.toml) (`bun run build:tauri`) — `momo-tauri-shell` with `momo-shell` and `momo-shell-preview`.

## Docs

- [Mobile web](docs/mobile-web.md) · [Remote devices](docs/remote-devices.md) · [Updates](docs/updates.md) · [Troubleshooting](docs/troubleshooting.md) · [Windows development](docs/windows-dev.md)
- [Work Board](docs/work-board-design.md) · [Work Card](docs/work-card-design.md) · [Inline visuals](docs/design/a2ui.md) · [Development rules](AGENTS.md) · [Changelog](CHANGELOG.md) · [v0.18.80](CHANGELOG.md#01880---2027-01-02)

## Contributing · Security · License

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Apache License 2.0](LICENSE) · [Notice](NOTICE) · [Third-party notices](THIRD_PARTY_NOTICES.txt) · [`momobot` MIT License](LICENSES/MIT-momobot.txt)

Made by [@SeuPut0705](https://github.com/SeuPut0705)
