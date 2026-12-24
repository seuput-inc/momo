/**
 * A model file as three.js objects (docs/design/a2ui.md §2). Each format has its own loader, asked for only when a
 * model of that format is opened (`import()`), so a chat that shows a `.glb` never loads the FBX reader.
 *
 * No loader here may ask any address for anything: the page's CSP refuses the request (`connect-src 'self'`), and a
 * model an agent names must not make the page call out. So every loader parses memory (`parse`, never `load`), and
 * what a model names beside itself comes through the viewer's own file reads (load.ts):
 *
 * - glTF arrives packed into one binary (gltf-pack.ts); its pictures load as `<img>` elements, since the loader's
 *   default, ImageBitmapLoader, fetches the picture's `blob:` URL.
 * - OBJ: the material libraries it names (`mtllib`), else the `.mtl` that shares its name.
 * - OBJ materials and FBX ask their loading manager for a texture loader by the file's name: `SideTextures` answers
 *   every name with one that reads the file from the model's folder. A texture inside an FBX is drawn from memory.
 * - COLLADA builds its own texture loader, which only asks the manager where a name points: the pictures the document
 *   names are read first and the manager points at those, and at one blank pixel for any other name.
 * - A texture the folder does not hold, or one this page cannot decode (TGA, DDS, PSD, TIFF), is taken off its
 *   material, so the model shows its plain colour instead of black.
 */

import {
	type AnimationClip,
	type BufferGeometry,
	Loader,
	LoadingManager,
	type Material,
	Mesh,
	MeshStandardMaterial,
	type Object3D,
	Points,
	PointsMaterial,
	Texture,
	TextureLoader,
} from "three";
import type { ModelSource, SideReader } from "./load";
import { colladaImages, imageMime, ModelError, materialLibraries } from "./model-files";

export interface ParsedModel {
	root: Object3D;
	animations: AnimationClip[];
	/** How many metres one unit of the model is, where the format or the file says: glTF and COLLADA are in metres. */
	metres: number | undefined;
}

/** One see-through pixel: what a name the folder does not hold points at, so no loader asks any address for it. */
const BLANK = "data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==";
/** The colour of a model that brings none (STL, PLY without vertex colours). */
const PLAIN_COLOR = 0xb9bdc4;
/** A point cloud's points against the cloud's radius. */
const POINT_SIZE = 1 / 160;

const inMemory = (url: string) => /^(?:blob|data):/i.test(url);

/** A texture loader for the names a model gives: the picture arrives from the model's folder a moment later. */
class SideTextureLoader extends Loader<Texture> {
	constructor(
		private readonly textures: SideTextures,
		manager: LoadingManager,
	) {
		super(manager);
	}

	override load(
		url: string,
		onLoad?: (texture: Texture) => void,
		_onProgress?: (event: ProgressEvent) => void,
		onError?: (error: unknown) => void,
	): Texture {
		const texture = new Texture();
		this.textures.expect(
			this.textures.picture(url).then(image => {
				if (!image) return onError?.(new Error(`No picture: ${url}`));
				texture.image = image;
				texture.needsUpdate = true;
				onLoad?.(texture);
			}),
		);
		return texture;
	}
}

/** The textures one model names beside itself, and the loading manager that hands them to its loader. */
class SideTextures {
	readonly manager = new LoadingManager();
	private readonly jobs: Promise<void>[] = [];
	private readonly urls = new Set<string>();
	/** COLLADA's names, each pointing at the picture read for it. */
	private readonly known = new Map<string, string>();
	private loading: Promise<void> = Promise.resolve();

	constructor(private readonly side: SideReader) {
		this.manager.addHandler(/[\s\S]*/, new SideTextureLoader(this, this.manager));
		this.manager.setURLModifier(url => (inMemory(url) ? url : (this.known.get(url) ?? BLANK)));
		// A loader's own `<img>` loads (COLLADA) count on the manager: they are over when it says so.
		let finish: (() => void) | undefined;
		this.manager.onStart = () => {
			this.loading = new Promise(resolve => {
				finish = resolve;
			});
		};
		this.manager.onLoad = () => finish?.();
	}

	expect(job: Promise<void>): void {
		this.jobs.push(job);
	}

