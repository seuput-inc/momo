#!/usr/bin/env node
/**
 * Surface policy lint — keeps content colorless and typography on the
 * unified scale (see the SURFACE POLICY block in src/renderer/styles/global.css).
 *
 * Errors:
 *  - static content fill: `bg-(--sc-surface-canvas|secondary|tertiary)` or the
 *    `bg-[var(--omp-bg-*)]` form WITHOUT an interaction variant prefix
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
 * Duplicate rules (src/main, src/renderer, src/shared, resources/gui-bridge; tests excluded): a regex bound to a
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
import { rawControlViolations } from "./lint-controls.mjs";
import { compareToAllowList, findDuplicateRules, readAllowList, readSides } from "./lint-duplicate-rules.mjs";
import { findImeViolations } from "./lint-ime.mjs";
import { findLocaleViolations } from "./lint-locale.mjs";
import { findOmpImportViolations, productionFiles } from "./lint-omp-imports.mjs";
import { findPromptHookViolations } from "./lint-prompt-sections.mjs";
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

const FILL_PAREN = /(?:[a-z-]+:)*bg-\(--omp-bg-(?:primary|secondary|tertiary)\)/g;
const FILL_BRACKET = /(?:[a-z-]+:)*bg-\[var\(--omp-bg-(?:primary|secondary|tertiary)\)\]/g;
const RAW_PX = /\btext-\[(\d+(?:\.\d+)?)px\]/g;

/**
 * The `.ts`/`.tsx` files under `dir` outside `styles/`: all of them, or with `--only` the named ones.
 * @returns {string[]}
 */
function collect(dir, includeStyles = false) {
	const accepted = file => EXTENSIONS.has(extname(file)) || (includeStyles && extname(file) === ".css");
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
		if (statSync(full).isDirectory()) out.push(...collect(full, includeStyles));
		else if (accepted(full)) out.push(full);
	}
	return out;
}

const violations = [];
const workspace = /^(?:components\/(?:layout|chat|tools\/renderers)\/|lib\/markdown\.tsx$)/;
const corePrimitive =
	/^components\/common\/(?:Button|IconButton|Input|Select|Card|EmptyState|Badge|Chip|ListRow)\.tsx$/;
const retiredRole =
	/--sc-(?:bg|surface-[123]|elevated|field|divider|border(?:-subtle|-strong)?|(?:code|dialog|composer|inline-code)-border(?:-focus)?|sidebar-section-divider|sidebar-row-selected|composer-bg|code-bg)(?![\w-])/;
const rawRadius = /\brounded-(?:sm|md|lg|xl|2xl|\[)/;
// The remaining consumers outside the workspace. Removing one lowers the allowance in the same change.
const oldReferences = new Map([
	["lib/ansi.tsx", 2],
	["lib/theme-builder.ts", 3],
	["lib/themes.ts", 2],
	["components/settings/TerminalAppearanceSection.tsx", 1],
	["components/settings/providers/ConnectedRow.tsx", 1],
	["components/styleguide/StyleGuide.tsx", 1],
	["styles/components.css", 5],
	["styles/usage-gauges.css", 1],
]);

// Each of these remaining stylesheet declarations may occur once in its original file.
const legacyDeclaration = {
	"styles/theme-light.css": /^scrollbar-thumb$/,
	"styles/theme-dark.css": /^scrollbar-thumb$/,
	"styles/tokens.css": /^(?:code-bg|scrollbar-track|streaming-cursor)$/,
	"styles/global.css":
		/^(?:ansi-(?:bright-)?(?:black|red|green|yellow|blue|magenta|cyan|white)|chart-[1-6]|(?:accent|success|error)(?:-dim)?|warning)$/,
};

for (const file of collect(ROOT, true)) {
	const rel = relative(ROOT, file).split(sep).join("/");
	if (/\.test\.[cm]?[jt]sx?$/.test(rel)) continue;
	const source = readFileSync(file, "utf8");
	const scoped =
		workspace.test(rel) || corePrimitive.test(rel) || rel === "components/settings/accounts/AccountCard.tsx";
	if (rel.endsWith(".css")) {
		const seen = new Set();
		for (const match of source.matchAll(/--omp-([a-z0-9-]+)\s*:/g)) {
			const name = match[1];
			if (!legacyDeclaration[rel]?.test(name) || seen.has(name)) {
				const line = source.slice(0, match.index).split("\n").length;
				violations.push(`${rel}:${line}  new legacy CSS declaration --omp-${name}`);
			}
			seen.add(name);
		}
	}
	let legacy = 0;
	for (const [index, line] of source.split("\n").entries()) {
		if (retiredRole.test(line)) violations.push(`${rel}:${index + 1}  retired surface token`);
		if (line.includes("(--omp-")) legacy++;
		if (scoped && rawRadius.test(line)) violations.push(`${rel}:${index + 1}  use a radius token`);
	}
	if (legacy > (oldReferences.get(rel) ?? 0))
		violations.push(`${rel}  legacy color or geometry reference (${legacy})`);
	if (!scoped || !file.endsWith(".tsx") || !/\bsize\s*=/.test(source)) continue;
	const tree = ts.createSourceFile(file, source, ts.ScriptTarget.Latest, false, ts.ScriptKind.TSX);
	const icons = new Set(["Icon", "Glyph", "HeadIcon", "StatusIcon", "LeadingIcon"]);
	for (const stmt of tree.statements) {
		if (!ts.isImportDeclaration(stmt) || stmt.moduleSpecifier.text !== "lucide-react") continue;
		const bindings = stmt.importClause?.namedBindings;
		if (bindings && ts.isNamedImports(bindings)) for (const item of bindings.elements) icons.add(item.name.text);
	}
	function visit(node) {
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
for (const file of collect(ROOT)) {
	const rel = relative(ROOT, file);
	const lines = readFileSync(file, "utf8").split("\n");
	lines.forEach((line, index) => {
		if (line.includes("surface-ok")) return;
		for (const pattern of [FILL_PAREN, FILL_BRACKET]) {
			pattern.lastIndex = 0;
			for (const match of line.matchAll(pattern)) {
				const token = match[0];
				// Variant-prefixed (hover:bg-…, group-hover:bg-…) = interaction state.
				if (token.includes(":")) continue;
				violations.push(`${rel}:${index + 1}  static content fill  ${token}`);
			}
		}
		RAW_PX.lastIndex = 0;
		for (const match of line.matchAll(RAW_PX)) {
			if (Number.parseFloat(match[1]) >= 16) continue;
			violations.push(`${rel}:${index + 1}  raw pixel font class  ${match[0]}  (use text-omp-*)`);
		}
	});
	if (!/\.test\.tsx?$/.test(rel)) {
		for (const hit of findImeViolations(lines.join("\n"), file)) {
			violations.push(`${rel}:${hit.line}  Enter without IME guard  ${hit.text}  (use isImeKeyEvent from lib/ime)`);
		}
		for (const hit of findUnhandledCalls(lines.join("\n"), file)) {
			violations.push(
				`${rel}:${hit.line}  rejection not handled  ${hit.text}  (add .catch, or unhandled-ok: <reason>)`,
			);
		}
		for (const hit of findLocaleViolations(lines.join("\n"), file)) {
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
