import { readStyles } from "./stylesheet-test-source";
/**
 * momo token contract.
 *
 * 1. The stylesheet palettes (theme-*.css + the aliases and derived colors in
 *    tokens.css) and the named-theme maps THEMES.light / THEMES.dark resolve
 *    to the same color for every prepaint transcript key, and consistently paint the
 *    same --sc-* primitives — so picking "Momo Light"/"Momo Dark" by name looks
 *    exactly like following the OS.
 * 2. Contrast floors (lib/theme-contrast.ts): text ≥ 4.5:1 on every surface;
 *    interactive boundaries and the focus ring ≥ 3:1.
 */

import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { DARK, LIGHT } from "../../../scripts/brand-svgs";
import windowBackground from "../../shared/window-background.json" with { type: "json" };
import { contrastRatio, flatten, hexToRgb, luminance, mix, withAlpha } from "../lib/theme-color";
import { CHAT_TEXT_MIX, STATUS_ON_SOFT_MIX, USAGE_ALERT_FILL, USAGE_PLAIN_FILL } from "../lib/theme-contrast";
import { THEME_TOKEN_KEYS, THEMES } from "../lib/themes";

type Scheme = "light" | "dark";

const dir = join(import.meta.dirname, ".");

function declarations(file: string, selector: string): Record<string, string> {
	const css = readFileSync(join(dir, file), "utf8");
	const start = css.indexOf(`${selector} {`);
	if (start < 0) throw new Error(`${selector} not found in ${file}`);
	const body = css.slice(css.indexOf("{", start) + 1, css.indexOf("\n}", start));
	const out: Record<string, string> = {};
	for (const match of body.matchAll(/(--[a-z0-9-]+):\s*([^;]+);/g))
		out[match[1]] = match[2].replace(/\s+/g, " ").trim();
	return out;
}

const SHARED = declarations("tokens.css", ":root");
const PALETTES: Record<Scheme, Record<string, string>> = {
	light: declarations("theme-light.css", ':root[data-theme="light"]'),
	dark: declarations("theme-dark.css", ':root[data-theme="dark"]'),
};

/** Fully resolve a declared value: var() chains and alpha color-mix with transparent. */
function resolve(value: string, lookup: (name: string) => string | undefined): string {
	const mix = /^color-mix\(in srgb, var\((--[a-z0-9-]+)\) (\d+)%, transparent\)$/.exec(value);
	if (mix) {
		const base = resolve(lookup(mix[1]) ?? "", lookup);
		const [r, g, b] = hexToRgb(base);
		return `rgba(${r}, ${g}, ${b}, ${Number(mix[2]) / 100})`;
	}
	return value.replace(/var\((--[a-z0-9-]+)\)/g, (_, name: string) => {
		const next = lookup(name);
		if (next === undefined) throw new Error(`unresolved ${name}`);
		return resolve(next, lookup);
	});
}

function cssValue(scheme: Scheme, name: string): string {
	const lookup = (key: string) => PALETTES[scheme][key] ?? SHARED[key];
	const raw = lookup(name);
	if (raw === undefined) throw new Error(`${scheme}: ${name} is not declared`);
	return resolve(raw, lookup).toLowerCase();
}

function themeValue(scheme: Scheme, name: string): string {
	const tokens: Record<string, string> = THEMES[scheme].tokens;
	return resolve(tokens[name], key => tokens[key]).toLowerCase();
}