	/** The picture a name stands for, decoded: a file beside the model, or what the model itself carries. */
	async picture(reference: string): Promise<HTMLImageElement | undefined> {
		const url = inMemory(reference) ? reference : await this.read(reference);
		if (!url) return undefined;
		if (url.startsWith("blob:")) this.urls.add(url);
		const image = document.createElement("img");
		image.src = url;
		try {
			await image.decode();
			return image;
		} catch {
			return undefined;
		}
	}

	/** Reads the pictures COLLADA names before its loader asks where they are. */
	async preload(references: readonly string[]): Promise<void> {
		for (const reference of references) {
			const url = await this.read(reference);
			if (url) this.known.set(reference, url);
		}
	}

	/** Resolves once every texture asked for so far has arrived or failed. */
	async settled(): Promise<void> {
		await Promise.allSettled(this.jobs);
		await this.loading;
	}

	/** The pictures are decoded by now: their `blob:` URLs, an FBX's own included, give their bytes back. */
	close(): void {
		for (const url of this.urls) URL.revokeObjectURL(url);
		this.urls.clear();
	}

	private async read(reference: string): Promise<string | undefined> {
		const bytes = await this.side(reference, "image");
		const type = bytes && imageMime(bytes);
		if (!bytes || !type) return undefined;
		const url = URL.createObjectURL(new Blob([bytes as Uint8Array<ArrayBuffer>], { type }));
		this.urls.add(url);
		return url;
	}
}

function materialsOf(object: Object3D): Material[] {
	const { material } = object as Partial<Mesh>;
	return Array.isArray(material) ? material : material ? [material] : [];
}

/** Takes every texture that has no picture off its material: three draws such a map as black. */
function dropEmptyTextures(root: Object3D): void {
	root.traverse(object => {
		for (const material of materialsOf(object)) {
			const slots = material as unknown as Record<string, unknown>;
			for (const [key, value] of Object.entries(slots)) {
				if (!(value instanceof Texture)) continue;
				const image: unknown = value.image;
				const blank = image instanceof HTMLImageElement && (image.src === BLANK || image.naturalWidth === 0);
				if (image && !blank) continue;
				slots[key] = null;
				value.dispose();
				material.needsUpdate = true;
			}
		}
	});
}

const text = (bytes: ArrayBuffer | Uint8Array) => new TextDecoder().decode(bytes);

/** Whether every point says which way it faces: many exporters write `facet normal 0 0 0`, which would draw black. */
function facesLight(geometry: BufferGeometry): boolean {
	const normal = geometry.getAttribute("normal");
	if (!normal) return false;
	for (let at = 0; at < normal.count; at++)
		if (!(Math.hypot(normal.getX(at), normal.getY(at), normal.getZ(at)) > 0)) return false;
	return true;
}

/** A bare surface (STL, PLY) as a mesh under the studio light, in its own vertex colours when it has them. */
function solid(geometry: BufferGeometry): Mesh {
	if (!facesLight(geometry)) {
		geometry.deleteAttribute("normal");
		geometry.computeVertexNormals();
	}
	const colored = geometry.hasAttribute("color");
	return new Mesh(
		geometry,
		new MeshStandardMaterial({
			color: colored ? 0xffffff : PLAIN_COLOR,
			metalness: 0,
			roughness: 0.62,
			vertexColors: colored,
		}),
	);
}

/** A PLY with no faces is a point cloud. */
function cloud(geometry: BufferGeometry): Points {
	geometry.computeBoundingSphere();
	const colored = geometry.hasAttribute("color");
	return new Points(
		geometry,
		new PointsMaterial({
			color: colored ? 0xffffff : PLAIN_COLOR,
			size: (geometry.boundingSphere?.radius || 1) * POINT_SIZE,
			vertexColors: colored,
		}),
	);
}

async function parseGltf(source: ModelSource): Promise<ParsedModel> {
	const { GLTFLoader } = await import("three/addons/loaders/GLTFLoader.js");
	const loader = new GLTFLoader();
	// Use the bundled decoder in this realm. Its async entry point waits on
	// the embedded WASM module without a worker pool or another file request.
	if (source.meshopt) {
		try {
			const { MeshoptDecoder } = await import("three/addons/libs/meshopt_decoder.module.js");
			if (!MeshoptDecoder.supported) throw new ModelError("unsupported");
			await MeshoptDecoder.ready;
			loader.setMeshoptDecoder(MeshoptDecoder);
		} catch {
			throw new ModelError("unsupported");
		}
	}
	loader.register(parser => {
		parser.textureLoader = new TextureLoader(parser.options.manager);
		return { name: "MOMO_image_elements" };
	});
	const gltf = await loader.parseAsync(source.bytes, "");
	return { root: gltf.scene, animations: gltf.animations, metres: 1 };
}

