# Desktop layout after the Orca design work

**Reviewed against v0.18.30.** The [four-wave roadmap](https://github.com/seuput-inc/momo/blob/v0.18.30/docs/design/orca-parity-overhaul.md)
compared the renderer at `9bb8924cc4` to Orca. The branch handoffs, estimates and pending checks there are historical.
This guide follows the current layout from the application shell to individual controls.

## Regions and ownership

[AppShell](../../src/renderer/components/layout/AppShell.tsx) coordinates the desktop regions. The
[chrome layout](../../src/renderer/lib/chrome-layout.ts) accounts for the viewer, platform and fullscreen state.
A phone uses its own navigation. Desktop window controls only belong to a window that can perform those actions.

| Region | Where to trace it |
| --- | --- |
| Title and tabs | [DesktopChrome](../../src/renderer/components/layout/DesktopChrome.tsx) keeps [session tabs](../../src/renderer/components/layout/DesktopSessionTabs.tsx) inside the [title bar](title-bar.md). The strip stays at the top as the conversation scrolls. The middle region can scroll horizontally while preserving drag space and caption buttons. |
| Sessions | [Sidebar](../../src/renderer/components/layout/sidebar/Sidebar.tsx) lists sessions. [SessionStatusLane](../../src/renderer/components/layout/sidebar/SessionStatusLane.tsx) shows status in a dedicated leading column. |
| Conversation | [SplitWorkspace](../../src/renderer/components/layout/SplitWorkspace.tsx) manages panes. The [chat component map](orca-chat-components-roadmap.md) describes messages, work cards, attachment chips and prompts. |
| Inspector and resources | [PanelContainer](../../src/renderer/components/layout/PanelContainer.tsx) owns the side panel. [Status bar segments](../../src/renderer/components/layout/status-bar/StatusBarSegments.tsx) connect to the [Resources view](orca-storage-resource-port-plan.md). |
| Bots and work | [PageTabView](../../src/renderer/components/bots/PageTabView.tsx), a bot's or a group's tab in the title row's strip, and [BotQuestionsDock](../../src/renderer/components/bots/BotQuestionsDock.tsx) handle bot navigation and questions. The [work board](../work-board-design.md) describes how work and checks appear while sessions run. |
| Settings | [SettingsPage](../../src/renderer/components/settings/SettingsPage.tsx) uses [SettingsLayout](../../src/renderer/components/settings/SettingsLayout.tsx). [SettingsDeviceSwitch](../../src/renderer/components/settings/SettingsDeviceSwitch.tsx) selects the computer whose settings are shown. |

## Shared presentation

The [token definitions](../../src/renderer/styles/tokens.css) set typography, spacing, radii, motion and surface
roles. [Palettes](../../src/renderer/lib/theme-palettes.ts) supply theme colors. The
[component catalog](../../src/renderer/components/common/README.md) documents shared controls and containers.
See the [motion design](../motion-design.md) for transitions and reduced motion.

The [token tests](../../src/renderer/styles/tokens.test.ts), [split focus tests](../../src/renderer/components/layout/SplitWorkspace.focus.test.tsx)
and [settings layout tests](../../src/renderer/components/settings/SettingsLayout.test.tsx) cover separate parts
of this contract. [Bundle checks](../../scripts/check-main-bundle.ts) measure the built assets. A change in the
layout alone gives no guarantee about which chunks load at startup.