describe.each(["light", "dark"] as const)("momo %s palette", scheme => {
	const sc = (token: string) => cssValue(scheme, `--sc-${token}`);

	it("named theme matches every shared transcript token used at first paint", () => {
		const drift = THEME_TOKEN_KEYS.filter(
			key => (key in PALETTES[scheme] || key in SHARED) && cssValue(scheme, key) !== themeValue(scheme, key),
		).map(key => `${key}: css ${cssValue(scheme, key)} ≠ THEMES ${themeValue(scheme, key)}`);
		expect(drift).toEqual([]);
	});

	it("raises each surface and keeps the modal control edge at 3.6:1", () => {
		const levels = ["canvas", "rail", "sidebar", "elevated", "popover", "modal"].map(name =>
			luminance(sc(`surface-${name}`)),
		);
		for (let i = 1; i < levels.length; i++) expect(levels[i]).toBeGreaterThan(levels[i - 1]);
		expect(contrastRatio(sc("line-control"), sc("surface-modal"))).toBeGreaterThanOrEqual(3.6);
	});

	it("keeps the three chrome tones distinct and quiet text readable on a selected sidebar row", () => {
		const surfaces = ["surface-canvas", "surface-rail", "surface-sidebar"].map(sc);
		expect(new Set(surfaces).size).toBe(3);
		const selected = flatten(sc("selected"), sc("surface-sidebar"));
		expect(contrastRatio(sc("text-subtle"), selected)).toBeGreaterThanOrEqual(4.5);
		expect(contrastRatio(sc("line-control"), sc("surface-popover"))).toBeGreaterThanOrEqual(3);
	});

	it("is the colour the Tauri host paints a window in before its page has painted", () => {
		// tauri-shell theme.rs reads window-background.json: a window shown before a cold WebView2 start paints, and
		// boot_paint.rs draws the boot shell natively in these colours until then.
		expect(windowBackground[scheme]).toBe(sc("surface-canvas"));
		const boot = windowBackground.bootShell[scheme];
		expect([boot.surface, boot.border, boot.field]).toEqual([
			sc("surface-sidebar"),
			flatten(sc("line"), sc("surface-sidebar")),
			sc("surface-input"),
		]);
		expect({ ink: boot.ink, accent: boot.accent }).toEqual(scheme === "dark" ? DARK : LIGHT);
	});

	it("keeps text at 4.5:1 on every surface", () => {
		for (const surface of [
			"surface-canvas",
			"surface-sidebar",
			"surface-elevated",
			"surface-rail",
			"surface-popover",
			"surface-modal",
			"surface-input",
		]) {
			for (const text of [
				"text",
				"text-secondary",
				"text-muted",
				"text-subtle",
				"accent",
				"success",
				"warning",
				"danger",
				"info",
				"queued",
				"blocked",
				"attention",
				"working",
				"unread",
			]) {
				expect(contrastRatio(sc(text), sc(surface)), `${text} on ${surface}`).toBeGreaterThanOrEqual(4.5);
			}
		}
		expect(contrastRatio(sc("accent-fg"), sc("accent")), "accent-fg on accent").toBeGreaterThanOrEqual(4.5);
		expect(contrastRatio(sc("accent-fg"), sc("accent-hover")), "accent-fg on accent-hover").toBeGreaterThanOrEqual(
			4.5,
		);
		expect(contrastRatio(sc("danger-fg"), sc("danger")), "danger-fg on danger").toBeGreaterThanOrEqual(4.5);
	});

	it("keeps interactive boundaries and the focus ring at 3:1", () => {
		for (const surface of [
			"surface-canvas",
			"surface-sidebar",
			"surface-popover",
			"surface-modal",
			"surface-input",
		]) {
			expect(contrastRatio(sc("line-control"), sc(surface)), `border on ${surface}`).toBeGreaterThanOrEqual(3);
			expect(contrastRatio(sc("accent"), sc(surface)), `focus ring on ${surface}`).toBeGreaterThanOrEqual(3);
		}
		expect(contrastRatio(sc("text-muted"), sc("surface-input")), "switch knob (off) on field").toBeGreaterThanOrEqual(
			3,
		);
	});
});

