---
description: "Momo rules: A2UI generative UI: the bridge's a2ui tool, its catalog and schema, the renderer's engine over @a2ui/web_core, the views on the kit, the card's own chat row, the answer path through stock's form channel, security caps. Read before changing these files."
globs:
  - "scripts/tooling/bridge-a2ui*"
  - "native/momo/crates/agentctl/src/agentctl/service/a2ui*"
  - "native/momo/crates/agentctl/src/agentctl/service/a2ui/**"
  - "src/shared/a2ui-spec-cases.json"
  - "resources/gui-bridge/modes/a2ui*"
  - "scripts/gen-a2ui-schema.ts"
  - "src/renderer/lib/a2ui/**"
  - "src/renderer/components/tools/renderers/A2uiRenderer*"
---
## A2UI

The design record is `docs/design/a2ui.md`; this file holds the rules a change must keep.

### One catalog, two readers
- `resources/gui-bridge/modes/a2ui-catalog.json` (catalogId `https://github.com/seuput-inc/momo/a2ui/v1`) is the only catalog. The bridge validates against `a2ui-schema.json`, which `scripts/gen-a2ui-schema.ts` generates from it and the pinned `@a2ui/web_core`'s v1.0 schemas (never edit the schema by hand; a drift test regenerates it). The renderer builds web_core's `Catalog` from the same JSON (`lib/a2ui/catalog.ts`).
- A component in the catalog has a view in `lib/a2ui/views/NodeView.tsx` `A2UI_VIEWS`, and only those (`catalog.test.ts` pins the two sets equal). A type the catalog does not draw is one muted "Unsupported component" line, never an element by that name.
- Every function the catalog declares is one web_core implements (`createA2uiCatalog` throws otherwise). The processor has no `outboundListener`, so no function ever routes to the agent. `openUrl` opens http(s) only, through `openExternal`.
- `@a2ui/web_core` is pinned exactly; an update is deliberate (schema drift test, `lit` refusal below).

