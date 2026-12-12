/**
 * Builds a full theme (every `--sc-*` token of THEME_TOKEN_KEYS, the terminal's
 * ANSI 16, the chart series and the focus ring) from one compact palette. A
 * theme author states the surfaces, the text tiers, the accent, the status
 * colors, the syntax roles and the terminal colors; everything derived from them
 * (washes, rails, buttons, badges, panels, shadows) follows one rule here, so
 * every theme, Momo Light and Dark included, makes a diff line or a toast the
 * same way. theme-light.css / theme-dark.css spell the Momo pair out for the
 * first paint and must match what this builds (styles/tokens.test.ts).
 */

import { mix, withAlpha } from "./theme-color";

export interface ThemePalette {
	label: string;
	description: string;
	scheme: "dark" | "light";
	/** Recognisable family a published palette comes from (shown in the picker), if any. */
	origin?: string;
	canvas: string;
	rail: string;
	sidebar: string;
	elevated: string;
	popover: string;
	modal?: string;
	input: string;
	text: string;
	textSecondary: string;
	muted: string;
	dim: string;
	/** Decorative dividers and card edges. */
	border: string;
	borderMuted: string;
	lineOpacity?: readonly [normal: number, strong: number];
	selected?: string;
	/** Unfilled control boundary, at least 3:1 on the surfaces. */
	borderStrong: string;
	accent: string;
	/** Hover and emphasis tone of the accent. */
	accentBright: string;
	/** Ink on an accent-filled button. */
	onAccent: string;
	success: string;
	warning: string;
	error: string;
	info: string;
	/** Links in prose and in the chrome; the accent when absent (a near-black accent needs a hue of its own). */
	link?: string;
	/** A session waiting on the person (the sidebar's bar, the working title, the work board); the warning when absent. */
	attention?: string;
	/** An unseen finish (the sidebar's ✓); the info color when absent. */
	unread?: string;
	/** Work under way (Orca's working yellow: the sidebar's working spinner, the composer's glow); the warning when absent. */
	working?: string;
	queued?: string;
	blocked?: string;
	/** Ink on an error-filled button. */
	onError: string;
	/** Inline `code` in prose. */
	inlineCode: string;
	syntax: {
		comment: string;
		keyword: string;
		function: string;
		variable: string;
		string: string;
		number: string;
		type: string;
		operator: string;
		punctuation: string;
	};
	/** Terminal black, red, green, yellow, blue, magenta, cyan, white. */
	ansi: readonly [string, string, string, string, string, string, string, string];
	/** The bright row; derived from `ansi` when absent. */
	ansiBright?: readonly [string, string, string, string, string, string, string, string];
	/** Categorical chart series, each at least 3:1 on the page. */
	chart: readonly [string, string, string, string, string, string];
	/** Focus ring; the accent when absent. */
	focusRing?: string;
	/** Text selection (page and terminal); a 24 % accent wash when absent. */
	selection?: string;
	/** A diff's added and removed line washes; 12 % (dark) or 10 % (light) of success and error when absent. */
	diffAddedBg?: string;
	diffRemovedBg?: string;
	/** How opaque a popover's or menu's glass is (0–1, `--sc-floating-mix`); opaque when absent, because a palette whose
	 * quiet text sits near its floor on the raised surface has no contrast to give to what shows through. */
	floating?: number;
	/** Modal scrim. */
	overlay: string;
	/** `r, g, b` of the shadow color. */
	shadow: string;
}

const ANSI_NAMES = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"] as const;

/** `--sc-ansi-*` keys in xterm order: the eight normal colors, then the bright row. */
export const ANSI_KEYS = [
	...ANSI_NAMES.map(name => `--sc-ansi-${name}`),
	...ANSI_NAMES.map(name => `--sc-ansi-bright-${name}`),
] as const;

export const CHART_KEYS = [
	"--sc-chart-1",
	"--sc-chart-2",
	"--sc-chart-3",
	"--sc-chart-4",
	"--sc-chart-5",
	"--sc-chart-6",
] as const;

export function ansiRow(palette: Pick<ThemePalette, "ansi" | "ansiBright" | "text">): string[] {
	const bright = palette.ansiBright ?? palette.ansi.map(color => mix(color, palette.text, 0.22));
	return [...palette.ansi, ...bright];
}

