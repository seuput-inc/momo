/**
 * The first frame of the app: the real layout as a flat skeleton (rail, sidebar, top bar, transcript, composer and, in a
 * wide window, the side panel), painted
 * from the page's own HTML and CSS before any script runs. It uses the same classes the React layout does
 * (`omp-sidebar-header`, `omp-topbar`, `omp-composer-shell`, …), so the bundle's render-blocking stylesheet gives it
 * the real geometry, and React's first render replaces `#root`'s content without anything moving. Nothing in it
 * animates (a still skeleton, as the rest of the app: AGENTS.md › No loading screens).
 *
 * gen-icons writes `bootShell(variant)` between the `boot-mark` markers of src/renderer/index.html (`desktop`) and
 * web.html (`web`); brand-mark.test.ts checks the pages equal it. pre-paint.js sets what the shell reads before the
 * first paint: the saved scheme, `--boot-sidebar-w` (the sidebar width), `--boot-panel-w` and `data-boot-panel` (the side
 * panel's width and side) and, in the desktop app, `data-platform`.
 */

import { LIST_DRAWER_QUERY } from "../src/renderer/hooks/shell-queries";
import {
	COMPOSER_BOX_PX,
	PANEL_OPEN_MIN_PX,
	PANEL_WIDTH,
	RAIL_PX,
	SESSION_MIN_PX,
	SIDEBAR_WIDTH,
} from "../src/shared/boot-shell-geometry";
import { BRAND_MARK } from "../src/shared/brand-mark";

export type BootShellVariant = "desktop" | "web";

/** A skeleton bar: the app's `.omp-skeleton` fill, a size and a radius. */
const bar = (width: string, height: string, extra = "") =>
	`<span class="omp-skeleton block" style="width:${width};height:${height}${extra}"></span>`;

const SIDEBAR_ROWS = [62, 48, 70, 40, 56, 66, 44, 58];

function sidebar(desktop = false): string {
	const rows = SIDEBAR_ROWS.map(
		width =>
			`<div class="flex h-8 items-center gap-2.5 px-2.5">${bar("14px", "14px", ";border-radius:4px")}${bar(`${width}%`, "10px", ";border-radius:9999px")}</div>`,
	).join("");
	const header = desktop
		? ""
		: `<div class="omp-sidebar-header flex h-(--sc-topbar-h) shrink-0 items-center gap-1 pr-2"><span class="flex min-w-0 flex-1 items-center gap-2 pl-1.5">${bar("18px", "18px", ";border-radius:5px")}${bar("72px", "10px", ";border-radius:9999px")}</span></div>`;
	return `<aside class="boot-sidebar omp-session-sidebar relative flex h-full min-h-0 shrink-0 flex-col border-r border-(--sc-line) bg-(--sc-surface-sidebar)">${header}<div class="min-h-0 flex-1 overflow-hidden px-1.5 pt-2">${rows}</div></aside>`;
}

/** The left rail beside the docked list (layout/sidebar/SidebarRail.tsx): its column, shown whether the list is or not. */
const RAIL = '<div class="boot-rail omp-app-rail" aria-hidden="true"></div>';

/** The side panel a wide window opens with (hooks/use-panel-follows-width.ts): its column alone, as PanelContainer docks it. */
const PANEL = '<aside class="boot-panel h-full min-h-0 shrink-0 bg-(--sc-surface-sidebar)" aria-hidden="true"></aside>';

function mark(): string {
	const { orb } = BRAND_MARK;
	const stops = orb.bodyStops.map(([offset, color]) => `<stop offset="${offset}" stop-color="${color}"/>`).join("");
	const rimL = orb.rimLeft.stops
		.map(([offset, color, opacity]) => `<stop offset="${offset}" stop-color="${color}" stop-opacity="${opacity}"/>`)
		.join("");
	const rimR = orb.rimRight.stops
		.map(([offset, color, opacity]) => `<stop offset="${offset}" stop-color="${color}" stop-opacity="${opacity}"/>`)
		.join("");
	const tang = orb.tangerine.stops
		.map(([offset, color, opacity]) => `<stop offset="${offset}" stop-color="${color}" stop-opacity="${opacity}"/>`)
		.join("");
	const d = BRAND_MARK.full.path;
	return `<svg class="boot-mark-svg" width="48" height="48" viewBox="${BRAND_MARK.viewBox}" fill="none" xmlns="http://www.w3.org/2000/svg" aria-hidden="true"><defs><linearGradient id="bm-body" gradientUnits="userSpaceOnUse" x1="${orb.bodyFrom[0]}" y1="${orb.bodyFrom[1]}" x2="${orb.bodyTo[0]}" y2="${orb.bodyTo[1]}">${stops}</linearGradient><radialGradient id="bm-rim-l" gradientUnits="userSpaceOnUse" cx="${orb.rimLeft.cx}" cy="${orb.rimLeft.cy}" r="${orb.rimLeft.r}" fx="${orb.rimLeft.fx}" fy="${orb.rimLeft.fy}">${rimL}</radialGradient><radialGradient id="bm-rim-r" gradientUnits="userSpaceOnUse" cx="${orb.rimRight.cx}" cy="${orb.rimRight.cy}" r="${orb.rimRight.r}">${rimR}</radialGradient><radialGradient id="bm-tang" gradientUnits="userSpaceOnUse" cx="${orb.tangerine.cx}" cy="${orb.tangerine.cy}" r="${orb.tangerine.r}">${tang}</radialGradient></defs><path d="${d}" fill="url(#bm-body)"/><path d="${d}" fill="url(#bm-rim-l)"/><path d="${d}" fill="url(#bm-rim-r)"/><path d="${d}" fill="url(#bm-tang)"/></svg>`;
}

