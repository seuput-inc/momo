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
- `home-repo` (`.momo/rules/home-repo.md`): Home repo page, wiki links, graph.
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
- `a2ui` (`.momo/rules/a2ui.md`): `momo_ui` catalog, rendering, answers.
- `stock-integration` (`.momo/rules/stock-integration.md`): Stock omp bridge, runtime, workers, session indexing and deletion.
- `brand-packaging` (`.momo/rules/brand-packaging.md`): Brand assets, licenses, dependencies and packaging.
- `renderer-conventions` (`.momo/rules/renderer-conventions.md`): Shared UI components, drag regions, translations, tool text and component tests.
- `build-checks` (`.momo/rules/build-checks.md`): Build scripts, test harness and lint implementation.

List each new area here with `description` and `globs` in its file's frontmatter. Keep this file under 32 KiB. It prefixes every request (`scripts/tooling/agents-md.test.ts`).

## Repository identity

- Use **Momo** in every user-visible string, menu, tray, title and bundle (`Momo.app`, `productName`). Use OMP for the agent name in UI and `omp` for its executable. Momo is a Rust-first multi-agent desktop app.
- Keep the package name, repo, profile directory (`~/Library/Application Support/momo` or `%APPDATA%\momo`), keychain identity ("momo Safe Storage"), app ID `com.seuput.momo` and both release filenames below stable. Preserve case.
- All code, tags and releases live at public `origin` [seuput-inc/momo](https://github.com/seuput-inc/momo). Apache-2.0 (`LICENSE`, `NOTICE`, Copyright 2026 SeuPut, contributions included, no CLA). Never commit a secret, real e-mail, tailnet or LAN address or screenshot showing one.
- Follow brand-packaging to generate and ship NOTICE, third-party attribution, licenses and crate notices. Regenerate after production dependency, vendored code or Cargo.lock changes. Generate the Peach Orb brand surfaces from `src/shared/brand-mark.ts` with `bun run gen:icons`. Never hand-edit generated assets.
- For OMP use locally installed stock [oh-my-pi](https://github.com/can1357/oh-my-pi). Never build, vendor or fork it here.
- **macOS and Windows only** (`docs/windows-dev.md`, Git Bash only for bash scripts). `src/shared/app-compatibility.json` sets macOS 14 for `LSMinimumSystemVersion` and Darwin 23 for updates. The owner rules out further support for older systems, including special update blocks, bridge builds or channels.

## Architecture

```
React renderer → src/preload/tauri.ts → Tauri shell → momo-core → session pool → agent backend
Paired web page → WebSocket → momo-core
```

Tauri 2 (WKWebView on macOS, WebView2 on Windows) starts and supervises the native desktop (`entry::start_desktop` and `cores.rs` under `native/momo/crates/tauri-shell/src`). Preview uses installed Chrome, then Edge, then Chromium. Brave requires an explicit `MOMO_PREVIEW_BROWSER` override (owner's rule). Ship no browser or `scripts/tooling` clients.

`native/momo/Cargo.toml` includes eleven packages under `native/momo/crates`. Each member directory is its package name without the `momo-` prefix.

- `momo-core` owns IPC and the desktop pool. `momo-agent` owns adapters, accounts and preferences. `momo-agentctl` owns session lanes, orchestration, bots and schedules.
- `momo-base` provides disk, filesystem, Git and process primitives. `momo-services` runs shared services including stock helpers, SSH and terminals. `momo-remote` handles paired devices and web access.
- `momo-cli` builds `momo`. `momo-package-probe` resolves package layouts for offline inspection. `momo-checks` owns local checks and admission. `momo-shellenv` and `momo-sysproxy` resolve the login environment and system proxy.
- Three workspaces are excluded from that glob. `tauri-shell` (`momo-tauri-shell`) is the desktop host, `shell` (`momo-shell`) holds shared shell and launcher code, and `shell-preview` (`momo-shell-preview`) controls the installed browser.

### Agents and orchestration

- Match `src/shared/agent-backends.ts` to Rust in `native/momo/crates/agent/src/agent`. Choose by enabled accounts, explicit bindings and capabilities. Preserve the selected account and resume identity. Never auto-register discovered credentials. Orchestration assigns the coordinator, worker, review, fast helper, design and image roles. Keep role alternates separate from failure fallback chains. See [runtime architecture](docs/architecture/multi-agent-runtime.md) for Claude Code, Codex, Antigravity, OMP and Direct API.
- Keep bot Home and work on the owning device. Bind item workers to the item ID, generation and dispatch. Respect access checks, host grants and the worker's file scope. Report with the assigned dispatch and let the final verdict line deliver completion. Route owner decisions through `momo_item` in bot chats.
- Use native Momo tools for MCP servers and skills. Discover with `momo_find` or `momo_app_list`, use `momo_app` for `extensions.mcp_servers`, `extensions.install_mcp`, `extensions.mcp_manage` and `extensions.mcp_sign_in`, and use `momo_skill` for project, global or bot skills. Use `momo mcp list` for servers. CLI `momo skills list` and `momo skills get <name>` read bundled documentation only. Never pass secrets, write under `.omp/`, edit backend configs or use omp APIs or its CLI for this. Respect the bot's host MCP scope and report access denials.

### Renderer

- Use [`momo_ui` and its 34 components](docs/design/a2ui.md) for inline visuals. In replies, describe what you show. If you name the tool, use only `momo_ui`. Keep internal protocol names out of replies. Keep the root unframed, use nested cards for individual items and reserve Preview for pages and custom HTML. Prompt controls and bot cards use the same local components. Permission decisions stay on their own approval cards.
- Keep the [work card](docs/work-card-design.md) separate from the [work board](docs/work-board-design.md). The Manus-style timeline puts status on the left and the tool and action in a single-line pill. A live preview has up to three whole rows, with half of a fourth above them when there are more. Prioritize running tools and approvals, then recent results. Show one wait or thinking row between calls. Only the finished summary opens the full list, which scrolls inside the card from ten rows. See the version note in the work card design for folded results.
- Keep file attachments as removable filename chips. Allow file-only messages and show the files as cards after sending. Add their `@path` only on send, preserve typed paths and retain chips across app-handled slash commands. Keep the [desktop tab bar](docs/design/title-bar.md) in the title row, preserve its order, append new tabs at the right and keep dismissed tabs hidden through restart. Background activity must never reorder the strip.

### Command routing and IPC

- The renderer calls `window.omp` through `createOmpApi(transport)` (`src/shared/omp-api.ts`). Keep API changes there. Desktop preload supplies Tauri transport. Its `fs.pathForFile` compatibility stub returns an empty string. Never assume a dropped file exposes its local path.
- The host (`native/momo/crates/tauri-shell/src`) checks app document, generation, direction and channel. Shell services handle window and OS operations. Follow channel policy and `native/momo/crates/core/src/ipc` registry. Keep paired permissions explicit.
- Core routes commands to the owning service or session. Preserve the wire format and paired channel policy.

### Stock integration and sessions

- Read stock-integration before changing any omp touchpoint, setup, bridge, stock worker, session index, deletion or restore. Register internals and touchpoints with tests. Use only the running omp's modules except reviewed COPY_SAFE entries. Never ask users to run commands to fix Bun or omp. Never install untested omp in unrequested updates. Enforce bot MCP scope and tool_call guard from spawn. Worker timeout cancels request and prevents late mutation.
- Session indexing is read-only. Deletion never starts another session. Refuse during a turn or compaction. Close the holding tab first, wait for its runtime to exit, then delete with artifacts. Count missing as deleted. Record successes in `deleted-sessions.json` (0600, newest 2000, include remote device). A deleted session never comes back. Honor tombstones in lists, snapshots, reopen, restore, remote and resume. Drop stale layouts and purge resume markers. Ordinary missing files without tombstones open fresh tabs. A registered WSL reference must resolve on its assigned host. Continue never-written prompts.
- Build and stage preload and renderer. Ship plain gui-bridge. Exclude asar, the omp binary and desktop Node and Electron runtimes. Build tools still use electron-vite and electron-builder. Check each bundle and run `scripts/verify-no-node.ts` on each package. No host evaluations in native E2E.

### Where a new feature goes

For backend behavior, check existing adapters and shared services first. **No duplicate of stock logic.** For independent GUI data (Git, files, CLI), use a native core handler. For omp domain logic, search `~/.bun/install/global/node_modules/@oh-my-pi/`.

1. Call existing stock RPC (`omp://rpc.md`), adding local handlers only to reshape.
2. Reuse exports (functions/classes in `@oh-my-pi/*`) or `omp <subcommand>` via bridge or CLI. Register internals in `resources/gui-bridge/capabilities.ts`. Never port or re-derive stock rules.
3. For live omp sessions, use a bridge method and thin native handler.
4. Implement missing behavior in Momo via public omp API, else an internal touchpoint registered in `scripts/omp-boundary/touchpoints.ts`. Never patch `node_modules`. Never send issues, PRs or proposals to the omp repository or depend on upstream changes (owner's rule).

A copy requires (a) a measurable gain when stock can't be used as is or (b) execution where stock can't run (renderer, native host before omp starts, remote client). Comment why, naming the counterpart. Test against the stock function where importable (bridge tests with omp), else use stock's test cases. Always merge Momo duplicates into one shared module.

**Use the shared atomic writer** for one-step replacements (Rust `native/momo/crates/base/src/disk/tree.rs`, tooling `scripts/tooling/atomic-file.ts`). Keep Windows rename retries. Leave folder moves, downloads and moves of users' own files unchanged.

**A full disk never throws into events, timers or state changes or opens an OS crash dialog.**

- In tooling callbacks use `AtomicSaver` or `writeFileAtomicDeferred`. Reserve throwing `writeFileAtomicSync` for callers reporting to a person.
- On `ENOSPC` or `EDQUOT` clean up temp files, retain the old file and current memory state, list the basename in `native/momo/crates/base/src/disk/full.rs` and retry after 5 s, doubling to 1 min until saved, superseded or cancelled.
- New core stores use `write_kept` in `native/momo/crates/base/src/disk/saves.rs`, never `write_atomic_if`. Share the list across prefs, device order, session tombstones, chat labels, web devices and blocks, paired computers, schedules, agent-control journals and shell geometry.
- Core sends `diskFull.state {files}` on debounced change and attach. Tauri forwards to desktop windows and the core desktop hub feeds the web router. Show one warning toast per window and paired phone page until all saved (`DISK_FULL` push, `DISK_FULL_GET` on late mount).
- Test with disk-full injection or a fake store. See `src/renderer/lib/disk-full.test.ts`, the Rust disk modules and `native/momo/crates/tauri-shell/src/window_state.rs`.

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
- Pin one exact `bun-version` for every workflow's `oven-sh/setup-bun`, never `latest`. Bump together. Pin all dependencies in `bun.lock`.

### Tests

- Keep the full Vitest suite green on the runner and run only changed and related files locally (unit/component, en-US, MacIntel, renderer standards mode). Pass "windows" to keymap functions for Windows tests.
- `scripts/vitest-real-home-guard.ts` throws on writes under the real home (`os.userInfo().homedir`) and fails the test even if caught. Only this checkout and OS temp are exempt, never another `~/.omp/wt` worktree, `~/.momo` or `~/momo/chats` even in `~/momo`. Fake HOME can't override this. Use temp HOME (always set both HOME and USERPROFILE on Windows for `os.homedir()`), or `MOMO_ALLOW_REAL_HOME=1` for intentional real omp suites. Set BUN_INSTALL to the temp home and unset CI's BUN_INSTALL_CACHE_DIR when measuring Bun cache. Reads and child processes bypass guard.
- Use runner temp (baseTemp() only for real or longer-lived temp files). Never pipe tests to head. Stop their own process. Keep both projects' orphan guards.
- Keep renderer tests in isolated threads and tooling tests in isolated forks. Never key worker counts on CI (GitHub uses GITHUB_ACTIONS). Wait on events, promises or fake timers, never wall-clock time. Keep real-omp `*-stock` tests ungated.
- Git E2E fixtures use `initRepo` / `initRepoWithRemote` in `e2e/fixture/test-repos.ts` (templates, splits and Windows timeouts in e2e-ci-windows › Local checks).

### Build and the agent loop

- `bun run build` checks the bundle, reusing identical inputs unless MOMO_FORCE_BUILD=1. Packaging requires `bun run build:native` (pinned Rust). `bun run dev` uses the momo-dev profile and stages the native core and Tauri host.
- After a plain `git worktree add`, run `.momo/worktree-setup` (.cmd on Windows, automatic in Momo). It runs `scripts/worktree-install.ts` for the frozen install and build-tool setup. Never copy node_modules or dist across checkouts.
- `bun run check:changed [--base <ref>] [--no-e2e] [--list]` is smoke only (types, biome, surfaces, related vitest, optional build and selected Playwright). `momo check -- <suite>` reuses results only for unchanged inputs.
- **Every push runs the pre-push gate** on copies of pushed commits (`.githooks/pre-push` → `scripts/pre-push-gate.ts`, `core.hooksPath = .githooks` via `.momo/worktree-setup` and `scripts/agent-commit.sh --push`). Run changed-file biome, `lint-surfaces`, incremental types, fix-commit rule and phone first-screen budget (budget only for `out/` built from exact pushed inputs). Check paired request contracts and captured app tables when their inputs change. Release bumps also check the peer contract. Docs-only pushes run just the fix rule. `probe/*` skips only that rule and never reaches `main`. `refs/archive/*` is exempt. Only a person may use `--no-verify` (bridge refuses agents, waste-guards).
- **Heavy checks run on GitHub** (owner's rule). Commit verified hunks locally as you go. Local checks for a change are its Rust crates' tests, changed and related Vitest files, `cargo fmt --check`, Clippy for those crates (macOS), `bun run check` and `bun run build`, plus what runners can't do (real paired devices, title-bar drags, visual inspection). Skip those the change can't affect. Never run the full Vitest suite, whole-workspace `cargo test` or Windows cross-target checks locally. Commands are in e2e-ci-windows › Local checks.
- **Keep `target/`, `node_modules` and `out/` through review and fixes** so rebuilds stay incremental. Remove them once, after the final merge (Momo reclaims finished worktrees itself) or right before it.
- **Before integration and release**, run `bun run check:contracts` on the exact candidate (target 3 s). It checks peer requests, captured tables and the first-screen budget when `out/` matches. A missing or stale build is reported and checked by the fresh release build. Fix any contract failure locally and rerun before promotion.
- **macOS runners.** For a specific diagnostic on a pushed branch use `bun scripts/ci-run.ts ci --ref <branch> -f batch=true` (Linux and Windows), adding `-f mac=true` for macOS. For focused E2E use `bun scripts/ci-run.ts e2e-nightly --ref <branch> -f specs="<specs>"`. These are optional diagnostics. Distinct checks may overlap. Never cancel another session's run for space.
- Watch each returned run ID once, asynchronously from one session (`gh run watch <id> --interval 120` or `bun scripts/watch-run.ts <id>`). Never duplicate polls (shared quota, e2e-ci-windows › CI › The check queue).
- Formal verification, mutations and stamps use `gh workflow run formal.yml --ref <branch> -f only=<id> [-f stamp=true]`. Locally only parse specs.
- Never drive the app via synthetic OS input. Use Playwright on Windows Tauri test host (can't attach to WKWebView) or test WebDriver (`scripts/tauri-native-smoke.ts`).
- `bun run gate` (`scripts/gate.ts`, Windows, full Vitest and Playwright) is only for when a person asks or runners are unavailable. release.yml gates releases.

### Dev rules

- Never reinstall `/Applications/Momo.app` from inside the app (quitting kills this session). A local reinstall requires an explicit user request and an external session. Never schedule swaps via `launchctl submit` or any `KeepAlive` job (relaunch loop).
- Keep stdin open for app-owned children including installer supervisors and exit on EOF. Use the isolated launch path for intentionally longer-lived descendants such as the installed memory service (`native/momo/crates/core/src/tools/runner.rs`). Before omp 19.4.10 eligible detached bash jobs survive relaunch until tab end. From 19.4.10 relaunch ends and names them (`resources/gui-bridge/kept-jobs.ts`).
- Tests close everything they opened and leave what was open before (apps, windows, unsaved documents, dev servers).
- Never inherit another session's plumbing. Strip `SESSION_OWNED_ENV` from app and login-shell environments before adding spawn values (`native/momo/crates/agentctl/src/sidecar/launch.rs`). Update both lists for every per-spawn variable. Pass `MOMO_TEST_*` through. Preserve `MOMO_SESSION_TAG` and end owned descendants on tab release or a launch omitting their session.
- App and test Git commands must drop inherited selectors such as `GIT_DIR` so hooks, active Git operations and linked worktrees cannot redirect changes into a shared checkout. Use `GIT_SELECTOR_VARS` in `native/momo/crates/base/src/run.rs` and `withoutGitSelectors` in `src/shared/git-env.ts`. Set any intentional scratch index after filtering.

## Change workflow

Keep `origin/dev` for integration and `main` for releases only. Neither is disposable.

**Review by risk, once, twice at most** (owner's rule, e2e-ci-windows › Review and landing). Authors read their own diff before handing over. Coordinators never read diffs or review code themselves. Merge low-risk work (docs, tests, copy and small contained changes) without review once targeted checks pass. Only for data loss, security or permission breaches, crashes or a broken core feature, delegate to a separate `review` worker. Only proven P0 and real P1 findings block. Log other findings as notes or follow-ups. After approval, merge small final fixes and conflict-free merges of `dev` on passing targeted checks alone.

1. Direct workers to hand the dev integration owner the accepted SHA and check receipts without publishing branches. Only the integration owner pushes ordinary reviewed, verified changes to `dev`. Normal fast-forwards to `dev` are preauthorized. Check old remote tip, keep pre-push hook, report new remote tip. No approval card or wait for unpublished release plans. Diagnose conflicts and failed checks, never bypass a required interactive safety control. For bot-delegated work route product decisions to the delegating bot. This grants no deletion, access change or release authority. Only the release owner promotes a verified batch to `main`.
   - Exception for pre-dev checks only (owner's rule). When the integration owner (possibly the coordinating bot) names exact SHA and branch (`omp/agent/dev-candidate-<sha>` or `probe/<name>`), any session may push that commit there and run checks without further confirmation. Verify SHA, keep pre-push hook and report run ID. No deletion or authority over `dev`, `main` or releases.
2. Release without asking (owner's rule). Decide by what landed since last release, never by time. Batch three user-visible changes (`feat`, `fix`, `perf`). One urgent fix (broken released app or last-release regression) qualifies alone, as does an explicit request to ship completed user-visible work without waiting. Docs, tests, refactors and CI alone never qualify. Every release prompts everyone to update and restart. Small changes wait for a batch. Except for security or outages, batch work together and never slip small releases between planned ones.
   - Ship the selected integrated batch. Defer ongoing work, intermittent test hunts, red nightlies and Windows full runs to the next release.
   - Pushing `dev` starts no CI. Use the local contracts above, then the single `main` release gate. Do not dispatch full CI on `dev` or a candidate, or a dry run, as a release prerequisite. Keep `dev` moving and never rewind it. Use `bun run check:installer-ci --ref <branch>` only for a separate Windows fixture installer investigation.
3. Follow Release below. Keep `dev` moving during releases. After publication tell the user it shipped. The release owner hands the integration owner the exact release commit to merge back into `dev`. Each release checks its own main commit. Never leave `Unreleased` on `main`.

## Release

Before preparing a release, the release owner checks all open PRs, including Dependabot, with `gh pr list --repo seuput-inc/momo --state open --limit 1000` and reviews GitHub security alerts with `gh api --paginate 'repos/seuput-inc/momo/dependabot/alerts?state=open'`. Record which PRs are included or deferred and why. Check each alert against the shipping targets and flag urgent fixes before merging. Report any access failure so it cannot be mistaken for a clean result.

Cut the release from the selected integrated `dev` SHA. Fast-forward `main` to the resulting release commit. Its `package.json` change triggers `.github/workflows/release.yml`, the sole remote release gate. Target at most 10 minutes from push to publication. Run all three OS checks there by default. If qualifying green CI already exists, `prepare` may reuse it for that SHA or its single parent for a version/changelog-only change. Parent reuse also requires `readers` on the release SHA. Uncertain evidence runs all checks.

Always build, check Tauri, package both apps, verify signing where required and run packaged smoke, Windows app tests and prior-release updates before publishing. The full Playwright suite runs separately. No AI attribution trailers in commits.

### Steps

1. Bump `package.json` `version` once (Semver `X.Y.Z`, features since last tag → minor, fixes only → patch). Add one `## [X.Y.Z] - YYYY-MM-DD` section to `CHANGELOG.md` covering every commit since last release. Write Korean, `<!-- en -->` alone on a line, then English. **Open each section with one plain sentence** for the notes card (renderer-conventions). GitHub notes use both with `---` replacing the marker. What's new and changelog use UI language, falling back to Korean (`changelogSection`/`changelogReleases`, `src/renderer/lib/whats-new.ts`).
   - Update README version mentions and verify `src/shared/omp-minimum.json` against `src/shared/omp-tested.json`.
2. Commit the version and notes with `git commit -am "release: vX.Y.Z"`. Run `bun run check:contracts` on that clean commit. The release owner verifies the SHA and pushes `main` with the hook intact. Do not tag. `publish` tags the run's starting commit with `GITHUB_TOKEN`, which lacks workflow write permission. Commit changes under `.github/workflows/` separately before the release commit.
3. Outside dry runs an existing tag or `Unreleased` heading makes the run a no-op. Only after all required gates pass, `publish` creates tag and release titled `vX.Y.Z` with exactly `momo-mac-arm64.dmg` and `momo-windows-setup.exe` at `/releases/latest/download/<name>`. Notes include changelog section and minimum omp version. "Append update metadata" adds hidden `<!-- momo-update {"version","releaseDate","files":{"mac"|"windows":{"name","size","sha512"}}} -->` (base64 sha512).
   - Require both gates on this run's artifacts. `release-update-mac` updates a previous published app to the main-signed DMG and verifies installed signature. `win-update-real` updates the Windows baseline (default `v0.1.0` in `.github/actions/win-update-real/action.yml`) to packaged setup via both `installer` and `feed`. Only this run's candidate artifacts qualify. For a separately requested rehearsal use `gh workflow run release.yml --ref <branch> -f dry_run=true`. Branch rehearsals sign ad hoc. Only `main` can exercise the pinned Mac update gate.
   - After publication `scripts/release-prune.sh` deletes releases except newest three and `.github/release-keep.json` entries. Keep tags. See e2e-ci-windows › CI › Release assets.
4. Watch via `bun scripts/watch-run.ts --release --sha <pushed commit>` (waits for push run) or `bun scripts/watch-run.ts <run-id>` for known ID. Never combine. Use plain bash (omp backgrounds after 60 s, set `async: true` before 19.4.10), then `wait`. Never foreground poll or use `gh run watch --exit-status`. Exit 0 means success, 1 reports first failed job, step and first errors. It prints the release's time. On `SLOW` (over ten minutes) register an item with the printed jobs.
5. Within the assigned scope, diagnose and correct test-only failures without asking between fixes. Preserve all assertions and time limits, repeat the affected tests and hand the release owner the new SHA for a fresh release run. For a confirmed runner, network or intermittent failure on unchanged code, the authorized worker may run `gh run rerun <run-id> --failed` once without another approval. Investigate a repeat. Product behavior, access, signing, security and deletion safeguards still require their normal review and authorization. A worker gains no push or release rights from this rule.

- Manual fallback. First build `bun run build:tauri`, `build:native`, `build:memory`, `build:agent-desktop` (`scripts/package-mac.ts` header). Run `bun run package:mac` on Mac and `bun run package:win -- --publish never` on Windows. Copy `dist/momo-X.Y.Z-arm64.dmg` to `momo-mac-arm64.dmg` and `dist/momo-X.Y.Z-setup.exe` to `momo-windows-setup.exe`. Append the same metadata comment for update discovery. Run `gh release create vX.Y.Z --target main --title vX.Y.Z --notes-file <notes> momo-mac-arm64.dmg momo-windows-setup.exe`.

### Signing

Sign Mac builds with Momo's self-signed certificate (`scripts/mac-sign.cjs`, SHA-1 pinned in `scripts/mac-signing.json`). **Never replace the certificate.** Stable designated requirement preserves privacy grants. See e2e-ci-windows › Signing for identity, keychain and notarization.

## Code conventions

- **Never hold agent work back, never cap it by hand** (owner's rule). Register each independent task as a `momo_item`, assign disjoint files and delegate aggressively in parallel. Momo's resource guard and bot harness manage concurrency, builds and queues. Excess `momo_session_open` calls return `queued` and start when slots free. Leave worker and build parallelism to automatic resource management in code, rules, skills and briefs. Agent messages, scheduled runs and relaunch continuations start immediately. Low memory releases idle hidden sessions' runtimes (control-tools › Memory and idle release).
- Load new UI, dialogs and non-core paths on demand by default, off the phone's first screen (renderer-conventions › First-screen JavaScript).
- Before UI work read renderer-conventions and `src/renderer/components/common/README.md`. Use shared components and identical English/Korean keys.
- Use `#private` fields in TypeScript. Prefer Bun APIs where cleaner. No `any` or inline `import("…")` types.
- Route user folder operations through the native filesystem and workspace checks. Keep user files and app resources separate on both platforms.
- Render model text via `MarkdownRenderer` (`src/renderer/lib/markdown.tsx`, rehype-sanitize), never `dangerouslySetInnerHTML`. Pass `userText` for typed prompt bubbles. Preserve single-dollar math and HTML literally (`remark-html-text.ts`), every newline as a Shift+Enter break (`remark-soft-breaks.ts`).
- Never launch potentially runnable reply or tool-card links. The filesystem handler in `native/momo/crates/core/src/ipc/fs/mod.rs` uses `is_launcher` (`native/momo/crates/base/src/fs/launcher_path.rs`) to reveal them in Finder/Explorer. Include launchers (`.app .command .sh .jar .exe .bat .cmd .ps1 .lnk .url .msi`), interpreter scripts (`.py .pyw .pyz .pl .rb`, python.org launches `.py` on macOS), Windows scripts, scriptlets, shortcuts, help, add-ins and themes (`.chm .xll .wsc .sct .theme .settingcontent-ms` etc.), macOS `.terminal .workflow .pkg .dmg .scpt .webloc` etc., any POSIX execute bit and symlinks to any such target. A new caller that opens a model-supplied path goes through it.
