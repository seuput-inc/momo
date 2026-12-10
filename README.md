<div align="center">

**English** · [한국어](README.ko.md)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="resources/brand/wordmark-dark.svg">
  <img src="resources/brand/wordmark-light.svg" alt="Momo" height="64">
</picture>

**Rust-first multi-agent desktop studio for macOS and Windows.**

<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-mac-arm64.dmg"><img src="resources/brand/download-macos.svg" alt="Download for macOS (Apple Silicon)" width="280" height="64"></a>
<a href="https://github.com/seuput-inc/momo/releases/latest/download/momo-windows-setup.exe"><img src="resources/brand/download-windows.svg" alt="Download for Windows (x64)" width="280" height="64"></a>

[![Latest release](https://img.shields.io/github/v/release/seuput-inc/momo?style=flat-square&color=F5654D)](https://github.com/seuput-inc/momo/releases/latest)
![macOS and Windows](https://img.shields.io/badge/platform-macOS%20%C2%B7%20Windows-F5654D?style=flat-square)
[![Apache-2.0 license](https://img.shields.io/badge/license-Apache--2.0-F5654D?style=flat-square)](LICENSE)

<sub>English &amp; Korean UI · Powered by Rust (`momo-core` + Tauri 2) · Open source under Apache-2.0</sub>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/media/hero-dark.webp">
  <img src="docs/media/hero.webp" alt="Momo desktop workspace showing the Peach-Orb titlebar, composer runtime selector, collapsible tool and diff cards, inline visual, and live work board" width="880">
</picture>

<sub>Captured from a clean Momo build with synthetic project data — no real accounts or repositories.</sub>

</div>

## Three agent runtimes, zero lock-in

Momo's Rust core (`trait AgentAdapter`) runs three runtime families side by side — switch per tab directly from the composer:

- **Provider CLIs** — Claude Code, Codex, and Antigravity using your local CLI installs and credentials.
- **Direct LLM APIs** — OpenAI, Anthropic, Gemini, OpenRouter, and custom OpenAI-compatible endpoints without a wrapper CLI.
- **Optional `omp` adapter** — Drives stock [`omp`](https://github.com/can1357/oh-my-pi) on your machine (never forked or modified) when you want its full extension and session ecosystem.

## Built for parallel agent work

<table>
<tr>
<td width="50%" valign="top"><b>Orca-style desktop UX &amp; split view</b><br>Unified single custom titlebar on Windows and macOS, up to four sessions side by side, Git worktrees, and a live Work Board tracking subagents, todos, checks, and diffs. Multi-session idle hibernation and Rust process-tree memory guards keep long sessions lean.<br><a href="docs/media/split-board.webp"><img src="docs/media/split-board.webp" alt="Momo split view with parallel agent sessions and the live Work Board" width="100%"></a></td>
<td width="50%" valign="top"><b>Rich native chat UI &amp; workspace panel</b><br>Inline HTML visuals, collapsible tool and diff cards, approval cards, viewport jump rail, unread indicator, and link peek cards — paired with Files, Changes, Preview, and Terminal beside the conversation.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/files-dark.webp"><img src="docs/media/files.webp" alt="Momo chat UI with collapsible tool and diff cards beside the Files workspace panel" width="100%"></picture></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Autopilot &amp; Living-Face bots</b><br>Unattended Autopilot runs audit, implement, verify, and commit in their own Git worktree guided by <code>AUTOPILOT.md</code> (<a href="docs/autopilot.md">how it works</a>). Built-in Living-Face bots give scheduled and background assistants expressive animated faces (incorporating <a href="LICENSES/MIT-momobot.txt"><code>momobot</code></a> under the MIT License).<br><a href="docs/media/autopilot.webp"><img src="docs/media/autopilot.webp" alt="Momo Autopilot run on the Work Board alongside Living-Face bot status cards" width="100%"></a></td>
<td width="50%" valign="top"><b>Models, runtimes &amp; accounts</b><br>Configure Provider CLIs, Direct LLM API keys, and multiple subscription accounts with live usage gauges, then assign model roles in seconds.<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/models-dark.webp"><img src="docs/media/models.webp" alt="Momo Settings showing configured agent runtimes, provider accounts, and usage windows" width="100%"></picture></td>
</tr>
<tr>
<td width="50%" valign="top"><b>Windows WSL host &amp; Remote devices</b><br>On Windows, run sessions inside your existing registered WSL distros — Momo does not modify existing WSL distros or settings and does not use containers. Or drive sessions on another of your computers over your own Tailscale network (<a href="docs/remote-devices.md">setup</a>).<br><picture><source media="(prefers-color-scheme: dark)" srcset="docs/media/devices-dark.webp"><img src="docs/media/devices.webp" alt="Momo Settings for Windows WSL execution host, Tailscale remote devices, SSH, and Mobile web" width="100%"></picture></td>
<td width="50%" valign="top"><b>Mobile web (beta, off by default)</b><br>Steer running tasks from your phone over your own Tailscale network — no pairing code, with opt-in push notifications (<a href="docs/mobile-web.md">setup</a>).<br><a href="docs/media/phone.webp"><img src="docs/media/phone.webp" alt="Momo Mobile web view on a 390px phone viewport steering an active session" width="45%"></a></td>
</tr>
</table>

### Also included

- **Resume after restart &amp; hibernation.** Quit, crash, or update mid-task and Momo picks sessions back up where they stopped; idle tabs hibernate cleanly under Rust process-tree memory guards.
- **Local memory &amp; skill packs.** Built-in local memory recalls prior decisions across projects; ships with [Ponytail](https://github.com/DietrichGebert/ponytail), [pstack](https://github.com/cursor/plugins/tree/main/pstack), and [ECC](https://github.com/affaan-m/ECC) skills.
- **Local-first privacy.** Sessions, settings, credentials, and memory stay on your machines with zero telemetry. Mobile web and remote devices operate exclusively on your Tailscale network.

## Install &amp; data paths

1. **Download** the installer above. macOS: drag **Momo** to Applications. Windows: run `momo-windows-setup.exe`.
2. **Launch** Momo and pick a runtime — sign in to a Provider CLI, add a Direct API key, or let Momo install stock `omp` on demand.

**First launch.** Momo is signed with its own certificate but not notarized by Apple, and the Windows installer is unsigned, so each system warns once ([why, and how to check your download](SECURITY.md#signing-and-first-launch)):

- **macOS:** open Momo, close the warning (don't move it to the Trash), then in **System Settings → Privacy & Security** click **Open Anyway** within about an hour, enter your password and click **Open**. Right-click → Open no longer skips this on macOS 15 and later.
- **Windows:** if the browser says the file isn't commonly downloaded, keep it. At **Windows protected your PC**, click **More info → Run anyway**. With **Smart App Control** on, Windows blocks unsigned installers and has no per-app exception.

Requires **macOS 14+** (Apple Silicon) or **Windows 10/11 x64**.

**Clean-start data paths:** Momo keeps its own fresh directories, completely separate from stock `omp` (`~/.omp`):

| Platform | User data | Local config / hooks |
|---|---|---|
| macOS | `~/Library/Application Support/momo` | `~/.momo` · repo `.momo/` |
| Windows | `%APPDATA%\momo` | `%USERPROFILE%\.momo` · repo `.momo/` |

## Build from source

Requires Bun, Git, and the Rust toolchain pinned in `native/momo/rust-toolchain.toml`:

```bash
git clone https://github.com/seuput-inc/momo.git
cd momo
bun install
bun run dev
```

`bun run dev` compiles the Rust workspace (`momo-core`, `momo-tauri-shell`, `momo-cli`) on first run and uses an independent `momo-dev` profile so it runs safely beside an installed Momo.

## Docs

- [Autopilot](docs/autopilot.md) · [Mobile web](docs/mobile-web.md) · [Remote devices](docs/remote-devices.md) · [Updates](docs/updates.md) · [Troubleshooting](docs/troubleshooting.md) · [Windows dev](docs/windows-dev.md)
- Architecture &amp; design: [AGENTS.md](AGENTS.md) · [Work board](docs/work-board-design.md) · [Work card](docs/work-card-design.md) · [CHANGELOG.md](CHANGELOG.md)

## Code signing

Free code signing provided by SignPath.io, certificate by SignPath Foundation. Windows releases are built and signed only by this repository's release workflow; see the [code signing policy](CODE_SIGNING_POLICY.md) for who approves signing, what is signed, and the privacy policy.

## Contributing · Security · License

[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Apache License 2.0](LICENSE) · [Notice](NOTICE) · [Third-party notices](THIRD_PARTY_NOTICES.txt) · [`momobot` MIT License](LICENSES/MIT-momobot.txt)

Made by [@SeuPut0705](https://github.com/SeuPut0705)
