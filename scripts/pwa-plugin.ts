/**
 * Renderer build step of the installed web app: emits `sw.js` (src/renderer/web/sw.ts bundled as one script)
 * with the shell's precache list and a build id baked in, and names the session list's files and that build id in
 * `web.html` (`WEB_BUILD_META`: the page compares it with the build its host serves, web-boot.ts).
 *
 * The precache is the files `web.html` loads at once (its entry chunk, the chunks and styles it preloads) plus
 * what the entry imports dynamically one level down (the app itself, `../main`), then the session list's chunk
 * (`sessionList`, which a phone loads once the page idles and a docked list needs at the first frame), then what a
 * restored transcript needs offline. All must fit `PRECACHE_LIMITS` (bytes and count). Other lazy chunks stay on the
 * network. The build id hashes the list and the page, so a new build makes a new cache and the old one is deleted
 * when the new worker activates. This file is a `BUILD_SCRIPTS` input of scripts/build-cache.ts.
 */
import { createHash } from "node:crypto";
import { build, type Plugin, type Rollup } from "vite";
import { SESSION_LIST_META } from "../src/renderer/web/session-list-preload";
import { PRECACHE_LIMITS, type PrecacheEntry, selectPrecache } from "../src/renderer/web/sw-core";
import { ON_DEMAND_DIALOGS_META, WEB_BUILD_META } from "../src/shared/web-protocol";

type BundleEntry = Rollup.OutputAsset | Rollup.OutputChunk;

const ASSET_URL = /(?:src|href)="(?:\.\/|\/)?(assets\/[^"]+)"/g;
const SESSION_LIST_FILES = new RegExp(`<meta name="${SESSION_LIST_META}" content="([^"]*)"`);

const sizeOf = (entry: BundleEntry): number => Buffer.byteLength(entry.type === "chunk" ? entry.code : entry.source);

/** Chunk files `chunk` needs at load: itself, its static imports (recursively) and the styles of each. */
function staticClosure(bundle: Record<string, BundleEntry>, fileName: string, into: Set<string>): void {
	if (into.has(fileName)) return;
	const entry = bundle[fileName];
	if (entry?.type !== "chunk") return;
	into.add(fileName);
	for (const css of entry.viteMetadata?.importedCss ?? []) into.add(css);
	for (const imported of entry.imports) staticClosure(bundle, imported, into);
}

/** What `web.html` loads before its first screen: its own loads and the entry's dynamic imports, one level down. */
function firstScreenFiles(bundle: Record<string, BundleEntry>, html: string): Set<string> {
	const loaded = new Set<string>();
	for (const match of html.matchAll(ASSET_URL)) {
		const fileName = match[1];
		if (!fileName) continue;
		if (bundle[fileName]?.type === "chunk") staticClosure(bundle, fileName, loaded);
		else loaded.add(fileName);
	}
	const eager = [...loaded];
	// One level of dynamic imports from the entry: web-boot loads the app with `import("../main")`.
	for (const fileName of eager) {
		const entry = bundle[fileName];
		if (entry?.type !== "chunk" || !entry.isEntry) continue;
		for (const dynamic of entry.dynamicImports) staticClosure(bundle, dynamic, loaded);
	}
	return loaded;
}

function chunkForModule(bundle: Record<string, BundleEntry>, file: string): string {
	const id = file.replaceAll("\\", "/");
	// import() fetches the facade first, even when all its code moved to a shared chunk earlier in the bundle.
	let implementation: string | undefined;
	for (const entry of Object.values(bundle)) {
		if (entry.type !== "chunk") continue;
		if (entry.facadeModuleId?.replaceAll("\\", "/") === id) return entry.fileName;
		if (entry.moduleIds.some(moduleId => moduleId.replaceAll("\\", "/") === id)) implementation = entry.fileName;
	}
	if (!implementation) throw new Error(`No chunk holds ${file}`);
	return implementation;
}

/**
 * `html` with a `<meta>` naming the files of the chunk that holds the module `sessionList` that the first screen does
 * not load already (src/renderer/web/session-list-preload.ts preloads them where the page waits for the list).
 */
export function withSessionListMeta(bundle: Record<string, BundleEntry>, html: string, sessionList: string): string {
	const firstScreen = firstScreenFiles(bundle, html);
	const closure = new Set<string>();
	staticClosure(bundle, chunkForModule(bundle, sessionList), closure);
	const files = [...closure].filter(fileName => !firstScreen.has(fileName)).map(fileName => `./${fileName}`);
	return html.replace("</head>", `  <meta name="${SESSION_LIST_META}" content="${files.join(" ")}" />\n  </head>`);
}

