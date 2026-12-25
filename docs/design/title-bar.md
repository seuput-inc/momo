# Desktop title bar

## Control placement

In v0.18.30 [DesktopChrome](../../src/renderer/components/layout/DesktopChrome.tsx) places
[session tabs](../../src/renderer/components/layout/DesktopSessionTabs.tsx) in a single
[36 px title row](../../src/renderer/components/layout/DesktopTitleBar.tsx) above the workspace.
The [viewer's platform](../../src/renderer/lib/chrome-layout.ts) determines the window controls.
Paired browsers and phones keep their own page controls. Native full screen removes the Windows
caption buttons and reduces the macOS leading inset from 80 to 8 px.

| Control or information | Desktop location | Keyboard access |
| --- | --- | --- |
| Brand, collapse sidebar, reopen sidebar | Left end of the row. Windows shows the mark and application menu. macOS keeps the system menu and shows the app name. | Tab to the sidebar toggle, then Space. On Windows, Tab to the menu and press Enter. |
| Command palette | Search row in the sidebar | Palette shortcut, or Tab to the search-row button and press Enter. |
| A bot group's room, a bot's items and settings | Tabs in the same strip, with the faces of the group or bot and their own close menu. A group at work shows the same spinner as a session, and no counts. | Tab to the tab strip; arrow keys select a tab, Delete closes it. |
| Back to the session from a destination | Back to session, before the tabs. The history arrows stay on the left. | Escape, or Tab to Back to session and press Enter. |
| Session name and run, attention, or connection state | Active session tab; the accessible label includes the state. | Tab to the tab strip; arrow keys select a tab. A screen reader announces the active tab and its state. |
| Rename and automatic title | Active tab menu, **Rename** for sessions other than bot Home | Open the tab menu by keyboard, choose Rename, edit, and press Enter. Tab to the automatic-title button to generate a title. |
| Project picker | Active tab menu, disabled while streaming | Open the menu, choose the project command, and press Enter. |
| Device, worktree, fork parent, bot home | Active tab details; links stay actionable and identifying text stays readable. | Open the tab menu by keyboard; use the detail actions or read their labels. |
| Branch, session tree, share, tools, import, Insights | Active tab menu | Open the tab menu, use arrow keys to choose the command, and press Enter. |
| Account and bot usage | The [24 px status bar](../../src/renderer/components/layout/status-bar/StatusBarSegments.tsx) has separate account usage and [bot chat statistics](../../src/renderer/components/layout/SessionUsage.tsx) controls when enabled. | Tab to the relevant control and press Enter. Escape closes its popover. |
| Expand or restore a split pane | Beside the panel toggle in a split session | Tab to the button and press Space. |
| Side panel toggle | Right end of the strip when the panel is closed; the open panel has its own close button. | Panel shortcut, or Tab to the open or close button and press Enter. |
| Minimize, maximize or restore, close | Three 46 px controls at the right on Windows; native traffic lights on macOS. Neither appears in a paired browser. | Windows: Tab to the button and press Space. macOS: native window commands. |

The active tab supports Shift+F10 and the context-menu key. The
[session menu](../../src/renderer/components/layout/SessionControls.tsx) also has a focusable
trigger. A dedicated drag target stays clear of the controls when the tab strip overflows.

## Stable tab order and identity

The [tab store](../../src/renderer/stores/tabs.ts) keeps the order the person chose by dragging.
New tabs append at the right. Sending, receiving and typing leave existing tabs in place. Where
a tab appears is saved per window and restored even if runtime tab IDs change. A worker opened
in the background stays off the strip until shown. Background messages do not bring back a
dismissed tab.

A bot group's room and a bot's page are tabs with no session behind them. The
[page tab store](../../src/renderer/stores/page-tabs.ts) keeps their places among the session tabs,
so dragging, stepping, closing and restoring treat both alike
([tests](../../src/renderer/stores/page-tabs.test.ts)). A room is laid out as a chat is, so the side
panel stands beside it with the group's items and members and its button shows in the title bar.

[Strip gestures](../../src/renderer/components/layout/use-strip-gestures.ts) support Shift for a
range, Command or Control to toggle selection and Escape to cancel. The menu can close selected
tabs, other tabs or tabs to either side. [Bulk close](../../src/renderer/lib/tab-close.ts) keeps
tabs that need individual decisions and skips background workers outside the strip.

[Reconciliation](../../src/renderer/stores/tab-strip-sync.ts) treats session paths and IDs as
device-specific. A matching session reuses its position, including when a pending remote identity
resolves during reconnect. Different chats in the same folder remain separate. If a duplicate is
still working, hiding its chip lets the run continue. Closing a chip does not erase saved history.
See [tab order and restore tests](../../src/renderer/stores/tabs.test.tsx) and
[duplicate and deletion tests](../../src/renderer/stores/tab-strip-sync.test.ts).

## Reference

[Orca's pinned title-bar components](https://github.com/stablyai/orca/tree/0f56430a/src/renderer/src/app-shell/chrome) and [published desktop image](https://github.com/stablyai/orca/blob/0f56430a/docs/assets/readme-hero.jpg) describe the target. The image shows the macOS window outside full screen with its sidebar open. Windows hit testing and fullscreen behavior require separate checks; neither is visible in that image.

| Reference state | Evidence |
| --- | --- |
| macOS window, dark, sidebar docked | Seen in the [published image](https://github.com/stablyai/orca/blob/0f56430a/docs/assets/readme-hero.jpg). The tabs begin at the sidebar divider. |
| macOS full screen, sidebar collapsed | From source, not seen: [left controls](https://github.com/stablyai/orca/blob/0f56430a/src/renderer/src/app-shell/chrome/TitlebarLeftControls.tsx) and [layout](https://github.com/stablyai/orca/blob/0f56430a/src/renderer/src/app-shell/chrome/use-app-chrome-layout.ts). |
| Windows normal, maximized, full screen; light/dark and English/Korean | From source, not seen: [window options](https://github.com/stablyai/orca/blob/0f56430a/src/main/window/createMainWindow.ts#L143-L160), [dimensions](https://github.com/stablyai/orca/blob/0f56430a/src/renderer/src/app-shell/chrome/app-window-chrome.ts#L18-L24) and [tab strip](https://github.com/stablyai/orca/blob/0f56430a/src/renderer/src/app-shell/chrome/TitlebarMainStrip.tsx). |

The Momo implementation uses its own components, assets and native host. No Orca code or assets are bundled (Orca: MIT, Copyright 2026 Lovecast Inc.).

## Native acceptance

- In Windows CI [the hit test](../../e2e/window-chrome-hit.e2e.ts) records the owned HWND's replies. [The action test](../../e2e/window-chrome-actions.e2e.ts) travels the buttons by keyboard, checks actual placement and captures the renderer. `win_e2e_grep=Windows (title bar|caption buttons)` selects both specs and all four language/theme combinations; `@smoke` uses English/light. A green DOM test is not evidence of native input. On the installed app, drag the blank row, double-click it, resize from the top, and hover Maximize until the Windows 11 Snap flyout appears.
- macOS: capture initial placement, resizing, sidebar collapse and native full-screen entry/exit in light and dark, English and Korean. Confirm one set of system lights centered in the 36-point row at default zoom, an 80-point inset only outside full screen, and restored lights at the same position on exit. Test the system buttons, empty-row drag, the user's double-click preference, and no drag over a tab, menu or sheet.
- Paired desktop browser and phone: the existing session controls remain in the page; neither loads `DesktopChrome`. Check the production phone bundle with [the bundle check](../../scripts/check-main-bundle.ts); a renderer harness capture does not measure shipped bytes.
