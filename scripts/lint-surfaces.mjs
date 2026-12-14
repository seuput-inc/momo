#!/usr/bin/env node
/**
 * Surface policy lint — keeps content colorless and typography on the
 * unified scale (see the SURFACE POLICY block in src/renderer/styles/global.css).
 *
 * Errors:
 *  - static content fill: `bg-(--sc-surface-canvas|elevated)` or the
 *    `bg-[var(--sc-surface-…)]` form WITHOUT an interaction variant prefix
 *    (hover:/focus:/group-hover:/…). Content surfaces are transparent; only
 *    the canvas, chrome tokens, floating overlays, states, and semantic
 *    fills may paint.
 *  - raw pixel font class `text-[<N>px]` below 16px — use the text-sc-*
 *    scale (global.css @theme). Display sizes ≥16px are exempt.
 *
 * A deliberate exception carries `surface-ok` on the same line (spell the
 * reason next to it). The styles/ directory (token definitions) is skipped
 * for fill/type checks.
 *
 * Motion (durations, curves, keyframes, reduced motion) is checked by
 * src/renderer/styles/motion-system.test.ts, not here.
 *
 * IME (renderer .ts/.tsx, tests excluded): a function that tests a key for
 * "Enter" must use the isImeKeyEvent guard (see scripts/lint-ime.mjs); an
 * exception carries `ime-ok: <reason>` in a comment in or above the function.
 *
 * Unhandled rejections (renderer .ts/.tsx, tests excluded): a `void window.omp.…(…)` call ends in `.catch(…)` or a
 * two-argument `.then` (see scripts/lint-unhandled.mjs); an exception carries `unhandled-ok: <reason>`.
 *
 * Locale (renderer .ts/.tsx, tests excluded): a number or date is formatted with `uiLocale()`, never the OS locale
 * (`toLocaleString()` with no locale; see scripts/lint-locale.mjs); an exception carries `locale-ok: <reason>`.
 *
 * Controls (renderer .tsx outside components/common, tests excluded): no new raw `<button>`, raw checkbox or radio,
 * hand-made `role="dialog"`, `role="tab"`/`"tablist"` or `role="progressbar"`, or turning lucide loader; the shared
 * components are catalogued in components/common/README.md (see scripts/lint-controls.mjs); an exception carries
 * `controls-ok: <reason>`.
 *
 * The same run checks the gui-bridge (resources/gui-bridge): a `before_agent_start` handler that returns its own
 * `systemPrompt` instead of registering a section (see scripts/lint-prompt-sections.mjs); an exception carries
 * `prompt-section-ok: <reason>`.
 *
 * omp imports (src, resources/gui-bridge, scripts; tests excluded): a stock `@oh-my-pi/*` module is loaded only
 * through the omp layer (resources/gui-bridge/omp/ adapters inside omp, omp-package.ts outside it, health.ts and
 * capabilities.ts for the probe; see scripts/lint-omp-imports.mjs). There is no marker: the layer is the exception.
 *
 * Duplicate rules (src/preload, src/renderer, src/shared, resources/gui-bridge; tests excluded): a regex bound to a
 * top-level const, or an exported constant, that another side spells again (see scripts/lint-duplicate-rules.mjs);
 * known ones are listed with their reason in scripts/lint-duplicate-rules-allow.json, which only shrinks.
 *
 * `node scripts/lint-surfaces.mjs --only <file>…` (repository-relative paths) runs the per-file rules above on those
 * files alone, and the duplicate-rules rule, which compares files, on the whole tree: what the pre-push gate runs for the
 * files a push changed (scripts/pre-push-gate.ts).
 */
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { extname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "@typescript/typescript6";
import postcss from "postcss";
import { __unstable__loadDesignSystem } from "tailwindcss";
import { rawControlViolations } from "./lint-controls.mjs";
import { compareToAllowList, findDuplicateRules, readAllowList, readSides } from "./lint-duplicate-rules.mjs";
import { findImeViolations } from "./lint-ime.mjs";
import { findLocaleViolations } from "./lint-locale.mjs";
import { findOmpImportViolations, productionFiles } from "./lint-omp-imports.mjs";
import { findPromptHookViolations } from "./lint-prompt-sections.mjs";
import { rendererTree } from "./lint-tsx.mjs";
import { findUnhandledCalls } from "./lint-unhandled.mjs";

// fileURLToPath, not URL.pathname: the latter is "/D:/…" on Windows runners.
const ROOT = fileURLToPath(new URL("../src/renderer", import.meta.url));
const BRIDGE = fileURLToPath(new URL("../resources/gui-bridge", import.meta.url));
const EXTENSIONS = new Set([".ts", ".tsx"]);
const argv = process.argv.slice(2);
const onlyAt = argv.indexOf("--only");
/** The files `--only` names, absolute; undefined without it (the whole tree). */
const only =
	onlyAt < 0
		? undefined
		: argv.slice(onlyAt + 1).map(file => resolve(fileURLToPath(new URL("..", import.meta.url)), file));

const FILL_PAREN = /(?:[a-z-]+:)*bg-\(--sc-surface-(?:canvas|elevated)\)/g;
const FILL_BRACKET = /(?:[a-z-]+:)*bg-\[var\(--sc-surface-(?:canvas|elevated)\)\]/g;
const RAW_PX = /\btext-\[(\d+(?:\.\d+)?)px\]/g;

/**
 * The `.ts`/`.tsx` files under `dir` outside `styles/`: all of them, or with `--only` the named ones.
 * @returns {string[]}
 */
function collect(dir, includeStyles = false, extensions = EXTENSIONS) {
	const accepted = file => extensions.has(extname(file)) || (includeStyles && extname(file) === ".css");
	if (only)
		return only.filter(
			file =>
				file.startsWith(dir + sep) &&
				accepted(file) &&
				(includeStyles || !relative(dir, file).split(sep).includes("styles")) &&
				existsSync(file),
		);
	const out = [];
	for (const entry of readdirSync(dir)) {
		if ((!includeStyles && entry === "styles") || entry === "node_modules") continue;
		const full = join(dir, entry);
		if (statSync(full).isDirectory()) out.push(...collect(full, includeStyles, extensions));
		else if (accepted(full)) out.push(full);
	}
	return out;
}

const violations = [];
// Existing named surfaces from the approved design. Budgets are per file and role and can only shrink.
const fillBudgets = JSON.parse(readFileSync(new URL("./lint-surface-fills.json", import.meta.url), "utf8"));
// Ask the installed Tailwind compiler which class names are utilities, including escaped arbitrary values.
const theme = readFileSync(fileURLToPath(import.meta.resolve("tailwindcss/theme.css")), "utf8");
const design = await __unstable__loadDesignSystem(theme);
function hasUtilityClass(selector) {
	const classes = Array.from(selector.matchAll(/\.((?:\\.|[\w-])+)/g), match => match[1].replace(/\\(.)/g, "$1"));
	return classes.some(name => name.startsWith("text-sc-") || design.candidatesToCss([name])[0]);
}
const structuralSelector =
	/(?:^|[^\w-])(?:div|span|li|p|button|label)(?:\.|:has\(|:first-|:last-|:nth-)|(?:\[([\w-]+)\])\[\1\]|\[class\s*[*~^|$]?=/;
function checkResponsiveSelectors(source, file) {
	postcss.parse(source, { from: file }).walkRules(rule => {
		let responsiveParent = false;
		for (let parent = rule.parent; parent; parent = parent.parent) {
			if (
				(parent.type === "rule" && /\[data-(?:shell|input)\b/.test(parent.selector)) ||
				(parent.type === "atrule" &&
					parent.name === "media" &&
					/(?:pointer:\s*coarse|hover:\s*none)/.test(parent.params))
			)
				responsiveParent = true;
		}
		for (const selector of rule.selectors) {
			if (!(responsiveParent || /\[data-(?:shell|input)\b/.test(selector))) continue;
			if (structuralSelector.test(selector) || hasUtilityClass(selector))
				violations.push(
					`${file}:${rule.source.start.line}  use a component hook for responsive layout  ${selector}`,
				);
		}
	});
}
const E2E = fileURLToPath(new URL("../e2e", import.meta.url));
for (const file of collect(
	E2E,
	true,
	new Set([".js", ".ts", ".tsx", ".jsx", ".mjs", ".cjs", ".mts", ".cts", ".json", ".html"]),
)) {
	const rel = relative(E2E, file);
	for (const [index, line] of readFileSync(file, "utf8").split("\n").entries())
		if (line.includes("--omp-")) violations.push(`e2e/${rel}:${index + 1}  retired legacy CSS token`);
}
const retiredRole =
	/--sc-(?:bg|surface-[123]|elevated|field|divider|border(?:-subtle|-strong)?|(?:code|dialog|composer|inline-code)-border(?:-focus)?|sidebar-section-divider|sidebar-row-selected|composer-bg|code-bg)(?![\w-])/;
const rawRadius = /\brounded-(?:sm|md|lg|xl|2xl|\[)/;

function checkIconsAndHeaders(tree, rel) {
	const icons = new Set(["Icon", "Glyph", "HeadIcon", "StatusIcon", "LeadingIcon"]);
	for (const stmt of tree.statements) {
		if (!ts.isImportDeclaration(stmt) || stmt.moduleSpecifier.text !== "lucide-react") continue;
		const bindings = stmt.importClause?.namedBindings;
		if (bindings && ts.isNamedImports(bindings)) for (const item of bindings.elements) icons.add(item.name.text);
	}
	function visit(node) {
		if (
			(ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) &&
			node.tagName.getText(tree) === "PageLayout" &&
			node.attributes.properties.some(prop => ts.isJsxAttribute(prop) && prop.name.getText(tree) === "description")
		)
			violations.push(
				`${rel}:${tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1}  page headers have no description slot`,
			);
		if ((ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) && icons.has(node.tagName.getText(tree))) {
			for (const prop of node.attributes.properties) {
				if (!ts.isJsxAttribute(prop) || prop.name.getText(tree) !== "size" || !prop.initializer) continue;
				const value = prop.initializer;
				if (
					(ts.isJsxExpression(value) && value.expression && ts.isNumericLiteral(value.expression)) ||
					(ts.isStringLiteral(value) && /^\d+(?:\.\d+)?$/.test(value.text))
				) {
					const { line } = tree.getLineAndCharacterOfPosition(prop.getStart(tree));
					violations.push(`${rel}:${line + 1}  use an icon scale token`);
				}
			}
		}
		ts.forEachChild(node, visit);
	}
	visit(tree);
}
function checkFills(lines, rel) {
	const budget = { ...fillBudgets[rel] };
	lines.forEach((line, index) => {
		if (line.includes("surface-ok")) return;
		for (const pattern of [FILL_PAREN, FILL_BRACKET]) {
			pattern.lastIndex = 0;
			for (const match of line.matchAll(pattern)) {
				const token = match[0];
				// Variant-prefixed (hover:bg-…, group-hover:bg-…) = interaction state.
				if (token.includes(":")) continue;
				const role = token.includes("canvas") ? "canvas" : "elevated";
				if (budget[role] > 0) {
					budget[role]--;
					continue;
				}
				violations.push(`${rel}:${index + 1}  static content fill  ${token}`);
			}
		}
		RAW_PX.lastIndex = 0;
		for (const match of line.matchAll(RAW_PX)) {
			if (Number.parseFloat(match[1]) >= 16) continue;
			violations.push(`${rel}:${index + 1}  raw pixel font class  ${match[0]}  (use text-sc-*)`);
		}
	});
}

for (const file of collect(ROOT, true)) {
	const rel = relative(ROOT, file).split(sep).join("/");
	const source = readFileSync(file, "utf8");
	const lines = source.split("\n");
	// Fill and type rules include tests but exclude styles. The token and icon
	// rules include styles but exclude tests. Only the latter need a CSS parse.
	const content = EXTENSIONS.has(extname(file)) && !rel.split("/").includes("styles");
	if (content) checkFills(lines, rel);
	if (/\.test\.[cm]?[jt]sx?$/.test(rel)) continue;
	if (file.endsWith(".css")) checkResponsiveSelectors(source, rel);
	for (const [index, line] of lines.entries()) {
		if (retiredRole.test(line)) violations.push(`${rel}:${index + 1}  retired surface token`);
		if (line.includes("--omp-")) violations.push(`${rel}:${index + 1}  retired legacy CSS token`);
		if (/\[html\[data-(?:input|shell)=/.test(line))
			violations.push(`${rel}:${index + 1}  use a scoped responsive style`);
		if (rawRadius.test(line)) violations.push(`${rel}:${index + 1}  use a radius token`);
	}
	const icons = file.endsWith(".tsx") && (/\bsize\s*=/.test(source) || source.includes("<PageLayout"));
	if (!content && !icons) continue;
	const tree = rendererTree(source, file);
	if (icons) checkIconsAndHeaders(tree, rel);
	if (content) {
		for (const hit of findImeViolations(tree)) {
			violations.push(`${rel}:${hit.line}  Enter without IME guard  ${hit.text}  (use isImeKeyEvent from lib/ime)`);
		}
		for (const hit of findUnhandledCalls(tree)) {
			violations.push(
				`${rel}:${hit.line}  rejection not handled  ${hit.text}  (add .catch, or unhandled-ok: <reason>)`,
			);
		}
		for (const hit of findLocaleViolations(tree)) {
			violations.push(`${rel}:${hit.line}  OS locale  ${hit.text}  (pass uiLocale(), or locale-ok: <reason>)`);
		}
	}
}

// prompt-sections.ts itself is the one hook that may add to the prompt.
for (const file of collect(BRIDGE)) {
	const rel = relative(BRIDGE, file);
	if (rel === "prompt-sections.ts" || /\.test\.ts$/.test(rel)) continue;
	for (const hit of findPromptHookViolations(readFileSync(file, "utf8"), file)) {
		violations.push(
			`gui-bridge/${rel}:${hit.line}  prompt text outside a section  ${hit.text}  (registerPromptSection, or prompt-section-ok: <reason>)`,
		);
	}
}

// The omp layer covers the production code of every scanned root, not just the bridge.
const REPO = fileURLToPath(new URL("..", import.meta.url));
const ompFiles = only
	? productionFiles(REPO).filter(file => only.includes(resolve(REPO, file)))
	: productionFiles(REPO);
for (const file of ompFiles) {
	for (const hit of findOmpImportViolations(file, readFileSync(resolve(REPO, file), "utf8"))) {
		violations.push(`${file}:${hit.line}  ${hit.text}`);
	}
}
violations.push(...rawControlViolations(only));
violations.push(...compareToAllowList(findDuplicateRules(readSides()), readAllowList()));

if (violations.length > 0) {
	console.error(`surface policy: ${violations.length} violation(s)`);
	for (const v of violations) console.error(`  ${v}`);
	process.exit(1);
}
console.log("surface policy: clean");
