/**
 * The 3D engine stays out of every other chunk (docs/design/a2ui.md › The 3D viewer): three.js is imported only by
 * this folder's engine modules, and the renderer reaches those only through the catalog view's dynamic import, so a
 * first screen or a chat with no model never loads them. Each format's loader is a chunk of its own on top, asked for
 * only when a model of that format opens. `scripts/check-main-bundle.ts` weighs the built first screen;
 * this reads the source, so the boundary holds before a build.
 */

import { readdirSync, readFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

const RENDERER = fileURLToPath(new URL("../../../", import.meta.url));
const FOLDER = "lib/a2ui/model3d/";
/** The modules that hold the engine: three.js, the stage, the formats, the file reads and the packing. */
const ENGINE = ["Model3DViewer", "scene", "formats", "load", "gltf-pack", "model-files"];
/** The loaders three.js ships for the formats `Model3D` reads, each loaded on its own. */
const LOADERS = ["GLTFLoader", "OBJLoader", "MTLLoader", "FBXLoader", "STLLoader", "PLYLoader", "ColladaLoader"];
/** The module the catalog view shares with the viewer; it must stay as light as the view. */
const SHARED = `${FOLDER}Model3DFallback.tsx`;

const sources = (readdirSync(RENDERER, { recursive: true }) as string[])
	.map(name => name.split(sep).join("/"))
	.filter(name => /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) && !name.endsWith(".d.ts"))
	.map(name => ({ name, code: readFileSync(join(RENDERER, name), "utf8") }));

/** Every module specifier a source loads at run time: `import type` is erased, so it loads nothing. */
function imports(code: string): { specifier: string; dynamic: boolean }[] {
	const found: { specifier: string; dynamic: boolean }[] = [];
	for (const match of code.matchAll(/^\s*(?:import|export)\s+(?!type\b)[^;]*?\bfrom\s+["']([^"']+)["']/gm)) {
		found.push({ specifier: match[1] ?? "", dynamic: false });
	}
	for (const match of code.matchAll(/^\s*import\s+["']([^"']+)["']/gm)) {
		found.push({ specifier: match[1] ?? "", dynamic: false });
	}
	for (const match of code.matchAll(/\bimport\(\s*["']([^"']+)["']\s*\)/g)) {
		found.push({ specifier: match[1] ?? "", dynamic: true });
	}
	return found;
}

const isThree = (specifier: string) => specifier === "three" || specifier.startsWith("three/");
const isEngine = (from: string, specifier: string) => {
	if (!specifier.startsWith(".")) return false;
	const target = relative(RENDERER, join(RENDERER, from, "..", specifier))
		.split(sep)
		.join("/");
	return ENGINE.some(module => target === `${FOLDER}${module}`);
};

describe("the 3D viewer's chunk", () => {
	it("reads the renderer's sources", () => {
		expect(sources.length).toBeGreaterThan(500);
		expect(sources.some(source => source.name === `${FOLDER}scene.ts`)).toBe(true);
	});

	it("is the only place three.js is imported", () => {
		const users = sources
			.filter(source => imports(source.code).some(entry => isThree(entry.specifier)))
			.map(source => source.name);
		expect(users).toEqual([`${FOLDER}formats.ts`, `${FOLDER}scene.ts`]);
	});

	it("loads each format's reader only when a model of that format opens", () => {
		const loaders = sources.flatMap(source =>
			imports(source.code)
				.filter(entry => entry.specifier.startsWith("three/addons/loaders/"))
				.map(entry => `${source.name} ${entry.dynamic ? "import()" : "import"} ${entry.specifier}`),
		);
		expect(loaders.sort()).toEqual(
			LOADERS.map(name => `${FOLDER}formats.ts import() three/addons/loaders/${name}.js`).sort(),
		);
	});

	it("loads the WASM Meshopt decoder from a separate chunk", () => {
		const decoders = sources.flatMap(source =>
			imports(source.code)
				.filter(entry => entry.specifier.includes("meshopt_decoder"))
				.map(entry => ({ ...entry, name: source.name })),
		);
		expect(decoders).toEqual([
			{ name: `${FOLDER}formats.ts`, specifier: "three/addons/libs/meshopt_decoder.module.js", dynamic: true },
		]);
	});

	it("ships the Meshopt decoder's MIT notice even when the bundler strips its header", () => {
		const root = join(RENDERER, "../..");
		const notices = readFileSync(join(root, "THIRD_PARTY_NOTICES.txt"), "utf8");
		const file = "LICENSES/MIT-meshoptimizer.txt";
		expect(notices.includes(file)).toBe(true);
		const license = readFileSync(join(root, file), "utf8").trim();
		expect(license).toContain("Copyright (c) 2016-2026 Arseny Kapoulkine");
		expect(license).toContain("Permission is hereby granted");
		expect(notices.includes(license)).toBe(true);
	});

	it("is reached from outside only by the catalog view's dynamic import", () => {
		const reaches = sources.flatMap(source =>
			source.name.startsWith(FOLDER) && source.name !== SHARED
				? []
				: imports(source.code)
						.filter(entry => isEngine(source.name, entry.specifier))
						.map(entry => `${source.name} ${entry.dynamic ? "import()" : "import"} ${entry.specifier}`),
		);
		expect(reaches).toEqual(["lib/a2ui/views/Model3D.tsx import() ../model3d/Model3DViewer"]);
	});
});
