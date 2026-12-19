# momo — Development Rules

Read this before any edit in this repository. Every rule here and in the area rules below binds; a "user's rule" is a product decision by the user and is never undone without them.

This codebase is yours: how it is built is your call, and you will keep building on it. So merge repeated code instead of adding a copy beside it, and fix a defect you find next to your change instead of only reporting it. What the product does for the person stays the user's: a user's rule or an existing feature's behavior changes only when the task asks for it. Name every change beyond the task in your report, small ones too.

## Area rules

This file holds what every change needs. Each area's detailed rules (its user's rules and pinning tests) live in `.momo/rules/<name>.md`; stock omp discovers rules and skills through the `.agents/` directory links (on Windows, check out with Git symlinks enabled) and serves each rule as `rule://<name>`. **Before changing a file an area covers, read that area's rule in full.** A cross-reference such as "see Remote devices › Gate" names a section heading inside one of them.

- `multi-viewer-web` (`.momo/rules/multi-viewer-web.md`): Shared tabs, paired web, phone PWA, auth.
- `no-loading-screens` (`.momo/rules/no-loading-screens.md`): Snapshots, skeletons, boot.
- `settings-layout-look` (`.momo/rules/settings-layout-look.md`): Settings, layout, themes, profile.
- `ui-parity` (`.momo/rules/ui-parity.md`): Local, paired and phone parity.
- `composer` (`.momo/rules/composer.md`): Input, queue, Run, voice.
- `smart-features` (`.momo/rules/smart-features.md`): Suggestions, titles, model assists.
- `control-tools` (`.momo/rules/control-tools.md`): Agent tools, CLI, safety, workers, worktrees, schedules.
- `panels-sidebar` (`.momo/rules/panels-sidebar.md`): Sidebar, panels, Preview, SSH.
- `memory` (`.momo/rules/memory.md`): ai-memory, sync, privacy.
- `work-board` (`.momo/rules/work-board.md`): Work board, items, checks.
- `builtin-packs` (`.momo/rules/builtin-packs.md`): MCP and skill packs.
- `models-accounts` (`.momo/rules/models-accounts.md`): Models, providers, accounts, prompt sections.
- `machine-setup-updates` (`.momo/rules/machine-setup-updates.md`): Setup, installs, updates, disk care.
- `remote-devices` (`.momo/rules/remote-devices.md`): Paired computers, Tailscale, transport.
- `interrupted-work` (`.momo/rules/interrupted-work.md`): Resume, recovery, diagnostics.
- `e2e-ci-windows` (`.momo/rules/e2e-ci-windows.md`): E2E, CI, Windows, release.
- `app-updater` (`.momo/rules/app-updater.md`): App updates.
- `waste-guards` (`.momo/rules/waste-guards.md`): Waste and quota guards.
- `native-rust` (`.momo/rules/native-rust.md`): Rust workspace, migration, packaging.
- `a2ui` (`.momo/rules/a2ui.md`): A2UI catalog, rendering, answers.
- `stock-integration` (`.momo/rules/stock-integration.md`): Stock omp bridge, runtime, workers, session indexing and deletion.
- `brand-packaging` (`.momo/rules/brand-packaging.md`): Brand assets, licenses, dependencies and packaging.
- `renderer-conventions` (`.momo/rules/renderer-conventions.md`): Shared UI components, drag regions, translations, tool text and component tests.
- `build-checks` (`.momo/rules/build-checks.md`): Build scripts, test harness and lint implementation.

- New detail about an area goes into its rule file, never here. This file stays under 32 KiB (`scripts/tooling/agents-md.test.ts`): every byte of it rides in front of every request of every session here.
- A new area gets its own rule file with `description` and `globs` frontmatter and a line in the list above.

## Repository identity

