# Contributing to Momo

Momo is an unofficial desktop app for the [omp agent](https://github.com/can1357/oh-my-pi). We develop and ship it for Apple silicon Macs and Windows x64.

## Issues

- [Report a bug](https://github.com/seuput-inc/momo/issues/new?template=bug_report.yml) with the Momo version, OS, `omp --version`, steps to reproduce, and expected and actual results. Review [diagnostics](docs/troubleshooting.md#logs) before sharing them.
- [Suggest a feature](https://github.com/seuput-inc/momo/issues/new?template=feature_request.yml) by describing the problem and how you work around it today.
- Report suspected vulnerabilities [privately](SECURITY.md#reporting-a-vulnerability). Keep credentials, private paths, network addresses and unredacted screenshots out of issues and commits.

## Run from source

Read [AGENTS.md](AGENTS.md) and the relevant [area rules](.momo/rules) before editing. Use Git, Bun (CI pins 1.4.4), Node.js for tooling, rustup and an installed copy of stock omp. CI uses the [tested version](src/shared/omp-tested.json). On macOS use macOS 14 or newer with Xcode Command Line Tools. On Windows follow [Windows setup](docs/windows-dev.md#setup) before cloning.

From the root of a fresh clone on macOS, run

```sh
.momo/worktree-setup
bun run dev
```

The setup hook installs dependencies from the frozen lockfile and configures Git hooks. Run it in each manually created worktree. Momo runs it automatically for worktrees it creates. The [development script](scripts/dev.ts) stages native binaries and the Tauri host as needed, uses the separate `momo-dev` profile, hot reloads the renderer and restarts the host when the preload rebuilds. Restart development after Rust changes.

## Where to make a change

- The React renderer calls `window.omp` through the [shared API](src/shared/omp-api.ts) and the [Tauri preload](src/preload/tauri.ts). The desktop shell uses WKWebView or WebView2. A paired web page connects to the core over WebSocket. Keep permissions explicit on both paths.
- The [Rust workspace](native/momo/Cargo.toml) builds `momo-core` and the `momo` CLI (`momo-cli`). Its libraries cover agents and accounts (`momo-agent`), session control and schedules (`momo-agentctl`), pairing and web access (`momo-remote`), shared services (`momo-services`), files and processes (`momo-base`), reusable checks (`momo-checks`), shell environments (`momo-shellenv`) and system proxies (`momo-sysproxy`).
- [Tauri](native/momo/crates/tauri-shell/Cargo.toml), [shell support](native/momo/crates/shell/Cargo.toml), [Preview](native/momo/crates/shell-preview/Cargo.toml) and [ai-memory](native/memory/Cargo.toml) have separate manifests outside that workspace. Run their own checks for changes there.
- Reuse stock RPC and exports through [gui-bridge](resources/gui-bridge). Keep omp installed separately. Register internal touchpoints in [the boundary inventory](scripts/omp-boundary/touchpoints.ts) and cover them with tests.
- Use [shared UI components](src/renderer/components/common/README.md) and matching keys in [English](src/renderer/locales/en.ts) and [Korean](src/renderer/locales/ko.ts). Check the desktop, a paired computer and the phone layout for affected flows.

## Checks

During development, run `bun run check:changed --no-e2e` for a quick check and `bunx vitest run scripts/changed-scope.test.ts` for a specific suite. Use `bun run check` for TypeScript, Biome and surface checks. Run the changed and related Vitest files and `bun run build` locally. The full Vitest suite, the whole Rust workspace and the other platforms run on GitHub as described in [Build, test, CI](AGENTS.md#build-test-ci). Documentation-only PRs can skip CI through its path filters, so check links, examples and translations directly.

For Rust changes, run focused tests from `native/momo` with the [pinned toolchain](native/momo/rust-toolchain.toml), for example `cargo test --locked -p momo-cli`, plus `cargo fmt --all --check` and, on macOS, `cargo clippy --locked -p momo-cli --all-targets -- -D warnings`. Keep `target/` while a review is open so rebuilds stay incremental. Workspace CI covers formatting, Clippy with warnings denied, and unit and integration tests. [Windows E2E](docs/windows-dev.md#tests) uses the automation build of the Tauri host. macOS uses the [native smoke driver](scripts/tauri-native-smoke.ts).

## Pull requests

1. Open an issue first for a substantial change. Keep each PR focused, link the issue and describe what you tested. The integration branch is `dev`. Maintainers reserve `main` for releases and may rebase or squash commits.
2. Include a regression test with a fix. The [commit check](scripts/lint-fix-tests.mjs) recognizes `fix:`, `fix(scope):` and breaking fixes such as `fix!:`. If a test is impossible, put `no-test: <reason>` on its own line in the commit body. Run `bun scripts/lint-fix-tests.mjs` to check unpublished commits. Omit AI attribution trailers.
3. Keep the [pre-push hook](.githooks/pre-push) enabled. It checks the commits being pushed. For production dependency, vendored code or Cargo lockfile changes, follow the [packaging rules](.momo/rules/brand-packaging.md) to regenerate notices and licenses.
4. Expect one review round, two at most. Only data loss, a security or permission problem, a crash or a broken core feature blocks a merge. Other remarks are notes or follow-up issues.

Contributions use the project's [Apache License 2.0](LICENSE), including section 5. There is no CLA. New source files may start with `// SPDX-License-Identifier: Apache-2.0`. Please leave unrelated headers alone.
