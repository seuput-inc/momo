# Inline visuals with `momo_ui`

**Shipped in v0.18.30.** Chat tools, prompt controls and bot cards share 34 component types. The owner of each surface decides where its input goes. The [original design and experiments](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/design/a2ui.md) record the earlier implementation stages.

## 1. Showing a card in chat

Use `momo_ui` for an inline visual or structured interaction. In a reply, describe the chart, form or other result. If the tool name matters, use only `momo_ui`. Keep internal protocol names out of replies.

The [native GUI tool route](../../native/momo/crates/agentctl/src/agentctl/service/gui_tools.rs) serves Claude Code, Codex, Antigravity and Direct API. It checks the caller and any turn restrictions even when session control is disabled. The [OMP extension](../../resources/gui-bridge/modes/a2ui.ts) registers the same name for the main agent. Native dispatch still accepts the earlier name. The [tool contracts](../../resources/gui-bridge/modes/a2ui-contracts.ts) recognize earlier calls and MCP dispatcher envelopes so saved cards still work.

A call has one ordered `messages` array. Each envelope carries `version: "1.0"` and one operation. Create a surface with a fresh ID and Momo's catalog ID, supply the components as a flat list rooted at `root`, then update the data model as needed. Children refer to component IDs. Bind values with `@path` or use the catalog's local `@call` functions. For example, this display-only call returns immediately.

```json
{
  "messages": [
    {
      "version": "1.0",
      "createSurface": {
        "surfaceId": "checks",
        "catalogId": "https://github.com/seuput-inc/momo/a2ui/v1"
      }
    },
    {
      "version": "1.0",
      "updateComponents": {
        "surfaceId": "checks",
        "components": [
          { "id": "root", "component": "Stat", "label": "Tests passed", "value": "42" }
        ]
      }
    }
  ]
}
```

Send multiple surfaces together in the same call. Sibling calls in one assistant message could race and are rejected. An update or `deleteSurface` must refer to a surface created earlier in this turn. Creating an ID still alive in the session fails. Validation errors carry a code, path and message. Correct the payload before resubmitting.

## 2. The renderer

[The catalog](../../resources/gui-bridge/modes/a2ui-catalog.json) defines the protocol and properties. [The renderer catalog](../../src/renderer/lib/a2ui/catalog.ts) binds functions from `@a2ui/web_core` 0.19.1. Its wire schemas delegate catalog lookup to the host, so [the generator](../../scripts/gen-a2ui-schema.ts) binds the same component and function schemas for both tool validators. [NodeView](../../src/renderer/lib/a2ui/views/NodeView.tsx) maps each type to a Momo view. Unknown types render a muted unsupported-component line. The [bundle check](../../scripts/check-main-bundle.ts) requires the engine and excludes Lit.

Both tools enforce the v1.0 Unicode identifier pattern for component IDs and child references. OMP versions before 19.8.9 compile schema patterns without the Unicode flag, so the bridge applies this pattern itself and passes the remaining constraints to OMP.

Numeric text fields store strings. The renderer uses the engine's runtime-only `withStringValue` adapter for `numeric`, `formatNumber`, `formatCurrency` and `pluralize` so edits update live without relaxing the wire schema. A `length` check counts the selections in an array.

### Momo's catalog

| Purpose | Components | Behavior |
| --- | --- | --- |
| [Content](../../src/renderer/lib/a2ui/views/content.tsx) | `Text`, `Image`, `Icon` | Sanitized message text, classified image sources and catalog icons |
| [Layout](../../src/renderer/lib/a2ui/views/layout.tsx) | `Row`, `Column`, `List`, `Card`, `Tabs`, `Modal`, `Divider` | Use a Row, Column or the content as root. A root Card draws its child directly. Nested cards frame individual items. |
| [Inputs](../../src/renderer/lib/a2ui/views/inputs.tsx) | `Button`, `TextField`, `CheckBox`, `ChoicePicker`, `Slider`, `DateTimeInput` | Local input state, validation and explicit actions |
| [Display](../../src/renderer/lib/a2ui/views/display.tsx) | `Badge`, `Progress`, `Stat`, `Table`, `Code`, `Callout` | Status, figures, tabular data, code and notices |
| [Picture comparison](../../src/renderer/lib/a2ui/views/ImageCompare.tsx) | `ImageCompare` | Two versions of a picture under one divider that a pointer, a finger or the arrow keys move |
| [Gallery](../../src/renderer/lib/a2ui/views/Gallery.tsx) | `Gallery` | Captioned pictures in a grid or one at a time |
| [Report outline](../../src/renderer/lib/a2ui/views/outline.tsx) | `Accordion`, `KeyValue`, `Steps`, `FileTree` | Folding sections, facts, a timeline and changed files, without frames of their own |
| [Chart](../../src/renderer/lib/a2ui/views/Chart.tsx) | `Chart` | Bar, line or doughnut chart with shared labels |
| [Rich content](../../src/renderer/lib/a2ui/views/rich.tsx) | `Diagram`, `Media`, `File`, `Diff` | Mermaid or SVG, session-host media and files, or a lazy comparison |
| [Model viewer](../../src/renderer/lib/a2ui/views/Model3D.tsx) | `Model3D` | Local 3D asset with interactive camera and optional animation controls |

