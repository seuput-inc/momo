/**
 * Formatting + small value-extraction utilities shared by renderer components.
 */

import { UI_LANGUAGE_INTL } from "../../shared/ui-language";
import { WEB_BLOB_URL_PREFIX } from "../../shared/web-protocol";
import { parseAnsi } from "./ansi";
import { getCurrentLanguage, translate } from "./i18n";
import { PREVIEW_TEXT_CHARS } from "./preview";
import { BLOB_REF_PREFIX, imageBytes } from "./prompt-images";

/** Join class names, dropping falsy parts. */
export function cx(...parts: Array<string | false | null | undefined>): string {
	return parts.filter(Boolean).join(" ");
}

/** BCP 47 tag of the UI language: dates and numbers follow the app's language, not the OS locale. */
export function uiLocale(): string {
	return UI_LANGUAGE_INTL[getCurrentLanguage()];
}

/** A language code in the UI's words (`ko` → "Korean" / "한국어"); null when there is none. */
export function languageName(code: string | null): string | null {
	if (!code) return null;
	try {
		return new Intl.DisplayNames([uiLocale()], { type: "language" }).of(code) ?? code;
	} catch {
		return code;
	}
}

/**
 * "just now" / "8m" / "3h" / "2d" / "Aug 2" (Korean "8. 2."), of an ISO time or epoch ms. With `older: "age"` it stays
 * an age past a week, "3w" / "5mo" / "2y" (a sidebar row's slot: the owner's call of 6 Nov 2026, the exact time in its
 * title instead of a date that took a third of the row).
 */
export function formatTimeAgo(value: number | string | undefined | null, options?: { older?: "date" | "age" }): string {
	const then = toMs(value);
	if (then == null) return "";
	const seconds = Math.max(0, (Date.now() - then) / 1000);
	if (seconds < 60) return translate("time.justNow");
	if (seconds < 3600) return translate("time.minutesShort", { count: Math.floor(seconds / 60) });
	if (seconds < 86_400) return translate("time.hoursShort", { count: Math.floor(seconds / 3600) });
	if (seconds < 604_800) return translate("time.daysShort", { count: Math.floor(seconds / 86_400) });
	if (options?.older === "age") {
		const days = Math.floor(seconds / 86_400);
		if (days < 30) return translate("time.weeksShort", { count: Math.floor(days / 7) });
		if (days < 365) return translate("time.monthsShort", { count: Math.floor(days / 30) });
		return translate("time.yearsShort", { count: Math.floor(days / 365) });
	}
	// Korean's short month is a word ("10월 17일", ~1.4× "Oct 17"): numbers there.
	const month = getCurrentLanguage() === "ko" ? "numeric" : "short";
	return new Date(then).toLocaleDateString(uiLocale(), { month, day: "numeric" });
}

/**
 * When something happened, read as a past moment: "just now" / "8m ago" / "3h ago" /
 * "2d ago" / "Aug 2". Unlike {@link formatTimeAgo}'s bare "8m" it never reads as a
 * duration; pair it with {@link formatClock} in a hover title for the absolute time.
 */
export function formatAgo(value: number | string | undefined | null, now = Date.now()): string {
	const then = toMs(value);
	if (then == null) return "";
	const seconds = Math.max(0, (now - then) / 1000);
	if (seconds < 60) return translate("time.justNow");
	if (seconds < 3600) return translate("time.minutesAgo", { count: Math.floor(seconds / 60) });
	if (seconds < 86_400) return translate("time.hoursAgo", { count: Math.floor(seconds / 3600) });
	if (seconds < 604_800) return translate("time.daysAgo", { count: Math.floor(seconds / 86_400) });
	return new Date(then).toLocaleDateString(uiLocale(), { month: "short", day: "numeric" });
}

const clockFormats = new Map<string, Intl.DateTimeFormat>();

/**
 * `toLocale*String` with options builds a new formatter on every call, and a
 * transcript formats a clock for every step it mounts. Same options, same output.
 */
