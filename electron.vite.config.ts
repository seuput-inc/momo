import { basename, dirname, extname, resolve } from "node:path";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "electron-vite";
import { normalizePath, type Plugin, type Rollup } from "vite";
import { pwaPlugin } from "./scripts/pwa-plugin";

/** The classic-script wrapper every preload gets: an IIFE, so its top-level names never join the page's scope. */
const PRELOAD_OUTPUT = { format: "cjs", banner: "(() => {", footer: "})();" } as const;

/**
 * Heavy renderer vendor libs split out of the eager main chunk. Patterns match
 * node_modules path segments; the first matching rule names the chunk. A chunk
 * also takes its modules' static deps no rule names (`chunkByModule`, as Rollup
 * does by default), so a lazily imported family must name its own deps explicitly
 * (above any eager rule whose prefix would match them), or they ride along with
 * an eager chunk.
 */
const VENDOR_CHUNK_RULES: ReadonlyArray<readonly [RegExp, string]> = [
	// React's server renderer, imported only by the transcript's Find bar (its own chunk) to read a row it has not
	// mounted (chat/viewport/transcript-find.ts): named above React core, whose prefix would carry it onto the first screen.
	[/[\\/]node_modules[\\/]react-dom[\\/](server|cjs[\\/]react-dom-server)/, "react-dom-server"],
	// React core: every chunk depends on it, so shared interop helpers land
	// here — keeping cross-chunk imports one-way (no circular chunks).
	[/[\\/]node_modules[\\/](react|react-dom|scheduler)[\\/]/, "react"],
	// Raw-HTML step of the markdown pipeline (rehype-raw + parse5), imported
	// lazily by lib/markdown-pipeline.tsx only for content that contains HTML.
	[
		/[\\/]node_modules[\\/](rehype-raw|hast-util-raw|hast-util-from-parse5|hast-util-to-parse5|parse5|entities)[\\/]/,
		"markdown-html",
	],
	// What only the two optional passes above and below use of the hast tools, which the markdown rule would match.
	[/[\\/]node_modules[\\/](hastscript|hast-util-parse-selector|vfile-location|web-namespaces)[\\/]/, "hast-build"],
	// KaTeX + rehype-katex, imported lazily by lib/markdown-pipeline.tsx only for content with math.
	[
		/[\\/]node_modules[\\/](katex|rehype-katex|hast-util-from-html-isomorphic|hast-util-from-dom|hast-util-from-html|hast-util-to-text|hast-util-is-element|unist-util-find-after)[\\/]/,
		"katex",
	],
	// Office previews (lazy-imported by the Files drawer viewers): docx-preview for
	// Word, one JSZip reader for archives and every OOXML package.
	[/[\\/]node_modules[\\/]docx-preview[\\/]/, "docx-preview"],
	[/[\\/]node_modules[\\/]jszip[\\/]/, "jszip"],
	// Markdown pipeline (loaded with the first message, also used by the rich file viewer):
	// react-markdown + the unified/remark/rehype/mdast/hast ecosystem.
	[
		/[\\/]node_modules[\\/](react-markdown|lowlight|remark-|rehype-|mdast-|hast-|hastscript|unist-|unified|micromark|vfile|devlop|trough|bail|extend|zwitch|ccount|comma-separated-tokens|space-separated-tokens|decode-named-character-reference|character-entities|property-information|html-url-attributes|trim-lines|markdown-table|longest-streak|is-plain-obj|estree-util-|estree-walker|stringify-entities|web-namespaces)/,
		"markdown",
	],
	// No rule for mermaid (lazy-imported by chat/MermaidBlock): its own lazy boundaries, one per diagram type and one
	// per layout engine, stay chunks of their own, so a diagram loads its own code alone. Named as one chunk, every
	// first diagram loaded all 5.5 MB; split, a sequence diagram loads 0.8 MB and a flowchart 2.5 MB, with elkjs
	// (mermaid 12's default layout). elkjs and cytoscape (mindmap, architecture) stay in the build: leaving either out
	// would redraw or break diagrams (15 Dec 2026).
	// Chart.js and its color library.
	[/[\\/]node_modules[\\/](chart\.js|@kurkle)[\\/]/, "charts"],
	// xterm's WebGL renderer, imported lazily by lib/terminal-gpu.ts only where a terminal draws with a hardware GPU:
	// named above xterm's rule, which would otherwise make every terminal load it.
	[/[\\/]node_modules[\\/]@xterm[\\/]addon-webgl[\\/]/, "xterm-webgl"],
	// xterm terminal.
	[/[\\/]node_modules[\\/]@xterm[\\/]/, "xterm"],
	// CodeMirror editor.
	[/[\\/]node_modules[\\/](@codemirror|@lezer)[\\/]/, "codemirror"],
	// highlight.js core + common grammars, shared by rehype-highlight (static,
	// via lowlight in the markdown chunk) and CodeBlock (dynamic import of
	// highlight.js/lib/common). Kept lowlight-free so chunk imports stay one-way.
	[/[\\/]node_modules[\\/]highlight\.js[\\/]/, "highlight"],
];