async function parseObj(source: ModelSource, textures: SideTextures): Promise<ParsedModel> {
	const { OBJLoader } = await import("three/addons/loaders/OBJLoader.js");
	const obj = text(source.bytes);
	// The libraries the model names (one line may name several), then the one that shares the model's name.
	const named = materialLibraries(obj).flatMap(name => [name, ...name.split(/\s+/)]);
	let libraries = "";
	for (const name of new Set([...named, source.name.replace(/\.[^.]*$/, ".mtl")])) {
		const bytes = await source.side(name, "material");
		if (bytes) libraries += `${text(bytes)}\n`;
	}
	const loader = new OBJLoader(textures.manager);
	if (libraries) {
		const { MTLLoader } = await import("three/addons/loaders/MTLLoader.js");
		// Not preloaded: only the materials the model uses are made, so only their textures are read.
		loader.setMaterials(new MTLLoader(textures.manager).parse(libraries, ""));
	}
	return { root: loader.parse(obj), animations: [], metres: undefined };
}

async function parseFbx(source: ModelSource, textures: SideTextures): Promise<ParsedModel> {
	const { FBXLoader } = await import("three/addons/loaders/FBXLoader.js");
	const root = new FBXLoader(textures.manager).parse(source.bytes, "");
	// The file says how many centimetres its unit is; the loader leaves the model in that unit.
	const factor: unknown = root.userData.unitScaleFactor;
	const metres = typeof factor === "number" && factor > 0 ? factor / 100 : undefined;
	return { root, animations: root.animations, metres };
}

async function parseStl(source: ModelSource): Promise<ParsedModel> {
	const { STLLoader } = await import("three/addons/loaders/STLLoader.js");
	return { root: solid(new STLLoader().parse(source.bytes)), animations: [], metres: undefined };
}

async function parsePly(source: ModelSource): Promise<ParsedModel> {
	const { PLYLoader } = await import("three/addons/loaders/PLYLoader.js");
	const geometry = new PLYLoader().parse(source.bytes);
	return { root: geometry.index ? solid(geometry) : cloud(geometry), animations: [], metres: undefined };
}

async function parseDae(source: ModelSource, textures: SideTextures): Promise<ParsedModel> {
	const { ColladaLoader } = await import("three/addons/loaders/ColladaLoader.js");
	const xml = text(source.bytes);
	await textures.preload(colladaImages(xml));
	const collada = new ColladaLoader(textures.manager).parse(xml, "");
	if (!collada) throw new ModelError("invalid");
	// The loader scales the scene by the document's unit, so it is in metres.
	return { root: collada.scene, animations: collada.scene.animations, metres: 1 };
}

function parseAs(source: ModelSource, textures: SideTextures): Promise<ParsedModel> {
	switch (source.format) {
		case "glb":
		case "gltf":
			return parseGltf(source);
		case "obj":
			return parseObj(source, textures);
		case "fbx":
			return parseFbx(source, textures);
		case "stl":
			return parseStl(source);
		case "ply":
			return parsePly(source);
		case "dae":
			return parseDae(source, textures);
	}
}

/**
 * Parses a model the viewer read (`loadModel`). Throws `ModelError`: `invalid`, or `unsupported` for a version of its
 * format no loader reads.
 */
export async function parseModel(source: ModelSource): Promise<ParsedModel> {
	const textures = new SideTextures(source.side);
	try {
		const parsed = await parseAs(source, textures);
		await textures.settled();
		dropEmptyTextures(parsed.root);
		return parsed;
	} catch (error) {
		if (error instanceof ModelError) throw error;
		const unsupported = error instanceof Error && /version not supported/i.test(error.message);
		throw new ModelError(unsupported ? "unsupported" : "invalid");
	} finally {
		textures.close();
	}
}