function clockFormat(locale: string, scope: "time" | "day" | "year"): Intl.DateTimeFormat {
	const key = `${locale} ${scope}`;
	let format = clockFormats.get(key);
	if (!format) {
		const time: Intl.DateTimeFormatOptions = { hour: "2-digit", minute: "2-digit", hour12: false };
		format = new Intl.DateTimeFormat(
			locale,
			scope === "time"
				? time
				: scope === "day"
					? { month: "short", day: "numeric", ...time }
					: { year: "numeric", month: "short", day: "numeric", ...time },
		);
		clockFormats.set(key, format);
	}
	return format;
}

/**
 * Compact clock label — no seconds; same-day times shrink to HH:MM. With `yesterday`, a time from the day before is
 * that sentence around its HH:MM ("Yesterday 17:50"), as Orca's message times read (native-chat-message-time.ts).
 */
export function formatClock(value: number | string | undefined | null, yesterday?: (time: string) => string): string {
	const timestamp = toMs(value);
	if (timestamp == null) return "";
	const date = new Date(timestamp);
	const now = new Date();
	const locale = uiLocale();
	if (date.toDateString() === now.toDateString()) return clockFormat(locale, "time").format(date);
	if (
		yesterday &&
		new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).toDateString() === date.toDateString()
	)
		return yesterday(clockFormat(locale, "time").format(date));
	return clockFormat(locale, date.getFullYear() === now.getFullYear() ? "day" : "year").format(date);
}

const fullClocks = new Map<string, Intl.DateTimeFormat>();

/** The whole date and time, for a clock's accessible name and tooltip ("Tuesday, November 30, 2026 at 17:50:12 GMT+9"). */
export function formatClockFull(value: number | string | undefined | null): string {
	const timestamp = toMs(value);
	if (timestamp == null) return "";
	const locale = uiLocale();
	let format = fullClocks.get(locale);
	if (!format) {
		format = new Intl.DateTimeFormat(locale, { dateStyle: "full", timeStyle: "long" });
		fullClocks.set(locale, format);
	}
	return format.format(new Date(timestamp));
}

/** Compact hour/minute label for dense visual timelines. */
export function formatShortClock(value: number | string | undefined | null): string {
	const timestamp = toMs(value);
	return timestamp == null
		? ""
		: new Date(timestamp).toLocaleTimeString(uiLocale(), { hour: "2-digit", minute: "2-digit", hour12: false });
}

/** Accepts epoch ms (number) or ISO strings. */
function toMs(value: number | string | undefined | null): number | null {
	if (value == null) return null;
	if (typeof value === "number") return value;
	const t = Date.parse(value);
	return Number.isNaN(t) ? null : t;
}

/** Human duration from a start/end pair (epoch ms or ISO). */
export function durationBetween(
	start: number | string | undefined | null,
	end: number | string | undefined | null,
): string | null {
	const s = toMs(start);
	const e = toMs(end);
	if (s == null) return null;
	const ms = Math.max(0, (e ?? Date.now()) - s);
	return formatDuration(ms);
}

/** Compact locale-aware duration for dense status surfaces. */
export function formatDuration(ms: number): string {
	if (ms < 1000) return translate("time.millisecondsShort", { count: Math.round(ms) });
	if (ms < 60_000) return translate("time.secondsDecimalShort", { count: (ms / 1000).toFixed(1) });
	const minutes = Math.floor(ms / 60_000);
	const seconds = Math.round((ms % 60_000) / 1000);
	// Rounding can push seconds to 60 — carry into minutes ("1m 60s").
	const carried = seconds === 60 ? 1 : 0;
	return translate("time.minutesSecondsShort", {
		minutes: minutes + carried,
		seconds: carried ? 0 : seconds,
	});
}

/**
 * A span of whole seconds in its two largest units: "42s", "12m", "3h 12m",
 * "4d 3h". For reset countdowns and data ages, where {@link formatDuration}'s
 * minutes and seconds read a weekly reset as "8455m 12s".
 */
export function formatSpan(ms: number): string {
	const seconds = Math.max(0, Math.floor(ms / 1000));
	if (seconds < 60) return translate("time.secondsShort", { count: seconds });
	const minutes = Math.floor(seconds / 60);
	if (minutes < 60) return translate("time.minutesShort", { count: minutes });
	const hours = Math.floor(minutes / 60);
	if (hours < 24) return translate("time.hoursMinutesShort", { hours, minutes: minutes % 60 });
	return translate("time.daysHoursShort", { days: Math.floor(hours / 24), hours: hours % 24 });
}

