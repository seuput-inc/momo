/**
 * What a model may read beside itself (docs/design/a2ui.md §4): a side file is a plain relative path inside the
 * model's folder with its kind's suffix; the names OBJ, FBX and COLLADA files give are tried as written and then as the
 * file of that name beside the model; and a model's side reads stop at the viewer's limits.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import type { ModelRangeReader } from "../../../../preload/tauri";
import { IPC_COMMANDS } from "../../../../shared/ipc-types";
import { WEB_HOST_CHANNELS } from "../../../../shared/web-host";
import { createWebOmp, type ShimEnv } from "../../../web/shim";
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
	vi.unstubAllGlobals();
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
	function installFiles(files: Record<string, Uint8Array>, sizes: Record<string, number> = {}) {
		const reads: string[] = [];
		Object.assign(globalThis, {
			omp: {
				fs: {
					stat: async (path: string) => {
						reads.push(path);
						return { ok: !!files[path], size: sizes[path] ?? files[path]?.byteLength };
					},
					readModelRange: async (path: string, offset: number, length: number) => {
						const file = files[path];
						return {
							ok: true,
							data: file.subarray(offset, offset + length),
							size: file.byteLength,
							truncated: offset + length < file.byteLength,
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

	it("names the model with every read of a side file, so its computer keeps it in the model's folder", async () => {
		const gltf = { asset: { version: "2.0" }, buffers: [{ uri: "mesh.bin", byteLength: 4 }] };
		installFiles({
			"/art/crate.obj": new Uint8Array(4),
			"/art/crate.mtl": new Uint8Array(4),
			"/art/robot.gltf": new TextEncoder().encode(JSON.stringify(gltf)),
			"/art/mesh.bin": new Uint8Array(4),
		});
		const { fs } = window.omp as unknown as { fs: ModelRangeReader };
		const read = vi.spyOn(fs, "readModelRange");
		await (await loadModel("/art/crate.obj", "obj", "tab")).side("crate.mtl", "material");
		await loadModel("/art/robot.gltf", "gltf", "tab");
		expect(read.mock.calls.map(([file, , , , model]) => [file, model])).toEqual([
			["/art/crate.obj", undefined],
			["/art/crate.mtl", "/art/crate.obj"],
			["/art/robot.gltf", undefined],
			["/art/mesh.bin", "/art/robot.gltf"],
		]);
	});

	it("passes that model to the computer from a web page", async () => {
		const invoke = vi.fn(async () => ({ ok: true, blobUrl: "/blob/a", size: 1, truncated: false }));
		const transport = { invoke, send: vi.fn() };
		const { api } = createWebOmp({ transport, fetch: async () => new Response("x") } as unknown as ShimEnv);
		const { fs } = api as unknown as { fs: ModelRangeReader };
		await fs.readModelRange("/art/mesh.bin", 0, 1, "tab", "/art/robot.gltf");
		expect(invoke).toHaveBeenCalledExactlyOnceWith(IPC_COMMANDS.FS_READ_BINARY, {
			path: "/art/mesh.bin",
			tabId: "tab",
			modelRange: { offset: 0, length: 1, model: "/art/robot.gltf" },
		});
	});

	it("stops reading side files at the viewer's limits", async () => {
		const big = new Uint8Array(16);
		const files: Record<string, Uint8Array> = { "/art/hero.fbx": big, "/art/a.png": new Uint8Array(1) };
		for (let index = 0; index < MODEL3D_MAX_SIBLINGS + 4; index++) files[`/art/t${index}.png`] = new Uint8Array(1);
		installFiles(files, { "/art/a.png": MODEL3D_MAX_BYTES - 8 });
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

describe("Model3D binary ranges", () => {
	it("checks the web limit first and releases each authenticated blob after copying it", async () => {
		vi.stubGlobal("document", { documentElement: { dataset: { platform: "web" } } });
		const path = "model.ply";
		const tabId = "paired";
		const blobUrl = "/blob/part";
		let size = 64 * 1024 * 1024 + 1;
		const invoke = vi.fn(async (channel: string) =>
			channel === IPC_COMMANDS.FS_STAT ? { ok: true, size } : { ok: true, blobUrl, size, truncated: false },
		);
		const send = vi.fn();
		const fetch = vi.fn(async () => new Response("ply"));
		const { api } = createWebOmp({ transport: { invoke, send }, fetch } as unknown as ShimEnv);
		vi.stubGlobal("omp", api);
		await expect(loadModel(path, "ply", tabId)).rejects.toMatchObject({ reason: "tooLarge" });
		expect(invoke).toHaveBeenCalledExactlyOnceWith(IPC_COMMANDS.FS_STAT, { path, tabId });
		expect(fetch).not.toHaveBeenCalled();
		size = 3;
		const model = await loadModel(path, "ply", tabId);
		expect(new TextDecoder().decode(model.bytes)).toBe("ply");
		expect(invoke).toHaveBeenLastCalledWith(IPC_COMMANDS.FS_READ_BINARY, {
			path,
			tabId,
			modelRange: { offset: 0, length: size },
		});
		expect(fetch).toHaveBeenCalledExactlyOnceWith(blobUrl, { credentials: "same-origin" });
		expect(send).toHaveBeenCalledExactlyOnceWith(WEB_HOST_CHANNELS.BLOB_RELEASE, blobUrl);
	});

	it("reads a 64 MiB GLB from its tab in order with no whole-file IPC", async () => {
		const size = 64 * 1024 * 1024;
		const header = new Uint8Array(48).fill(32);
		const words = new Uint32Array(header.buffer);
		words.set([0x46546c67, 2, size, 28, 0x4e4f534a]);
		header.set(new TextEncoder().encode('{"asset":{"version":"2.0"}}'), 20);
		const offsets: number[] = [];
		Object.assign(globalThis, {
			omp: {
				fs: {
					stat: async () => ({ ok: true, size }),
					readModelRange: async (path: string, offset: number, length: number, tabId: string) => {
						expect([path, tabId]).toEqual(["model.glb", "remote"]);
						expect(length).toBeLessThanOrEqual(8 * 1024 * 1024);
						offsets.push(offset);
						const data = new Uint8Array(length);
						if (offset === 0) {
							data.set(header);
							new Uint32Array(data.buffer, 48, 2).set([size - 56, 0x004e4942]);
						}
						data[length - 1] = 7;
						return { ok: true, data, size, truncated: offset + length < size };
					},
				},
			},
		});
		const source = await loadModel("model.glb", "glb", "remote");
		expect(offsets.length).toBeGreaterThan(1);
		expect(source.bytes.byteLength).toBe(size);
		expect(new Uint8Array(source.bytes).at(-1)).toBe(7);
	});
	it("rejects an oversize file from stat before requesting even one byte", async () => {
		const size = MODEL3D_MAX_BYTES + 1;
		const reads: string[] = [];
		const read = async (path: string) => {
			reads.push(path);
			return { ok: true, size, truncated: true };
		};
		Object.assign(globalThis, {
			omp: { fs: { stat: async () => ({ ok: true, size }), readBinary: read, readModelRange: read } },
		});
		await expect(loadModel("large.glb", "glb", undefined)).rejects.toMatchObject({ reason: "tooLarge", size });
		expect(reads).toEqual([]);
	});
});

it("abandons a changed file or cancelled viewer before reading the next range", async () => {
	for (const aborted of [true, false]) {
		const controller = new AbortController();
		const size = 16 * 1024 * 1024;
		let calls = 0;
		Object.assign(globalThis, {
			omp: {
				fs: {
					stat: async () => ({ ok: true, size }),
					readModelRange: async (_file: string, _offset: number, length: number) => {
						calls++;
						if (aborted) controller.abort();
						return { ok: true, size: aborted ? size : size + 1, data: new Uint8Array(length), truncated: true };
					},
				},
			},
		});
		await expect(loadModel("changed.glb", "glb", "tab", controller.signal)).rejects.toBeDefined();
		expect(calls).toBe(1);
	}
});