### Comparing pictures

Show before/after screenshots, or any two pictures to compare, in one `ImageCompare` instead of two `Image`s. `before` is on the left of the divider and `after` on the right. `beforeLabel`, `afterLabel` and `caption` are text, `initialPosition` is 0–100 (50 by default) and `fit` is `contain` or `cover`. Drag the divider, click or tap the picture, or focus the divider and use the arrow keys (Shift or Page Up/Down for larger steps, Home and End for the edges). A finger that moves up or down scrolls the chat. The button beside the caption opens the same comparison in a full-window sheet.

Pictures are read like `Image`'s, on the computer that owns the session, so paired devices and group bots work alike. If a picture cannot be read or drawn, the two are shown side by side with the reason.

### The 3D viewer

The lightweight view tests WebGL 2 and loads [the viewer](../../src/renderer/lib/a2ui/model3d/Model3DViewer.tsx) when the frame approaches the viewport. Only [the format dispatcher](../../src/renderer/lib/a2ui/model3d/formats.ts) imports individual loaders. The [chunk boundary test](../../src/renderer/lib/a2ui/model3d/chunk-boundary.test.ts) keeps three.js out of ordinary chats.

Drag to rotate and pinch to zoom. Wheel zoom requires a press or Ctrl/⌘ so the chat remains scrollable. The toolbar controls camera, shading, overlays, background, rotation, PNG export and a full-window sheet. Moving the stage into the sheet preserves the camera and WebGL context. A clip adds playback, seek and speed controls. Show skeleton controls only for a rig and metres only for formats with known units. The stage renders on demand, respects reduced motion and releases its resources and context on disposal. A lost context offers Retry.

### Where it draws, on every surface

[History construction](../../src/renderer/components/chat/chat-stream-utils.ts) gives the call its own chat row below the [work card](../work-card-design.md). [MessageBubble](../../src/renderer/components/chat/MessageBubble.tsx) mounts the live view. The step body and streaming preview remain inert. For a surface touched by several calls the newest owns the view. Older rows point to the update.

### Streaming and replay

The [session fold](../../src/renderer/lib/a2ui/session.ts) feeds accepted envelopes in transcript order through one message processor. It uses the tools store's entry key because a provider can reuse a call ID. Appending preserves a user's current edits. A rewritten transcript rebuilds the fold, including submitted data models. Refused calls contribute no surface.

### Actions back to the agent

A display-only result names the surfaces shown. An event button requires an answerable session. The bridge checks for an active ask tool and a form-capable window. The [chat renderer](../../src/renderer/components/tools/renderers/A2uiRenderer.tsx) matches a pending form by call ID or, if that ID was unavailable, by a `surface:` marker for a surface the row owns. Only a live unanswered call can respond.

The action identifies the surface, source component, event name and context. Setting `sendDataModel` also sends the surface's entire model. The first response wins across desktop, paired viewers and phone. [ExtensionDialog](../../src/renderer/components/dialogs/ExtensionDialog.tsx) offers Show it and Skip for a marker. Dismissal is a tool result. Stopping an in-flight bridge request aborts it.

## 3. Prompt controls, bot cards and Preview

- [PromptSurface](../../src/renderer/components/dialogs/prompt/PromptSurface.tsx) builds a local model from [prompt definitions](../../src/renderer/lib/a2ui/prompt-surfaces.ts). The prompt host needs changes before submit for validation, focus and navigation. It owns the answer and outer frame. [Permission requests](../../src/renderer/components/dialogs/prompt/ApprovalCard.tsx) retain their dedicated approval path.
- [BotCards](../../src/renderer/components/chat/bots/BotCards.tsx) uses [local card definitions](../../src/renderer/lib/a2ui/bot-card-surfaces.ts) and the lazy [A2uiSurface](../../src/renderer/components/common/A2uiSurface.tsx) for item notes, creation suggestions, requests to other bots, new tools and automation results. The host handles actions, prevents duplicate operations while busy and preserves sign-in state if removal fails. Use `momo_item` for owner approvals.
- Local controls do not create agent tool calls or pending transcript forms. Reserve `gui_visualize` for pages, versioned previews and custom interactive HTML. See the [visualization tool definition](../../src/shared/visualize-tool.json).