/**
 * Rollup helpers every chunk may need (Vite's dynamic-import preload helper,
 * the CommonJS interop helpers and `commonjsRequire`). Left unassigned, Rollup
 * co-locates them with an arbitrary vendor chunk — once that was mermaid, so the
 * entry statically imported (and modulepreloaded) all 6 MB of it just to get
 * `__vitePreload`, and JSZip (every Office preview) imported it for
 * `commonjsRequire`. Pinned to the always-eager react chunk instead.
 */
const RUNTIME_HELPER = /^\0(vite\/preload-helper|commonjsHelpers|commonjs-dynamic-modules)/;

/** The session list's module (components/layout/sidebar-chunk.ts loads it as a chunk of its own). */
const SESSION_LIST_MODULE = resolve(__dirname, "src/renderer/components/layout/sidebar/Sidebar.tsx");
/** The parser and renderers that a restored chat may need before the session list opens. */
const MARKDOWN_MODULE = resolve(__dirname, "src/renderer/lib/markdown-pipeline.tsx");
const component = (file: string) => resolve(__dirname, "src/renderer/components", file);
/** Everything a saved conversation and its controls need, even on the first reload without a connection. */
const OFFLINE_TRANSCRIPT = [
	MARKDOWN_MODULE,
	...[
		"chat/ChatStream.tsx",
		"tools/tool-registry.tsx",
		"tools/renderers/occasional-renderers.ts",
		"chat/CustomMessageCard.tsx",
		"chat/dock/WorkspaceDock.tsx",
		"tools/media/FileCardDetails.tsx",
		"panels/SubagentTranscriptSheet.tsx",
		"layout/composer/composer-menu-views.ts",
		"layout/composer/composer-menu-helpers.ts",
		"layout/work-rail/RailChecks.tsx",
		"layout/work-rail/BotRail.tsx",
		"chat/subagent-transcript-views.ts",
	].map(component),
];
/** The app itself. Its own chunk stays the entry (`main-*`), which the build checks and the service worker follow. */
const APP_MODULE = resolve(__dirname, "src/renderer/main.tsx");
/**
 * What the paired web page loads in front of the app: its boot, and the UI language, which the boot asks for before
 * `window.omp` exists. Neither may bring the app in, whose modules read `window.omp` as they evaluate.
 */
const WEB_BOOT_MODULES = ["web/web-boot.ts", "locales/en.ts", "locales/ko.ts"].map(file =>
	resolve(__dirname, "src/renderer", file),
);
/** The pairing screen, which the boot loads instead of the app: nothing it imports may bring the app in. */
const PAIR_MODULE = resolve(__dirname, "src/renderer/web/pair-boot.tsx");

type ModuleNode = Rollup.ProgramNode["body"][number];
type ModuleName = { type: "Identifier"; name: string } | { type: "Literal"; value: unknown };

const nameOf = (node: ModuleName): string => (node.type === "Identifier" ? node.name : String(node.value));

/** The module ids of `info`'s import and re-export sources, by source: Rollup lists `importedIds` in that order. */
function idsBySource(info: Rollup.ModuleInfo): Map<string, string> | null {
	const sources: string[] = [];
	for (const node of info.ast?.body ?? []) {
		const source = "source" in node && node.source ? String(node.source.value) : null;
		if (source !== null && !sources.includes(source)) sources.push(source);
	}
	if (!info.ast || sources.length !== info.importedIds.length) return null;
	return new Map(sources.map((source, index) => [source, info.importedIds[index] as string]));
}

