/**
 * Builds a full theme (every `--omp-*` token of THEME_TOKEN_KEYS, the terminal's
 * ANSI 16, the chart series and the focus ring) from one compact palette. A
 * theme author states the surfaces, the text tiers, the accent, the four status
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
	input: string;
	text: string;
	textSecondary: string;
	muted: string;
	dim: string;
	/** Decorative dividers and card edges. */
	border: string;
	borderMuted: string;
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

/** `--omp-ansi-*` keys in xterm order: the eight normal colors, then the bright row. */
export const ANSI_KEYS = [
	...ANSI_NAMES.map(name => `--omp-ansi-${name}`),
	...ANSI_NAMES.map(name => `--omp-ansi-bright-${name}`),
] as const;

export const CHART_KEYS = [
	"--omp-chart-1",
	"--omp-chart-2",
	"--omp-chart-3",
	"--omp-chart-4",
	"--omp-chart-5",
	"--omp-chart-6",
] as const;

export function ansiRow(palette: Pick<ThemePalette, "ansi" | "ansiBright" | "text">): string[] {
	const bright = palette.ansiBright ?? palette.ansi.map(color => mix(color, palette.text, 0.22));
	return [...palette.ansi, ...bright];
}

export function buildTheme(p: ThemePalette) {
	const dark = p.scheme === "dark";
	const neutral = dark ? "#ffffff" : "#000000";
	const wash = dark ? 0.12 : 0.1;
	const tokens = {
		"--omp-accent": p.accent,
		"--omp-accent-bright": p.accentBright,
		"--omp-accent-dim": withAlpha(p.accent, 0.12),
		"--omp-accent-glow": withAlpha(p.accent, 0.22),
		"--omp-border": withAlpha(neutral, 0.08),
		"--omp-border-accent": withAlpha(p.accent, 0.55),
		"--omp-border-muted": withAlpha(neutral, dark ? 0.14 : 0.13),
		"--omp-border-strong": p.borderStrong,
		"--omp-success": p.success,
		"--omp-success-dim": withAlpha(p.success, 0.12),
		"--omp-error": p.error,
		"--omp-error-dim": withAlpha(p.error, 0.12),
		"--omp-warning": p.warning,
		"--omp-warning-dim": withAlpha(p.warning, 0.12),
		"--omp-info": p.info,
		"--omp-info-dim": withAlpha(p.info, 0.12),
		"--omp-attention": p.attention ?? p.warning,
		"--omp-attention-dim": withAlpha(p.attention ?? p.warning, 0.12),
		"--omp-unread": p.unread ?? p.info,
		"--omp-working": p.working ?? p.warning,
		"--omp-text": p.text,
		"--omp-text-secondary": p.textSecondary,
		"--omp-bg-primary": p.canvas,
		"--omp-bg-secondary": p.elevated,
		"--omp-bg-tertiary": p.rail,
		"--omp-bg-elevated": p.popover,
		"--omp-selected-bg": withAlpha(neutral, dark ? 0.08 : 0.06),
		"--sc-user-msg-bg": p.elevated,
		"--sc-user-msg-border": withAlpha(neutral, 0.08),
		"--sc-custom-msg-bg": p.elevated,
		"--omp-code-bg": p.sidebar,
		"--sc-tool-pending-bg": p.elevated,
		"--sc-tool-error-bg": withAlpha(p.error, dark ? 0.07 : 0.06),
		"--sc-tool-output": p.textSecondary,
		"--sc-tool-rail-running": "var(--omp-accent)",
		"--sc-tool-rail-done": p.success,
		"--sc-tool-rail-error": p.error,
		"--sc-md-heading": p.text,
		"--sc-md-link": p.link ?? p.accent,
		"--sc-md-link-url": p.muted,
		"--sc-md-code": p.inlineCode,
		"--sc-md-code-block": p.text,
		"--sc-md-code-block-border": withAlpha(neutral, 0.08),
		"--sc-md-quote": p.textSecondary,
		"--sc-md-quote-border": mix(p.border, p.borderStrong, 0.4),
		"--sc-md-hr": withAlpha(neutral, 0.08),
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
		"--omp-status-bg": p.sidebar,
		"--sc-status-model": p.textSecondary,
		"--sc-status-path": p.muted,
		"--sc-status-git-clean": p.success,
		"--sc-status-git-dirty": p.warning,
		"--sc-status-context": p.textSecondary,
		"--sc-status-spend": p.textSecondary,
		"--sc-status-subagents": "var(--omp-accent)",
		"--sc-status-muted": p.muted,
		"--sc-status-dim": p.dim,
		"--sc-status-text": p.text,
		"--omp-muted": p.muted,
		"--omp-dim": p.dim,
		"--sc-link": p.link ?? p.accent,
		"--sc-custom-msg-label": p.accent,
		"--omp-input-bg": p.input,
		"--omp-input-border": withAlpha(neutral, dark ? 0.14 : 0.13),
		"--omp-input-focus-border": p.focusRing ?? p.accent,
		"--omp-input-glow": withAlpha(p.focusRing ?? p.accent, 0.22),
		"--omp-btn-primary-bg": p.accent,
		"--omp-btn-primary-text": p.onAccent,
		"--omp-btn-secondary-bg": p.rail,
		"--omp-btn-danger-bg": p.error,
		"--omp-btn-danger-text": p.onError,
		"--omp-badge-bg": p.rail,
		"--omp-badge-text": p.textSecondary,
		"--omp-badge-accent": p.accent,
		"--omp-overlay-bg": p.overlay,
		"--omp-modal-bg": p.popover,
		"--omp-modal-border": p.border,
		"--omp-toast-bg": p.popover,
		"--omp-toast-text": p.text,
		"--omp-toast-border": p.border,
		"--omp-progress-bg": p.rail,
		"--omp-progress-fill": p.accent,
		"--omp-sidebar-bg": p.sidebar,
		"--omp-sidebar-item-hover": withAlpha(p.text, 0.05),
		"--omp-sidebar-item-active": withAlpha(p.text, 0.07),
		"--omp-selection-bg": p.selection ?? withAlpha(p.accent, 0.24),
		"--omp-scrollbar-thumb": mix(p.canvas, p.borderStrong, 0.6),
		"--omp-scrollbar-track": "transparent",
		"--omp-streaming-cursor": "var(--omp-accent)",
		"--omp-panel-bg": p.sidebar,
		"--omp-panel-border": p.borderMuted,
		"--omp-panel-header": p.muted,
		"--omp-titlebar-bg": p.sidebar,
		"--omp-titlebar-text": p.text,
		// Orca's three elevations (main.css, ui/menu-surface.ts, ui/dialog.tsx): a hairline lift, a floating menu, a dialog
		// with a top highlight.
		"--omp-shadow-sm": dark ? `0 1px 2px rgba(${p.shadow}, 0.3)` : `0 1px 2px rgba(${p.shadow}, 0.05)`,
		"--omp-shadow-md": dark
			? `0 12px 32px rgba(${p.shadow}, 0.45)`
			: `0 1px 2px rgba(${p.shadow}, 0.04), 0 8px 24px rgba(${p.shadow}, 0.08)`,
		"--omp-shadow-lg": dark
			? `0 20px 60px rgba(${p.shadow}, 0.55), inset 0 1px 0 rgba(255, 255, 255, 0.08)`
			: `0 20px 60px rgba(${p.shadow}, 0.28), inset 0 1px 0 rgba(255, 255, 255, 0.08)`,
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