/** The shell's precache candidates in priority order, before the limits. Exported for the unit test. */
export function precacheCandidates(
	bundle: Record<string, BundleEntry>,
	html: string,
	offlineTranscript: readonly string[] = [],
): PrecacheEntry[] {
	const loaded = firstScreenFiles(bundle, html);
	for (const url of SESSION_LIST_FILES.exec(html)?.[1]?.split(" ") ?? []) {
		if (url) loaded.add(url.replace(/^\.\//, ""));
	}
	// Keep saved messages and tool bodies available offline without importing the parser on a blank page.
	// Do not follow optional steps such as math or raw HTML.
	for (const file of offlineTranscript) staticClosure(bundle, chunkForModule(bundle, file), loaded);
	return [...loaded].flatMap(fileName => {
		const entry = bundle[fileName];
		return entry ? [{ url: `/${fileName}`, size: sizeOf(entry) }] : [];
	});
}

/** A skipped dependency breaks a whole offline import. Fail the build instead of silently trimming a restored row. */
export function offlinePrecache(candidates: readonly PrecacheEntry[]): PrecacheEntry[] {
	const entries = selectPrecache(candidates, PRECACHE_LIMITS);
	if (entries.length !== candidates.length) {
		const kept = new Set(entries.map(entry => entry.url));
		const dropped = candidates.filter(entry => !kept.has(entry.url)).map(entry => entry.url);
		const bytes = candidates.reduce((sum, entry) => sum + entry.size, 0);
		throw new Error(
			`Offline shell needs ${candidates.length}/${PRECACHE_LIMITS.maxCount} files, ${bytes}/${PRECACHE_LIMITS.maxBytes} bytes. Missing ${dropped.join(", ")}`,
		);
	}
	return entries;
}

export function buildIdOf(precache: readonly PrecacheEntry[], html: string): string {
	const hash = createHash("sha256").update(html);
	for (const entry of precache) hash.update(`\n${entry.url}:${entry.size}`);
	return hash.digest("hex").slice(0, 12);
}

export interface PwaPluginOptions {
	/** Absolute path of src/renderer/web/sw.ts. */
	entry: string;
	/** The HTML entry whose loads are precached. */
	page?: string;
	/** Absolute path of the session list's module (components/layout/sidebar/Sidebar.tsx), a chunk of its own. */
	sessionList?: string;
	/** Modules a saved transcript had available offline before they left the first screen. */
	offlineTranscript?: readonly string[];
	/** Absolute path of the dialogs' dynamic entry, named in both pages for same-build retries. */
	dialogs?: string;
}

export function pwaPlugin(options: PwaPluginOptions): Plugin {
	const page = options.page ?? "web.html";
	return {
		name: "omp-pwa-service-worker",
		apply: "build",
		enforce: "post",
		// Vite adds preload maps to the scripts in its own generateBundle hook. Measure the final code in the
		// post hook so the worker's byte limit and build id cover those maps too.
		generateBundle: {
			order: "post",
			async handler(_output, bundle) {
				if (options.dialogs) {
					const id = options.dialogs.replaceAll("\\", "/");
					const chunks = Object.values(bundle).filter(
						(entry): entry is Rollup.OutputChunk =>
							entry.type === "chunk" && entry.facadeModuleId?.replaceAll("\\", "/") === id,
					);
					const chunk = chunks[0];
					if (chunks.length !== 1 || !chunk?.isDynamicEntry || !chunk.exports.includes("OnDemandDialogs"))
						throw new Error(`No dynamic OnDemandDialogs export for ${options.dialogs}`);
					for (const name of new Set(["index.html", page])) {
						const entry = bundle[name];
						if (entry?.type !== "asset") throw new Error(`No renderer page ${name}`);
						const source =
							typeof entry.source === "string" ? entry.source : Buffer.from(entry.source).toString("utf8");
						entry.source = source.replace(
							"</head>",
							`  <meta name="${ON_DEMAND_DIALOGS_META}" content="./${chunk.fileName}" />\n  </head>`,
						);
					}
				}
				const html = bundle[page];
				if (html?.type !== "asset") return;
				const built = typeof html.source === "string" ? html.source : Buffer.from(html.source).toString("utf8");
				const source = options.sessionList ? withSessionListMeta(bundle, built, options.sessionList) : built;
				const precache = offlinePrecache(precacheCandidates(bundle, source, options.offlineTranscript));
				const id = buildIdOf(precache, source);
				// The page and the host read the build from here (shared/web-protocol.ts `WEB_BUILD_META`).
				html.source = source.replace("</head>", `  <meta name="${WEB_BUILD_META}" content="${id}" />\n  </head>`);
				const result = await build({
					configFile: false,
					logLevel: "silent",
					publicDir: false,
					define: {
						__SW_BUILD__: JSON.stringify(id),
						__SW_PRECACHE__: JSON.stringify(precache),
					},
					build: {
						write: false,
						minify: "esbuild",
						target: "es2020",
						lib: { entry: options.entry, formats: ["iife"], name: "ompServiceWorker", fileName: () => "sw.js" },
					},
				});
				const outputs = (Array.isArray(result) ? result : [result]).flatMap(item =>
					"output" in item ? item.output : [],
				);
				const worker = outputs.find(item => item.type === "chunk");
				if (worker?.type !== "chunk") throw new Error("The service worker build produced no script");
				this.emitFile({ type: "asset", fileName: "sw.js", source: worker.code });
			},
		},
	};
}
