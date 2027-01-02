import { readFileSync } from "node:fs";
import path from "node:path";
import { build, type Rollup } from "vite";
import { describe, expect, it } from "vitest";
import { PRECACHE_LIMITS, selectPrecache } from "../src/renderer/web/sw-core";
import { PWA_ICON_FILES } from "./brand-svgs";
import { buildIdOf, offlinePrecache, precacheCandidates, pwaPlugin, withSessionListMeta } from "./pwa-plugin";

const PUBLIC_DIR = path.join(import.meta.dirname, "..", "src", "renderer", "public");

function chunk(fileName: string, code: string, extra: Partial<Rollup.OutputChunk> = {}): Rollup.OutputChunk {
	return {
		type: "chunk",
		fileName,
		code,
		imports: [],
		dynamicImports: [],
		moduleIds: [],
		isEntry: false,
		viteMetadata: { importedCss: new Set(), importedAssets: new Set() },
		...extra,
	} as unknown as Rollup.OutputChunk;
}

const HTML = `<script type="module" crossorigin src="./assets/web-aaa.js"></script>
<link rel="modulepreload" crossorigin href="./assets/react-bbb.js">
<link rel="stylesheet" crossorigin href="./assets/index-ccc.css">
<script src="./pre-paint.js"></script>`;

function bundle(): Record<string, Rollup.OutputAsset | Rollup.OutputChunk> {
	return {
		"assets/web-aaa.js": chunk("assets/web-aaa.js", "web".repeat(10), {
			isEntry: true,
			imports: ["assets/react-bbb.js"],
			dynamicImports: ["assets/main-ddd.js"],
		}),
		"assets/react-bbb.js": chunk("assets/react-bbb.js", "r".repeat(100)),
		"assets/main-ddd.js": chunk("assets/main-ddd.js", "m".repeat(1000), {
			imports: ["assets/markdown-eee.js"],
			dynamicImports: ["assets/mermaid-fff.js"],
			viteMetadata: { importedCss: new Set(["assets/main-ggg.css"]), importedAssets: new Set() },
		}),
		"assets/markdown-eee.js": chunk("assets/markdown-eee.js", "k".repeat(50)),
		"assets/mermaid-fff.js": chunk("assets/mermaid-fff.js", "x".repeat(5000)),
		"assets/index-ccc.css": {
			type: "asset",
			fileName: "assets/index-ccc.css",
			source: "c".repeat(20),
		} as Rollup.OutputAsset,
		"assets/main-ggg.css": {
			type: "asset",
			fileName: "assets/main-ggg.css",
			source: "g".repeat(30),
		} as Rollup.OutputAsset,
	};
}