describe("hairline and spinner clock tokens", () => {
	const tokens = readFileSync(join(dir, "tokens.css"), "utf8");
	const global = readFileSync(join(dir, "global.css"), "utf8");
	const components = readFileSync(join(dir, "components.css"), "utf8");

	it("draws hairlines one device pixel thin on dense screens", () => {
		expect(SHARED["--sc-hairline"]).toBe("1px");
		const dense = /@media \(min-resolution: 2dppx\) \{\s*:root \{\s*--sc-hairline: 0\.5px;/.exec(tokens);
		expect(dense, "a 2dppx override of --sc-hairline").not.toBeNull();
		// Every divider rule in the component sheet uses the token, not a literal 1px.
		expect(components).not.toMatch(/\b1px solid var\(--sc-line\)/);
		expect(components).toMatch(/var\(--sc-hairline\) solid var\(--sc-line\)/);
	});

	it("turns every spinner on one clock", () => {
		expect(SHARED["--sc-motion-spin"]).toMatch(/^\d+ms$/);
		expect(global).toMatch(/--animate-spin: spin var\(--sc-motion-spin\) linear infinite;/);
	});
});

const SOFT_STATUSES = [
	"accent",
	"success",
	"warning",
	"danger",
	"info",
	"attention",
	"working",
	"queued",
	"blocked",
	"unread",
] as const;

describe("status text on a soft wash", () => {
	it("leans toward the text color as far as the contrast pairs measure", () => {
		const status = Math.round((1 - STATUS_ON_SOFT_MIX) * 100);
		for (const name of SOFT_STATUSES)
			expect(SHARED[`--sc-${name}-on-soft`]).toBe(
				`color-mix(in srgb, var(--sc-${name}) ${status}%, var(--sc-text))`,
			);
	});

	it("keeps status badges readable on every modal surface", () => {
		for (const { tokens, label } of Object.values(THEMES)) {
			for (const status of SOFT_STATUSES) {
				const color = tokens[`--sc-${status}`];
				const ink = mix(color, tokens["--sc-text"], STATUS_ON_SOFT_MIX);
				const wash = flatten(withAlpha(color, 0.12), tokens["--sc-surface-modal"]);
				expect(contrastRatio(ink, wash), `${label} ${status}`).toBeGreaterThanOrEqual(4.5);
			}
		}
	});

	it("sets an answer's reading text at the share the contrast pairs measure", () => {
		expect(SHARED["--sc-chat-text"]).toBe(
			`color-mix(in srgb, var(--sc-text) ${Math.round(CHAT_TEXT_MIX * 100)}%, var(--sc-surface-canvas))`,
		);
	});

	it("paints the first frame's floating glass as the Momo themes make it", () => {
		for (const scheme of ["light", "dark"] as const)
			expect(SHARED["--sc-floating-mix"]).toBe(`${Math.round(THEMES[scheme].floating * 100)}%`);
	});
});

describe("status text on its own soft wash", () => {
	const STATUSES = SOFT_STATUSES.join("|");
	// A glyph needs 3:1, which the bare status color holds on its wash; only text needs the -on-soft color.
	const ICON_ONLY = new Set([".omp-composer-mic[data-recording],\n.omp-composer-mic[data-recording]:hover"]);

	it("draws a status color as text on that status's soft wash with --sc-<status>-on-soft, in every stylesheet", () => {
		const offenders: string[] = [];
		for (const file of readdirSync(dir).filter(name => name.endsWith(".css"))) {
			const css = readFileSync(join(dir, file), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
			for (const rule of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
				const selector = (rule[1] ?? "").trim();
				const body = rule[2] ?? "";
				const wash = new RegExp(`background(?:-color)?:\\s*var\\(--sc-(${STATUSES})-soft\\)`).exec(body)?.[1];
				if (!wash || ICON_ONLY.has(selector)) continue;
				if (new RegExp(`(?:^|[;\\s])color:\\s*var\\(--sc-${wash}\\)`).test(body))
					offenders.push(`${file}: ${selector}`);
			}
		}
		expect(offenders).toEqual([]);
	});

	it("does the same in the components' class strings", () => {
		const offenders: string[] = [];
		const walk = (folder: string) => {
			for (const entry of readdirSync(folder, { withFileTypes: true })) {
				const path = join(folder, entry.name);
				if (entry.isDirectory()) walk(path);
				else if (entry.name.endsWith(".tsx") && !entry.name.endsWith(".test.tsx")) {
					for (const line of readFileSync(path, "utf8").split("\n")) {
						const wash = new RegExp(`bg-\\(--sc-(${STATUSES})-soft\\)`).exec(line)?.[1];
						if (wash && line.includes(`text-(--sc-${wash})`)) offenders.push(`${path}: ${line.trim()}`);
					}
				}
			}
		};
		walk(join(dir, "..", "components"));
		expect(offenders).toEqual([]);
	});
});

describe("quiet text on an attention-washed row", () => {
	it("reads at secondary on the work board's waiting rows, where the contrast pairs measure it", () => {
		const css = readFileSync(join(dir, "work-board.css"), "utf8");
		const rule =
			/button\.omp-work-board-row\[data-board-opened\]\[data-status="waiting"\] \{([^}]*)\}/.exec(css)?.[1] ?? "";
		expect(rule).toContain("--sc-text-subtle: var(--sc-text-secondary);");
		expect(rule).toContain("--sc-text-muted: var(--sc-text-secondary);");
		expect(css).toMatch(
			/\.omp-work-board-section\[data-tone="attention"\] button\.omp-work-board-row,\s*button\.omp-work-board-row\[data-board-opened\]\[data-status="waiting"\] \{\s*--sc-text-subtle/,
		);
	});
});

describe("the work board's name under the phone's strip", () => {
	it("is hidden only from sight, so the sections' h3 stay under an h2 for a screen reader", () => {
		const css = readStyles("mobile", "work-board").replace(/\/\*[\s\S]*?\*\//g, "");
		const rules = [...css.matchAll(/([^{}]+)\{([^{}]*)\}/g)].filter(rule =>
			(rule[1] ?? "").includes(".omp-work-strip-panel .omp-work-board-name"),
		);
		expect(rules.length).toBeGreaterThan(0);
		for (const rule of rules) expect(rule[2]).not.toMatch(/display:\s*none/);
		expect(rules.map(rule => rule[2]).join("")).toMatch(/clip-path:\s*inset\(50%\)/);
	});
});

describe("usage gauge fills", () => {
	it("are the shares the contrast table measures", () => {
		const css = readFileSync(join(dir, "usage-gauges.css"), "utf8");
		const pct = (value: number) => `${Math.round(value * 100)}%`;
		expect(css).toContain(`color-mix(in srgb, var(--sc-text) ${pct(USAGE_PLAIN_FILL)}, transparent)`);
		expect(css).toContain(`color-mix(in srgb, var(--sc-warning) ${pct(USAGE_ALERT_FILL)}, transparent)`);
		expect(css).toContain(`color-mix(in srgb, var(--sc-danger) ${pct(USAGE_ALERT_FILL)}, transparent)`);
		expect(css).toMatch(
			/\[data-state="near"\], \[data-state="limit"\]\) \.omp-usage-gauge-text > :first-child \{\s*color: var\(--sc-text\);/,
		);
	});
});

/** A selector list split at its own commas, not those inside `:is(…)` and the like. */
function topLevelList(list: string): string[] {
	const parts: string[] = [];
	let depth = 0;
	let start = 0;
	for (let index = 0; index < list.length; index++) {
		const char = list[index];
		if (char === "(") depth++;
		else if (char === ")") depth--;
		else if (char === "," && depth === 0) {
			parts.push(list.slice(start, index).trim());
			start = index + 1;
		}
	}
	parts.push(list.slice(start).trim());
	return parts;
}

describe("focus ring utilities", () => {
	it("never pair outline-none with a focus-visible outline, which it switches off", () => {
		// Tailwind 4's `outline-none` sets `--tw-outline-style: none`, and `focus-visible:outline-2` draws
		// `outline-style: var(--tw-outline-style)`: together the ring never shows (the sidebar's usage toggle, every
		// ListRow title). Without `outline-none` the base `:focus-visible` rule and the utility draw it.
		const offenders: string[] = [];
		const walk = (folder: string) => {
			for (const entry of readdirSync(folder, { withFileTypes: true })) {
				const path = join(folder, entry.name);
				if (entry.isDirectory()) walk(path);
				else if (/\.tsx?$/.test(entry.name) && !/\.test\.tsx?$/.test(entry.name)) {
					for (const line of readFileSync(path, "utf8").split("\n"))
						if (
							/(?:^|[\s"`'])outline-none\b/.test(line) &&
							/focus-visible:(?:after:)?outline-(?:\d|\()/.test(line)
						)
							offenders.push(`${path}: ${line.trim().slice(0, 120)}`);
				}
			}
		};
		walk(join(dir, ".."));
		expect(offenders).toEqual([]);
	});

	it("never lists a :focus-visible selector beside one that is not, so a focus rule never styles a control at rest", () => {
		// Deleting the last selector of a shared focus rule once glued the list onto the next rule: five focused
		// work-card buttons took `.omp-live-step-icon`'s 14 px width and height and lost their ring.
		const offenders: string[] = [];
		for (const entry of readdirSync(dir)) {
			if (!entry.endsWith(".css")) continue;
			const css = readFileSync(join(dir, entry), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
			for (const match of css.matchAll(/([^{};]+)\{/g)) {
				const selectors = topLevelList(match[1] ?? "");
				if (selectors.some(selector => selector.startsWith("@"))) continue;
				// A hover twin (`:hover::after, :focus-visible::after`) is a state too.
				const atRest = selectors.filter(
					selector => !/:(?:focus-visible|focus-within|focus|hover|active)\b/.test(selector),
				);
				if (selectors.some(selector => selector.includes(":focus-visible")) && atRest.length > 0)
					offenders.push(`${entry}: ${selectors.join(", ").slice(0, 160)}`);
			}
		}
		expect(offenders).toEqual([]);
	});

	it("paints no focus style but an outline after a click and a lone modifier (lib/focus-modality.ts)", () => {
		// global.css drops every outline under html[data-focus-modality="pointer"] and its `focus-visible` variant keeps
		// Tailwind's utilities out of it; a stylesheet rule that paints anything else on focus carries the same guard.
		const guard = ':where(:not(html[data-focus-modality="pointer"] *))';
		const global = readFileSync(join(dir, "global.css"), "utf8");
		expect(global).toContain(`@custom-variant focus-visible (&:focus-visible${guard});`);
		const offenders: string[] = [];
		for (const entry of readdirSync(dir)) {
			if (!entry.endsWith(".css")) continue;
			const css = readFileSync(join(dir, entry), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
			for (const match of css.matchAll(/([^{};]+)\{([^{}]*)\}/g)) {
				const focus = topLevelList(match[1] ?? "").filter(selector => selector.includes(":focus-visible"));
				if (focus.length === 0) continue;
				const paints = (match[2] ?? "")
					.split(";")
					.map(declaration => declaration.split(":")[0]?.trim() ?? "")
					.filter(property => property !== "" && !/^(?:outline(?:-[a-z]+)?|border-radius)$/.test(property));
				if (paints.length === 0) continue;
				for (const selector of focus)
					if (!selector.includes(guard)) offenders.push(`${entry}: ${selector} (${paints.join(", ")})`);
			}
		}
		expect(offenders).toEqual([]);
	});

	it("draws a phone tab's ring inside it, where the sideways tab scroller clips anything outside", () => {
		const css = readStyles("mobile", "work-board");
		expect(css).toMatch(
			/html\[data-shell="phone"\] \[role="tablist"\] > \[role="tab"\]:focus-visible \{\s*outline-offset: calc\(-1 \* var\(--sc-focus-width\)\);/,
		);
	});
});

describe("design token integrity", () => {
	it("defines every --sc-* custom property referenced across renderer stylesheets and components", () => {
		const defined = new Set<string>();
		for (const file of readdirSync(dir).filter(name => name.endsWith(".css"))) {
			const css = readFileSync(join(dir, file), "utf8");
			for (const match of css.matchAll(/(--sc-[a-z0-9-]+)\s*:/g)) defined.add(match[1] ?? "");
		}
		const missing: string[] = [];
		const walk = (folder: string) => {
			for (const entry of readdirSync(folder, { withFileTypes: true })) {
				const path = join(folder, entry.name);
				if (entry.isDirectory()) walk(path);
				else if (/\.(?:tsx?|css)$/.test(entry.name) && !/\.test\.(?:tsx?|css)$/.test(entry.name)) {
					const content = readFileSync(path, "utf8");
					for (const match of content.matchAll(/(?:var\(|-)\((--sc-[a-z0-9-]+)\)/g)) {
						const token = match[1] ?? "";
						if (token && !defined.has(token)) missing.push(`${path}: ${token}`);
					}
				}
			}
		};
		walk(join(dir, ".."));
		expect(missing).toEqual([]);
	});
});

it("keeps floating widgets above drawers and below modal and nested popover layers", () => {
	const layers = ["drawer", "widget", "dialog", "popover", "toast", "tooltip"].map(key =>
		Number(SHARED[`--sc-z-${key}`]),
	);
	for (let i = 1; i < layers.length; i++) expect(layers[i]).toBeGreaterThan(layers[i - 1]);
	for (const file of ["pet/PetOverlay", "dialogs/ExtensionDialog"])
		expect(readFileSync(join(dir, `../components/${file}.tsx`), "utf8")).toContain("z-(--sc-z-widget)");
});