- Product: **Momo** (`OMP` capitals, `desk` lowercase) is the display name in every user-visible string, the bundle (`Momo.app`, `productName`), menus, tray, and window title. An unofficial desktop app for the omp agent. Say "omp" only for the agent/CLI (`omp update`, "omp 18.7+").
- Identifiers stay lowercase: the package name, the bundle id `com.seuput.momo`, `app.setName("momo")` (picks userData `~/Library/Application Support/momo` / `%APPDATA%\momo` and the "momo Safe Storage" keychain item), the repo, and the two release asset names `momo-mac-arm64.dmg` / `momo-windows-setup.exe` (README download links and the updater fetch them by exact name; `packaging-config.test.ts` pins them).
- Repo: [`seuput-inc/momo`](https://github.com/seuput-inc/momo) (`origin`). All code, tags, and releases live here. Old release URLs remain available through GitHub redirects. It is **public**, Apache-2.0 (`LICENSE`, `Copyright 2026 SeuPut`; contributions come in under Apache-2.0, no CLA) from v0.42.0; releases up to v0.41.0 were MIT. Never commit a secret, a real e-mail, a tailnet or LAN address, or a screenshot showing one: the history is public.
- Follow brand-packaging for NOTICE, third-party attribution, license and crate notice generation and shipping. Regenerate after production dependency, vendored code or Cargo.lock changes. Run `bun run gen:icons` for brand surfaces. Never hand-edit generated assets.
- The agent is **stock omp** ([`can1357/oh-my-pi`](https://github.com/can1357/oh-my-pi)) installed on the user's machine. It is never built, vendored, or forked here. Users update it with `omp update`.
- Platforms: **macOS and Windows only.** Developing on Windows (setup, Git Bash as the one shell for the bash scripts, differences, known limits): `docs/windows-dev.md`.
- From v0.132.0 the app needs macOS 14 (`src/shared/app-compatibility.json`: the bundle's `LSMinimumSystemVersion` and the updater's Darwin floor). macOS 13 or older has no users, so nothing more is done for it (no update blocking for v0.131.0, which ignores the floor, no bridge build or channel; the owner's decision, 17 Nov 2026).

## Architecture

```
React renderer → src/preload/tauri.ts → Tauri shell → momo-core → installed omp + gui-bridge
Paired web page → WebSocket → momo-core
```

The shipped app uses Tauri 2 with WKWebView on macOS and WebView2 on Windows. The shell starts and supervises the native desktop in `entry::start_desktop` and `cores.rs`. Preview runs the Chromium browser installed on the computer (Chrome, then Edge, then Chromium; never a Brave unless `MOMO_PREVIEW_BROWSER` names it): the app ships none (the owner's decision, 14 Dec 2026). The application ships no Node or Electron runtime. Build and test clients under `scripts/tooling` stay outside the app.

### Command routing and IPC

- The renderer calls `window.omp` through `createOmpApi(transport)` in `src/shared/omp-api.ts`. Keep API changes there. The desktop preload supplies the Tauri transport and `fs.pathForFile`. Paired pages use WebSocket.
- The Tauri host checks the app document, generation, direction and channel in `native/momo/crates/tauri-shell/src`. Shell services handle window and OS operations. The core owns the desktop pool and shared services. Follow the channel policy and the core's IPC registry under `native/momo/crates/core/src/ipc`. Keep paired permissions explicit.
- The core owns the RPC and bridge connections to stock omp. Preserve the stock wire and prefer existing stock commands.

### Stock integration and sessions

Read stock-integration before changing any omp touchpoint, setup, bridge, stock worker, session index, deletion or restore path. Register stock internals and touchpoints with their tests. Use only the running omp's modules except reviewed COPY_SAFE entries. Never ask users to run a command to fix Bun or omp. Never install untested omp in an unrequested update. Keep the bot MCP scope and tool_call guard active from spawn. A worker timeout cancels its request and prevents a late mutation.
- Session indexing is read-only. Deleting never starts another session. Close the holding tab first, refuse during a turn or compaction, wait for omp exit, then delete with artifacts. Treat missing as deleted. Record successful deletions in deleted-sessions.json (0600, newest 2000, remote device included). A deleted session never comes back. All lists, snapshots, reopen, restore, remote and resume paths honor tombstones. Drop stale layouts and purge resume markers. Missing files without tombstones become fresh tabs. Never-written prompts still continue.
- Ship plain gui-bridge, no asar, no omp binary, Node or Electron runtime. Build and stage preload and renderer. Check the bundle and run `scripts/verify-no-node.ts` on each package. Keep native E2E free of host evaluations.

### Where a new feature goes

1. Stock RPC already has it (`omp://rpc.md`) → call it; add a local handler only to reshape.
2. Stock implements it (an exported function or class in `@oh-my-pi/*`, an `omp <subcommand>`) → reuse that implementation through the bridge or the CLI; never port or re-derive its rules in Momo.
3. Data the GUI can get on its own (git, files, `omp <subcommand>`) → native handler in the core.
4. Needs the live session → bridge method + thin native handler.
5. Needs behaviour omp does not offer → solve it inside Momo: through omp's public API, else through an internal touchpoint registered in `scripts/omp-boundary/touchpoints.ts`; never fork omp or patch `node_modules`. **No issue, PR or proposal goes to the omp repository** (the owner's rule, 17 Nov 2026: "앞으로 omp원본에다가 제안같은거 쳐 하지마"); a waiting upstream change is never the plan.

**No duplicate of stock logic.** Before adding domain logic, search the stock packages (`~/.bun/install/global/node_modules/@oh-my-pi/`). If an implementation exists, call it, even through a bridge method, and add its internals to `capabilities.ts`. Keep an Momo copy only when (a) it is measurably better and stock cannot be used as is, or (b) it must run where stock cannot: the renderer, main before omp starts, or a remote client. Say why in a comment naming the stock counterpart. A test pins the copy to stock: it compares against the stock function where importable (bridge tests on a machine with omp), otherwise uses stock's own test cases. Two Momo copies of the same logic are never acceptable; merge them into one shared module.

**Use the shared atomic writer for files replaced in one step.** Rust uses native/momo/crates/base/src/disk/tree.rs and tooling uses scripts/tooling/atomic-file.ts. Preserve Windows rename retries. Folder moves, downloads and moving users' own files stay unchanged.

**A full disk never throws into an event, a timer or a state change, and never shows the OS's crash dialog** (the owner's report, 13 Nov 2026: `ENOSPC` out of a synchronous write in a quota update crashed main). A save that runs from one (a store saving on every change, a marker) goes through `AtomicSaver` (state kept in memory, saved on each change) or `writeFileAtomicDeferred`, never a bare `writeFileAtomicSync` whose throw nobody catches. On `ENOSPC`/`EDQUOT` they remove the temp file, leave the old file as it is, keep the state in memory, hold the file in the core's disk-full list (`crates/base/src/disk/full.rs`, through the core's deferred writer `disk/deferred.rs`) and try the same content again every 5 s doubling to a minute, until a newer save or the call-off replaces it. The core's stores (`write_kept`, `crates/base/src/disk/saves.rs`: the prefs and device-order files (`crates/agent/src/prefs`, read by main through `src/main/prefs-store.ts`), session tombstones and chat labels, web devices and blocks, the paired-computer lists, the schedules and the agent-control journals) and the shell's window geometry (`window-state.json`, `crates/tauri-shell/src/window_state.rs`) hold their files in the same list. The core tells main `diskFull.state {files}` (base names, once per change after a short quiet time, the whole list when main attaches); main passes it to the shell and the paired router (`index.ts`, `[]` when the core exits). The shell shows one warning toast in every window and on the paired phone's page (`DISK_FULL` push, `DISK_FULL_GET` for a window that mounts later, `renderer/lib/disk-full.ts`), both closed once every file is saved. A caller that has a person to tell (an IPC handler saving settings) keeps `writeFileAtomicSync` and its throw. A new core store writes through `write_kept`, not `write_atomic_if`. Pinned by `atomic-file-disk-full.test.ts`, `renderer/lib/disk-full.test.ts` (an `ENOSPC` injected through `test-full-disk.ts` or a fake store) and the `full.rs`, `saves.rs`, `deferred.rs`, `ipc_router.rs` and `window_state.rs` tests.

## Build, test, CI

### Checks

- Run `bun run check:types`, `bunx biome check src e2e resources scripts` and `node scripts/lint-surfaces.mjs` (SURFACE POLICY in global.css and the checks below, detailed in build-checks). Explain each marked exception.
  - `lint-ime` requires isImeKeyEvent for renderer Enter checks. Use ime-ok only outside text fields.
  - `lint-unhandled` requires catch or two-argument then on void window.omp and tabRpc calls. Use open-external and runUpdaterAction. Marker unhandled-ok.
  - `lint-controls` requires shared components (controls-ok). `lint-locale` requires explicit uiLocale() on renderer number/date formatting (locale-ok).
  - `lint-prompt-sections` requires registerPromptSection instead of returning systemPrompt from before_agent_start (prompt-section-ok).
  - `lint-duplicate-rules` prohibits duplicate regexes and constants across preload, renderer, shared and gui-bridge. Import one copy. Keep the documented allowlist exact.
  - `lint-omp-imports` prohibits runtime @oh-my-pi/* references outside the omp layer in src, resources/gui-bridge and scripts. Only PACKAGE_NAME_DATA passes, no marker.
- Fix commits (`fix:`, `fix(scope):`, `fix!:`) change a test (*.test.*, *.e2e.*, *.spec.*, e2e/**, Rust from #[cfg(test)] onward, crate tests/ or tests.rs) or include a body line `no-test: <reason>`. scripts/lint-fix-tests.mjs checks unpublished commits and CI push ranges.
- Supply chain: every workflow's `oven-sh/setup-bun` pins one exact `bun-version` (never `latest`; bump all together); `src/main/supply-chain.test.ts` pins it. `bun.lock` pins every dependency version.

### Tests

- Unit/component tests: `bunx vitest run`. The full suite must stay green.
- Vitest uses en-US, MacIntel and renderer standards mode. Pass "windows" to keymap functions to test Windows.
- `scripts/vitest-real-home-guard.ts` makes any fs write under the **real** home (from `os.userInfo().homedir`, so a faked `HOME` does not hide it; only this checkout and the OS temp dir are exempt, never another `~/.omp/wt` worktree, and never Momo's own `~/.momo` or `~/momo/chats`, even in a checkout cloned at `~/momo`) throw and fail the test even when the code swallows the error. Give the test a temp HOME, or set `MOMO_ALLOW_REAL_HOME=1` in a suite that runs a real omp on purpose. Child processes and reads are outside the guard: on Windows `os.homedir()` reads `USERPROFILE`, not `HOME`, so a test that fakes the home sets both, and one whose code measures bun's cache also points `BUN_INSTALL` at it and drops CI's `BUN_INSTALL_CACHE_DIR`.
- Use the runner's temporary folder, baseTemp() only for real or longer-lived temp files. Never pipe a test run into head. Stop its own process. Keep the orphan guard in both projects.
- Run renderer threads then node forks, isolated. Never key worker counts on CI (GitHub uses GITHUB_ACTIONS). Wait on events, promises or fake timers, never wall-clock time. Keep real-omp *-stock tests ungated.
- Git-driven tests use `initRepo` / `initRepoWithRemote`. See e2e-ci-windows › Local checks for their templates, file splits and Windows timeouts.

### Build and the agent loop

- `bun run build` checks the bundle and reuses identical inputs unless MOMO_FORCE_BUILD=1. `bun run build:native` uses pinned Rust, required for packaging. `bun run dev` uses momo-dev and system omp.
- After plain git worktree add run `.momo/worktree-setup` (.cmd on Windows). Momo does this automatically. It runs bun install --frozen-lockfile and bun scripts/ensure-electron.ts. Never copy node_modules or dist from another checkout.
- Formal verification, its mutations and stamps run on the branch with `gh workflow run formal.yml --ref <branch> -f only=<id> [-f stamp=true]` (e2e-ci-windows › CI); locally only a spec parse check.
- `bun run check:changed [--base <ref>] [--no-e2e] [--list]` is a smoke pass only (types, biome, surfaces, vitest related, optionally build and selected Playwright). The verdict is on the pushed branch below. `momo check -- <suite>` reuses results only for unchanged inputs.
- **Every push runs the pre-push gate** (`.githooks/pre-push` → `scripts/pre-push-gate.ts`; `core.hooksPath = .githooks`, set by `.momo/worktree-setup` and by `scripts/agent-commit.sh --push`): on the pushed commits, whoever pushes, biome on the changed files, `lint-surfaces`, an incremental typecheck, the fix-commit rule and, only when `out/` was built from exactly the pushed inputs, the phone's first-screen budget; a push of docs, native Rust or workflows runs the fix-commit rule alone. A `probe/*` branch skips the fix-commit rule only and its commits never reach `main`; `refs/archive/*` is not checked. `--no-verify` is a person's call: the bridge refuses an agent's (waste-guards). What it runs, why it reads a copy of the commit and not the working tree: e2e-ci-windows › Local checks.
- **Heavy checks run on GitHub's runners, not on a person's computer** (the owner's rule, 13 Nov 2026: local formal runs, Rust targets and test logs overloaded or filled all three computers in one day). Locally an agent runs only what finishes in seconds to minutes for its edit: typecheck, biome on its files, the unit tests it touched, `check:changed --no-e2e`. Everything heavier runs on its pushed branch: the full suites, the whole build and the Linux and Windows jobs with `bun scripts/ci-run.ts ci --ref <branch> -f batch=true`, e2e specs with `bun scripts/ci-run.ts e2e-nightly --ref <branch> -f specs="<specs>"` (`ci-run.ts` takes the arguments of `gh workflow run`; see the next bullet). One session waits on a run once, `gh run watch <id> --interval 120` (or `bun scripts/watch-run.ts <id>`) as an async job; never several polls of the same run (the account's API quota is shared). Local runs stay only for what a runner cannot do: a real paired device or a real title-bar drag, and a person looking at the screen. A worktree whose work landed loses its Rust `target/`, `node_modules` and `out/` at once (detail: e2e-ci-windows › Local checks).
- **macOS runners.** Dispatch `bun scripts/ci-run.ts ci --ref <branch> -f batch=true -f mac=true` for the macOS landing checks (`mac-smoke`, `mac-native`, `memory`, and `native` on macOS). Distinct gates can run together, even on the same branch. Do not cancel another session’s run to make room. Watch the run ID returned by `ci-run.ts`. See e2e-ci-windows › CI › The check queue.
- Never drive the app with synthetic OS input (osascript keystrokes etc.); use Playwright on the Tauri test host (Windows; Playwright cannot attach to WKWebView) or the test build's WebDriver (`scripts/tauri-native-smoke.ts`).
- `bun run gate` (`scripts/gate.ts`) is the full local check (static checks and full vitest, then the full Playwright suite on that build). It is optional: the release gate is release.yml (see CI).

- Give parallel agents disjoint slices. Commit verified hunks locally as you go and leave the full gate to CI.

### Dev rules

- Never reinstall `/Applications/Momo.app` from inside the app (you may be running *inside* Momo; quitting it kills this session). `scripts/reinstall-mac.sh` (`bun run package:mac -- --publish never && bash scripts/reinstall-mac.sh`) runs **only when the user explicitly asks for a local reinstall**. **Never** schedule a swap with `launchctl submit` (launchd keeps submitted jobs alive and reruns them, so the app quits and relaunches forever) or any `KeepAlive` job.
- App children use open stdin and exit on EOF, even installers. Isolate commands with deliberately longer-lived descendants (SpawnSpec.isolated, including ai-memory setup). The installed ai-memory service outlives Momo. Pre-19.4.10 detached background bash jobs survive relaunch, ending with their tab. From 19.4.10 none survive and relaunch names the jobs ended.
- A test run closes what it opened (apps, windows, unsaved documents, dev servers); what was open before stays.
- A spawned omp never inherits another session's plumbing. Strip SESSION_OWNED_ENV from app and login-shell environments before adding sessionEnv. Update both together for each per-spawn variable. Pass MOMO_TEST_* through. Route every tab's omp through SidecarManager and tag with MOMO_SESSION_TAG. End descendants on tab release and when launch omits their session.
- No git command, the app's or a test's, follows a repository selector it did not set: `git bisect run` from a linked worktree, a hook or a shell inside a git operation exports `GIT_DIR` and its kin (`GIT_REPO_SELECTOR_ENV`, `src/shared/git-env.ts`), and a test's temp-repo `git init`/`git config` would then rewrite the shared checkout's `.git/config`. `gitRunner` (`local/git/exec.ts`) drops the ambient selectors from the environment it sends to the core; disk care sets its own `GIT_INDEX_FILE` there for a scratch index. `gitSync`/`initRepo` (`local/git/test-repos.ts`), both test runners' configs, `vitest.setup.ts` and e2e `launchApp` also drop the ambient selectors. A new spawn of git outside those builds its env with `withoutGitSelectors`. Pinned by `local/git/git-env.test.ts`.

## Change workflow

For this repository, `origin/dev` integrates ordinary work; `main` is release-only. Neither name is disposable.

1. Worker briefs direct producers to hand the dev integration owner the accepted SHA and check receipts, not to publish another branch. Only the integration owner pushes ordinary reviewed, verified changes to `dev`. A normal fast-forward is preauthorized: check the old remote tip, keep the pre-push hook, and report the new remote tip. Do not create an approval card for this step or wait for an unpublished release plan. Diagnose conflicts or failed checks; never bypass a required interactive safety control. Product choices on bot-delegated work go to the delegating bot. This rule grants no deletion, access change or release authority. Only the release owner promotes a verified batch to `main`.
   - Exception for candidate and probe branches (`omp/agent/dev-candidate-<sha>`, `probe/<name>`), which exist only to check a change before `dev`: when the integration owner names the exact SHA and branch, any session may push it and run its checks, with no separate confirmation from the person (the owner's decision, 28 Nov 2026, in answer to the question put to him in these words). Verify the SHA, keep the pre-push hook, report the run id. The integration owner may be the owner's coordinating bot. This grants no deletion and nothing on `dev`, `main` or a release.
2. Release by what landed since the last release, never by the clock (the user's rule): three user-visible changes (`feat`, `fix`, `perf`), one urgent fix (a defect that breaks the released app, a regression of the last release) on its own, or an explicit request to release completed user-visible work without waiting for a batch. Docs, tests, refactors and CI alone never make a release. Every release prompts every user to update and restart, so a lone small change waits for company. A push to `dev` starts no CI. After promotion `release.yml` on `main` is the single gate, running the full checks (`static`, `check`, `native`, `mac-native`, `win-platform`, `tauri`), packaging, signing, the installed-update gates (`release-update-mac`, `win-update-real`) and `publish` once (e2e-ci-windows › CI). A full verdict on `dev` before the cut is on demand only (`gh workflow run ci.yml --ref dev -f batch=true`). The full Playwright suite runs nightly and on demand (`e2e-nightly.yml`), not in a release.
   - A release is a cut of `main`, not a list of work to finish. It ships what `main` holds when it is cut; work still running in other sessions, a hunt for an intermittent test, a red nightly or a Windows full run ships in the next release.
   - Releases go out without asking (the owner's rule, 13 Nov 2026: "승인없이 진행 … 너무 나눠서 배포만 하지 않으면됨"), but never split fine: outside a security or outage fix, work collects into one release, and no small release is slipped between planned ones.
   - Work continues on `dev` during a release. After publication the release owner hands the exact release commit to the integration owner to merge back into `dev`. The next release checks its own main commit.
3. Release per the steps under Release: one dated bilingual `CHANGELOG.md` section covering every commit since the last release, one version bump, commit `release: vX.Y.Z`, push, watch the run (step 4; rerun only failed jobs), tell the user it went out.

- Never leave an `Unreleased` section on `main`.

## Release

- Semver `X.Y.Z`; tag `vX.Y.Z`; commit `release: vX.Y.Z`. No AI attribution trailers in commit messages.
- Promote the selected dev commit by fast-forward. The main release runs the required Windows app set on its own SHA and publish requires its success.

### Steps

1. Pick the version from commits since the last tag (features → minor, fixes only → patch). Bump `package.json` `version`; add `## [X.Y.Z] - YYYY-MM-DD` to `CHANGELOG.md`: Korean summary, a line holding only `<!-- en -->`, then the English summary. release.yml turns the marker into `---`, so the GitHub notes carry both, Korean first; the What's new and changelog windows show the UI language's part and fall back to Korean (`changelogSection`/`changelogReleases` in `src/renderer/lib/whats-new.ts`).
   - **Open each section with one plain sentence.** It appears on the release notes card (renderer-conventions).
   - Update README version mentions. Confirm `MIN_OMP_VERSION` (`src/main/omp-runtime.ts`) is current.
2. `git commit -am "release: vX.Y.Z" && git push origin main`. Do not tag. The tag lands on the commit the run starts from, and that commit's diff must not touch `.github/workflows/*`, because `publish` tags with the run's `GITHUB_TOKEN`, which never has the `workflows` permission (HTTP 403 "Resource not accessible by integration"). Ship a workflow change in its own commit, then an ordinary commit (the release commit, or an empty `chore: release point …`) before dispatching the release.
3. `release.yml` does the rest (its jobs: e2e-ci-windows › CI). Only if all passed, `publish` creates tag `vX.Y.Z` and the Release (title `vX.Y.Z`) with exactly two version-free assets, `momo-mac-arm64.dmg` and `momo-windows-setup.exe`, so `/releases/latest/download/<name>` stays stable. Notes = changelog section + minimum omp version + `<!-- momo-update {"version","releaseDate","files":{"mac"|"windows":{"name","size","sha512"}}} -->` (sha512 base64), appended by the "Append update metadata" step; GitHub does not render it.
   - No other assets; an existing tag or an `Unreleased` heading makes the run a no-op (e2e-ci-windows › CI › Release assets). After publishing, `scripts/release-prune.sh` deletes every release but the newest three and those `.github/release-keep.json` names; tags stay.
   - `publish` requires both installed-update jobs on its own artifacts: `release-update-mac` updates a previous published app to the main-signed DMG and verifies its installed signature; `win-update-real` updates v0.131.0 to the packaged setup in both `installer` and `feed` modes. `release.yml --ref main -f dry_run=true` rehearses both without publishing. A run on a published tag or a different build does not satisfy either gate.
4. Watch: `bun scripts/watch-run.ts --release --sha <pushed commit>` for a release push's run (it waits for that commit's run to show), `bun scripts/watch-run.ts <run-id>` for a run whose id you have; never both in one call (the script refuses a run id with `--release`). Run it as a plain bash command (past 60 s omp moves it to the background by itself; `async: true` on an omp before 19.4.10), then `wait`, never a foreground poll or `gh run watch --exit-status` (e2e-ci-windows › CI). It exits 1 at the first failed job with its failed step and first error lines, 0 when the run succeeds. A failure the code didn't cause (runner, network, flaky test): `gh run rerun <run-id> --failed`, never a whole new run. Otherwise fix on `main` and re-run with `gh workflow run release.yml`. Rehearse from any branch: `gh workflow run release.yml --ref <branch> -f dry_run=true`.

- Manual fallback: build the package inputs first (`scripts/package-mac.ts`'s header lists them: `bun run build:tauri`, `build:native`, `build:memory`, `build:agent-desktop`), then `bun run package:mac` on a Mac, `bun run package:win -- --publish never` on Windows; copy `dist/momo-X.Y.Z-arm64.dmg` → `momo-mac-arm64.dmg` and `dist/momo-X.Y.Z-setup.exe` → `momo-windows-setup.exe`; append the metadata comment to the notes as that step does (a release without it is not offered as an update); `gh release create vX.Y.Z --target main --title vX.Y.Z --notes-file <notes> momo-mac-arm64.dmg momo-windows-setup.exe`.

### Signing

- Mac builds are signed with Momo's own self-signed certificate (`scripts/mac-sign.cjs`, pinned by SHA-1 in `scripts/mac-signing.json`), so the designated requirement stays the same in every release and macOS keeps its privacy grants across updates. **Never replace the certificate.** Identity sources, keychain and notarization: e2e-ci-windows › Signing.

## Code conventions

- **Never hold agent work back, never cap it by hand** (the owner's rule). Register every independent piece of work as a `momo_item`, keep file ownership disjoint, and delegate in parallel aggressively. Concurrency, build parallelism and queueing are managed automatically by Momo's resource guard and the bot harness to fit this computer: a `momo_session_open` beyond the host's current worker budget comes back `queued` and starts by itself when a slot frees; never cap the number of workers or set build job counts (`CARGO_BUILD_JOBS`, `-j`, `--jobs`, test threads) by hand, and never write such a cap into a rule, skill or brief. An agent's message, a scheduled run and a relaunch continuation start at once. Idle release gives a quiet hidden session's omp back while memory is short (control-tools › Memory and idle release).
- Read renderer-conventions and `src/renderer/components/common/README.md` before writing UI. Use the shared components. Keep English and Korean keys identical.
- TypeScript: no `any`, no inline `import("…")` types, `#private` fields, Bun APIs where cleaner.
- Main uses `original-fs` for all access to user folders, including walks, stat, copies and removal. Patched Electron fs can lock .asar files on Windows. Leave process.noAsar unset.
- Model output renders through `MarkdownRenderer` (`src/renderer/lib/markdown.tsx`, rehype-sanitize), never `dangerouslySetInnerHTML` with model text. Text a person typed (prompt bubbles) passes `userText`: single-dollar math stays literal, HTML tags show as typed (`remark-html-text.ts`), and every newline is a line break, as typed with Shift+Enter (`remark-soft-breaks.ts`), where Markdown would read one as a space.
- A path a reply or tool card links is never given to `shell.openPath` when opening could run something. `openLocalPath` (`src/main/open-path.ts`) reveals launcher types in Finder/Explorer instead: `.app .command .sh .jar .exe .bat .cmd .ps1 .lnk .url .msi`; interpreter scripts (`.py .pyw .pyz .pl .rb`; python.org's launcher runs `.py` on macOS); Windows script, scriptlet, shortcut, help, add-in and theme types (`.chm .xll .wsc .sct .theme .settingcontent-ms` and the like); macOS `.terminal .workflow .pkg .dmg .scpt .webloc` and the like; anything an executable bit marks on POSIX; any symlink to either. A new caller that opens a model-supplied path goes through it.
