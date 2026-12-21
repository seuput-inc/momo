# Updates

[한국어](updates.ko.md) · [Back to the README](../README.md)

Open **Settings › Updates & about**. **Install updates automatically** controls when Momo restarts. **CLI tools › Keep tools up to date** controls tool and extension updates on the selected computer. Both are on by default.

## Momo

Choose **Check for updates** to check now. The installed app checks shortly after launch and every 5 minutes while open. It uses the [latest public GitHub release](https://github.com/seuput-inc/momo/releases/latest) via `/releases/latest`. Pre-release checks are available only in development builds. There is no channel selector in the installed app.

Momo matches the `momo-update` metadata in the release notes against the version tag and the installer name and size. It verifies the download against the metadata's SHA-512 before installation. Missing or inconsistent metadata or a failed verification stops the update. For a file you downloaded yourself, follow the [manual verification steps](../SECURITY.md#signing-and-first-launch) before opening it.

### Install on this computer

- **macOS 14 or later, Apple silicon.** Keep Momo in Applications with write access to both the app and its folder. Momo downloads `momo-mac-arm64.dmg` in the background, mounts it read-only and checks the macOS requirement, app signature, bundle ID and version before replacing the app. If a release requires a newer macOS, Settings shows the requirement and you can keep using your current version.
- **Mac running from a disk image, a read-only location or App Translocation.** Automatic installation is unavailable. Choose **Download installer**. The verified image opens from Downloads. Use **Open installer** to reopen it. Quit Momo, drag Momo to Applications, choose **Replace** if prompted, then reopen Momo.
- **Windows x64.** Momo downloads the NSIS installer to `%LOCALAPPDATA%\momo-updater\pending\momo-windows-setup.exe`. Choose **Restart & install** or let Momo install it automatically. Windows may take a few seconds to start the installer. One click is enough.

### When Momo restarts

Before an automatic restart, the sidebar and Settings show a **60-second countdown** with **Now** and **Later**. To stop scheduled restarts, turn off **Install updates automatically**. Momo still checks and downloads in the background where supported. A ready release installs when you choose **Restart & install** or fully quit Momo. Closing a window to the tray keeps Momo running.

- **Settings › General › Window › Continue interrupted work after relaunch** is on by default. Running turns and background jobs can be interrupted. Momo restores drafts and layout and tries to continue interrupted work. Automatic restarts wait for compaction and normally for questions and approvals. If a card has held the restart for 10 minutes and this computer has also had no input for 10 minutes, Momo can restart with the card open. Input on a paired device does not reset the host's idle time.
- **Later** asks Momo to wait until no tab is busy and either all Momo windows are unfocused or this computer has had no input for 2 minutes. With continuation on, the countdown can start after 30 minutes even during a turn. Momo checks again for pending cards and compaction at the deadline.
- **With continuation off**, Momo waits for the same quiet conditions without the 30-minute limit. If work starts during the countdown and is still running at the deadline, Momo cancels the countdown and waits again.
- **Restart & install** and **Now** can ask for confirmation if work is running. The scheduled restart itself does not ask.

On an update restart, the installer keeps the previous app while it waits up to about 2 minutes for the expected version to load its first window. If startup fails, it tries to restore the previous app. Momo holds a version with a recorded startup failure until you explicitly retry it or a newer release replaces it. Installing on a normal quit leaves Momo closed and skips the startup check on both platforms.

### Paired computers and local builds

With a paired host selected, use **Check on host** and **Install & restart host**. A busy host refuses a remote install except for **Now** during its countdown. Its tabs reconnect after Momo restarts. Complete a manual Mac installation at the host.

To test a package you built, use **Advanced › Test a local build** in this computer's desktop window. Choose the DMG or Windows setup, then **Switch to this build** and **Restart & install**. Momo checks the app identity, version, platform, processor and data compatibility. A staged local build requires an explicit restart on this computer. It cannot be installed by a paired device, a scheduled restart or a normal quit.

### GitHub access and diagnostics

Public updates work without a GitHub account. If requests hit a rate limit, try again later. For a higher limit, Momo looks for `GH_TOKEN`, then `GITHUB_TOKEN`, then a GitHub CLI login, then a token saved in Momo. The **GitHub token (optional)** row appears when access is required, a token is saved or Momo needs to report a problem with a saved token. Saved tokens are encrypted on this computer.

For a failed check or an unexpected restart, open [the runtime log](troubleshooting.md#logs) (`gui-runtime.jsonl`) and search for `app-update`. The entries cover checks, downloads, the restart decision and the installation result. **Diagnostics & about › Copy diagnostics** lets you review the report before sharing.

## omp

With tool updates on, Momo checks its copy of omp after setup at launch, then normally every 4 hours. Check **CLI tools › OMP** for the installed version and any update being held.

- **Automatic updates** target the exact version tested with this release ([19.6.0 for Momo v0.18.30](../src/shared/omp-tested.json)). Even a newer patch waits. If you already have a newer version that works, Momo keeps it. Required setup can still install or repair the tested package when the tools switch is off.
- **Update now** on the OMP row, including its refresh icon, asks for the registry's newest version even if it is being held. Some features may not work with an untested version. Momo uses Bun or npm for packages they manage. For another supported installation, only a manual request can run omp's own updater.
- After an update, idle tabs restart on the new omp. Busy tabs wait for their turn to finish. Check the `omp-update` log entries for the selected version and the reason for a hold or failure.

## Tool CLIs

- **CLI tools** shows the selected computer's Claude Code, Codex and Antigravity CLIs. Momo can install a missing CLI when you sign in, load models or start a session. It checks installed CLIs about 90 seconds after launch and then every 6 hours, respecting recent checks across restarts. With automatic tool updates off, it can still report available versions. Use **Update now** to install one.
- Momo can install a managed version alongside a running one. An open session keeps its managed executable. An in-place update of a CLI in use may have to wait.
- **This computer** lists setup tools and other supported installations. Checks normally run after setup and every 4 hours. These include GitHub CLI, Momo-managed Node.js and agent-desktop, and installed tools for connected accounts. Momo uses the tool's updater, its package manager or a verified download. It skips system and administrator-only installations. A locked file on Windows can delay an update until a retry.

## Plugins, marketplaces, skills and MCP servers

Under **This computer › Extensions**, review available updates, skipped items and failures. Automatic checks normally run after setup and every 4 hours. Repeated failures can extend the retry interval to 24 hours for these checks, omp and other tools on the 4-hour schedule.

Built-in skill packs can update independently. To refresh the list of plugins, skills and MCP servers in this update section, enable an OMP account.

- **Marketplaces and plugins.** Momo refreshes catalogs and checks marketplace, npm and Git plugins. Pinned versions and linked folders stay in place. If a plugin declares new extensions, tools or hooks, review the changes before pressing that row's update button to approve them. If the proposed version or additions change, review them again.
- **Skills.** Momo verifies each file in an updated built-in pack against its SHA-256 manifest. Plugin skills follow their plugin. Local skill files stay untouched. Manage your skills in **Settings › Tools & extensions › Skills**.
- **MCP servers.** Checks cover user-level server entries. URL servers are skipped. Unpinned `npx`, `bunx` and `uvx` packages resolve at launch. Pinned packages stay pinned. Eligible global executables update through their package manager. The updater leaves MCP configuration unchanged.
- Idle tabs can reload, restart or reconnect an affected server, depending on the change. Busy tabs apply changes after the turn.
