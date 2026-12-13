/**
 * What a model may read beside itself (docs/design/a2ui.md §4): a side file is a plain relative path inside the
 * model's folder with its kind's suffix; the names OBJ, FBX and COLLADA files give are tried as written and then as the
 * file of that name beside the model; and a model's side reads stop at the viewer's limits.
 */

import { afterEach, describe, expect, it } from "vitest";
import { loadModel } from "./load";
import {
	colladaImages,
	imageMime,
	MODEL3D_MAX_BYTES,
	MODEL3D_MAX_SIBLINGS,
	materialLibraries,
	sideNames,
	sidePath,
} from "./model-files";

// The reads go through `window.omp`; the global object stands in for the window here.
Object.assign(globalThis, { window: globalThis });

afterEach(() => {
	Reflect.deleteProperty(globalThis, "omp");
});

describe("sidePath", () => {
	it("reads a relative name inside the model's folder with its kind's suffix", () => {
		expect(sidePath("/art/crate.obj", "crate.mtl", "material")).toBe("/art/crate.mtl");
		expect(sidePath("/art/crate.obj", "maps/Wood.PNG", "image")).toBe("/art/maps/Wood.PNG");
		expect(sidePath("/art/hero.fbx", "skin.jpeg", "image")).toBe("/art/skin.jpeg");
		expect(sidePath("crate.obj", "crate.mtl", "material")).toBe("crate.mtl");
		// A Windows model keeps its separator.
		expect(sidePath("C:\\art\\crate.obj", "maps/wood.png", "image")).toBe("C:\\art\\maps\\wood.png");
	});

	it("refuses anything that leaves the folder, names an address or has the wrong suffix", () => {
		for (const [name, kind] of [
			["../secret.png", "image"],
			["maps/../../x.png", "image"],
			["./wood.png", "image"],
			["/etc/wood.png", "image"],
			["C:\\art\\wood.png", "image"],
			["https://example.com/wood.png", "image"],
			["data:image/png;base64,AAAA", "image"],
			["maps//wood.png", "image"],
			["wood.tga", "image"],
			["wood.png\0.mtl", "material"],
			["crate.mtl", "image"],
			["wood.png", "material"],
			["", "material"],
		] as const) {
			expect(sidePath("/art/crate.obj", name, kind), name).toBeUndefined();
		}
	});
});

describe("sideNames", () => {
	it("tries the name as written, then the file of that name beside the model", () => {
		expect(sideNames("maps\\wood.png")).toEqual(["maps/wood.png", "wood.png"]);
		expect(sideNames("C:\\Users\\artist\\textures\\skin.png")).toEqual([
			"C:/Users/artist/textures/skin.png",
			"skin.png",
		]);
		expect(sideNames("file:///D:/work/my%20skin.png")).toEqual([
			"/D:/work/my%20skin.png",
			"my%20skin.png",
			"/D:/work/my skin.png",
			"my skin.png",
		]);
		expect(sideNames("./wood.png")).toEqual(["wood.png"]);
		expect(sideNames(" wood.png ")).toEqual(["wood.png"]);
	});

	it("reads none of an absolute path but the file beside the model", () => {
		const readable = sideNames("/home/artist/skin.png").map(name => sidePath("/art/hero.fbx", name, "image"));
		expect(readable).toEqual([undefined, "/art/skin.png"]);
	});
});

