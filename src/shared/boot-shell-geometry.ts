/**
 * The numbers the first-paint shell shares with the React layout, in one place so neither drifts: the sidebar's width
 * range and the key its width is mirrored under for pre-paint.js, and the composer box's height. They live in
 * boot-shell-geometry.json, which the Tauri host also reads (`boot_paint.rs`) to paint the same layout natively
 * before WebView2 has started; the CSS values it repeats are pinned by `boot-shell-geometry.test.ts`.
 */

import geometry from "./boot-shell-geometry.json" with { type: "json" };

/** The docked sidebar's width range and its first-run width (Sidebar.tsx drags within it): Orca's 280 in 220–500. */
export const SIDEBAR_WIDTH = geometry.sidebarWidth;

/** The left rail beside the docked list (Orca's 40 px app rail): shown where the list docks, the list shown or not. */
export const RAIL_PX = geometry.railPx;

/** The docked side panel's width range (its larger minimum under a finger) and its first-run width (layout/side-widths.ts). */
export const PANEL_WIDTH = geometry.panelWidth;

/** The narrowest window that shows the side panel by itself (hooks/use-panel-follows-width.ts), so its first frame has the column. */
export const PANEL_OPEN_MIN_PX = geometry.panelOpenMinPx;

/** What the sessions keep beside the docked sides (layout/session-room.ts `SESSION_MIN_WIDTH`): the first paints fit
 *  the list to it as the app does, the web shell in CSS and the Windows native frame in boot_paint.rs. */
export const SESSION_MIN_PX = geometry.sessionMinPx;

/** localStorage mirror of the `sidebarWidth` pref: prefs arrive over IPC, this is readable before the first paint. */
export const SIDEBAR_WIDTH_STORAGE_KEY = "omp.sidebarWidth";

/** localStorage mirror of the `sidebarVisible` pref (`"0"` = collapsed): pre-paint.js reads it to hide the boot shell's sidebar on the first frame. */
export const SIDEBAR_VISIBLE_STORAGE_KEY = "omp.sidebarVisible";

/** localStorage mirror of the `gui.panelWidth` pref: pre-paint.js sizes the boot shell's side panel by it. */
export const PANEL_WIDTH_STORAGE_KEY = "omp.panelWidth";

/** localStorage mirror of the `panelSide` pref (`"left"` or `"right"`): pre-paint.js puts the boot shell's side panel there. */
export const PANEL_SIDE_STORAGE_KEY = "omp.panelSide";

/** The idle composer box: 1px border, the input line and the toolbar (measured against the React box by e2e/no-loading.e2e.ts); the phone's always-open box (the field row over its one controls row) is shorter. */
export const COMPOSER_BOX_PX = geometry.composerBoxPx;
