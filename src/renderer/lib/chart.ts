/**
 * chart.js registration + theme-aware defaults for the Insights stats views.
 * Every stats route imports this module for its side effects before rendering
 * react-chartjs-2 charts.
 *
 * Colors come from the momo tokens (`--sc-*`), read when a chart renders,
 * so light/dark and the named themes all apply. Canvas charts don't follow CSS
 * changes on their own: `useChartThemeKey()` changes whenever the root theme
 * changes (data-theme, inline token map, font size), and chart views key on it
 * so they re-render with fresh colors.
 */

import {
	ArcElement,
	BarElement,
	CategoryScale,
	Chart,
	Filler,
	Legend,
	LinearScale,
	LineElement,
	PointElement,
	Tooltip,
} from "chart.js";
import { useSyncExternalStore } from "react";
import { withAlpha as hexWithAlpha } from "./theme-color";
import { THEMES, type ThemeTokenKey } from "./themes";

Chart.register(CategoryScale, LinearScale, PointElement, LineElement, BarElement, ArcElement, Filler, Tooltip, Legend);

/** Scheme fallbacks, used only when the theme stylesheets failed to load: Momo Light / Dark's own tokens. */
const FALLBACK = { light: THEMES.light.tokens, dark: THEMES.dark.tokens } as const;

function scheme(): "light" | "dark" {
	const attr = document.documentElement.getAttribute("data-theme");
	if (attr === "light" || attr === "dark") return attr;
	const osLight =
		typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: light)").matches;
	return osLight ? "light" : "dark";
}

function token(name: ThemeTokenKey): string {
	return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || FALLBACK[scheme()][name];
}

/**
 * Categorical palette for multi-series charts (cycled): the theme's six series
 * (`--sc-chart-1…6`, each at least 3:1 on the page), falling back to the
 * semantic tokens when a stylesheet-only paint has not defined them. Exact
 * duplicates are removed.
 */
const SERIES_TOKENS = [
	["--sc-chart-1", "--sc-accent"],
	["--sc-chart-2", "--sc-info"],
	["--sc-chart-3", "--sc-success"],
	["--sc-chart-4", "--sc-warning"],
	["--sc-chart-5", "--sc-danger"],
	["--sc-chart-6", "--sc-text-muted"],
] as const;

export function chartColors(): string[] {
	const style = getComputedStyle(document.documentElement);
	const fallback = FALLBACK[scheme()];
	const resolved = SERIES_TOKENS.map(([series, semantic]) => {
		const value = style.getPropertyValue(series).trim() || style.getPropertyValue(semantic).trim();
		return value || fallback[semantic];
	});
	return resolved.filter((color, index) => resolved.indexOf(color) === index);
}

/**
 * `#rgb` / `#rrggbb` / `#rrggbbaa` (its own alpha replaced) → `rgba(…, alpha)` through the theme's color math; any other
 * CSS color (a `var()`, `rgb()`, a name) is returned unchanged.
 */
export function withAlpha(color: string, alpha: number): string {
	const hex = /^#[0-9a-f]{8}$/i.test(color) ? color.slice(0, 7) : color;
	return /^#(?:[0-9a-f]{3}){1,2}$/i.test(hex) ? hexWithAlpha(hex, alpha) : color;
}

export function chartTheme() {
	return {
		text: token("--sc-text"),
		muted: token("--sc-text-muted"),
		grid: token("--sc-line"),
		accent: token("--sc-accent"),
		success: token("--sc-success"),
		warning: token("--sc-warning"),
		error: token("--sc-danger"),
	};
}

/** Tick/legend font: the UI sans stack at the caption step, scaled with the user font size. */
function chartFont(): { family: string; size: number } {
	const style = getComputedStyle(document.documentElement);
	// `--gui-font-size` holds a calc() with the phone's type scale; the body's computed size is the resolved length.
	const base = Number.parseFloat(getComputedStyle(document.body).fontSize) || 15;
	return {
		family: style.getPropertyValue("--sc-font-sans").trim() || "system-ui, sans-serif",
		size: Math.round((base * 12) / 15),
	};
}