describe("precache list", () => {
	it("is what the page loads plus the app's static closure, never lazy chunks or unhashed files", () => {
		const urls = precacheCandidates(bundle(), HTML).map(entry => entry.url);
		expect(urls).toEqual([
			"/assets/web-aaa.js",
			"/assets/react-bbb.js",
			"/assets/index-ccc.css",
			"/assets/main-ddd.js",
			"/assets/main-ggg.css",
			"/assets/markdown-eee.js",
		]);
		expect(urls).not.toContain("/assets/mermaid-fff.js");
		expect(urls.some(url => url.includes("pre-paint"))).toBe(false);
	});

	it("keeps the offline transcript and its static imports without preloading optional steps into the page", () => {
		const markdown = "/repo/src/renderer/lib/markdown-pipeline.tsx";
		const tools = "/repo/src/renderer/components/tools/renderers/occasional-renderers.ts";
		const files = {
			...bundle(),
			"assets/main-ddd.js": chunk("assets/main-ddd.js", "main", {
				dynamicImports: ["assets/markdown-pipeline-iii.js"],
			}),
			"assets/markdown-pipeline-iii.js": chunk("assets/markdown-pipeline-iii.js", "pipeline", {
				moduleIds: [markdown],
				imports: ["assets/react-bbb.js", "assets/markdown-eee.js"],
				dynamicImports: ["assets/mermaid-fff.js"],
			}),
			"assets/tools-jjj.js": chunk("assets/tools-jjj.js", "tools", {
				facadeModuleId: tools.replaceAll("/", "\\"),
				imports: ["assets/react-bbb.js"],
			}),
		};
		const empty = precacheCandidates(files, HTML);
		expect(empty.some(entry => entry.url.includes("markdown"))).toBe(false);
		expect(precacheCandidates(files, HTML, [markdown, tools])).toEqual([
			...empty,
			{ url: "/assets/markdown-pipeline-iii.js", size: 8 },
			{ url: "/assets/markdown-eee.js", size: 50 },
			{ url: "/assets/tools-jjj.js", size: 5 },
		]);
		expect(() => precacheCandidates(bundle(), HTML, [markdown])).toThrow("No chunk holds");
	});

	it("retains the lazy body and tool dependencies exactly once without importing them from Home", () => {
		const body = "/repo/src/renderer/components/chat/ChatStream.tsx";
		const tools = "/repo/src/renderer/components/tools/tool-registry.tsx";
		const files = {
			...bundle(),
			// The actual dynamic entry is still needed when its implementation is already in a shared chunk.
			"assets/row.js": chunk("assets/row.js", "row", { moduleIds: [tools] }),
			"assets/chat.js": chunk("assets/chat.js", "chat", {
				facadeModuleId: body,
				imports: ["assets/virtual.js", "assets/row.js"],
				dynamicImports: ["assets/tools.js", "assets/mermaid-fff.js"],
			}),
			"assets/tools.js": chunk("assets/tools.js", "tools", { facadeModuleId: tools, imports: ["assets/row.js"] }),
			"assets/virtual.js": chunk("assets/virtual.js", "window"),
		};
		const home = precacheCandidates(files, HTML);
		const offline = offlinePrecache(precacheCandidates(files, HTML, [body, tools]));
		expect(offline.slice(home.length).map(entry => entry.url)).toEqual([
			"/assets/chat.js",
			"/assets/virtual.js",
			"/assets/row.js",
			"/assets/tools.js",
		]);
	});

	it("rejects a worker that would trim an offline dependency at either limit", () => {
		const { maxBytes, maxCount } = PRECACHE_LIMITS;
		const full = Array.from({ length: maxCount }, (_, i) => ({
			url: `/${i}.js`,
			size: i ? 1 : maxBytes - maxCount + 1,
		}));
		expect(offlinePrecache(full)).toEqual(full);
		expect(() => offlinePrecache([...full, { url: "/body.js", size: 0 }])).toThrow("Missing /body.js");
		expect(() =>
			offlinePrecache([
				{ url: "/app.js", size: maxBytes },
				{ url: "/tools.js", size: 1 },
			]),
		).toThrow("Missing /tools.js");
	});

	it("measures bytes and honors the byte and count caps", () => {
		const candidates = precacheCandidates(bundle(), HTML);
		expect(candidates.find(entry => entry.url === "/assets/main-ddd.js")?.size).toBe(1000);
		expect(selectPrecache(candidates, { maxBytes: 200, maxCount: 10 }).map(entry => entry.url)).toEqual([
			"/assets/web-aaa.js",
			"/assets/react-bbb.js",
			"/assets/index-ccc.css",
			"/assets/main-ggg.css",
		]);
		expect(selectPrecache(candidates, { maxBytes: 1e9, maxCount: 2 })).toHaveLength(2);
	});

	it("has a build id that changes with the files and the page", () => {
		const list = precacheCandidates(bundle(), HTML);
		expect(buildIdOf(list, HTML)).toMatch(/^[0-9a-f]{12}$/);
		expect(buildIdOf(list, HTML)).toBe(buildIdOf(list, HTML));
		expect(buildIdOf(list, `${HTML}<!-- -->`)).not.toBe(buildIdOf(list, HTML));
		expect(buildIdOf(list.slice(1), HTML)).not.toBe(buildIdOf(list, HTML));
	});

	it("names the session list's files the first screen lacks in the page, and precaches them after the first screen", () => {
		const files = {
			...bundle(),
			"assets/main-ddd.js": chunk("assets/main-ddd.js", "m".repeat(1000), {
				imports: ["assets/markdown-eee.js"],
				dynamicImports: ["assets/Sidebar-hhh.js", "assets/mermaid-fff.js"],
				viteMetadata: { importedCss: new Set(["assets/main-ggg.css"]), importedAssets: new Set() },
			}),
			"assets/Sidebar-hhh.js": chunk("assets/Sidebar-hhh.js", "s".repeat(200), {
				moduleIds: [
					"/repo/src/renderer/components/layout/sidebar/SidebarRow.tsx",
					"/repo/src/renderer/components/layout/sidebar/Sidebar.tsx",
				],
				imports: ["assets/markdown-eee.js", "assets/dnd-kit-iii.js"],
				viteMetadata: { importedCss: new Set(["assets/Sidebar-jjj.css"]), importedAssets: new Set() },
			}),
			"assets/dnd-kit-iii.js": chunk("assets/dnd-kit-iii.js", "d".repeat(40)),
			"assets/Sidebar-jjj.css": {
				type: "asset",
				fileName: "assets/Sidebar-jjj.css",
				source: "s",
			} as Rollup.OutputAsset,
		};
		const page = withSessionListMeta(
			files,
			`<head>${HTML}</head>`,
			"\\repo\\src\\renderer\\components\\layout\\sidebar\\Sidebar.tsx",
		);
		expect(page).toContain(
			'<meta name="omp-session-list" content="./assets/Sidebar-hhh.js ./assets/Sidebar-jjj.css ./assets/dnd-kit-iii.js" />',
		);
		expect(precacheCandidates(files, page).map(entry => entry.url)).toEqual([
			"/assets/web-aaa.js",
			"/assets/react-bbb.js",
			"/assets/index-ccc.css",
			"/assets/main-ddd.js",
			"/assets/main-ggg.css",
			"/assets/markdown-eee.js",
			"/assets/Sidebar-hhh.js",
			"/assets/Sidebar-jjj.css",
			"/assets/dnd-kit-iii.js",
		]);
		expect(() =>
			withSessionListMeta(bundle(), HTML, "/repo/src/renderer/components/layout/sidebar/Sidebar.tsx"),
		).toThrow();
	});
});