## 4. Security

- Streaming can reach the renderer before the tool validates the complete call. The renderer applies the [message byte limit](../../resources/gui-bridge/modes/a2ui-limits.ts) to each new envelope before schema validation, including on replay.
- The [bridge validator](../../resources/gui-bridge/modes/a2ui-core.ts) and [Rust validator](../../native/momo/crates/agentctl/src/agentctl/service/a2ui.rs) constrain messages and data models to 256 KiB each, surfaces to 200 components and depth 20, and answers to 65,536 characters. Chart series count is 1–8. Tables accept 1–12 columns and up to 200 literal rows. A Gallery holds 1–24 pictures, an Accordion 1–20 sections, KeyValue 1–60 facts, Steps 1–50 steps and FileTree 1–300 files. `Stat.trend` takes 2–120 numbers.
- Reject unsafe property paths and calls to arbitrary renderer or agent functions. Use the catalog's HTTP(S) handler for `openUrl`. Image URLs are literal, in `Gallery` and `ImageCompare` too. `ImageCompare` refuses web addresses, which are never loaded. There is no password field. Keep secrets out of the data model.
- [File and Media path checks](../../resources/gui-bridge/modes/a2ui-rich-contracts.ts) reject remote and parent paths after one decode. Check again on replay. Resolve files on the session host with workspace permissions. Diagrams use the chat's isolated Mermaid and SVG views. A diff accepts a before/after pair or one unified patch in `patch` or `diff`. Its path labels the comparison.
- [Model3D](../../resources/gui-bridge/modes/a2ui-model3d-contracts.ts) accepts literal GLB, glTF, OBJ, FBX, STL, PLY and DAE references. Remote links remain links. [Local reads](../../src/renderer/lib/a2ui/model3d/model-files.ts) check size first and restrict side files to the model directory. The combined budget is 256 MiB on desktop and 64 MiB on web. Read in 2 MiB ranges and stop on cancellation.
- Parse models in memory. [glTF packing](../../src/renderer/lib/a2ui/model3d/gltf-pack.ts) handles embedded and side data without loader fetches. EXT Meshopt decoding loads on demand, bounds decoded views at twice the input limit and uses WebAssembly under the existing CSP. Draco and KTX2 remain unsupported.

## 5. Updating the catalog

Change the catalog and its views together. Regenerate [the schema](../../resources/gui-bridge/modes/a2ui-schema.json) with `bun scripts/gen-a2ui-schema.ts`. Both validators share [protocol cases](../../src/shared/a2ui-spec-cases.json). Keep the [catalog equality test](../../src/renderer/lib/a2ui/catalog.test.ts) and [renderer rules](../../.momo/rules/a2ui.md) in view.

## 6. License and attribution

The catalog identifies its Apache-2.0 upstream and Momo modifications. Keep [dependency notices](../../THIRD_PARTY_NOTICES.txt) current when changing the pinned engine or viewer dependencies.

## 7. Design boundary

Keep model-generated surfaces declarative. A host-owned form can update local application state through its own handler. An agent-authored surface can submit its declared event through the pending request. Neither path gives a component name permission to execute arbitrary code.

## 8. Verification

[Bridge validation and schema drift](../../scripts/tooling/bridge-a2ui.test.ts), [installed stock integration](../../scripts/tooling/bridge-a2ui-stock.test.ts) and the Rust validator tests cover the tool contract. [Session replay](../../src/renderer/lib/a2ui/session.test.ts), [live responses](../../src/renderer/components/tools/renderers/A2uiRenderer.test.tsx), [local surfaces](../../src/renderer/components/common/A2uiSurface.test.tsx), [prompt models](../../src/renderer/lib/a2ui/prompt-surfaces.test.ts), [bot actions](../../src/renderer/components/chat/bots/BotCards.test.tsx) and [end-to-end cases](../../e2e/a2ui.e2e.ts) cover distinct paths. For 3D changes also check context loss and controls on a device with WebGL 2.