### The bridge tool (`modes/a2ui.ts`, `a2ui-core.ts`, `a2ui-contracts.ts`)
- Main agent only, registered while `A2UI_ENABLED` (`a2ui-contracts.ts`; `MOMO_TEST_A2UI=1` turns it on for tests), because a call no window can draw waits on a form nobody answers. A refused payload is a returned error result with `details.errors` (the spec's error objects); a Stop is a thrown error. Display-only returns `{shown}`; an interactive call waits on stock's form channel with `a2uiMarkerForm(toolCallId)` and returns `{action}`, `{dismissed: true}` or, from an Momo that drew the marker as a plain ask, `{text}`.
- Surface ids are unique per session; an update names a surface created earlier in the same turn. Caps (§4 of the design): messages ≤ 256 KB, ≤ 200 components a surface, depth ≤ 20, data model ≤ 256 KB, answer ≤ `A2UI_ANSWER_MAX_CHARS`.
- **The native agent service** exposes the same tool as `momo_a2ui` (`native/momo/crates/agentctl/src/agentctl/service/a2ui.rs`, a port of the core with its own schema walk in `a2ui/schema.rs`; it agrees with `src/shared/a2ui-spec-cases.json` like the bridge). It rides with the GUI tools (`gui_tools.rs`), so it is offered and runs with the control tools' switch off. Antigravity's `call_mcp_tool` dispatcher calls are unwrapped (`a2ui_tool_args`, as `a2uiToolArgs`) for the turn and sibling rules and the marker's call id. An open marker form counts as waiting on the person (the lane's stall watchdog, Claude Code's idle bound; Claude Code gets `MCP_TOOL_TIMEOUT` = 1 h unless set), and `route_ask` never hands one to a bot.
- `Image.url` is a literal; there is no password field; no Video or AudioPlayer. `Chart.series` 1–8, `Table.columns` 1–12 and literal `Table.rows` ≤ 200 (the schema and the core's `a2ui.rs` both refuse more).

### The renderer
- **The transcript is the only state.** `lib/a2ui/session.ts` folds a session's `a2ui` calls in transcript order (plus each answer's `dataModel` re-applied) through one web_core `MessageProcessor`; `sync` applies only what is new and rebuilds on anything else. Calls are keyed by the tools store's entry key (`toolEntryKey`), never a numbering of their own. A refused call is dropped from the fold.
- **Where it draws**: `buildHistoryRows` cuts every `a2ui` call into a chat row of its own under the work card (work-board › Work board and work card). `MessageBubble` draws it as `A2uiChatCard live`, the only copy that may answer; the REGISTRY's step body (`A2uiChatCard` without `live`) draws it inert.
- **Answer path**: the live card answers only while its call's marker form is pending in that view and the call has no result. A Button's action answers through `useExtensionUiResponder` (first answer wins; paired computers and the phone answer the same way). `ExtensionDialog` draws a marker form as one dock row (`A2uiWaiting`: Show it, Skip), never an ask card.
- **Bundle**: the engine, views and the dock row live in the lazy `A2uiRenderer` chunk; the phone's first screen carries only the row placement and one loader. `scripts/check-main-bundle.ts` refuses `lit` in any renderer asset and fails when no asset carries web_core (so the refusal saw the chunk).

### Inline visuals
- Use Column, Row or the content itself as `root`. If a message wraps the surface in a root Card, `CardView` renders its child directly. Nested cards still frame individual items, including those in a Row or List.
- Prefer `momo_a2ui` (`a2ui` in OMP) for charts, diagrams, media, files, diffs and 3D models. Keep `gui_visualize` for pages, versioned previews and custom HTML. Its definitions in `desktop_tools.json` and `src/shared/visualize-tool.json` agree.
- `Diagram` takes literal Mermaid or SVG source through the chat's `MermaidBlock` or `SvgBlock`. Keep the sanitized image and lazy Mermaid import. Captions are text.
- `Media.url` and `File.path` are literal local paths on the session host. Both validators and the views reject remote and parent paths after one decode (`a2ui-rich-contracts.ts`, `is_local_asset`). Keep workspace checks and stream lifetimes in `ChatMedia` and `FileCard`.
- `Diff` takes exactly one of a before/after pair (either side can be empty), a unified patch in `patch`, or one in `diff`. Its path is a label only. Keep comparison lazy and use the chat diff viewer's scroll and row limits.

### Model3D (the 3D viewer)
- **`url` is a literal model path** (`MODEL3D_FORMATS`: glb, gltf, obj, fbx, stl, ply, dae; `.mtl` is only a side file): both validators refuse a bound or other-suffixed one with the same message (`a2ui-model3d-contracts.ts` `model3dFormat`, `a2ui.rs` `model3d_format`/`MODEL3D_FORMATS`; tests pin the messages and the format lists equal). `a2ui-model3d-contracts.ts` is its own file because `a2ui-contracts.ts` is on the first screen.
- **The engine is a chunk of its own.** `views/Model3D.tsx` is the light catalog view; `three` and `lib/a2ui/model3d/{Model3DViewer,scene,formats,load,gltf-pack,model-files}` load only through its `lazyChunk(() => import("../model3d/Model3DViewer"))`, when a frame nears the screen on a page that has WebGL 2. Never import them statically from outside `model3d/` (`Model3DFallback.tsx` is the one module both sides share). Each format loader is `import()`ed by `formats.ts` alone (`chunk-boundary.test.ts`).
- **No loader fetches.** Every format is parsed from memory (`parse`, never `load`). `packModel` makes one self-contained binary glTF (buffers joined, pictures as buffer views) and `parseModel` gives it to `GLTFLoader.parse` with `TextureLoader` forced: the CSP's `connect-src 'self'` refuses `data:`, `blob:` and relative fetches, and a model must not make the page ask any address. OBJ/MTL and FBX textures come through a manager handler that reads the file, COLLADA's through a URL modifier over pictures read first; an unknown name is a blank pixel. A side file comes only from the model's folder (`siblingPath`/`sidePath`), as written or as the same name beside the model; a remote `url` is a link chip (`classifyImageSrc`), never drawn. For `EXT_meshopt_compression`, dynamically import three's Meshopt decoder and wait for its embedded WebAssembly module. Only `'wasm-unsafe-eval'` is allowed for compilation. Keep URI-less fallback buffers virtual, validate the compressed and decoded ranges separately, and limit total decoded views to twice the model byte limit. Required Draco, KHR Meshopt and KTX2 remain `unsupported`.
- **Check size before reading bytes.** Call `fs.stat` first and reserve the combined size of the model and side files (256 MiB on desktop, 64 MiB on the web). `fs.readModelRange` uses `modelRange` on the existing `fs:read-binary` channel with the same workspace checks. Read 2 MiB at a time (over `host.fs.readRange` on paired computers) and stop when cancelled. Ordinary binary limits stay unchanged. A failed stage uses the theme surface even if the card requested a light backdrop. The native MIME table (`base/src/fs/mime.rs`) names `.glb` by its glTF 2 header, FBX and PLY by header or suffix, `.gltf`/`.obj`/`.mtl`/`.stl`/`.dae` by suffix; the viewer lets each parser judge the bytes.
- **An STL facet whose normal is zero gets one from its corners** (`formats.ts` `facesLight`): many exporters write `0 0 0`, which drew the whole model black.
- **A stage owns its canvas and gives its context back** (`ModelStage.dispose`); a lost context is a fallback with Retry. It draws on demand, the wheel zooms only after a press (or Ctrl/⌘), `touch-action` is `pan-y`, and nothing moves by itself under reduced motion.
- **The model is centered above its bars** (`scene.ts` `strip`, `setViewOffset`), which stay on one row in a phone's prompt card (`viewer.css`, checked in `e2e/large-media.e2e.ts`): a covered model reads as a broken one.
- **The toolbar is icons only** (#586: no explaining words in it): menus View, Shading, Overlays, Background, and buttons auto-rotate, picture, window-filling view (a full `Sheet`; the stage element moves, nothing reopens). The timeline row (play/pause, seek, speed, clip) shows only for a model with clips; skeleton only for a rigged one. Every choice has a prop and follows it until the person sets it. Measures show ` m` only when the format/file fixes the unit.

### Pinned by
`lib/a2ui/{session,catalog}.test.ts`, `lib/a2ui/views/views.test.tsx`, `lib/a2ui/views/Model3D.test.tsx`, `lib/a2ui/model3d/{formats,gltf-pack,model-files,chunk-boundary,Model3DViewer}.test.ts(x)`, the 3D cases of `scripts/tooling/bridge-a2ui{,-stock}.test.ts`, `a2ui.rs` and `base/src/fs/{mime,workspace}.rs`, `tools/renderers/A2uiRenderer.test.tsx`, the a2ui case of `ExtensionDialog.test.tsx`, "draws an a2ui view in the chat" in `ChatStream.test.tsx`, `e2e/a2ui.e2e.ts`; parity surfaces `reply-a2ui` and `card-a2ui-form`.
