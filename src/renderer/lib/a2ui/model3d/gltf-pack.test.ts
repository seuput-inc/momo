/**
 * Packing a glTF model for the viewer: a model reaches three's loader as one binary glTF that names no `uri`, its side
 * files come only from the model's own folder, and what the page cannot draw is refused before any side file is read.
 */

import { MeshoptEncoder } from "meshoptimizer/encoder";
import { describe, expect, it } from "vitest";
import { parseModel } from "./formats";
import { packModel, readGlb } from "./gltf-pack";
import { MODEL3D_MAX_SIBLINGS, ModelError, siblingPath } from "./model-files";

const text = (value: unknown) => new TextEncoder().encode(typeof value === "string" ? value : JSON.stringify(value));
const align4 = (length: number) => Math.ceil(length / 4) * 4;

/** A binary glTF as a writer makes one: header, JSON chunk, and a BIN chunk when it has bytes. */
function glb(json: unknown, bin?: Uint8Array, version = 2): Uint8Array {
	const body = text(json);
	const jsonLength = align4(body.length);
	const binLength = bin ? align4(bin.length) : 0;
	const total = 20 + jsonLength + (bin ? 8 + binLength : 0);
	const out = new Uint8Array(total).fill(0x20, 20, 20 + jsonLength);
	const view = new DataView(out.buffer);
	view.setUint32(0, 0x46546c67, true);
	view.setUint32(4, version, true);
	view.setUint32(8, total, true);
	view.setUint32(12, jsonLength, true);
	view.setUint32(16, 0x4e4f534a, true);
	out.set(body, 20);
	if (bin) {
		view.setUint32(20 + jsonLength, binLength, true);
		view.setUint32(24 + jsonLength, 0x004e4942, true);
		out.set(bin, 28 + jsonLength);
	}
	return out;
}

/** The reason a pack or a read was refused, or undefined when it was not. */
async function refusal(run: () => unknown): Promise<string | undefined> {
	try {
		await run();
		return undefined;
	} catch (error) {
		return error instanceof ModelError ? error.reason : `not a ModelError: ${String(error)}`;
	}
}

const noRead = async (path: string): Promise<Uint8Array> => {
	throw new Error(`read ${path}`);
};

const ASSET = { asset: { version: "2.0" } };
const PNG = Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 9, 9);

describe("a binary glTF", () => {
	it("is read as its JSON and BIN chunks, and refused when it is not one", async () => {
		const { json, bin } = readGlb(glb(ASSET, Uint8Array.of(1, 2, 3, 4, 5)));
		expect(json).toEqual(ASSET);
		expect([...(bin ?? []).slice(0, 5)]).toEqual([1, 2, 3, 4, 5]);

		expect(await refusal(() => readGlb(new Uint8Array(64)))).toBe("invalid");
		expect(await refusal(() => readGlb(text("glTF")))).toBe("invalid");
		expect(await refusal(() => readGlb(glb(ASSET, undefined, 1)))).toBe("unsupported");
		// A file cut short of the length its header states, and a JSON chunk that is not JSON.
		expect(await refusal(() => readGlb(glb(ASSET, PNG).subarray(0, 40)))).toBe("invalid");
		expect(await refusal(() => readGlb(glb("{not json")))).toBe("invalid");
		// The loader would use the last JSON chunk in place of the one we checked.
		const first = glb(ASSET);
		const duplicate = Uint8Array.of(...first, ...first.subarray(12));
		new DataView(duplicate.buffer).setUint32(8, duplicate.length, true);
		expect(await refusal(() => readGlb(duplicate))).toBe("invalid");
	});

	it("goes to the loader as its own bytes when it names nothing to fetch", async () => {
		const model = { ...ASSET, buffers: [{ byteLength: 5 }], bufferViews: [{ buffer: 0, byteLength: 5 }] };
		const file = glb(model, Uint8Array.of(1, 2, 3, 4, 5));
		expect((await packModel("glb", file, "/models/robot.glb", noRead)).bytes).toBe(file.buffer);

		// A view into a larger buffer (a page's fetched file) is copied, so the loader never sees its neighbours.
		const wide = new Uint8Array(file.length + 16);
		wide.set(file, 8);
		const packed = await packModel("glb", wide.subarray(8, 8 + file.length), "/models/robot.glb", noRead);
		expect(packed.bytes).not.toBe(wide.buffer);
		expect([...new Uint8Array(packed.bytes)]).toEqual([...file]);
	});
});

