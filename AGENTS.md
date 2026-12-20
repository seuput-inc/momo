# momo — Development Rules

Read before editing. All rules here and in area files bind. Own the implementation, merge duplicates, fix adjacent defects and report every extra change, however small. Change user rules or existing behavior only when the task asks. A "user's rule" is a product decision only the user can reverse.

## Area rules

**Before changing a file an area covers, read that area's rule in full.** Put all new area details only in `.momo/rules/<name>.md` alongside user rules and tests. Stock omp discovers rules and skills via `.agents/` links (enable Git symlinks on Windows) and serves `rule://<name>`. References like "Remote devices › Gate" name sections.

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

List each new area here with `description` and `globs` in its file's frontmatter. Keep this file under 32 KiB. It prefixes every request (`scripts/tooling/agents-md.test.ts`).

## Repository identity

- Use **Momo** (`OMP` capitals, `desk` lowercase) in every user-visible string, menus, tray, title and bundle (`Momo.app`, `productName`). It's an unofficial desktop app for omp. Reserve "omp" for the agent/CLI.
- Keep package name, repo, `com.seuput.momo`, `app.setName("momo")` (userData `~/Library/Application Support/momo` / `%APPDATA%\momo`, keychain "momo Safe Storage") and both release filenames below lowercase. README and updater require exact names (`packaging-config.test.ts`).
- All code, tags and releases live at public `origin` [seuput-inc/momo](https://github.com/seuput-inc/momo) (old release URLs redirect). Apache-2.0 since v0.42.0 (`LICENSE`, `Copyright 2026 SeuPut`, contributions included, no CLA), MIT through v0.41.0. Never commit a secret, real e-mail, tailnet or LAN address or screenshot showing one.
- Follow brand-packaging to generate and ship NOTICE, third-party attribution, licenses and crate notices. Regenerate after production dependency, vendored code or Cargo.lock changes. Use `bun run gen:icons` for brand surfaces. Never hand-edit generated assets.
- Use locally installed stock omp [can1357/oh-my-pi](https://github.com/can1357/oh-my-pi) (users run `omp update`). Never build, vendor or fork it here.
- **macOS and Windows only** (`docs/windows-dev.md`, Git Bash only for bash scripts). Since v0.132.0, `src/shared/app-compatibility.json` sets macOS 14 for `LSMinimumSystemVersion` and updater Darwin floor. The owner rules out further work for older systems, including blocking updates for v0.131.0 (ignores floor), bridge builds or channels.

## Architecture

```
React renderer → src/preload/tauri.ts → Tauri shell → momo-core → installed omp + gui-bridge
Paired web page → WebSocket → momo-core
```

Tauri 2 (WKWebView on macOS, WebView2 on Windows) starts and supervises the native desktop (`entry::start_desktop`, `cores.rs`). Preview uses installed Chrome, then Edge, then Chromium (Brave only via `MOMO_PREVIEW_BROWSER`, owner's rule). Ship no browser or `scripts/tooling` clients.

### Command routing and IPC

- The renderer calls `window.omp` through `createOmpApi(transport)` (`src/shared/omp-api.ts`). Keep API changes there. Desktop preload supplies Tauri transport and `fs.pathForFile`.
- The host (`native/momo/crates/tauri-shell/src`) checks app document, generation, direction and channel. Shell services handle window and OS operations. Follow channel policy and `native/momo/crates/core/src/ipc` registry. Keep paired permissions explicit.
- Core owns desktop pool, shared services, stock RPC and bridge connections. Preserve wire format and prefer stock commands.

### Stock integration and sessions

- Read stock-integration before changing any omp touchpoint, setup, bridge, stock worker, session index, deletion or restore. Register internals and touchpoints with tests. Use only the running omp's modules except reviewed COPY_SAFE entries. Never ask users to run commands to fix Bun or omp. Never install untested omp in unrequested updates. Enforce bot MCP scope and tool_call guard from spawn. Worker timeout cancels request and prevents late mutation.
- Session indexing is read-only. Deletion never starts another session. Refuse during a turn or compaction. Close the holding tab first, wait for omp exit, then delete with artifacts. Count missing as deleted. Record successes in `deleted-sessions.json` (0600, newest 2000, include remote device). A deleted session never comes back. Honor tombstones in lists, snapshots, reopen, restore, remote and resume. Drop stale layouts and purge resume markers. Missing files without tombstones open fresh tabs. Continue never-written prompts.
- Build and stage preload and renderer. Ship plain gui-bridge. Exclude asar, omp binary, Node and Electron runtime. Check each bundle and run `scripts/verify-no-node.ts` on each package. No host evaluations in native E2E.

### Where a new feature goes

**No duplicate of stock logic.** Before adding domain logic, search `~/.bun/install/global/node_modules/@oh-my-pi/`.

1. Call existing stock RPC (`omp://rpc.md`), adding local handlers only to reshape.
2. Reuse exports (functions/classes in `@oh-my-pi/*`) or `omp <subcommand>` via bridge or CLI. Register internals in `capabilities.ts`. Never port or re-derive stock rules.
3. For independent GUI data (git, files, CLI), use a native core handler.
4. For live sessions, use a bridge method and thin native handler.
5. Implement missing behavior in Momo via public omp API, else an internal touchpoint registered in `scripts/omp-boundary/touchpoints.ts`. Never patch `node_modules`. Never send issues, PRs or proposals to the omp repository or depend on upstream changes (owner's rule).

A copy requires (a) a measurable gain when stock can't be used as is or (b) execution where stock can't run (renderer, main before omp starts, remote client). Comment why, naming the counterpart. Test against the stock function where importable (bridge tests with omp), else use stock's test cases. Always merge Momo duplicates into one shared module.

**Use the shared atomic writer** for one-step replacements (Rust `native/momo/crates/base/src/disk/tree.rs`, tooling `scripts/tooling/atomic-file.ts`). Keep Windows rename retries. Leave folder moves, downloads and moves of users' own files unchanged.

**A full disk never throws into events, timers or state changes or opens an OS crash dialog.**

- From these callbacks use `AtomicSaver` (in-memory state saved each change) or `writeFileAtomicDeferred`, never bare `writeFileAtomicSync`. Keep `writeFileAtomicSync` and its throw for callers reporting to a person (settings IPC).
- On `ENOSPC`/`EDQUOT` remove temp, retain old file and memory state, list in `crates/base/src/disk/full.rs` via `disk/deferred.rs` and retry the same content after 5 s, doubling to 1 min until a newer save or cancellation.
- New core stores use `write_kept` (`crates/base/src/disk/saves.rs`), never `write_atomic_if`. Share that list across prefs and device order (`crates/agent/src/prefs`, `src/main/prefs-store.ts`), session tombstones, chat labels, web devices and blocks, paired computers, schedules, agent-control journals and shell geometry (`window-state.json`, `crates/tauri-shell/src/window_state.rs`).
- The core sends main `diskFull.state {files}` (basenames, once per debounced change, full list on attach). Main forwards to shell and paired router (`index.ts`, `[]` on core exit). Show one warning toast per window and paired phone page until all saved (`DISK_FULL` push, `DISK_FULL_GET` on late mount, `renderer/lib/disk-full.ts`).
- Tests include `atomic-file-disk-full.test.ts`, `renderer/lib/disk-full.test.ts` (inject ENOSPC via `test-full-disk.ts` or fake store), `full.rs`, `saves.rs`, `deferred.rs`, `ipc_router.rs` and `window_state.rs`.

## Build, test, CI

### Checks

Run `bun run check:types`, `bunx biome check src e2e resources scripts` and `node scripts/lint-surfaces.mjs` (global.css SURFACE POLICY, build-checks). Explain every marked exception.

- `lint-ime` requires isImeKeyEvent for renderer Enter checks (ime-ok only outside text fields).
- `lint-unhandled` requires catch or two-argument then for void window.omp and tabRpc calls (unhandled-ok). Use open-external and runUpdaterAction.
- `lint-controls` requires shared components (controls-ok), `lint-locale` explicit uiLocale() for renderer numbers/dates (locale-ok).
- `lint-prompt-sections` requires registerPromptSection. Don't return systemPrompt from before_agent_start (prompt-section-ok).
- `lint-duplicate-rules` forbids duplicate regexes/constants across preload, renderer, shared and gui-bridge. Import one copy, keep allowlist exact.
- `lint-omp-imports` forbids runtime @oh-my-pi/* outside the omp layer in src, resources/gui-bridge and scripts (only PACKAGE_NAME_DATA exempt, no marker).
- `fix:`, `fix(scope):`, `fix!:` require test changes (`*.test.*`, `*.e2e.*`, `*.spec.*`, `e2e/**`, Rust from `#[cfg(test)]` onward, crate tests/ or tests.rs) or body line `no-test: <reason>` (scripts/lint-fix-tests.mjs, unpublished commits and CI push ranges).
- Pin one exact `bun-version` for every workflow's `oven-sh/setup-bun`, never `latest`. Bump together (`src/main/supply-chain.test.ts`). Pin all dependencies in `bun.lock`.

### Tests

- Keep `bunx vitest run` green (unit/component, en-US, MacIntel, renderer standards mode). Pass "windows" to keymap functions for Windows tests.
- `scripts/vitest-real-home-guard.ts` throws on writes under the real home (`os.userInfo().homedir`) and fails the test even if caught. Only this checkout and OS temp are exempt, never another `~/.omp/wt` worktree, `~/.momo` or `~/momo/chats` even in `~/momo`. Fake HOME can't override this. Use temp HOME (always set both HOME and USERPROFILE on Windows for `os.homedir()`), or `MOMO_ALLOW_REAL_HOME=1` for intentional real omp suites. Set BUN_INSTALL to the temp home and unset CI's BUN_INSTALL_CACHE_DIR when measuring Bun cache. Reads and child processes bypass guard.
- Use runner temp (baseTemp() only for real or longer-lived temp files). Never pipe tests to head. Stop their own process. Keep both projects' orphan guards.
- Isolate renderer threads then node forks. Never key worker counts on CI (GitHub uses GITHUB_ACTIONS). Wait on events, promises or fake timers, never wall-clock time. Keep real-omp `*-stock` tests ungated.
- Git tests use `initRepo` / `initRepoWithRemote` (templates, splits and Windows timeouts in e2e-ci-windows › Local checks).

### Build and the agent loop

- `bun run build` checks the bundle, reusing identical inputs unless MOMO_FORCE_BUILD=1. Packaging requires `bun run build:native` (pinned Rust). `bun run dev` uses momo-dev and system omp.
- After a plain `git worktree add`, run `.momo/worktree-setup` (.cmd on Windows, automatic in Momo). It runs bun install --frozen-lockfile and bun scripts/ensure-electron.ts. Never copy node_modules or dist across checkouts.
- `bun run check:changed [--base <ref>] [--no-e2e] [--list]` is smoke only (types, biome, surfaces, related vitest, optional build and selected Playwright). `momo check -- <suite>` reuses results only for unchanged inputs.
- **Every push runs the pre-push gate** on copies of pushed commits (`.githooks/pre-push` → `scripts/pre-push-gate.ts`, `core.hooksPath = .githooks` via `.momo/worktree-setup` and `scripts/agent-commit.sh --push`). Run changed-file biome, `lint-surfaces`, incremental types, fix-commit rule and phone first-screen budget (budget only for `out/` built from exact pushed inputs). Pushes limited to docs, native Rust or workflows run just the fix rule. `probe/*` skips only that rule and never reaches `main`. `refs/archive/*` is exempt. Only a person may use `--no-verify` (bridge refuses agents, waste-guards).
- **Heavy checks run on GitHub** (owner's rule). Commit verified hunks locally as you go. Limit local agent checks to seconds/minutes for the edit (typecheck, biome on edited files, touched unit tests, `check:changed --no-e2e`) and what runners can't do (real paired devices, title-bar drags, visual inspection). Immediately remove each worktree's Rust `target/`, `node_modules` and `out/` once its work lands (e2e-ci-windows › Local checks).
- Get full verdicts on pushed branches via ci-run.ts (gh workflow run arguments). For full suites, build, Linux and Windows use `bun scripts/ci-run.ts ci --ref <branch> -f batch=true`. For E2E use `bun scripts/ci-run.ts e2e-nightly --ref <branch> -f specs="<specs>"`.
- **macOS runners.** Use `bun scripts/ci-run.ts ci --ref <branch> -f batch=true -f mac=true` for landing checks (`mac-smoke`, `mac-native`, `memory`, `native` on macOS). Distinct gates may overlap even on one branch. Never cancel another session's run for space.
- Watch each returned run ID once, asynchronously from one session (`gh run watch <id> --interval 120` or `bun scripts/watch-run.ts <id>`). Never duplicate polls (shared quota, e2e-ci-windows › CI › The check queue).
- Formal verification, mutations and stamps use `gh workflow run formal.yml --ref <branch> -f only=<id> [-f stamp=true]`. Locally only parse specs.
- Never drive the app via synthetic OS input. Use Playwright on Windows Tauri test host (can't attach to WKWebView) or test WebDriver (`scripts/tauri-native-smoke.ts`).
- Optional full local `bun run gate` (`scripts/gate.ts`) runs static checks and full vitest, then full Playwright on that build. release.yml gates releases.

### Dev rules

- Never reinstall `/Applications/Momo.app` inside the app (quitting kills this session). Run `bun run package:mac -- --publish never && bash scripts/reinstall-mac.sh` only on explicit user request for local reinstall. Never schedule swaps via `launchctl submit` or any `KeepAlive` job (relaunch loop).
- All app children including installers keep stdin open and exit on EOF. Use SpawnSpec.isolated for intentionally longer-lived descendants (ai-memory setup, installed service outlives Momo). Before 19.4.10 detached bash jobs survive relaunch until tab end. From 19.4.10 relaunch ends and names them all.
- Tests close everything they opened and leave what was open before (apps, windows, unsaved documents, dev servers).
- Never inherit other sessions' plumbing. Strip SESSION_OWNED_ENV from app and login-shell environments before adding sessionEnv. Update both for every per-spawn variable. Pass MOMO_TEST_* through. Route each tab's omp through SidecarManager with MOMO_SESSION_TAG. End descendants on tab release or launch omitting their session.
- App and test Git commands must drop inherited selectors (`GIT_DIR` etc., `GIT_REPO_SELECTOR_ENV` in `src/shared/git-env.ts`) to protect shared checkouts. A hook, active Git operation or linked worktree's `git bisect run` could otherwise redirect temp `git init`/`git config` to shared `.git/config`. `gitRunner` (`local/git/exec.ts`) strips them before core dispatch (disk care sets its own scratch `GIT_INDEX_FILE`). So do `gitSync`/`initRepo` (`local/git/test-repos.ts`), both test runner configs, `vitest.setup.ts` and e2e `launchApp`. Build other new git spawn environments with `withoutGitSelectors` (`local/git/git-env.test.ts`).

## Change workflow

Keep `origin/dev` for integration and `main` for releases only. Neither is disposable.

1. Direct workers to hand the dev integration owner the accepted SHA and check receipts without publishing branches. Only the integration owner pushes ordinary reviewed, verified changes to `dev`. Normal fast-forwards to `dev` are preauthorized. Check old remote tip, keep pre-push hook, report new remote tip. No approval card or wait for unpublished release plans. Diagnose conflicts and failed checks, never bypass a required interactive safety control. For bot-delegated work route product decisions to the delegating bot. This grants no deletion, access change or release authority. Only the release owner promotes a verified batch to `main`.
   - Exception for pre-dev checks only (owner's rule). When the integration owner (possibly the coordinating bot) names exact SHA and branch (`omp/agent/dev-candidate-<sha>` or `probe/<name>`), any session may push that commit there and run checks without further confirmation. Verify SHA, keep pre-push hook and report run ID. No deletion or authority over `dev`, `main` or releases.
2. Release without asking (owner's rule). Decide by what landed since last release, never by time. Batch three user-visible changes (`feat`, `fix`, `perf`). One urgent fix (broken released app or last-release regression) qualifies alone, as does an explicit request to ship completed user-visible work without waiting. Docs, tests, refactors and CI alone never qualify. Every release prompts everyone to update and restart. Small changes wait for a batch. Except for security or outages, batch work together and never slip small releases between planned ones.
   - Ship what `main` holds at the cut. Defer ongoing work, intermittent test hunts, red nightlies and Windows full runs to next release.
   - Pushing `dev` starts no CI. Pre-cut full checks are on demand (`gh workflow run ci.yml --ref dev -f batch=true`). Full Playwright runs nightly and on demand (`e2e-nightly.yml`), never in releases.
3. Follow Release below. Keep `dev` moving during releases. After publication tell the user it shipped. The release owner hands the integration owner the exact release commit to merge back into `dev`. Each release checks its own main commit. Never leave `Unreleased` on `main`.

## Release

Fast-forward `main` to the selected dev commit. On `main` the sole gate `release.yml` runs full checks (`static`, `check`, `native`, `mac-native`, `win-platform`, `tauri`), packaging, signing, installed updates and `publish` once (e2e-ci-windows › CI). Publishing requires the Windows app set to pass on this release SHA. No AI attribution trailers in commits.

### Steps

1. Bump `package.json` `version` once (Semver `X.Y.Z`, features since last tag → minor, fixes only → patch). Add one `## [X.Y.Z] - YYYY-MM-DD` section to `CHANGELOG.md` covering every commit since last release. Write Korean, `<!-- en -->` alone on a line, then English. **Open each section with one plain sentence** for the notes card (renderer-conventions). GitHub notes use both with `---` replacing the marker. What's new and changelog use UI language, falling back to Korean (`changelogSection`/`changelogReleases`, `src/renderer/lib/whats-new.ts`).
   - Update README version mentions and verify `MIN_OMP_VERSION` (`src/main/omp-runtime.ts`).
2. `git commit -am "release: vX.Y.Z" && git push origin main`. Do not tag. `publish` tags the run's starting commit with `GITHUB_TOKEN` (no `workflows` permission, HTTP 403). That diff must never touch `.github/workflows/*`. Commit workflows separately, then an ordinary commit (release or empty `chore: release point …`) before dispatch.
3. Existing tag or `Unreleased` heading makes the run a no-op. Only after all jobs pass, `publish` creates tag and release titled `vX.Y.Z` with exactly `momo-mac-arm64.dmg` and `momo-windows-setup.exe` at `/releases/latest/download/<name>`. Notes include changelog section and minimum omp version. "Append update metadata" adds hidden `<!-- momo-update {"version","releaseDate","files":{"mac"|"windows":{"name","size","sha512"}}} -->` (base64 sha512).
   - Require both gates on this run's artifacts. `release-update-mac` updates a previous published app to the main-signed DMG and verifies installed signature. `win-update-real` updates v0.131.0 to packaged setup via both `installer` and `feed`. Published tags and other builds never qualify. Rehearse without publishing via `gh workflow run release.yml --ref <branch> -f dry_run=true` (for main use `gh workflow run release.yml --ref main -f dry_run=true`).
   - After publication `scripts/release-prune.sh` deletes releases except newest three and `.github/release-keep.json` entries. Keep tags. See e2e-ci-windows › CI › Release assets.
4. Watch via `bun scripts/watch-run.ts --release --sha <pushed commit>` (waits for push run) or `bun scripts/watch-run.ts <run-id>` for known ID. Never combine. Use plain bash (omp backgrounds after 60 s, set `async: true` before 19.4.10), then `wait`. Never foreground poll or use `gh run watch --exit-status`. Exit 0 means success, 1 reports first failed job, step and first errors. For non-code failures (runner, network, flake) use only `gh run rerun <run-id> --failed`. Otherwise fix on `main` and run `gh workflow run release.yml`.

- Manual fallback. First build `bun run build:tauri`, `build:native`, `build:memory`, `build:agent-desktop` (`scripts/package-mac.ts` header). Run `bun run package:mac` on Mac and `bun run package:win -- --publish never` on Windows. Copy `dist/momo-X.Y.Z-arm64.dmg` to `momo-mac-arm64.dmg` and `dist/momo-X.Y.Z-setup.exe` to `momo-windows-setup.exe`. Append the same metadata comment for update discovery. Run `gh release create vX.Y.Z --target main --title vX.Y.Z --notes-file <notes> momo-mac-arm64.dmg momo-windows-setup.exe`.

### Signing

Sign Mac builds with Momo's self-signed certificate (`scripts/mac-sign.cjs`, SHA-1 pinned in `scripts/mac-signing.json`). **Never replace the certificate.** Stable designated requirement preserves privacy grants. See e2e-ci-windows › Signing for identity, keychain and notarization.

## Code conventions

- **Never hold agent work back, never cap it by hand** (owner's rule). Register each independent task as a `momo_item`, assign disjoint files and delegate aggressively in parallel. Momo's resource guard and bot harness manage concurrency, builds and queues. Excess `momo_session_open` calls return `queued` and start when slots free. Never set worker caps or job counts (`CARGO_BUILD_JOBS`, `-j`, `--jobs`, test threads) manually or in rules, skills or briefs. Agent messages, scheduled runs and relaunch continuations start immediately. Low memory releases idle hidden sessions' omp (control-tools › Memory and idle release).
- Before UI work read renderer-conventions and `src/renderer/components/common/README.md`. Use shared components and identical English/Korean keys.
- Use `#private` fields in TypeScript. Prefer Bun APIs where cleaner. No `any` or inline `import("…")` types.
- Main uses `original-fs` for all user folder access (walks, stat, copies, removal) to avoid Windows .asar locks. Leave process.noAsar unset.
- Render model text via `MarkdownRenderer` (`src/renderer/lib/markdown.tsx`, rehype-sanitize), never `dangerouslySetInnerHTML`. Pass `userText` for typed prompt bubbles. Preserve single-dollar math and HTML literally (`remark-html-text.ts`), every newline as a Shift+Enter break (`remark-soft-breaks.ts`).
- Never send potentially runnable reply or tool-card links to `shell.openPath`. `openLocalPath` (`src/main/open-path.ts`) reveals them in Finder/Explorer. Include launchers (`.app .command .sh .jar .exe .bat .cmd .ps1 .lnk .url .msi`), interpreter scripts (`.py .pyw .pyz .pl .rb`, python.org launches `.py` on macOS), Windows scripts, scriptlets, shortcuts, help, add-ins and themes (`.chm .xll .wsc .sct .theme .settingcontent-ms` etc.), macOS `.terminal .workflow .pkg .dmg .scpt .webloc` etc., any POSIX execute bit and symlinks to any such target. A new caller that opens a model-supplied path goes through it.