/** A module with no code of its own: imports and re-exports only (lucide-react's, components/common/index.ts). */
const reexportsOnly = (body: readonly ModuleNode[]): boolean =>
	body.every(
		node =>
			(node.type === "ExpressionStatement" && "directive" in node && node.directive === "use strict") ||
			node.type === "ImportDeclaration" ||
			node.type === "ExportAllDeclaration" ||
			(node.type === "ExportNamedDeclaration" && !node.declaration),
	);

/**
 * Follow named re-exports through barrels. A module without import effects can also have its own code
 * (lib/markdown.tsx); Rollup skips that code if the importer uses only the names it re-exports.
 * Keep the module itself for local definitions and `export *`, which this does not follow.
 */
function definersOf(id: string, names: readonly string[], getModuleInfo: Rollup.GetModuleInfo): string[] {
	const info = getModuleInfo(id);
	const ids = info && idsBySource(info);
	if (!info?.ast || !ids || (info.moduleSideEffects !== false && !reexportsOnly(info.ast.body))) return [id];
	const missing = new Set(names);
	const definers: string[] = [];
	for (const node of info.ast.body) {
		if (node.type !== "ExportNamedDeclaration" || !node.source) continue;
		const target = ids.get(String(node.source.value));
		const inner = node.specifiers.flatMap(specifier =>
			missing.delete(nameOf(specifier.exported)) ? [nameOf(specifier.local)] : [],
		);
		if (target && inner.length > 0) definers.push(...definersOf(target, inner, getModuleInfo));
	}
	return missing.size > 0 ? [id] : definers;
}

/**
 * `id`'s static imports as Rollup includes them. `importedIds` names every module a re-export-only module re-exports
 * (lucide-react's barrel names all its icons), so a named import from one counts the modules that define the names.
 */
function includedImports(id: string, getModuleInfo: Rollup.GetModuleInfo): readonly string[] {
	const info = getModuleInfo(id);
	const ids = info && idsBySource(info);
	if (!info?.ast || !ids) return info?.importedIds ?? [];
	const imports = new Set<string>();
	for (const node of info.ast.body) {
		if (!("source" in node) || !node.source) continue;
		const target = ids.get(String(node.source.value));
		if (!target) continue;
		const named =
			node.type === "ImportDeclaration" &&
			node.specifiers.length > 0 &&
			node.specifiers.every(specifier => specifier.type === "ImportSpecifier");
		const definers = named
			? definersOf(
					target,
					node.specifiers.map(specifier =>
						specifier.type === "ImportSpecifier" ? nameOf(specifier.imported) : "",
					),
					getModuleInfo,
				)
			: [target];
		for (const definer of definers) imports.add(definer);
	}
	return [...imports];
}

/** The chunk a module's own rule names: Rollup's helpers, the session list, a vendor package. */
function namedChunk(id: string, sessionList: Set<string>): string | undefined {
	if (RUNTIME_HELPER.test(id)) return "react";
	if (sessionList.has(id)) return "session-list";
	// A vendor stylesheet stays with the module that imports it. Assigned to its
	// package's chunk, TerminalPanel's static `@xterm/xterm/css/xterm.css` import
	// made the entry import the whole lazy xterm chunk (416 KB) on every launch.
	if (!id.includes("node_modules") || id.endsWith(".css")) return undefined;
	for (const [pattern, chunk] of VENDOR_CHUNK_RULES) {
		if (pattern.test(id)) return chunk;
	}
	return undefined;
}

/**
 * Every module's manual chunk, computed once per build output (Rollup hands each call of one output the same
 * `getModuleInfo`). The session list's modules are its static closure less the first screen's: one chunk, so a page
 * that waits for the list fetches one file, not the 16 Rollup split it into by who else imports them (3 Nov 2026).
 * The output sets `onlyExplicitManualChunks`, so the pull Rollup does by default (a named module's static imports no
 * rule names join its chunk) is done here for the other chunks; the session list's closure needs none.
 */