/**
 * {@link formatSpan} for a narrow line: the same English units in every UI language ("4d 1h", "1h 54m", "4m",
 * "42s"), at most two, a zero second unit left out ("2h", not "2h 0m"). Reset countdowns under gauges use it, with
 * the full localized text beside it as the tooltip.
 */
export function formatSpanCompact(ms: number): string {
	const seconds = Math.max(0, Math.floor(ms / 1000));
	if (seconds < 60) return `${seconds}s`;
	const minutes = Math.floor(seconds / 60);
	if (minutes < 60) return `${minutes}m`;
	const hours = Math.floor(minutes / 60);
	const pair = (big: number, bigUnit: string, small: number, smallUnit: string) =>
		small === 0 ? `${big}${bigUnit}` : `${big}${bigUnit} ${small}${smallUnit}`;
	if (hours < 24) return pair(hours, "h", minutes % 60, "m");
	return pair(Math.floor(hours / 24), "d", hours % 24, "h");
}

/**
 * A ticking clock for running work: whole seconds from the first second on, nothing before it.
 * The shared tick advances once a second, so sub-second values were stale ("0ms", "810ms")
 * and decimals jittered between ticks.
 */
export function formatElapsed(ms: number): string {
	if (!(ms >= 1000)) return "";
	const seconds = Math.floor(ms / 1000);
	if (seconds < 60) return translate("time.secondsShort", { count: seconds });
	const minutes = Math.floor(seconds / 60);
	if (minutes < 60) return translate("time.minutesSecondsShort", { minutes, seconds: seconds % 60 });
	return translate("time.hoursMinutesShort", { hours: Math.floor(minutes / 60), minutes: minutes % 60 });
}

/** How long a recording runs, as its player's clock writes it: "0:07", "12:30", "1:02:03". */
export function formatPlayTime(ms: number): string {
	const seconds = Math.max(0, Math.round(ms / 1000));
	const pair = (value: number) => String(value).padStart(2, "0");
	const minutes = Math.floor(seconds / 60);
	const rest = pair(seconds % 60);
	return minutes < 60 ? `${minutes}:${rest}` : `${Math.floor(minutes / 60)}:${pair(minutes % 60)}:${rest}`;
}

const EXT_LANG: Record<string, string> = {
	ts: "typescript",
	tsx: "tsx",
	js: "javascript",
	jsx: "jsx",
	mjs: "javascript",
	cjs: "javascript",
	py: "python",
	rb: "ruby",
	rs: "rust",
	go: "go",
	java: "java",
	kt: "kotlin",
	swift: "swift",
	c: "c",
	h: "c",
	cpp: "cpp",
	cc: "cpp",
	hpp: "cpp",
	cs: "csharp",
	php: "php",
	pl: "perl",
	sh: "bash",
	bash: "bash",
	zsh: "bash",
	fish: "bash",
	ps1: "powershell",
	json: "json",
	jsonc: "json",
	yaml: "yaml",
	yml: "yaml",
	toml: "ini",
	xml: "xml",
	html: "xml",
	htm: "xml",
	vue: "xml",
	svg: "xml",
	css: "css",
	scss: "scss",
	less: "less",
	sql: "sql",
	md: "markdown",
	markdown: "markdown",
	graphql: "graphql",
	gql: "graphql",
	proto: "protobuf",
	lua: "lua",
	r: "r",
	dart: "dart",
	ex: "elixir",
	exs: "elixir",
	hs: "haskell",
	zig: "zig",
};

/** Guess a highlight.js language from a file path's extension. */
export function languageFromPath(path: string | null | undefined): string {
	if (!path) return "plaintext";
	const dot = path.lastIndexOf(".");
	if (dot < 0) return "plaintext";
	return EXT_LANG[path.slice(dot + 1).toLowerCase()] ?? "plaintext";
}

/**
 * 950 → "950", 12_300 → "12.3k", 1_500_000 → "1.5M". `trimZero` drops a
 * trailing ".0" (850_000 → "850k") for dense rows.
 */
export function formatTokens(n: number | null | undefined, options?: { trimZero?: boolean }): string {
	if (n == null) return "–";
	const scaled = (value: number, unit: string) => {
		const text = value.toFixed(1);
		return `${options?.trimZero && text.endsWith(".0") ? text.slice(0, -2) : text}${unit}`;
	};
	if (n >= 1_000_000) return scaled(n / 1_000_000, "M");
	if (n >= 1_000) return scaled(n / 1_000, "k");
	return String(Math.round(n));
}