describe("the service worker bundle", () => {
	it("keeps the named dialogs entry for retries when bot dialogs share transfer helpers", async () => {
		// Bundle the real dialog imports. Mock chunks cannot detect Rollup dropping the facade.
		const modules = new Set([
			"on-demand-dialogs",
			"OnDemandDialogs",
			"BotDialogs",
			"GroupDialog",
			"GroupTransfer",
			"room-transfer",
			"TransferApproval",
		]);
		const result = await build({
			configFile: false,
			publicDir: false,
			logLevel: "error",
			build: {
				write: false,
				minify: false,
				rollupOptions: {
					input: path.resolve(PUBLIC_DIR, "../lib/on-demand-dialogs.ts"),
					preserveEntrySignatures: "strict",
					external: id => !modules.has(path.parse(id).name),
				},
			},
		});
		if (!("output" in result)) throw new Error("Expected one renderer output");
		const entries = result.output.filter(
			asset => asset.type === "chunk" && asset.facadeModuleId?.endsWith("/OnDemandDialogs.tsx"),
		);
		expect(entries).toEqual([expect.objectContaining({ isDynamicEntry: true, exports: ["OnDemandDialogs"] })]);
	});

	it("emits sw.js as one script with the build id and precache list baked in", async () => {
		const markdown = "/repo/src/renderer/lib/markdown-pipeline.tsx";
		const plugin = pwaPlugin({
			entry: path.join(import.meta.dirname, "..", "src", "renderer", "web", "sw.ts"),
			offlineTranscript: [markdown],
		});
		const emitted: { fileName?: string; source?: string | Uint8Array }[] = [];
		const hook = plugin.generateBundle;
		expect(hook).toMatchObject({ order: "post" });
		const run = typeof hook === "function" ? hook : hook?.handler;
		const files = {
			...bundle(),
			"assets/renderer-xxx.js": chunk("assets/renderer-xxx.js", "renderer", {
				moduleIds: [markdown],
				dynamicImports: ["assets/mermaid-fff.js"],
			}),
			"web.html": { type: "asset", fileName: "web.html", source: `<head>${HTML}</head>` } as Rollup.OutputAsset,
		};
		await run?.call(
			{ emitFile: (file: (typeof emitted)[number]) => emitted.push(file) } as never,
			{} as never,
			files,
			false,
		);
		expect(emitted).toHaveLength(1);
		expect(emitted[0]?.fileName).toBe("sw.js");
		const code = String(emitted[0]?.source);
		const id = buildIdOf(precacheCandidates(files, HTML, [markdown]), `<head>${HTML}</head>`);
		expect(code).toContain(id);
		// The page names the same build, which its host announces and the page compares (web-boot.ts).
		expect(String(files["web.html"].source)).toContain(`<meta name="omp-build" content="${id}" />`);
		expect(code).toContain("/assets/main-ddd.js");
		expect(code).toContain("/assets/renderer-xxx.js");
		expect(String(files["web.html"].source)).not.toContain("renderer-xxx.js");
		expect(code).not.toContain("/assets/mermaid-fff.js");
		expect(code).not.toMatch(/\b__SW_(BUILD|PRECACHE)__\b/);
		expect(code).not.toMatch(/^\s*(import|export)\s/m);
		expect(code).not.toMatch(/notificationclick|showNotification|pushManager/);
	});
});