describe("a model's side files", () => {
	it("are named only by a relative path inside the model's folder, with a buffer's or a picture's suffix", () => {
		expect(siblingPath("/models/robot.gltf", "robot.bin", "buffer")).toBe("/models/robot.bin");
		expect(siblingPath("/models/robot.gltf", "textures/wood%20grain.PNG", "image")).toBe(
			"/models/textures/wood grain.PNG",
		);
		expect(siblingPath("C:\\models\\robot.gltf", "textures/wood.jpg", "image")).toBe(
			"C:\\models\\textures\\wood.jpg",
		);
		expect(siblingPath("C:/models/robot.gltf", "wood.webp", "image")).toBe("C:/models/wood.webp");
		// A model named by a path inside the tab's folder keeps its side files there too.
		expect(siblingPath("robot.gltf", "robot.bin", "buffer")).toBe("robot.bin");
		expect(siblingPath("out/robot.gltf", "robot.bin", "buffer")).toBe("out/robot.bin");

		const refused: [string, "buffer" | "image"][] = [
			["", "buffer"],
			["../secret.bin", "buffer"],
			["textures/../../secret.bin", "buffer"],
			["./robot.bin", "buffer"],
			["textures//wood.png", "image"],
			["/etc/secret.bin", "buffer"],
			["//example.com/robot.bin", "buffer"],
			["https://example.com/robot.bin", "buffer"],
			["file:///etc/secret.bin", "buffer"],
			["C:%5Csecret.bin", "buffer"],
			["robot.bin?download=1", "buffer"],
			["robot.bin#part", "buffer"],
			["a\\secret.bin", "buffer"],
			// What decoding uncovers is refused like the plain spelling.
			["..%2Fsecret.bin", "buffer"],
			["a%5C..%5Csecret.bin", "buffer"],
			["%2Fetc%2Fsecret.bin", "buffer"],
			["robot%00.bin", "buffer"],
			["%E0%A4%A.bin", "buffer"],
			// A buffer is a `.bin` and an image a picture, whatever the model says they are.
			["notes.txt", "buffer"],
			["wood.png", "buffer"],
			["robot.bin", "image"],
			["id_rsa", "image"],
			["wood.svg", "image"],
		];
		for (const [uri, kind] of refused) expect(siblingPath("/models/robot.gltf", uri, kind), uri).toBeUndefined();
	});

	it("join the model in one binary glTF that names no uri", async () => {
		const mesh = Uint8Array.of(1, 2, 3, 4, 5, 6);
		const model = {
			...ASSET,
			buffers: [
				{ uri: "robot.bin", byteLength: 6 },
				{ uri: "data:application/octet-stream;base64,BwgJ", byteLength: 3 },
			],
			bufferViews: [
				{ buffer: 0, byteOffset: 2, byteLength: 4, target: 34962 },
				{ buffer: 1, byteLength: 3 },
			],
			images: [
				{ uri: "textures/skin.png", name: "skin" },
				{ bufferView: 1, mimeType: "image/png" },
			],
		};
		const reads: string[] = [];
		const packed = await packModel("gltf", text(model), "/models/robot.gltf", async path => {
			reads.push(path);
			return path.endsWith(".bin") ? mesh : PNG;
		});
		expect(reads).toEqual(["/models/robot.bin", "/models/textures/skin.png"]);

		const { json, bin } = readGlb(new Uint8Array(packed.bytes));
		expect(JSON.stringify(json)).not.toContain('"uri"');
		expect(json.buffers).toEqual([{ byteLength: 24 }]);
		// Each view moved by its buffer's place in the one chunk; the picture got a view of its own.
		expect(json.bufferViews).toEqual([
			{ buffer: 0, byteOffset: 2, byteLength: 4, target: 34962 },
			{ buffer: 0, byteOffset: 8, byteLength: 3 },
			{ buffer: 0, byteOffset: 12, byteLength: 10 },
		]);
		expect(json.images).toEqual([
			{ name: "skin", bufferView: 2, mimeType: "image/png" },
			{ bufferView: 1, mimeType: "image/png" },
		]);
		expect([...(bin ?? []).slice(2, 6)]).toEqual([3, 4, 5, 6]);
		expect([...(bin ?? []).slice(8, 11)]).toEqual([7, 8, 9]);
		expect([...(bin ?? []).slice(12, 22)]).toEqual([...PNG]);
	});

	it("are never read from outside the folder, from the network, or as another kind of file", async () => {
		const reads: string[] = [];
		const read = async (path: string) => {
			reads.push(path);
			return text("plain text, not a picture");
		};
		const pack = (model: object) => refusal(() => packModel("gltf", text({ ...ASSET, ...model }), "/m/a.gltf", read));
		expect(await pack({ buffers: [{ uri: "../secret.bin", byteLength: 4 }] })).toBe("invalid");
		expect(await pack({ buffers: [{ uri: "https://example.com/a.bin", byteLength: 4 }] })).toBe("invalid");
		expect(await pack({ buffers: [{ uri: "notes.txt", byteLength: 4 }] })).toBe("invalid");
		expect(await pack({ images: [{ uri: "https://example.com/a.png" }] })).toBe("invalid");
		expect(await pack({ images: [{ uri: "data:image/png;base64,***" }] })).toBe("invalid");
		expect(await pack({ images: [{ uri: 7 }] })).toBe("invalid");
		expect(reads).toEqual([]);
		// A side file with a picture's name is still checked by its bytes.
		expect(await pack({ images: [{ uri: "skin.png" }] })).toBe("invalid");
		expect(reads).toEqual(["/m/skin.png"]);
		// A binary glTF's own URIs go through the same rule.
		const binary = glb({ ...ASSET, buffers: [{ byteLength: 1 }], images: [{ uri: "//example.com/a.png" }] }, PNG);
		expect(await refusal(() => packModel("glb", binary, "/m/a.glb", read))).toBe("invalid");
		expect(reads).toEqual(["/m/skin.png"]);
	});
});