const chunkByModuleByBuild = new WeakMap<Rollup.GetModuleInfo, Map<string, string>>();
function chunkByModule({ getModuleIds, getModuleInfo }: Rollup.ManualChunkMeta): Map<string, string> {
	const known = chunkByModuleByBuild.get(getModuleInfo);
	if (known) return known;
	const closure = (roots: string[]): Set<string> => {
		const seen = new Set<string>();
		const pending = [...roots];
		for (let id = pending.pop(); id !== undefined; id = pending.pop()) {
			if (seen.has(id)) continue;
			seen.add(id);
			pending.push(...includedImports(id, getModuleInfo));
		}
		return seen;
	};
	const app = normalizePath(APP_MODULE);
	const appModules = closure([app]);
	const boot = closure(WEB_BOOT_MODULES.map(normalizePath));
	const pairing = closure([normalizePath(PAIR_MODULE)]);
	const markdown = closure([normalizePath(MARKDOWN_MODULE)]);
	const sessionList = new Set<string>();
	for (const id of closure([normalizePath(SESSION_LIST_MODULE)])) {
		if (appModules.has(id) || boot.has(id)) continue;
		// Share the small controls (Checkbox, HoverCard) in app. Otherwise the first message imports the entire
		// session list for them, or the session list needs a second request on a phone.
		if (markdown.has(id)) appModules.add(id);
		else sessionList.add(id);
	}
	const chunks = new Map<string, string>();
	for (const id of getModuleIds()) {
		const name = namedChunk(id, sessionList);
		if (name) chunks.set(id, name);
	}
	for (const [id, name] of [...chunks]) {
		if (name === "session-list") continue;
		const pending = [...(getModuleInfo(id)?.importedIds ?? [])];
		for (let dependency = pending.pop(); dependency !== undefined; dependency = pending.pop()) {
			if (chunks.has(dependency)) continue;
			chunks.set(dependency, name);
			pending.push(...(getModuleInfo(dependency)?.importedIds ?? []));
		}
	}
	for (const id of appModules) {
		if (id === app || chunks.has(id)) continue;
		// The shared components' own stylesheets come before global.css, as main.tsx imports them (App first).
		const sharedStyle =
			id.endsWith(".css") &&
			getModuleInfo(id)?.importers.some(by => by.includes("/src/renderer/components/common/"));
		chunks.set(id, boot.has(id) ? "boot-base" : pairing.has(id) || sharedStyle ? "app-base" : "app");
	}
	// The common barrel re-exports MarkdownComposer, whose controls in turn use the barrel. Keep that cycle local.
	for (const file of ["common/index.ts", "common/MarkdownComposer.tsx"]) {
		chunks.set(normalizePath(component(file)), "MarkdownComposer");
	}
	// Rollup gave even a single icon shared with a dialog its own file (119 assets for an 80-file cache).
	// Group modules needed by the same offline views. Across a static import the set of readers can only
	// grow, so a shared dependency cannot import back into its reader's chunk.
	const readers = new Map<string, number[]>();
	const entries = new Set(OFFLINE_TRANSCRIPT.map(normalizePath));
	for (const [index, entry] of [...entries].entries()) {
		for (const id of closure([entry])) {
			if (chunks.has(id) || appModules.has(id) || boot.has(id) || pairing.has(id)) continue;
			const uses = readers.get(id);
			if (uses) uses.push(index);
			else readers.set(id, [index]);
		}
	}
	// A panel, picker or settings page can share helpers with ChatStream. Its idle preload must never
	// fetch the whole virtual window for them.
	const other = closure(
		[...getModuleIds()].filter(id => !entries.has(id) && getModuleInfo(id)?.dynamicImporters.length),
	);
	const groupOf = (id: string, uses: number[]) => uses.join("-") + (other.has(id) ? "-shared" : "");
	const groups = new Map<string, string>();
	for (const entry of entries) {
		const uses = readers.get(entry);
		if (uses) groups.set(groupOf(entry, uses), basename(entry, extname(entry)));
	}
	for (const [id, uses] of readers) {
		// Each view remains its own dynamic entry. A lookup in the icon set never needs an entire view.
		if (id.includes("/node_modules/lucide-react/")) {
			chunks.set(id, "transcript-icons");
			continue;
		}
		const key = groupOf(id, uses);
		let name = groups.get(key);
		if (!name) {
			name = `transcript-part-${groups.size + 1}`;
			groups.set(key, name);
		}
		chunks.set(id, name);
	}
	chunkByModuleByBuild.set(getModuleInfo, chunks);
	return chunks;
}

