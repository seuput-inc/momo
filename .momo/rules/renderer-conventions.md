---
description: "Shared UI components, on-demand loading, drag regions, translations, tool text and component tests. Read before editing these areas."
globs:
  - "native/momo/crates/tauri-shell/src/labels.rs"
  - "native/momo/crates/tauri-shell/src/tray.rs"
  - "src/renderer/**"
  - "src/shared/ui-language*"
  - "scripts/lint-controls*"
---

## Code conventions

- **UI is built from the shared components** (`src/renderer/components/common`). Read its catalog, `src/renderer/components/common/README.md` (which component for which need, container policy, the rules every component keeps), before writing UI. A need none covers gets a new component there, never a private copy in a feature folder. `scripts/lint-controls.mjs` (run by `lint-surfaces.mjs`; `node scripts/lint-controls.mjs` runs it alone) fails a renderer `.tsx` outside `components/common` that holds a raw `<button>`, a raw checkbox or radio (`Checkbox`, `Radio`), a hand-made `role="dialog"`, a hand-made `role="tab"`/`role="tablist"` (`Tabs`, `SegmentedChoice`), a hand-made `role="progressbar"` (`ProgressBar`) or a turning lucide loader (`Loader2` with `animate-spin`; `Spinner`); a deliberate one says why on its line or the line above with `controls-ok: <reason>`, and there is no other allow-list. Pinned by `scripts/lint-controls.test.mjs`.
- **A layer over the window cuts itself out of the drag area.** The 36px top bars (`--sc-topbar-h`) use drag regions. The Tauri preload (`src/preload/tauri.ts`) recognizes title bars and the setup drag strip. Keep interactive targets and overlays out of window dragging. `global.css` gives every overlay layer (`.omp-dialog-overlay`, `.omp-action-sheet-overlay`, a `Sheet`'s `[data-sheet-placement]`, `.omp-pop-in` popovers and menus) `no-drag`; a new floating layer that can reach the top bars wears one of those or `no-drag` itself. On Windows the preload measures the title row (`watchCaptionRegions`) when something in it changes, except inside a `no-drag` box, whose one cell only its own size moves: a bot's face in the tab strip changes its style on every frame (`src/preload/tauri.test.ts`). Pinned by the model picker case of `e2e/responsive-smoke.e2e.ts`.
- i18n: English and Korean only (`UI_LANGUAGES` in `src/shared/ui-language.ts`). Every user-visible string goes through `useT()` with the same key in `src/renderer/locales/en.ts` and `ko.ts` (`locales.test.ts` enforces identical key sets). Settings-schema text: `src/renderer/components/settings/schema-ko.ts` and `schema-option-ko.ts`; native shell strings use `native/momo/crates/tauri-shell/src/labels.rs` and `tray.rs`.
- Tool-rendered text uses `src/renderer/lib/format.ts`; preview ceilings come from `src/renderer/lib/preview.ts`; subprocess output renders through `AnsiText` (`src/renderer/lib/ansi.tsx`).
- Component tests use the linkedom harness (see `src/renderer/components/chat/reasoning/ReasoningRow.test.tsx`): mount through `I18nProvider`, reset zustand stores in `afterEach` via `reset()`/setters; never `mock.module()`.

### First-screen JavaScript

- **New UI, dialogs and non-core paths load on demand by default**, so the phone's first screen keeps room under `WEB_FIRST_SCREEN_JS_BYTES` in `scripts/check-main-bundle.ts`. With a few dozen or hundred bytes left, changes that each pass alone fail the build once merged together, one merge after another. Only what the first screen paints is imported statically.
  - A dialog the person opens joins `dialogs/OnDemandDialogs.tsx`. Another view goes through `lazyChunk` or `idleChunk` (`lib/chunk-load.ts`), code without a view through `import()` or `loadDeferredChunk` (`lib/deferred-chunk.ts`). Mount it from its first open, never on the first render. Pages, panels and anything a person reaches at once follow no-loading-screens › Preload and transitions: preloaded when idle or on intent and rendered from the loaded module, so on-demand loading never shows a loading screen.
  - Keep the static side of a new feature to its button or trigger. A store, icon set or helper only the view uses goes into the view's chunk.
  - First-screen modules import a zod schema's type only. The schema sits in its own module (`shared/accounts-schema.ts`), and what the first screen reads back from storage is checked by hand (`stores/cached-items.ts`, tested against the schema). The build fails when zod reaches the first screen.
  - The app's first-screen modules are one `app` chunk over `app-base` (shared with the pairing screen) and `boot-base` (shared with the web boot), named in `electron.vite.config.ts`. A module of `components/common` counts as free of import effects, so give one no work at import time that unrelated code relies on.
  - The composer reads the command registry through `lib/command-menu.ts`. A `/` message sent before it loads waits for it and stays in the field if it cannot load.
  - When the build reports the budget, move code out first. Raise the number only for code the first screen needs, with the size measured on merged `dev` and the reason beside the constant, and leave room for the changes landing beside it.

### Release notes card

- **Open each section with one plain sentence.** `layout/WhatsNewCard.tsx` (one in-flow row under the title bar, mounted by `AppShell`; never over a composer, transcript or side panel; once per new version; never during the setup takeover, first run or tour) shows that first paragraph (`changelogSummary`); "자세히 보기" opens the section in the dialog. After skipped versions one card names the newest and the dialog lists every release since the last seen (`changelogSince`). The card stays until dismissed or opened, and hides after 60 s of focused, unhovered time (`WHATS_NEW_AUTO_HIDE_MS`).