/** Bytes in the largest unit that keeps the figure under 1000 (`1001.6 MB` reads `1.0 GB`): at most five characters. */
export function formatBytes(n: number): string {
	// 999.95 of a unit already rounds to 1000.0 of it.
	if (n >= 999.95 * 1_048_576) return `${(n / 1_073_741_824).toFixed(1)} GB`;
	if (n >= 999.95 * 1024) return `${(n / 1_048_576).toFixed(1)} MB`;
	if (n >= 1000) return `${(n / 1024).toFixed(1)} KB`;
	return `${n} B`;
}

/** Format cost with safe fallback for NaN/null (which the wire sends when sidecar aggregates produce NaN). */
export function formatCost(n: number | null | undefined, decimals = 4): string {
	if (n == null || !Number.isFinite(n)) return "—";
	const threshold = 10 ** -decimals;
	if (n !== 0 && Math.abs(n) < threshold) return `${n < 0 ? "−" : ""}< $${threshold.toFixed(decimals)}`;
	return `$${n.toFixed(decimals)}`;
}

export function formatUsd(value: number): string {
	if (value === 0) return "$0";
	// Past a thousand the figure is grouped ($2,888.15), like the counts beside it.
	if (Math.abs(value) >= 1000)
		return `$${value.toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
	return formatCost(value, Math.abs(value) < 0.01 ? 4 : 2);
}

/** What an account has left: dollars as `formatUsd`, a provider's own credits as a number in the UI language. */
export function formatCredits(amount: number, unit: "usd" | "credits", mode?: "compact" | "exact"): string {
	if (mode === "exact") {
		const value = amount.toLocaleString(unit === "usd" ? "en-US" : uiLocale(), {
			minimumFractionDigits: unit === "usd" ? 2 : 0,
			maximumFractionDigits: 20,
		});
		return unit === "usd" ? `$${value} USD` : translate("providers.accounts.creditsAmount", { value });
	}
	if (mode === "compact" && amount >= 100) {
		const value = Math.round(amount).toLocaleString(unit === "usd" ? "en-US" : uiLocale());
		return unit === "usd" ? `$${value}` : value;
	}
	return unit === "usd" ? formatUsd(amount) : amount.toLocaleString(uiLocale(), { maximumFractionDigits: 2 });
}

/**
 * A list price per million tokens: "$3", "$0.15", "$0.075", "$75". Three decimals under a dollar, so a cheap model's
 * price is never rounded away; insignificant zeros trimmed.
 */
export function formatPricePerMillion(perMillion: number): string {
	const raw =
		perMillion >= 100 ? perMillion.toFixed(0) : perMillion >= 1 ? perMillion.toFixed(2) : perMillion.toFixed(3);
	const trimmed = raw.includes(".") ? raw.replace(/0+$/, "").replace(/\.$/, "") : raw;
	return `$${trimmed}`;
}

/** Format percentage with safe fallback for NaN/null/undefined. */
export function formatPercent(n: number | null | undefined, decimals = 1): string {
	return n != null && Number.isFinite(n) ? `${n.toFixed(decimals)}%` : "—";
}

/** Text as one line: every run of whitespace, newlines included, becomes one space. */
export function oneLine(text: string): string {
	return text.replace(/\s+/g, " ").trim();
}

export function escapeHtml(s: string): string {
	return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}

export function escapeRegExp(s: string): string {
	return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

export function basename(path: string | null | undefined): string {
	if (!path) return "";
	const parts = path.split(/[\\/]/);
	return parts[parts.length - 1] ?? path;
}

export function dirname(path: string | null | undefined): string {
	if (!path) return "";
	const parts = path.split(/[\\/]/);
	parts.pop();
	const joined = parts.join("/");
	// A bare filename ("README.md") has no directory — "/" would claim the
	// filesystem root; only genuinely rooted paths keep it.
	if (joined) return joined;
	return /^[\\/]/.test(path) ? "/" : "";
}

/** Collapse a home-dir prefix to "~" and middle-truncate long paths. */
export function shortenPath(path: string): string {
	const home = /^\/(Users|home)\/[^/]+/.exec(path);
	let display = home ? `~${path.slice(home[0].length)}` : path;
	const MAX = 56;
	if (display.length > MAX) {
		const keep = Math.floor((MAX - 1) / 2);
		display = `${display.slice(0, keep)}…${display.slice(-keep)}`;
	}
	return display;
}

/** Plain tool text: strip terminal controls/links and expand tabs before display. */
export function sanitizeToolText(text: string): string {
	return parseAnsi(text)
		.map(segment => segment.text)
		.join("")
		.replace(/\t/g, "    ");
}

/** First N lines within the shared DOM character ceiling. */
export function headLines(text: string, max: number): { head: string; omitted: number } {
	const charTruncated = text.length > PREVIEW_TEXT_CHARS;
	const capped = charTruncated ? text.slice(0, PREVIEW_TEXT_CHARS) : text;
	const lines = capped.split("\n");
	const visible = lines.slice(0, max);
	let omitted = Math.max(0, lines.length - visible.length);
	if (charTruncated) {
		omitted++;
		for (let i = PREVIEW_TEXT_CHARS; i < text.length; i++) if (text[i] === "\n") omitted++;
	}
	return { head: visible.join("\n"), omitted };
}

/**
 * Best-effort plain-text extraction from an unknown tool result payload.
 * Unwraps the live `AgentToolResult` envelope (`{ content, details }`) so a
 * renderer never sees the raw JSON of the envelope itself.
 */
export function resultText(result: unknown): string {
	if (result == null) return "";
	if (typeof result === "string") return result;
	if (typeof result === "number" || typeof result === "boolean") return String(result);
	if (Array.isArray(result)) return result.map(resultText).filter(Boolean).join("\n");
	if (typeof result === "object") {
		const r = result as Record<string, unknown>;
		// Non-text content block (image/toolUse/…): no text to extract.
		if (typeof r.type === "string" && r.type !== "text" && typeof r.text !== "string") return "";
		if (typeof r.content === "string") return r.content;
		// Live/hydrated envelope: content is an array of blocks — recurse into it
		// (text blocks yield their text; image/other blocks yield nothing).
		if (Array.isArray(r.content)) return resultText(r.content);
		if (typeof r.text === "string") return r.text;
		if (typeof r.output === "string") return r.output;
		if (typeof r.stdout === "string") {
			const err = typeof r.stderr === "string" && r.stderr ? `\n${r.stderr}` : "";
			return `${r.stdout}${err}`;
		}
		if (typeof r.message === "string") return r.message;
		try {
			return JSON.stringify(result, null, 2);
		} catch {
			return String(result);
		}
	}
	return String(result);
}

/** Structured `details` payload of a live AgentToolResult envelope, when present. */
export function resultDetails(result: unknown): Record<string, unknown> | undefined {
	if (result == null || typeof result !== "object" || Array.isArray(result)) return undefined;
	const details = (result as Record<string, unknown>).details;
	if (details != null && typeof details === "object" && !Array.isArray(details)) {
		return details as Record<string, unknown>;
	}
	return undefined;
}

/** Best-effort plain text of a result, unwrapping the `{ content, details }` envelope first. */
export function resultBodyText(result: unknown): string {
	return resultText(result);
}

const SINGLE_IMAGE_KEYS = ["image", "screenshot", "dataUrl", "data_url", "content"] as const;
const MULTI_IMAGE_KEYS = [...SINGLE_IMAGE_KEYS, "images", "details"] as const;

/**
 * An image payload's source: its data URL, or the payload itself when it holds
 * no bytes to draw (a blob reference whose blob is gone, or empty data).
 */
function imageSource(data: string, mimeType: string): string {
	return data && !data.startsWith(BLOB_REF_PREFIX) ? `data:${mimeType};base64,${imageBytes(data, mimeType)}` : data;
}

/** The URL a paired page's host keeps a large picture behind (`ImageContent.blobUrl`), or null. */
function blobSource(payload: Record<string, unknown>): string | null {
	const { blobUrl } = payload;
	return typeof blobUrl === "string" && blobUrl.startsWith(WEB_BLOB_URL_PREFIX) ? blobUrl : null;
}

function isDrawableSource(source: string): boolean {
	return source.startsWith("data:") || source.startsWith(WEB_BLOB_URL_PREFIX);
}

function collectImageSources(value: unknown, keys: readonly string[], depth = 0): string[] {
	if (value == null || depth > 4) return [];
	if (typeof value === "string") {
		return value.startsWith("data:image/") ? [value] : [];
	}
	if (Array.isArray(value)) {
		return value.flatMap(item => collectImageSources(item, keys, depth + 1));
	}
	if (typeof value === "object") {
		const r = value as Record<string, unknown>;
		if (r.type === "image" && typeof r.data === "string") {
			return [blobSource(r) ?? imageSource(r.data, typeof r.mimeType === "string" ? r.mimeType : "image/png")];
		}
		if (r.type === "image" && r.source && typeof r.source === "object") {
			const src = r.source as Record<string, unknown>;
			if (src.type === "base64" && typeof src.data === "string") {
				const media = typeof src.media_type === "string" ? src.media_type : "image/png";
				return [`data:${media};base64,${src.data}`];
			}
			if (src.type === "url" && typeof src.url === "string" && src.url.startsWith("data:image/")) {
				return [src.url];
			}
		}
		if (typeof r.data === "string" && typeof r.mimeType === "string" && r.mimeType.startsWith("image/")) {
			// `generate_image` reports its pictures as bare `{ data, mimeType }`
			// pairs under `details.images` — same bytes, no content-block tag.
			return [blobSource(r) ?? imageSource(r.data, r.mimeType)];
		}
		return keys.flatMap(key => collectImageSources(r[key], keys, depth + 1));
	}
	return [];
}

/**
 * One picture a tool result or message carries. `src` is what an <img> draws (its data URL, or the `/blob/` URL a
 * paired page's host kept it behind), or `null` when the bytes are unavailable (only stock's blob reference
 * survived, or the payload is empty); `key` identifies it either way.
 */
export interface ResultImage {
	key: string;
	src: string | null;
}

function resultImage(source: string): ResultImage {
	return { key: source, src: isDrawableSource(source) ? source : null };
}

/** Every picture inside an unknown tool result, drawable or not. */
export function extractResultImages(value: unknown): ResultImage[] {
	return [...new Set(collectImageSources(value, MULTI_IMAGE_KEYS))].map(resultImage);
}

/** The first picture of a single-image result (a read, a screenshot), drawable or not. */
export function extractResultImage(value: unknown): ResultImage | null {
	const source = collectImageSources(value, SINGLE_IMAGE_KEYS)[0];
	return source === undefined ? null : resultImage(source);
}

/** Find every inline-renderable image inside an unknown tool result. */
export function extractImageDataUrls(value: unknown): string[] {
	return extractResultImages(value).flatMap(image => (image.src === null ? [] : [image.src]));
}

/**
 * Find the first inline-renderable image (a data: URL, or a paired page's `/blob/` one) inside an unknown tool result.
 * Other remote URLs are not returned — the renderer CSP only allows 'self', data:, blob:.
 */
export function extractImageDataUrl(value: unknown): string | null {
	return collectImageSources(value, SINGLE_IMAGE_KEYS).find(isDrawableSource) ?? null;
}

/** Copy text to the clipboard (Chromium renderer). Resolves true on success. */
export async function copyText(text: string): Promise<boolean> {
	try {
		await navigator.clipboard.writeText(text);
		return true;
	} catch {
		return false;
	}
}

/**
 * Copy text that is still being read. Call it inside the click: the write starts there with a `ClipboardItem` holding
 * the promise, so WebKit, which allows a write only inside a user gesture, takes the text once it arrives (writing
 * after the await lost the gesture on a phone's first tap). Without `ClipboardItem` it writes once the text is in.
 */
export function copyTextWhenRead(text: Promise<string>): Promise<boolean> {
	const Item = (globalThis as { ClipboardItem?: typeof ClipboardItem }).ClipboardItem;
	if (!Item || typeof navigator.clipboard?.write !== "function") return text.then(copyText, () => false);
	try {
		const blob = text.then(value => new Blob([value], { type: "text/plain" }));
		return navigator.clipboard.write([new Item({ "text/plain": blob })]).then(
			() => true,
			() => false,
		);
	} catch {
		return Promise.resolve(false);
	}
}
