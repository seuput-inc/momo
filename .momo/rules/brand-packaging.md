---
description: "Brand assets, licenses, dependencies and packaging. Read before editing these areas."
globs:
  - "resources/brand/**"
  - "resources/icon*"
  - "src/shared/brand-mark*"
  - "src/renderer/components/common/BrandMark*"
  - "scripts/*brand*"
  - "scripts/*icon*"
  - "scripts/*pack*"
  - "scripts/*notices*"
  - "scripts/boot-shell*"
  - "electron-builder*"
  - "package.json"
  - "bun.lock"
  - "native/momo/Cargo.lock"
  - "LICENSE*"
  - "NOTICE"
  - "THIRD_PARTY_NOTICES.txt"
  - "LICENSES/**"
---

## Brand and distribution

- Licenses: the root `NOTICE` names the holder, says in §6's words that the license grants no permission to use the name "Momo" or its mark except for reasonable and customary use in describing the origin of the work and reproducing the NOTICE content, records the MIT history and points to the third-party notices; keep it short and never describe the patent clause beyond quoting the license. `THIRD_PARTY_NOTICES.txt` (attribution of vendored code: Mixdog-adapted files, lobe-icons brand marks; the license of every bundled dependency) is generated from `node_modules` by `scripts/generate-third-party-notices.ts` (`bun run gen:licenses`; `bun run licenses:check` fails when stale); regenerate it when production dependencies or vendored code change. License texts of vendored code are in `LICENSES/`, beside the Rust crate lists `scripts/gen-crate-notices.ts` writes (`LICENSES/*-dependencies.txt`; rerun it when a `Cargo.lock` changes), which the generator merges into the notices' sections 3 to 8 with each license text once. `LICENSE`, `NOTICE`, `THIRD_PARTY_NOTICES.txt` and `LICENSES/` without the crate lists ship inside the app (`RESOURCE_COPIES` and `NOT_SHIPPED` in `scripts/package-mac.ts`, `extraResources` in `electron-builder.win.yml`); `scripts/after-pack.cjs` fails a package that holds a crate list or lacks a license text the notices name (`scripts/after-pack.test.ts`).

### Brand mark

- The mark (an omp-style π: top bar and two legs, the shorter left leg ending in an accent-colored foot; full and ≤48px pixel-grid forms) is defined once in `src/shared/brand-mark.ts`. The in-app mark is `src/renderer/components/common/BrandMark.tsx`.
- `bun run gen:icons` writes every brand surface from it; never hand-draw or hand-edit them (`brand-mark.test.ts` fails on drift, `packaging-config.test.ts` pins the packaged ones; the hand-made README buttons `resources/brand/download-*.svg` are exempt). SVGs: `resources/icon-source*.svg`, `resources/brand/` (`scripts/brand-svgs.ts`).
- Surfaces: the app icon (`icon.icns`, `icon.ico`, `icon.png`); the tray PNGs; `resources/brand/app-icon.png` (256 px; Windows `BrowserWindow` `icon`, About `iconPath`; packaged as `extraResources` `app-icon.png`); `resources/brand/default-window-icon.png` (64 px; `tauri.conf.json`'s PNG, embedded as raw RGBA); `resources/dmg-background.tiff` (`dmg.background`; volume icon `icon.icns`); the NSIS `installerIcon`/`uninstallerIcon`; the favicon and the `#root` first-paint shell of `index.html`/`web.html` (`brandHtml` in `scripts/brand-svgs.ts`, from `scripts/boot-shell.ts`; React replaces it); the PWA icons (`scripts/pwa-icons.ts`); `resources/brand/social-preview.png` (1280×640; upload it in repo Settings › Social preview, GitHub has no API for it).
- A new surface that shows the app's identity gets its asset from `scripts/brand-svgs.ts`, not a copy.

### Packaging

- Packaged apps ship `resources/gui-bridge` as a plain folder beside the app (`extraResources`). macOS: `scripts/package-mac.ts` assembles `Momo.app` from the Tauri host and electron-builder only lays out the DMG (`--prepackaged`); Windows: `electron-builder.win.yml` packs the NSIS setup over the staged host (`electronDist`). No asar (`asar: false`; Node reads `resources/app/out`). `src/main/packaging-config.test.ts` enforces it. The app contains no `omp` binary.
- The shell sends the system's preferred languages as each Preview session's Accept-Language at `session.create` (tauri-shell `sessions/policy.rs` `accept_languages`) instead of the browser's own locale; `e2e/preview.e2e.ts` checks the header under `--lang=de`. The system WebViews follow the OS for their own windows' languages and spellchecker.
- Build and stage the preload and renderer. `scripts/check-main-bundle.ts` checks their output. Run `scripts/verify-no-node.ts` on each package and keep the native E2E inventory free of host evaluations.

### Main filesystem

- **Main's `fs` over a user's folders is `original-fs`.** Electron's patched `fs` treats a path through a `*.asar` as a folder, and stat, lstat, access, exists, realpath, open, read or copy of one keeps the archive open for the life of the process (`readdir` alone and every `original-fs` call hold nothing), so Windows cannot delete it while Momo runs; every Electron project's `node_modules/electron/dist/resources/default_app.asar` is one. `src/main/disk/*` (what of it still touches files), `worktree-orphans.ts`, `worktree-removals.ts`, `open-path.ts`, `web/host-actions.ts` and `local/git/{scm,worktree,worktree-seed}.ts` import `promises as fs` from `original-fs`; a module that walks, stats, copies or removes a user's folder does too (the Files panel's reads and disk care's walks, copies and removals are the core process's, which has no asar). `process.noAsar` stays unset (main's own code is read from `app.asar`). Pinned by `e2e/disk-care-asar.e2e.ts` and, for the modules that spec does not reach, `src/main/user-folder-fs.test.ts` (a source check: plain Node has no asar, and `vitest.config.ts` aliases `original-fs` to `node:fs`).