describe("a model the page cannot draw", () => {
	const pack = (model: unknown, format: "glb" | "gltf" = "gltf") =>
		refusal(() => packModel(format, format === "glb" ? glb(model) : text(model), "/m/a.gltf", noRead));

	it("is refused by its version, its decoders and its shape before any side file is read", async () => {
		expect(await pack({})).toBe("invalid");
		expect(await pack([ASSET])).toBe("invalid");
		expect(await pack("{")).toBe("invalid");
		expect(await pack({ asset: { version: "1.0" } })).toBe("unsupported");
		expect(await pack({ asset: { version: "3.0" } })).toBe("unsupported");
		// Draco and KTX2 require decoders the viewer does not ship.
		expect(await pack({ ...ASSET, extensionsUsed: ["KHR_draco_mesh_compression"] })).toBe("unsupported");
		expect(await pack({ ...ASSET, extensionsRequired: ["KHR_meshopt_compression"] })).toBe("unsupported");
		expect(await pack({ ...ASSET, extensionsRequired: ["KHR_texture_basisu"] }, "glb")).toBe("unsupported");
		// An extension the loader knows, or one it can ignore, is not a reason.
		expect(await pack({ ...ASSET, extensionsUsed: ["KHR_materials_unlit", "KHR_texture_basisu"] })).toBeUndefined();

		expect(await pack({ ...ASSET, buffers: "robot.bin" })).toBe("invalid");
		expect(await pack({ ...ASSET, buffers: [null] })).toBe("invalid");
		expect(await pack({ ...ASSET, buffers: [{ byteLength: 4 }] })).toBe("invalid");
		expect(await pack({ ...ASSET, buffers: [{ byteLength: 4 }, { byteLength: 4 }] }, "glb")).toBe("invalid");
		const inline = { uri: "data:application/octet-stream;base64,BwgJ", byteLength: 3 };
		const views = (view: object) => pack({ ...ASSET, buffers: [inline], bufferViews: [view] });
		expect(await views({ buffer: 0, byteLength: 3 })).toBeUndefined();
		expect(await views({ buffer: 0, byteOffset: 1, byteLength: 3 })).toBe("invalid");
		expect(await views({ buffer: 1, byteLength: 1 })).toBe("invalid");
		expect(await views({ buffer: 0, byteLength: -1 })).toBe("invalid");
		expect(await views({ buffer: 0 })).toBe("invalid");
		const many = Array.from({ length: MODEL3D_MAX_SIBLINGS + 1 }, (_, index) => ({ uri: `part${index}.bin` }));
		expect(await pack({ ...ASSET, buffers: many })).toBe("unsupported");
	});

	it("is refused as too large by its own size or with its side files", async () => {
		const limit = 1024;
		const over = new Uint8Array(limit + 1);
		const first = await packModel("glb", over, "/m/a.glb", noRead, limit).catch((error: unknown) => error);
		expect(first).toMatchObject({ reason: "tooLarge", size: limit + 1 });

		const model = text({ ...ASSET, buffers: [{ uri: "a.bin", byteLength: 1 }] });
		const second = await packModel("gltf", model, "/m/a.gltf", async () => new Uint8Array(limit), limit).catch(
			(error: unknown) => error,
		);
		expect(second).toMatchObject({ reason: "tooLarge", size: limit + model.byteLength });
	});
});

