/**
 * The web shell's breakpoints (hooks/use-shell-mode.ts has the live mode). A module with no imports, so the web page's
 * boot can ask them before the app loads (web/web-boot.ts: whether the first frame has a docked session list).
 */

export type ShellMode = "phone" | "tablet-portrait" | "tablet-landscape";

export const SHELL_MODES: readonly ShellMode[] = ["phone", "tablet-portrait", "tablet-landscape"];

/** The phone's width: a window, or a work rail (layout/work-rail/WorkRail.tsx), narrower than this is phone-sized. */
export const PHONE_WIDTH_PX = 600;
export const PHONE_QUERY = `(max-width: ${PHONE_WIDTH_PX - 1}px), (max-height: 499px) and (orientation: landscape)`;
export const TABLET_PORTRAIT_QUERY = "(max-width: 999px)";
export const TOUCH_QUERY = "(pointer: coarse)";
/**
 * A portrait tablet this narrow keeps the session list in a drawer: under 800 px, and under a finger under 860 px,
 * the narrowest width where the 40 px rail, both docked sides at their touch minimums (list 220, panel 280) and the
 * session's 320 px fit (layout/side-widths.ts); a portrait iPad Pro 11 (834 px) is one.
 */
export const TABLET_DRAWER_QUERY = "(max-width: 799px), (max-width: 859px) and (pointer: coarse)";
/**
 * Every web page that keeps the session list in a drawer, as one media query: a phone, or a portrait tablet the above
 * holds. `sessionListInDrawer` is the same rule asked query by query; the boot shell (scripts/boot-shell.ts) hides its
 * rail and list by this one, so the first frame and the app agree.
 */
export const LIST_DRAWER_QUERY = `${PHONE_QUERY}, ${TABLET_DRAWER_QUERY}`;

/** The mode the two width queries give; pure so the breakpoints are testable. */
export function shellModeFor(phone: boolean, narrow: boolean): ShellMode {
	return phone ? "phone" : narrow ? "tablet-portrait" : "tablet-landscape";
}

/** Phone and tablet portrait keep the session list in a drawer; a landscape tablet docks it. */
export function isDrawerMode(mode: ShellMode | null): boolean {
	return mode === "phone" || mode === "tablet-portrait";
}

/** Whether a web page that `matches` these queries keeps its session list in a drawer (no dev flag asked). */
export function sessionListInDrawer(matches: (query: string) => boolean): boolean {
	const mode = shellModeFor(matches(PHONE_QUERY), matches(TABLET_PORTRAIT_QUERY));
	return mode === "phone" || (mode === "tablet-portrait" && matches(TABLET_DRAWER_QUERY));
}