function main(desktop = false): string {
	const header = desktop
		? ""
		: `<header class="omp-titlebar omp-topbar flex h-(--sc-topbar-h) min-w-0 shrink-0 items-center gap-1 px-3">${bar("160px", "12px", ";border-radius:9999px")}</header>`;
	return `<main class="omp-workspace-main relative flex min-w-0 flex-1 flex-col"><div class="flex min-h-0 flex-1 flex-col">${header}<div class="omp-split-workspace relative grid min-h-0 min-w-0 flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)]"><section class="omp-session-pane relative flex min-h-0 min-w-0 flex-col overflow-hidden"><div class="relative flex min-h-0 flex-1 flex-col"><div class="boot-mark flex min-h-0 flex-1 items-center justify-center">${mark()}</div><div class="omp-composer-region relative shrink-0 bg-transparent pt-2"><div class="omp-composer-shell relative w-full"></div></div></div><div class="omp-composer-region relative shrink-0 bg-transparent pb-3"><div class="omp-composer-shell relative w-full"><div class="boot-composer-box omp-composer-box relative flex flex-col rounded-(--sc-radius-xl) border border-(--sc-line) bg-(--sc-surface-input)"><div class="px-4 pt-3 pb-1">${bar("38%", "10px", ";margin-top:7px;border-radius:9999px")}</div></div></div></div></section></div></div></main>`;
}

/**
 * The page's own CSS for the shell: what the app's classes cannot say (the widths the list and the panel were left at,
 * fitted to leave the session its 320 px as the app's width rule does, layout/side-widths.ts; phone breakpoints). Where
 * the panel shows, the list is never what gives way: a window that wide holds both at the list's maximum.
 */
function style(variant: BootShellVariant): string {
	const { min, max, default: initial } = SIDEBAR_WIDTH;
	const web =
		variant === "web"
			? // The web page has no `html[data-shell]` until its boot runs, and the traffic-light room is the desktop's:
				// a phone has no sidebar and a short bar. Where the app keeps the list in a drawer (the one query the app's
				// rule reads, hooks/shell-queries.ts) there is no rail and no docked list, beating the rail's own `display`.
				`.boot-shell .omp-sidebar-header{padding-left:var(--sc-space-3)}.boot-shell .omp-topbar{box-sizing:content-box;padding-top:env(safe-area-inset-top,0px)}@media ${LIST_DRAWER_QUERY}{.boot-shell .boot-sidebar,.boot-shell .boot-rail,.boot-shell .boot-panel{display:none}}@media (pointer:coarse){.boot-shell{--boot-panel-min:${PANEL_WIDTH.minTouch}px}}@media (max-width:599px),(max-height:499px) and (orientation:landscape){.boot-shell .omp-topbar{height:36px;padding-inline:var(--sc-space-1)}.boot-shell .omp-workspace-main{--sc-column-pad:var(--sc-space-3)}.boot-shell .omp-composer-region.pb-3{padding-bottom:calc(var(--sc-space-1) + env(safe-area-inset-bottom,0px))}.boot-composer-box{height:${COMPOSER_BOX_PX.phone}px}}@media (max-width:599px) and (pointer:coarse),(max-height:499px) and (orientation:landscape) and (pointer:coarse){.boot-shell{--sc-scrollbar-size:0px}}`
			: "";
	const collapsed =
		'html[data-boot-sidebar="hidden"] .boot-shell{--boot-list:0px}html[data-boot-sidebar="hidden"] .boot-sidebar{display:none}';
	const panel = `.boot-panel{box-sizing:border-box;display:none;border-left:1px solid var(--sc-line);width:max(var(--boot-panel-min,${PANEL_WIDTH.min}px),min(var(--boot-panel-w,${PANEL_WIDTH.default}px),${PANEL_WIDTH.max}px,calc(100vw - ${RAIL_PX + SESSION_MIN_PX}px - var(--boot-list))))}@media (min-width:${PANEL_OPEN_MIN_PX}px){.boot-panel{display:block}}html[data-boot-panel="none"] .boot-panel{display:none}html[data-boot-panel="left"] .boot-panel{border-left:0;border-right:1px solid var(--sc-line)}html[data-boot-panel="left"] .boot-shell main{order:1}`;
	return `<style>.boot-shell{display:flex;position:fixed;inset:0;min-width:0;--boot-list:max(${min}px,min(var(--boot-sidebar-w,${initial}px),${max}px,calc(100vw - ${RAIL_PX + SESSION_MIN_PX}px)))}.boot-sidebar{width:var(--boot-list)}${collapsed}${panel}.boot-shell .omp-workspace-main{background:var(--sc-surface-canvas)}.boot-shell .omp-topbar{padding-right:calc(var(--sc-space-2) + var(--sc-caption-buttons))}.boot-composer-box{height:${COMPOSER_BOX_PX.desktop}px}${web}</style>`;
}

export function bootShell(variant: BootShellVariant): { style: string; html: string } {
	if (variant === "web")
		return { style: style(variant), html: `<div class="boot-shell">${RAIL}${sidebar()}${main()}${PANEL}</div>` };
	// A desktop window ends in the 24 px status bar (layout/status-bar/StatusBar.tsx); a web page has none.
	return {
		style: style(variant),
		html: `<div class="boot-shell flex-col"><header class="flex h-(--sc-topbar-h) shrink-0 items-center border-b border-(--sc-line) bg-(--sc-surface-sidebar) px-3">${bar("160px", "12px", ";border-radius:9999px")}</header><div class="flex min-h-0 min-w-0 flex-1">${RAIL}${sidebar(true)}${main(true)}${PANEL}</div><footer class="omp-status-bar flex h-(--sc-statusbar-h) shrink-0 items-center border-t border-(--sc-line) bg-(--sc-surface-sidebar) px-2"></footer></div>`,
	};
}