function manualChunks(id: string, meta: Rollup.ManualChunkMeta): string | undefined {
	return chunkByModule(meta).get(id);
}

/**
 * electron-vite ships every target unminified. Whitespace and syntax minification
 * (identifiers kept, so stacks in the runtime log and the feedback form still read
 * as source names) cut out/ from 23 to 17 MB; startup changed by ~10 ms, since V8
 * parses lazily — this is about package size.
 */
const KEEP_NAMES = { minifyIdentifiers: false };

/**
 * The renderer is what a paired phone downloads and parses before its first frame, so it also shortens local
 * identifiers. `keepNames` gives every function and class its source `name` back, which V8 prints in stacks
 * (`at sendPrompt`) and React in component stacks; only local variables and parameters read short.
 */
const RENDERER_NAMES = { keepNames: true };

/** Font packages whose @font-face rules list .woff/.ttf fallbacks after their .woff2. */
const WOFF2_ONLY_FONT_PACKAGES = ["katex", "@fontsource/jetbrains-mono"];

/** A non-first `src` entry in the old formats: `, url(…) format("woff"|"truetype")`. */
const LEGACY_FONT_SRC = /,\s*url\(\s*(["']?)([^"')]+)\1\s*\)\s*format\(\s*["'](?:woff|truetype)["']\s*\)/g;

/**
 * Electron's Chromium always takes the .woff2 entry of an @font-face `src` list, so the .woff and .ttf
 * fallbacks KaTeX and JetBrains Mono list after it were dead weight in out/ (55 files, ~1 MB). This drops
 * those entries from the CSS before Vite resolves its `url()`s, so the files are never emitted. It runs
 * after Tailwind's compile (also `pre`), which inlines global.css's @fontsource imports with rebased URLs.
 * scripts/check-main-bundle.ts fails the build if a .woff or .ttf reaches out/renderer.
 */
function woff2OnlyFonts(): Plugin {
	const sep = String.raw`[\\/]`;
	const packageDirs = WOFF2_ONLY_FONT_PACKAGES.map(
		name => new RegExp(`${sep}node_modules${sep}${name.replace("/", sep)}${sep}`),
	);
	return {
		name: "momo:woff2-only-fonts",
		enforce: "pre",
		transform(code, id) {
			if (!/\.css(\?|$)/.test(id) || !code.includes("@font-face")) return null;
			const base = dirname(id.replace(/\?.*$/, ""));
			const stripped = code.replace(LEGACY_FONT_SRC, (entry, _quote: string, url: string) =>
				packageDirs.some(dir => dir.test(resolve(base, url))) ? "" : entry,
			);
			return stripped === code ? null : { code: stripped, map: null };
		},
	};
}

/** Modules imported for their exports alone: unused, they are left out. */
const NO_IMPORT_EFFECTS =
	/[\\/]node_modules[\\/]katex[\\/]|[\\/]src[\\/]renderer[\\/](?:components[\\/]common[\\/][^\\/]+\.tsx?|components[\\/]tools[\\/]index\.tsx|lib[\\/]markdown\.tsx)$/;

export default defineConfig({
	// `window.omp` for the Tauri host's pages: one classic script (`tauri.js`, from src/preload/tauri.ts) the host
	// injects before any page script. electron-vite accepts only `cjs` and `es` for a preload; a `cjs` bundle with no
	// imports and no exports is a plain script, and the banner and footer make it an IIFE so its top-level names never
	// join the page's global scope (scripts/check-main-bundle.ts checks it).
	preload: {
		esbuild: KEEP_NAMES,
		build: {
			target: "node22",
			externalizeDeps: false,
			minify: "esbuild",
			rollupOptions: {
				input: { tauri: resolve(__dirname, "src/preload/tauri.ts") },
				output: { ...PRELOAD_OUTPUT, entryFileNames: "[name].js", inlineDynamicImports: true },
			},
		},
	},
	renderer: {
		esbuild: RENDERER_NAMES,
		// Builds `sw.js`, the web page's service worker, with the shell precache list (scripts/pwa-plugin.ts), and names
		// the session list's chunk in web.html for a docked list's first frame (src/renderer/web/session-list-preload.ts).
		// woff2OnlyFonts after tailwindcss: both are `pre`, and it must see global.css with its imports inlined.
		// No `.br` copies: the web edge compresses a file at quality 9 on its first request and keeps it in memory
		// (native/momo/crates/remote/src/web/assets.rs). The build's quality-11 copies were 262 files, 4.35 MiB that the
		// DMG's LZFSE could not shrink, for 8% fewer bytes on a phone's first visit (15 Dec 2026).
		plugins: [
			tailwindcss(),
			woff2OnlyFonts(),
			pwaPlugin({
				entry: resolve(__dirname, "src/renderer/web/sw.ts"),
				sessionList: SESSION_LIST_MODULE,
				// The locale can finish before a worker is installed. Cache both for later offline visits.
				offlineTranscript: [
					...WEB_BOOT_MODULES.slice(1),
					// main starts these before the first worker takes control. On a cold offline reload the
					// runtime cache may have none of them, including the logic that rehydrates a focused tab.
					...["cue-clock", "focus-modality", "motion-play", "tab-dehydration"].map(name =>
						resolve(__dirname, `src/renderer/lib/${name}.ts`),
					),
					...OFFLINE_TRANSCRIPT,
					component("tools/renderers/EditRenderer.tsx"),
					component("tools/renderers/WriteRenderer.tsx"),
					component("tools/renderers/SearchRenderers.ts"),
				],
				dialogs: resolve(__dirname, "src/renderer/components/dialogs/OnDemandDialogs.tsx"),
			}),
		],
		resolve: {
			alias: [
				{ find: "@renderer", replacement: resolve(__dirname, "src/renderer") },
				{ find: "@shared", replacement: resolve(__dirname, "src/shared") },
				// JSZip's browser bundle already contains its own zipEntries and pako. Use the
				// source entry so docx-preview and ooxml.ts share both with archive.ts.
				{ find: /^jszip$/, replacement: "jszip/lib/index.js" },
			],
		},
		build: {
			// WKWebView, WebView2 and the paired browser load this bundle, not Electron's Chromium.
			target: "es2022",
			minify: "esbuild",
			rollupOptions: {
				// `web` is the page a paired phone loads (src/renderer/web/); it shares every chunk with `index`.
				input: {
					index: resolve(__dirname, "src/renderer/index.html"),
					web: resolve(__dirname, "src/renderer/web.html"),
				},
				// A circular chunk means a module between two of a manual chunk's was left out of it (the session list's
				// closure above), and a chunk can then run before what it imports is defined.
				onwarn(warning, warn) {
					if (warning.code === "CIRCULAR_CHUNK") throw new Error(warning.message);
					warn(warning);
				},
				output: {
					manualChunks,
					// Only the modules manualChunks names go into its chunks; Rollup's default also pulls each named
					// module's unassigned static imports in, which would pull the app modules the session list shares
					// with the first screen into its chunk (and that chunk into the first screen).
					onlyExplicitManualChunks: true,
					// Rollup's default (1) merges code-free re-export chunks into an
					// importer when that looks side-effect-free — which folded the
					// lib/markdown-katex lazy boundary into the entry and made KaTeX
					// eager again. Lazy boundaries must stay separate chunks.
					experimentalMinChunkSize: 0,
				},
				// remark-math's unused HTML compiler (micromark-extension-math/lib/html)
				// imports katex, and katex declares no `sideEffects`, so Rollup kept
				// that bare import and loaded KaTeX with the first ordinary message.
				// KaTeX has no import-time effects we rely on; it is included only
				// where its exports are used (rehype-katex, loaded lazily).
				// Nor does a shared component (components/common): one is included where it is used, with its stylesheet.
				// Without this, whatever imports one component from the barrel loads all of them and all they import, so
				// the pairing screen would load the whole app for its Button.
				treeshake: { moduleSideEffects: id => !NO_IMPORT_EFFECTS.test(id) },
			},
		},
	},
});