/** Shared axis/legend/tooltip defaults merged into each chart's options. */
export function baseChartOptions(): {
	scales: {
		x: {
			grid: { color: string };
			border: { color: string };
			ticks: { color: string; maxRotation: number; autoSkipPadding: number; font: { size: number; family: string } };
		};
		y: {
			grid: { color: string };
			border: { display: boolean };
			ticks: { color: string; font: { size: number; family: string } };
			beginAtZero: boolean;
		};
	};
	plugins: {
		legend: {
			labels: {
				color: string;
				boxWidth: number;
				boxHeight: number;
				usePointStyle: boolean;
				font: { size: number; family: string };
			};
		};
		tooltip: {
			backgroundColor: string;
			titleColor: string;
			bodyColor: string;
			borderColor: string;
			borderWidth: number;
			padding: number;
			cornerRadius: number;
			titleFont: { size: number; family: string; weight: number };
			bodyFont: { size: number; family: string };
		};
	};
	maintainAspectRatio: boolean;
	responsive: boolean;
	animation: false | undefined;
} {
	const theme = chartTheme();
	const font = chartFont();
	return {
		maintainAspectRatio: false,
		responsive: true,
		animation: window.matchMedia?.("(prefers-reduced-motion: reduce)").matches ? false : undefined,
		scales: {
			x: {
				grid: { color: theme.grid },
				border: { color: token("--sc-line") },
				ticks: { color: theme.muted, maxRotation: 0, autoSkipPadding: 16, font },
			},
			y: {
				beginAtZero: true,
				grid: { color: theme.grid },
				border: { display: false },
				ticks: { color: theme.muted, font },
			},
		},
		plugins: {
			legend: { labels: { color: theme.muted, boxWidth: 8, boxHeight: 8, usePointStyle: true, font } },
			tooltip: {
				backgroundColor: token("--sc-surface-popover"),
				titleColor: theme.text,
				bodyColor: token("--sc-text-secondary"),
				borderColor: token("--sc-line"),
				borderWidth: 1,
				padding: 8,
				cornerRadius: 8,
				titleFont: { ...font, weight: 600 },
				bodyFont: font,
			},
		},
	};
}

// ---------------------------------------------------------------------------
// Theme change subscription
// ---------------------------------------------------------------------------

let themeVersion = 0;
const listeners = new Set<() => void>();
let observer: MutationObserver | null = null;
let media: MediaQueryList | null = null;

function bump(): void {
	themeVersion++;
	for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
	listeners.add(listener);
	if (listeners.size === 1) {
		if (typeof MutationObserver === "function") {
			observer = new MutationObserver(bump);
			observer.observe(document.documentElement, {
				attributes: true,
				attributeFilter: ["data-theme", "style", "class", "lang"],
			});
		}
		if (typeof window.matchMedia === "function") {
			media = window.matchMedia("(prefers-color-scheme: light)");
			media.addEventListener("change", bump);
		}
	}
	return () => {
		listeners.delete(listener);
		if (listeners.size > 0) return;
		observer?.disconnect();
		observer = null;
		media?.removeEventListener("change", bump);
		media = null;
	};
}

/** Changes whenever the root theme changes; key chart views on it so canvases repaint with fresh tokens. */
export function useChartThemeKey(): number {
	return useSyncExternalStore(
		subscribe,
		() => themeVersion,
		() => 0,
	);
}

// ---------------------------------------------------------------------------
// Number formatting
// ---------------------------------------------------------------------------

/** Compact number formatting for ticks and tables (1.2k / 3.4M / $0.02). */
export function compact(value: number): string {
	const abs = Math.abs(value);
	if (abs >= 1e9) return `${(value / 1e9).toFixed(1)}B`;
	if (abs >= 1e6) return `${(value / 1e6).toFixed(1)}M`;
	if (abs >= 1e3) return `${(value / 1e3).toFixed(1)}k`;
	return `${Math.round(value * 10) / 10}`;
}

export function formatMs(value: number | null): string {
	if (value === null || !Number.isFinite(value)) return "—";
	if (value < 1000) return `${Math.round(value)}ms`;
	return `${(value / 1000).toFixed(1)}s`;
}

/**
 * Bucket timestamps → short labels (HH:mm for ≤24h ranges, MMM d otherwise) in
 * `locale`, the UI language's Intl tag; callers pass it so memoized charts
 * re-label on a language switch.
 */
export function bucketLabels(timestamps: number[], locale: string): string[] {
	const span = timestamps.length > 1 ? timestamps[timestamps.length - 1] - timestamps[0] : 0;
	const short = span <= 26 * 3600_000;
	return timestamps.map(ts => {
		const date = new Date(ts);
		return short
			? date.toLocaleTimeString(locale, { hour: "2-digit", minute: "2-digit" })
			: date.toLocaleDateString(locale, { month: "short", day: "numeric" });
	});
}