export function buildTheme(p: ThemePalette) {
	const dark = p.scheme === "dark";
	const neutral = dark ? "#ffffff" : "#000000";
	const wash = dark ? 0.12 : 0.1;
	const [normal, strong] = p.lineOpacity ?? [0.08, dark ? 0.14 : 0.13];
	const line = withAlpha(neutral, normal);
	const tokens = {
		"--sc-accent": p.accent,
		"--sc-accent-hover": p.accentBright,
		"--sc-line": line,
		"--sc-line-strong": withAlpha(neutral, strong),
		"--sc-line-control": p.borderStrong,
		"--sc-success": p.success,
		"--sc-danger": p.error,
		"--sc-warning": p.warning,
		"--sc-info": p.info,
		"--sc-attention": p.attention ?? p.warning,
		"--sc-unread": p.unread ?? p.info,
		"--sc-working": p.working ?? p.warning,
		"--sc-queued": p.queued ?? p.info,
		"--sc-blocked": p.blocked ?? p.warning,
		"--sc-text": p.text,
		"--sc-text-secondary": p.textSecondary,
		"--sc-surface-canvas": p.canvas,
		"--sc-surface-elevated": p.elevated,
		"--sc-surface-rail": p.rail,
		"--sc-surface-popover": p.popover,
		"--sc-surface-modal": p.modal ?? p.popover,
		"--sc-selected": p.selected ?? withAlpha(neutral, dark ? 0.08 : 0.06),
		"--sc-user-msg-bg": p.elevated,
		"--sc-user-msg-border": line,
		"--sc-custom-msg-bg": p.elevated,
		"--sc-tool-pending-bg": p.elevated,
		"--sc-tool-error-bg": withAlpha(p.error, dark ? 0.07 : 0.06),
		"--sc-tool-output": p.textSecondary,
		"--sc-tool-rail-running": p.accent,
		"--sc-tool-rail-done": p.success,
		"--sc-tool-rail-error": p.error,
		"--sc-md-heading": p.text,
		"--sc-md-link": p.link ?? p.accent,
		"--sc-md-link-url": p.muted,
		"--sc-md-code": p.inlineCode,
		"--sc-md-code-block": p.text,
		"--sc-md-code-block-border": line,
		"--sc-md-quote": p.textSecondary,
		"--sc-md-quote-border": mix(p.border, p.borderStrong, 0.4),
		"--sc-md-hr": line,
		"--sc-md-list-bullet": p.muted,
		"--sc-diff-added": p.success,
		"--sc-diff-added-bg": p.diffAddedBg ?? withAlpha(p.success, wash),
		"--sc-diff-removed": p.error,
		"--sc-diff-removed-bg": p.diffRemovedBg ?? withAlpha(p.error, wash),
		"--sc-diff-context": p.muted,
		"--sc-syntax-comment": p.syntax.comment,
		"--sc-syntax-keyword": p.syntax.keyword,
		"--sc-syntax-function": p.syntax.function,
		"--sc-syntax-variable": p.syntax.variable,
		"--sc-syntax-string": p.syntax.string,
		"--sc-syntax-number": p.syntax.number,
		"--sc-syntax-type": p.syntax.type,
		"--sc-syntax-operator": p.syntax.operator,
		"--sc-syntax-punctuation": p.syntax.punctuation,
		"--sc-thinking-off": p.dim,
		"--sc-thinking-minimal": p.muted,
		"--sc-thinking-low": p.textSecondary,
		"--sc-thinking-medium": p.accent,
		"--sc-thinking-high": p.accentBright,
		"--sc-thinking-xhigh": p.text,
		"--sc-status-model": p.textSecondary,
		"--sc-status-path": p.muted,
		"--sc-status-git-clean": p.success,
		"--sc-status-git-dirty": p.warning,
		"--sc-status-context": p.textSecondary,
		"--sc-status-spend": p.textSecondary,
		"--sc-status-subagents": p.accent,
		"--sc-status-muted": p.muted,
		"--sc-status-dim": p.dim,
		"--sc-status-text": p.text,
		"--sc-text-muted": p.muted,
		"--sc-text-subtle": p.dim,
		"--sc-link": p.link ?? p.accent,
		"--sc-custom-msg-label": p.accent,
		"--sc-surface-input": p.input,
		"--sc-accent-fg": p.onAccent,
		"--sc-danger-fg": p.onError,
		"--sc-overlay": p.overlay,
		"--sc-surface-sidebar": p.sidebar,
		"--sc-selection": p.selection ?? withAlpha(p.accent, 0.24),
		"--sc-scrollbar-thumb": mix(p.canvas, p.borderStrong, 0.6),
		"--sc-scrollbar-track": "transparent",
		// Card, popover and dialog shadows include their top edge so utility classes use the same light.
		"--sc-highlight": dark ? "inset 0 1px 0 rgb(255 255 255 / 5%)" : "inset 0 1px 0 rgb(255 255 255 / 75%)",
		"--sc-shadow-sm": dark
			? `0 1px 2px rgba(${p.shadow}, 0.3), var(--sc-highlight)`
			: `0 1px 2px rgba(${p.shadow}, 0.06), var(--sc-highlight)`,
		"--sc-shadow-md": dark
			? `0 16px 40px rgba(${p.shadow}, 0.5), 0 3px 10px rgba(${p.shadow}, 0.25), var(--sc-highlight)`
			: `0 16px 40px rgba(${p.shadow}, 0.1), 0 3px 10px rgba(${p.shadow}, 0.06), var(--sc-highlight)`,
		"--sc-shadow-lg": dark
			? `0 20px 60px rgba(${p.shadow}, 0.55), inset 0 1px 0 rgb(255 255 255 / 8%)`
			: `0 20px 60px rgba(${p.shadow}, 0.16), var(--sc-highlight)`,
	};
	return {
		label: p.label,
		description: p.description,
		scheme: p.scheme,
		origin: p.origin,
		tokens,
		ansi: ansiRow(p),
		chart: p.chart,
		focusRing: p.focusRing ?? p.accent,
		floating: p.floating ?? 1,
	};
}