describe("what a model names", () => {
	it("finds an OBJ's material libraries", () => {
		const obj = "# crate\nmtllib crate.mtl\nv 0 0 0\n  mtllib  extra one.mtl  \nusemtl Wood\nMTLLIB caps.mtl\n";
		expect(materialLibraries(obj)).toEqual(["crate.mtl", "extra one.mtl", "caps.mtl"]);
		expect(materialLibraries("v 0 0 0\n# mtllib\n")).toEqual([]);
	});

	it("finds a COLLADA document's pictures, 1.4 and 1.5, entities read", () => {
		const xml = `<library_images>
			<image id="a"><init_from>maps/wood.png</init_from></image>
			<image id="b"><init_from><ref> bark&amp;moss.jpg </ref></init_from></image>
			<image id="c"><init_from>maps/wood.png</init_from></image>
		</library_images>`;
		expect(colladaImages(xml)).toEqual(["maps/wood.png", "bark&moss.jpg"]);
	});

	it("knows a picture by its bytes, not its name", () => {
		expect(imageMime(new Uint8Array([0x89, 0x50, 0x4e, 0x47, 13, 10]))).toBe("image/png");
		expect(imageMime(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe("image/jpeg");
		expect(imageMime(new TextEncoder().encode("RIFF\0\0\0\0WEBPVP8 "))).toBe("image/webp");
		expect(imageMime(new TextEncoder().encode("GIF89a"))).toBe("image/gif");
		expect(imageMime(new TextEncoder().encode("<svg xmlns="))).toBeUndefined();
		expect(imageMime(new Uint8Array([0, 0, 2, 0]))).toBeUndefined();
	});
});

describe("loadModel for a format other than glTF", () => {
	/** A `window.omp` whose reads answer from `files` and are recorded. */
	function installFiles(files: Record<string, Uint8Array>) {
		const reads: string[] = [];
		Object.assign(globalThis, {
			omp: {
				fs: {
					readBinary: async (path: string) => {
						reads.push(path);
						const data = files[path];
						return data
							? { ok: true, data, mime: "application/octet-stream", size: data.byteLength, truncated: false }
							: {
									ok: false,
									data: new Uint8Array(),
									mime: "",
									size: 0,
									truncated: false,
									code: "file_not_found",
								};
					},
				},
			},
		});
		return reads;
	}

	it("gives the file as it is and reads what it names from its folder only, once per file", async () => {
		const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47]);
		const reads = installFiles({
			"/art/crate.obj": new TextEncoder().encode("mtllib crate.mtl\n"),
			"/art/crate.mtl": new TextEncoder().encode("newmtl Wood\n"),
			"/art/wood.png": png,
		});
		const source = await loadModel("/art/crate.obj", "obj", undefined);
		expect(source.name).toBe("crate.obj");
		expect(new TextDecoder().decode(source.bytes)).toBe("mtllib crate.mtl\n");
		expect(await source.side("crate.mtl", "material")).toEqual(new TextEncoder().encode("newmtl Wood\n"));
		// The artist's own path: only the file of that name beside the model is read.
		expect(await source.side("C:\\Users\\artist\\wood.png", "image")).toEqual(png);
		expect(await source.side("wood.png", "image")).toEqual(png);
		// A missing picture, a way out of the folder, a name of the wrong kind: nothing, and no read for the last two.
		expect(await source.side("missing.png", "image")).toBeUndefined();
		expect(await source.side("../../etc/passwd.png", "image")).toBeUndefined();
		expect(await source.side("crate.obj", "material")).toBeUndefined();
		expect(reads).toEqual([
			"/art/crate.obj",
			"/art/crate.mtl",
			"/art/wood.png",
			"/art/missing.png",
			"/art/passwd.png",
		]);
	});

	it("stops reading side files at the viewer's limits", async () => {
		const big = new Uint8Array(MODEL3D_MAX_BYTES - 8);
		const files: Record<string, Uint8Array> = { "/art/hero.fbx": big, "/art/a.png": new Uint8Array(16) };
		for (let index = 0; index < MODEL3D_MAX_SIBLINGS + 4; index++) files[`/art/t${index}.png`] = new Uint8Array(1);
		installFiles(files);
		const heavy = await loadModel("/art/hero.fbx", "fbx", undefined);
		// Over the byte limit with the model itself: the picture is skipped, not the model.
		expect(await heavy.side("a.png", "image")).toBeUndefined();

		installFiles({ ...files, "/art/hero.fbx": new Uint8Array(4) });
		const many = await loadModel("/art/hero.fbx", "fbx", undefined);
		const got = [];
		for (let index = 0; index < MODEL3D_MAX_SIBLINGS + 4; index++)
			got.push(await many.side(`t${index}.png`, "image"));
		expect(got.filter(Boolean)).toHaveLength(MODEL3D_MAX_SIBLINGS);
	});
});
