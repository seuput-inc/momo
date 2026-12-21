# Momo identity after the rename

**Completed migration, reviewed at v0.18.30.** The
[original cutover blueprint](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/rebrand-momo-blueprint.md)
records the inventory at `24cba6ff6`, the old repository layout and the one-time rename.
Its repository creation, local folder moves, certificate setup and initial release steps are archived.
Existing installations depend on the identities below.

## Identity in the current build

| Surface | Value and source |
| --- | --- |
| Product and source | **Momo** in the app. [Package metadata](../package.json) uses lowercase `momo` and [seuput-inc/momo](https://github.com/seuput-inc/momo). The project ships its [license](../LICENSE) and [notice](../NOTICE). |
| Desktop | [Tauri configuration](../native/momo/crates/tauri-shell/tauri.conf.json), [Mac bundle metadata](../scripts/mac-bundle-info.cjs) and [Windows packaging](../electron-builder.win.yml) use `com.seuput.momo`. The Mac bundle registers the `momo` URL scheme. |
| Signing | [Mac signing](../scripts/mac-sign.cjs) uses the [pinned Momo Code Signing certificate](../scripts/mac-signing.json). Retain it across updates. The Windows NSIS package keeps its installer identity. |
| Assets | [The release workflow](../.github/workflows/release.yml) publishes `momo-mac-arm64.dmg` and `momo-windows-setup.exe`. The [native updater](../native/momo/crates/core/src/update_feed/metadata.rs) parses the embedded release metadata. |
| Mark | [Peach Orb geometry](../src/shared/brand-mark.ts) supplies both full and small forms. The [React component](../src/renderer/components/common/BrandMark.tsx) and [icon generation](../scripts/gen-icons.ts) share it. Run `bun run gen:icons` for changes and check the [asset tests](../src/shared/brand-mark.test.ts). |

## Runtime boundaries

- [The Rust workspace](../native/momo/Cargo.toml) supplies the core and related crates. The
  [Tauri shell](../native/momo/crates/tauri-shell/Cargo.toml) builds separately. See the
  [native migration record](rust-node-removal.md) for the current process layout.
- [Mac packaging](../scripts/package-mac.ts) stages the shell and page assets. Windows uses electron-builder
  to package the staged Tauri application. [Package validation](../scripts/after-pack.cjs) checks the
  recorded runtime and rejects a bundled browser. [The Node check](../scripts/verify-no-node.ts)
  examines the package and its launch. The desktop ships without an Electron or Node runtime.
- [Preview discovery](../native/momo/crates/shellenv/src/browsers.rs) searches installed Chrome, Edge and
  Chromium in order. Brave requires an explicit `MOMO_PREVIEW_BROWSER` override.
- The lowercase `omp` name remains meaningful for the installed agent, the
  [GUI bridge](../resources/gui-bridge) and the existing [page API](../src/shared/omp-api.ts).
  [Agent integration](architecture/multi-agent-runtime.md) documents the current runtime choices.
  The [native application catalog](../native/momo/crates/agentctl/src/agentctl/app/catalog.rs) exposes
  MCP management under `extensions`. Project skills live in [the project skill directory](../.momo/skills).
