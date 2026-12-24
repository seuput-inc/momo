# Developing Momo on Windows

Momo runs as a Tauri 2 desktop application using the system WebView2 runtime. The release target is Windows x64. The [Windows workflow](../.github/workflows/windows-app-set.yml) runs on Windows and stages Windows binaries. The build scripts use the host platform and architecture. There is no Zig or MinGW cross-compilation step in this pipeline.

## Setup

1. Install [Git for Windows](https://git-scm.com/download/win) with Git Bash for POSIX scripts. Enable Windows **Developer Mode** before cloning so Git and tests can create symbolic links. The repository's [attributes](../.gitattributes) keep source files at LF.
2. Install [Bun](https://bun.sh) (CI pins 1.4.4) and Node.js. Put `bun`, `bunx` and `node` on PATH. Playwright workers use Node. On Node 24 use 24.16 or newer. [Global setup](../e2e/global-setup.ts) warns about intermittent worker exits with `0xC0000409` on earlier 24.x builds.
3. Install [rustup](https://rustup.rs), Visual Studio Build Tools with Desktop development with C++ and a Windows SDK, and the WebView2 runtime. Use the `x86_64-pc-windows-msvc` toolchain. The [workspace pin](../native/momo/rust-toolchain.toml) selects Rust 1.100.0, rustfmt and Clippy.
4. Install the stock omp agent for development and real-agent tests. Match [the version CI uses](../src/shared/omp-tested.json). For Momo v0.18.30 that is omp 19.6.0. The packaged app can install it during machine setup.

In PowerShell, start a checkout with

```powershell
git clone -c core.symlinks=true https://github.com/seuput-inc/momo.git
Set-Location momo
.\.momo\worktree-setup.cmd
bun run dev
```

[Worktree setup](../.momo/worktree-setup.cmd) runs the frozen dependency install through `bun run worktree:install` and sets `core.hooksPath` to `.githooks`. Run the same setup after a manual `git worktree add`. The dev server stages the core, CLI and Tauri host as needed, then opens a separate `%APPDATA%\momo-dev` profile. Vite reloads renderer edits and a preload rebuild restarts the host.

### Restore discovery in an existing clone

Check both links with the PowerShell command below. They should be symbolic links to `../.momo/rules` and `../.momo/skills`.

```powershell
Get-Item -LiteralPath '.agents/rules', '.agents/skills' | Select-Object Name, LinkType, Target
```

If both are plain Git placeholders and have no local edits, enable Developer Mode, run `git config core.symlinks true`, then `git restore --worktree -- .agents/rules .agents/skills` after removing just the two placeholders. Check their targets again.

## Tests

Use `bun run check` for TypeScript, Biome and surface checks. Run changed and related test files, for example `bunx vitest run e2e/fixture/shell-launch.test.ts`. Leave the full suites to GitHub. [CI](../.github/workflows/ci.yml) runs Vitest's tooling project (`bun run test:platform`) and the renderer shards on Ubuntu. Windows runs native checks and the desktop app tests in the corresponding batch and release jobs.

### Run one desktop flow

Use an x64 Windows shell at the repository root. Stage the automation host **after** running the development app, since both builds use the same output directory. Close the dev app before replacing its executable.

```powershell
bun run build:native
bun run build:tauri -- --test-automation
bun run build
bunx playwright install chromium webkit
bunx playwright test e2e/mobile-web.e2e.ts
```

[Global setup](../scripts/e2e-app-entry.ts) requires `out/renderer/index.html` and `out/preload/tauri.js`. [The launcher](../e2e/fixture/shell-launch.ts) checks the host's build record for `test-automation` before attaching Playwright to WebView2. The default executable is `resources/momo-tauri/win32-x64/momo-shell.exe`. `MOMO_E2E_OUT` selects a built output folder and `MOMO_E2E_SHELL` selects a different automation host. Phone and PWA tests can launch Playwright's Chromium and WebKit separately. Reinstall those browsers after a Playwright upgrade.

Use the [CI runner](../scripts/ci-run.ts) for larger checks on a branch already on GitHub. Replace `BRANCH` with its name.

| Command | Coverage |
|---|---|
| `bun scripts/ci-run.ts ci --ref BRANCH -f batch=true` | Linux and Windows checks, including native Rust |
| `bun scripts/ci-run.ts ci --ref BRANCH -f win_e2e=true` | Windows diagnostic run with the unpacked app, omp update lock check, Chromium and `@smoke`. Add `-f win_e2e_grep=PATTERN` to select cases. |
| `bun scripts/ci-run.ts e2e-nightly --ref BRANCH -f specs="e2e/mobile-attach.e2e.ts"` | Selected Windows specs with Chromium and WebKit. Omit the specs input for the full suite. |

The [nightly shards](../.github/workflows/e2e-shards.yml) use Windows. Publication requires the [Windows app set](../.github/workflows/windows-app-set.yml) on the release commit. A filtered diagnostic run cannot satisfy that gate.

### Writing reliable Windows tests

- Give each app its own temporary profile. Use [launchApp and exitApp](../e2e/harness.ts), and `closeBrowser` for the phone browser. Set both `HOME` and `USERPROFILE` for a temporary home. Wait for the app's descendants to exit before removing a profile or relaunching after a crash. A process can hold its working directory open.
- For `EBUSY`, run `bun e2e/win-cwd-holders.ts "C:\path to folder"` with the affected directory. Use [process-tree helpers](../e2e/process-tree.ts) to identify the test's own children. Never clean up by executable name.
- Normalize Git and Windows path separators before comparisons. Use `cssString` for paths in CSS selectors, `ControlOrMeta` for shortcuts and the host's keymap for platform-specific chords. At fractional display scaling, allow for subpixel rounding and wait for the final UI state.
- Use [writeShellGh](../e2e/fixture/shell-gh.ts) for a shell-script stand-in for `gh.exe`. Use [freePortRun](../e2e/fixture/test-ports.ts) for remote hosts. Wait for a saved prompt before closing its tab and for both the worktree and branch state after removal.

## Package on Windows

Use a regular host for distribution. The automation feature opens a debugging port. Rebuild the host without it after an E2E run. From the repository root, run

```powershell
bun run build:native
bun run build:tauri
bun run build:memory
bun run build:agent-desktop
bun run package:win -- --publish never
bun scripts/verify-no-node.ts artifact dist/win-unpacked
```

[Packaging](../electron-builder.win.yml) builds the renderer and preload, bundles the Tauri host, native binaries, gui-bridge, ai-memory and agent-desktop, and creates a per-user NSIS installer in `dist`. Node.js is a development tool. The package ships no Node runtime. Use `bun run package:win:dir -- --publish never` for just `dist/win-unpacked`. The packaged first-launch E2E uses that directory with a **test-automation** build, as in the Windows app workflow. Keep that test package private.