interface ManifestIcon {
	src: string;
	sizes: string;
	type: string;
	purpose?: string;
}

function pngSize(file: string): { width: number; height: number } {
	const bytes = readFileSync(path.join(PUBLIC_DIR, file));
	expect(bytes.subarray(1, 4).toString("ascii")).toBe("PNG");
	return { width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
}

describe("web manifest", () => {
	const manifest = JSON.parse(readFileSync(path.join(PUBLIC_DIR, "manifest.webmanifest"), "utf8")) as {
		name: string;
		display: string;
		start_url: string;
		scope: string;
		theme_color: string;
		background_color: string;
		icons: ManifestIcon[];
	};

	it("installs as a standalone Momo app starting at /", () => {
		expect(manifest).toMatchObject({ name: "Momo", display: "standalone", start_url: "/", scope: "/" });
		expect(manifest.theme_color).toMatch(/^#[0-9a-f]{6}$/i);
		expect(manifest.background_color).toMatch(/^#[0-9a-f]{6}$/i);
	});

	it("lists 192 and 512 icons and a maskable one, each a real PNG of its declared size", () => {
		const purposes = manifest.icons.map(icon => `${icon.sizes}:${icon.purpose ?? "any"}`).sort();
		expect(purposes).toEqual(["192x192:any", "512x512:any", "512x512:maskable"]);
		for (const icon of manifest.icons) {
			expect(icon.type).toBe("image/png");
			const [width, height] = icon.sizes.split("x").map(Number);
			expect(pngSize(icon.src.slice(1))).toEqual({ width, height });
		}
	});

	it("has the 180px apple-touch-icon the page links, and every generated icon exists", () => {
		expect(pngSize("apple-touch-icon.png")).toEqual({ width: 180, height: 180 });
		for (const { file, size } of PWA_ICON_FILES) expect(pngSize(file)).toEqual({ width: size, height: size });
		const page = readFileSync(path.join(import.meta.dirname, "..", "src", "renderer", "web.html"), "utf8");
		expect(page).toContain('rel="manifest" href="/manifest.webmanifest"');
		expect(page).toContain('rel="apple-touch-icon" href="/apple-touch-icon.png"');
	});
});