describe("EXT_meshopt_compression", () => {
	const ext = "EXT_meshopt_compression";
	const points = new Float32Array([0, 0, 0, 1, 0, 0, 0, 1, 0]);
	async function triangle() {
		await MeshoptEncoder.ready;
		const compressed = MeshoptEncoder.encodeGltfBuffer(new Uint8Array(points.buffer), 3, 12, "ATTRIBUTES");
		const source = {
			buffer: 0,
			byteOffset: 0,
			byteLength: compressed.byteLength,
			byteStride: 12,
			count: 3,
			mode: "ATTRIBUTES",
		};
		const fallback = { byteLength: 36, extensions: { [ext]: { fallback: true } } };
		const view = { buffer: 1, byteLength: 36, extensions: { [ext]: source } };
		const model = {
			...ASSET,
			extensionsUsed: [ext],
			extensionsRequired: [ext],
			buffers: [{ byteLength: compressed.byteLength }, fallback],
			bufferViews: [view],
			accessors: [{ bufferView: 0, componentType: 5126, count: 3, type: "VEC3", min: [0, 0, 0], max: [1, 1, 0] }],
			meshes: [{ primitives: [{ attributes: { POSITION: 0 } }] }],
			nodes: [{ mesh: 0 }],
			scenes: [{ nodes: [0] }],
			scene: 0,
		};
		return { compressed, model, view, source, fallback };
	}
	async function checkTriangle(packed: Awaited<ReturnType<typeof packModel>>) {
		const { root } = await parseModel({
			format: "glb",
			...packed,
			name: "triangle.glb",
			side: async () => undefined,
		});
		const mesh = root.children[0];
		expect(mesh).toMatchObject({ isMesh: true });
		expect(mesh && "geometry" in mesh && mesh.geometry).toMatchObject({
			attributes: { position: { array: points } },
		});
	}

	it("passes a GLB with a URI-less fallback through unchanged and decodes its vertex data", async () => {
		const { model, compressed } = await triangle();
		const file = glb(model, compressed);
		const packed = await packModel("glb", file, "/m/a.glb", noRead);
		expect(packed.bytes).toBe(file.buffer);
		await checkTriangle(packed);
	});

	it("rebases the compressed source independently from the fallback when packing external buffers", async () => {
		const { model, compressed, view, source, fallback } = await triangle();
		view.buffer = 2;
		source.buffer = 1;
		source.byteOffset = 4;
		const buffers = [
			{ uri: "pad.bin", byteLength: 3 },
			{ uri: "mesh.bin", byteLength: 4 + compressed.length },
			fallback,
		];
		const packed = await packModel("gltf", text({ ...model, buffers }), "/m/a.gltf", async path =>
			path === "/m/pad.bin" ? new Uint8Array(3) : Uint8Array.of(0, 0, 0, 0, ...compressed),
		);
		expect(readGlb(new Uint8Array(packed.bytes)).json.bufferViews).toMatchObject([
			{ buffer: 1, extensions: { [ext]: { buffer: 0, byteOffset: 8 } } },
		]);
		await checkTriangle(packed);
	});

	it("rejects a missing source, an ordinary view of the placeholder and unbounded decoder output", async () => {
		const { model, compressed, view, source, fallback } = await triangle();
		const pack = () => packModel("glb", glb(model, compressed), "/m/a.glb", noRead);
		source.mode = "TRIANGLES";
		await expect(pack()).rejects.toMatchObject({ reason: "invalid" });
		source.mode = "ATTRIBUTES";
		source.buffer = 1;
		await expect(pack()).rejects.toMatchObject({ reason: "invalid" });
		source.buffer = 0;
		source.byteLength++;
		await expect(pack()).rejects.toMatchObject({ reason: "invalid" });
		source.byteLength--;
		const mixed = { ...model, bufferViews: [view, { buffer: 1, byteLength: 36 }] };
		await expect(packModel("glb", glb(mixed, compressed), "/m/a.glb", noRead)).rejects.toMatchObject({
			reason: "invalid",
		});
		source.count = 100_000_000;
		fallback.byteLength = view.byteLength = source.count * 12;
		await expect(pack()).rejects.toMatchObject({ reason: "tooLarge" });
	});

	it("keeps an optional KHR view readable through its real fallback without enabling the decoder", async () => {
		const { model, source, compressed } = await triangle();
		const data = Uint8Array.of(...new Uint8Array(points.buffer), ...compressed);
		source.byteOffset = points.byteLength;
		const fallback = {
			...model,
			extensionsRequired: [],
			extensionsUsed: ["KHR_meshopt_compression"],
			buffers: [{ byteLength: data.length }],
			bufferViews: [{ buffer: 0, byteLength: 36, extensions: { KHR_meshopt_compression: source } }],
		};
		const packed = await packModel("glb", glb(fallback, data), "/m/a.glb", noRead);
		expect(packed.meshopt).toBe(false);
		await checkTriangle(packed);
	});

	it("rebases an optional KHR source in the second external buffer before Three resolves it", async () => {
		const { model, source, compressed } = await triangle();
		const khr = "KHR_meshopt_compression";
		const data = Uint8Array.of(0, 0, 0, 0, ...compressed);
		const input = {
			...model,
			extensionsRequired: [],
			extensionsUsed: [khr],
			buffers: [
				{ uri: "points.bin", byteLength: points.byteLength },
				{ uri: "compressed.bin", byteLength: data.length },
			],
			bufferViews: [
				{
					buffer: 0,
					byteLength: points.byteLength,
					extensions: { [khr]: { ...source, buffer: 1, byteOffset: 4 } },
				},
			],
		};
		const packed = await packModel("gltf", text(input), "/m/a.gltf", async path =>
			path === "/m/points.bin" ? new Uint8Array(points.buffer) : data,
		);
		expect(packed.meshopt).toBe(false);
		await checkTriangle(packed);
		expect(readGlb(new Uint8Array(packed.bytes)).json.bufferViews).toMatchObject([
			{ buffer: 0, byteOffset: 0, extensions: { [khr]: { buffer: 0, byteOffset: points.byteLength + 4 } } },
		]);
	});
});
