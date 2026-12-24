/**
 * The 3D stage of one `Model3D` (docs/design/a2ui.md §2): a model under studio light, turned and zoomed with
 * OrbitControls, with what looking an asset over needs: views, shadings, helpers, its clips and its measures.
 * three.js lives only in this chunk and formats.ts, loaded when a viewer first mounts.
 *
 * - It draws on demand: a frame follows a change (the camera moved, a toggle), and frames run on only while the
 *   model turns by itself or an animation plays, and never while the viewer is off screen.
 * - The wheel zooms only once the person pressed the model (or holds Ctrl/⌘, a trackpad pinch), so scrolling the chat
 *   past a viewer scrolls the chat. A vertical swipe on a touch screen scrolls too (`touch-action: pan-y`); a swipe
 *   that starts sideways turns the model, and two fingers zoom. A viewer that fills the window (`setImmersive`) has
 *   no chat to scroll: there the wheel and every swipe are the model's.
 * - A shading other than the model's own swaps each mesh's material for one made here (its base colour and texture
 *   alone, or its normals) and puts the model's back afterwards; the wire mesh is the model's own materials.
 * - Each stage makes its own canvas: `dispose` gives the WebGL context back at once, and a context once lost cannot
 *   draw for a later stage.
 */

import {
	type AnimationAction,
	type AnimationClip,
	AnimationMixer,
	AxesHelper,
	Bone,
	Box3,
	BoxHelper,
	DirectionalLight,
	DoubleSide,
	GridHelper,
	HemisphereLight,
	InstancedMesh,
	type Material,
	MathUtils,
	Mesh,
	MeshBasicMaterial,
	MeshNormalMaterial,
	type MeshStandardMaterial,
	NeutralToneMapping,
	type Object3D,
	PerspectiveCamera,
	PMREMGenerator,
	Scene,
	SkeletonHelper,
	type SkinnedMesh,
	Sphere,
	Texture,
	Vector3,
	WebGLRenderer,
	type WebGLRenderTarget,
} from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { RoomEnvironment } from "three/addons/environments/RoomEnvironment.js";
import type { Model3dRenderMode, Model3dView } from "../../../../../resources/gui-bridge/modes/a2ui-model3d-contracts";
import { type ParsedModel, parseModel } from "./formats";
import type { ModelSource } from "./load";
import { ModelError } from "./model-files";

/** What a model measures, for the viewer's readout. */
export interface ModelStats {
	triangles: number;
	vertices: number;
	meshes: number;
	materials: number;
	bones: number;
	/** The bounding box's width, height and depth, in the model's own unit. */
	size: readonly [number, number, number];
	/** How many metres that unit is, when the format or the file says. */
	metres: number | undefined;
}

/** One animation clip: its name in the file ("" when it has none) and its length in seconds. */
export interface StageClip {
	name: string;
	duration: number;
}

/** Small enough to retain while the frame has given back its WebGL context. */
export interface CameraPose {
	position: number[];
	target: number[];
	touched: boolean;
}

/** What a viewer's toolbar does to its stage. */
export interface Stage {
	/** The model's animation clips, in the file's order. */
	readonly clips: readonly StageClip[];
	readonly stats: ModelStats;
	/** Whether the model has bones to show. */
	readonly rigged: boolean;
	setRenderMode(mode: Model3dRenderMode): void;
	setGrid(on: boolean): void;
	setAxes(on: boolean): void;
	setBounds(on: boolean): void;
	setSkeleton(on: boolean): void;
	setAutoRotate(on: boolean): void;
	/** Puts the whole model in view from one side. */
	setView(view: Model3dView): void;
	/** The view the model opened in. */
	resetCamera(): void;
	cameraPose(): CameraPose;
	/** The viewer fills the window: the wheel and every swipe go to the model. */
	setImmersive(on: boolean): void;
	/** Plays the clip at `index` from where it stood, or from its start when another one played. */
	play(index: number): void;
	pause(): void;
	/** Shows the clip at `index` as it is `seconds` in, playing or not. */
	seek(index: number, seconds: number): void;
	/** How fast clips play: 1 is the model's own pace. */
	setSpeed(rate: number): void;
	/** The view as it is drawn now, as a PNG: over `fill` (a CSS colour), or see-through without one. */
	capture(fill: string | undefined): Promise<Blob | undefined>;
	dispose(): void;
}

export interface StageEvents {
	/** The person took the camera while the model turned by itself: it stops turning. */
	onTakeOver(): void;
	/** The WebGL context is gone (the browser keeps only so many): nothing is drawn any more. */
	onLost(): void;
	/** Where the playing clip stands, in seconds: a few times a second while it plays, and after a seek. */
	onTime(seconds: number): void;
}

const FIELD_OF_VIEW = 40;
/** Where the camera stands for each view, from the model: +Z is the model's front, as in glTF. */
const VIEW_DIRECTIONS: Record<Model3dView, Vector3> = {
	front: new Vector3(0, 0, 1),
	back: new Vector3(0, 0, -1),
	left: new Vector3(-1, 0, 0),
	right: new Vector3(1, 0, 0),
	// A hair off straight down, towards the front: the controls keep the camera's up, which that line has none of.
	top: new Vector3(0, 1, 0.0001).normalize(),
	// A three-quarter view from above.
	iso: new Vector3(1, 0.55, 1).normalize(),
};
/** The strip the viewer's bars lie over (Model3DViewer.tsx), in CSS pixels: the toolbar, then a clip's timeline. */
const BAR_STRIP = 52;
/** A low frame keeps this share of its height for the model at least. */
const BAR_STRIP_SHARE = 0.25;

/** Room around the model's bounding sphere in the frame. */
const FIT_MARGIN = 1.12;
const MAX_PIXEL_RATIO = 2;
/** The longest step one frame advances an animation: a frame after a pause does not jump. */
const MAX_STEP_SECONDS = 0.1;
/** How often a playing clip reports its time. */
const TIME_REPORT_MS = 80;
const GRID_COLOR = 0x888888;
const GRID_DIVISIONS = 20;
const BOUNDS_COLOR = 0xf5b83d;

function materialsOf(object: Object3D): Material[] {
	const { material } = object as Partial<Mesh>;
	return Array.isArray(material) ? material : material ? [material] : [];
}

/** Frees what one object holds on the GPU. */
function release(object: Object3D): void {
	const { geometry, skeleton } = object as Partial<SkinnedMesh>;
	geometry?.dispose();
	skeleton?.dispose();
	for (const material of materialsOf(object)) {
		for (const value of Object.values(material)) if (value instanceof Texture) value.dispose();
		material.dispose();
	}
}

/** Counts what the model is made of. A mesh drawn many times (instancing) counts each time. */
function measure(root: Object3D, box: Box3, metres: number | undefined): ModelStats {
	let triangles = 0;
	let vertices = 0;
	let meshes = 0;
	let bones = 0;
	const materials = new Set<Material>();
	root.traverse(object => {
		if (object instanceof Bone) bones++;
		const { geometry } = object as Partial<Mesh>;
		const count = geometry?.attributes.position?.count;
		if (!geometry || count === undefined) return;
		const copies = object instanceof InstancedMesh ? object.count : 1;
		vertices += count * copies;
		for (const material of materialsOf(object)) materials.add(material);
		// Lines and points have vertices and no faces.
		if (!(object instanceof Mesh)) return;
		meshes++;
		triangles += Math.floor((geometry.index?.count ?? count) / 3) * copies;
	});
	const size = box.getSize(new Vector3());
	return { triangles, vertices, meshes, materials: materials.size, bones, size: [size.x, size.y, size.z], metres };
}

export class ModelStage implements Stage {
	readonly clips: readonly StageClip[];
	readonly stats: ModelStats;
	readonly rigged: boolean;
	private readonly canvas: HTMLCanvasElement;
	private readonly renderer: WebGLRenderer;
	private readonly scene = new Scene();
	private readonly camera = new PerspectiveCamera(FIELD_OF_VIEW, 1, 0.1, 100);
	private readonly controls: OrbitControls;
	private readonly environment: WebGLRenderTarget;
	private readonly root: Object3D;
	private readonly grid: GridHelper;
	private readonly axes: AxesHelper;
	private readonly box: BoxHelper;
	private readonly skeleton: SkeletonHelper | undefined;
	private readonly mixer: AnimationMixer;
	private readonly animations: readonly AnimationClip[];
	private readonly bounds = new Sphere();
	/** Each mesh's own material, to put back after another shading. */
	private readonly own = new Map<Mesh, Material | Material[]>();
	private readonly unlit = new Map<Material, MeshBasicMaterial>();
	private readonly normals = new Map<boolean, MeshNormalMaterial>();
	private readonly resizeObserver: ResizeObserver | undefined;
	private readonly visibilityObserver: IntersectionObserver | undefined;
	private mode: Model3dRenderMode = "pbr";
	private action: AnimationAction | undefined;
	private selected = -1;
	private frame = 0;
	private lastFrameAt = 0;
	private lastTimeAt = 0;
	private visible = true;
	/** The person moved the camera: a resize keeps their view instead of framing the model again. */
	private touched = false;
	private framed = false;
	/** How much of the frame's foot the bars take. */
	private strip = 0;
	/** The person pressed the model, so the wheel zooms it until the pointer leaves. */
	private engaged = false;
	private immersive = false;
	private disposed = false;

	/** Throws `ModelError`: `webgl` when WebGL gives no context, `invalid` for a model with nothing to draw. */
	constructor(
		private readonly host: HTMLElement,
		model: ParsedModel,
		private readonly events: StageEvents,
		pose?: CameraPose,
	) {
		this.root = model.root;
		this.canvas = host.ownerDocument.createElement("canvas");
		this.canvas.className = "block size-full cursor-grab outline-none active:cursor-grabbing";
		this.canvas.setAttribute("aria-hidden", "true");
		try {
			this.renderer = new WebGLRenderer({ canvas: this.canvas, antialias: true, alpha: true });
		} catch {
			throw new ModelError("webgl");
		}
		this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, MAX_PIXEL_RATIO));
		this.renderer.toneMapping = NeutralToneMapping;

		// Studio light: a soft sky and ground, a key from the front right and a weaker fill from behind left; the room
		// map gives metal something to reflect.
		const pmrem = new PMREMGenerator(this.renderer);
		const room = new RoomEnvironment();
		this.environment = pmrem.fromScene(room, 0.04);
		room.dispose();
		pmrem.dispose();
		this.scene.environment = this.environment.texture;
		this.scene.environmentIntensity = 0.45;
		const key = new DirectionalLight(0xffffff, 2.1);
		key.position.set(1, 1.6, 1.2);
		const fill = new DirectionalLight(0xffffff, 0.7);
		fill.position.set(-1.4, 0.5, -1);
		this.scene.add(new HemisphereLight(0xffffff, 0x8a9099, 0.7), key, fill, this.root);

		const box = new Box3().setFromObject(this.root);
		if (box.isEmpty()) {
			this.release();
			throw new ModelError("invalid");
		}
		box.getBoundingSphere(this.bounds);
		// A single point (one vertex) still gets a frame around it.
		if (!(this.bounds.radius > 0)) this.bounds.radius = 1;
		this.stats = measure(this.root, box, model.metres);
		this.root.traverse(object => {
			if (object instanceof Mesh) this.own.set(object, object.material);
		});

		const size = box.getSize(new Vector3());
		this.grid = new GridHelper(
			Math.max(size.x, size.z, this.bounds.radius) * 2.4,
			GRID_DIVISIONS,
			GRID_COLOR,
			GRID_COLOR,
		);
		this.grid.position.set(this.bounds.center.x, box.min.y, this.bounds.center.z);
		this.grid.material.transparent = true;
		this.grid.material.opacity = 0.4;
		this.grid.material.depthWrite = false;
		// The axes stand at the model's own origin, drawn over it: where its pivot is shows from any side.
		this.axes = new AxesHelper(this.bounds.radius * 1.15);
		const axesMaterial = materialsOf(this.axes)[0];
		if (axesMaterial) axesMaterial.depthTest = false;
		this.axes.renderOrder = 2;
		this.box = new BoxHelper(this.root, BOUNDS_COLOR);
		const skeleton = new SkeletonHelper(this.root);
		this.rigged = skeleton.bones.length > 0;
		this.skeleton = this.rigged ? skeleton : undefined;
		if (!this.rigged) release(skeleton);
		for (const helper of [this.grid, this.axes, this.box, this.skeleton]) {
			if (!helper) continue;
			helper.visible = false;
			this.scene.add(helper);
		}

		this.animations = model.animations;
		this.clips = model.animations.map(clip => ({ name: clip.name, duration: clip.duration }));
		this.mixer = new AnimationMixer(this.root);

		// Before the controls, so these run first: the controls read `enableZoom` when their own wheel listener runs.
		this.canvas.addEventListener("pointerdown", this.engage);
		this.canvas.addEventListener("pointerleave", this.disengage);
		this.canvas.addEventListener("wheel", this.gateWheel, { passive: true });
		this.canvas.addEventListener("webglcontextlost", this.lost);
		this.controls = new OrbitControls(this.camera, this.canvas);
		this.controls.enableDamping = true;
		this.controls.dampingFactor = 0.08;
		this.controls.enableZoom = false;
		this.controls.addEventListener("start", this.takeOver);
		this.controls.addEventListener("change", this.invalidate);
		// After the controls' own wheel listener: a zoom let through for Ctrl/⌘ ends with that one event.
		this.canvas.addEventListener("wheel", this.ungateWheel, { passive: true });
		this.canvas.style.touchAction = "pan-y";

		// Seed the camera before the first draw. A hidden host may not get a size until a later
		// ResizeObserver callback, or may give up the stage again before that happens.
		if (pose) {
			this.touched = pose.touched;
			this.camera.position.fromArray(pose.position);
			this.controls.target.fromArray(pose.target);
		} else {
			this.camera.position.copy(VIEW_DIRECTIONS.iso);
		}
		host.append(this.canvas);
		this.resize();
		if (typeof ResizeObserver === "function") {
			this.resizeObserver = new ResizeObserver(this.resize);
			this.resizeObserver.observe(host);
		}
		if (typeof IntersectionObserver === "function") {
			this.visibilityObserver = new IntersectionObserver(entries => {
				this.visible = entries.at(-1)?.isIntersecting !== false;
				this.invalidate();
			});
			this.visibilityObserver.observe(host);
		}
	}

	setRenderMode(mode: Model3dRenderMode): void {
		if (mode === this.mode) return;
		this.mode = mode;
		for (const [mesh, own] of this.own) {
			if (mode === "unlit") mesh.material = Array.isArray(own) ? own.map(this.unlitOf) : this.unlitOf(own);
			else if (mode === "normals") mesh.material = this.normalsOf(mesh);
			else mesh.material = own;
			for (const material of materialsOf(mesh)) {
				if ("wireframe" in material) material.wireframe = mode === "wireframe";
			}
		}
		this.invalidate();
	}

	setGrid(on: boolean): void {
		this.grid.visible = on;
		this.invalidate();
	}

	setAxes(on: boolean): void {
		this.axes.visible = on;
		this.invalidate();
	}

	setBounds(on: boolean): void {
		if (on) this.box.update();
		this.box.visible = on;
		this.invalidate();
	}

	setSkeleton(on: boolean): void {
		if (this.skeleton) this.skeleton.visible = on;
		this.invalidate();
	}

	setAutoRotate(on: boolean): void {
		this.controls.autoRotate = on;
		this.invalidate();
	}

	setView(view: Model3dView): void {
		this.touched = false;
		this.frameModel(VIEW_DIRECTIONS[view]);
		this.invalidate();
	}

	cameraPose(): CameraPose {
		return {
			position: this.camera.position.toArray(),
			target: this.controls.target.toArray(),
			touched: this.touched,
		};
	}

	resetCamera(): void {
		this.setView("iso");
	}

	setImmersive(on: boolean): void {
		this.immersive = on;
		this.controls.enableZoom = on || this.engaged;
		this.canvas.style.touchAction = on ? "none" : "pan-y";
	}

	play(index: number): void {
		const action = this.select(index);
		if (!action) return;
		action.paused = false;
		this.invalidate();
	}

	pause(): void {
		if (!this.action || this.action.paused) return;
		this.action.paused = true;
		this.events.onTime(this.action.time);
	}

	seek(index: number, seconds: number): void {
		const action = this.select(index);
		if (!action) return;
		action.time = MathUtils.clamp(seconds, 0, action.getClip().duration);
		// A step of no time poses the model where the clip now stands.
		this.mixer.update(0);
		this.events.onTime(action.time);
		this.invalidate();
	}

	setSpeed(rate: number): void {
		this.mixer.timeScale = rate;
	}

	capture(fill: string | undefined): Promise<Blob | undefined> {
		if (this.disposed) return Promise.resolve(undefined);
		// Drawn and copied in one task: the browser clears a WebGL canvas once it has shown the frame.
		this.draw(0);
		const picture = this.canvas.ownerDocument.createElement("canvas");
		picture.width = this.canvas.width;
		picture.height = this.canvas.height;
		const context = picture.getContext("2d");
		if (!context) return Promise.resolve(undefined);
		if (fill) {
			context.fillStyle = fill;
			context.fillRect(0, 0, picture.width, picture.height);
		}
		context.drawImage(this.canvas, 0, 0);
		return new Promise(resolve => picture.toBlob(blob => resolve(blob ?? undefined), "image/png"));
	}

	dispose(): void {
		if (this.disposed) return;
		this.disposed = true;
		cancelAnimationFrame(this.frame);
		this.resizeObserver?.disconnect();
		this.visibilityObserver?.disconnect();
		this.canvas.removeEventListener("pointerdown", this.engage);
		this.canvas.removeEventListener("pointerleave", this.disengage);
		this.canvas.removeEventListener("wheel", this.gateWheel);
		this.canvas.removeEventListener("wheel", this.ungateWheel);
		this.canvas.removeEventListener("webglcontextlost", this.lost);
		this.controls.dispose();
		this.mixer.stopAllAction();
		this.mixer.uncacheRoot(this.root);
		this.release();
		this.canvas.remove();
	}

	/** Everything on the GPU, then the context itself: the browser keeps only so many alive. */
	private release(): void {
		// The model's own materials first, wherever a shading left another in their place.
		for (const [mesh, own] of this.own) mesh.material = own;
		this.scene.traverse(release);
		for (const material of [...this.unlit.values(), ...this.normals.values()]) material.dispose();
		this.environment.dispose();
		this.renderer.dispose();
		this.renderer.forceContextLoss();
	}

	/** A material's base colour and texture with no light on it, as the artist painted them. */
	private readonly unlitOf = (source: Material): MeshBasicMaterial => {
		let flat = this.unlit.get(source);
		if (!flat) {
			const lit = source as Partial<MeshStandardMaterial>;
			flat = new MeshBasicMaterial({
				name: source.name,
				map: lit.map ?? null,
				alphaMap: lit.alphaMap ?? null,
				vertexColors: source.vertexColors,
				transparent: source.transparent,
				opacity: source.opacity,
				alphaTest: source.alphaTest,
				side: source.side,
				toneMapped: false,
			});
			if (lit.color) flat.color.copy(lit.color);
			this.unlit.set(source, flat);
		}
		return flat;
	};

	/** One material for every mesh with normals of its own, one for those whose faces have to give them. */
	private normalsOf(mesh: Mesh): MeshNormalMaterial {
		const flat = !mesh.geometry.hasAttribute("normal");
		let material = this.normals.get(flat);
		if (!material) {
			material = new MeshNormalMaterial({ flatShading: flat, side: DoubleSide });
			this.normals.set(flat, material);
		}
		return material;
	}

	/** The clip at `index` as the one that plays; a clip newly chosen starts at its beginning, held still. */
	private select(index: number): AnimationAction | undefined {
		const clip = this.animations[index];
		if (!clip) return undefined;
		if (this.selected !== index || !this.action) {
			this.action?.stop();
			this.action = this.mixer.clipAction(clip);
			this.selected = index;
			this.action.play();
			this.action.paused = true;
		}
		return this.action;
	}

	/** Set the limits for the model and viewport. A restored manual view keeps its zoom and pan. */
	private frameModel(direction?: Vector3): void {
		const { center, radius } = this.bounds;
		// The model is centered in the room above the bars (`resize`), which is lower than the frame.
		const clear = 1 - this.strip / Math.max(this.host.clientHeight, 1);
		const half = Math.tan(MathUtils.degToRad(this.camera.fov) / 2);
		const vertical = Math.atan(half * clear);
		const horizontal = Math.atan(half * this.camera.aspect);
		const distance = (radius / Math.sin(Math.min(vertical, horizontal))) * FIT_MARGIN;
		if (direction) {
			this.camera.position.copy(center).addScaledVector(direction, distance);
			this.controls.target.copy(center);
		}
		this.camera.near = distance / 100;
		this.camera.far = distance * 100;
		this.camera.updateProjectionMatrix();
		this.controls.minDistance = radius * 0.25;
		this.controls.maxDistance = distance * 5;
		this.framed = true;
		this.controls.update(0);
	}

	private readonly resize = (): void => {
		const width = this.host.clientWidth;
		const height = this.host.clientHeight;
		if (this.disposed || !width || !height) return;
		this.renderer.setSize(width, height, false);
		this.strip = Math.min(BAR_STRIP * (this.clips.length ? 2 : 1), height * BAR_STRIP_SHARE);
		this.camera.aspect = width / height;
		this.camera.setViewOffset(width, height, 0, this.strip / 2, width, height);
		// A model that turns by itself keeps the side it shows; only its distance follows the new shape.
		if (!this.touched) {
			this.frameModel(this.camera.position.clone().sub(this.controls.target).normalize());
		} else if (!this.framed) {
			this.frameModel();
		} else {
			this.camera.updateProjectionMatrix();
		}
		// A new size clears the canvas: it is drawn again before the browser paints.
		this.draw(0);
	};

	private readonly invalidate = (): void => {
		if (!this.framed || this.frame || this.disposed || !this.visible) return;
		this.frame = requestAnimationFrame(this.step);
	};

	private readonly step = (now: number): void => {
		this.frame = 0;
		const seconds = this.lastFrameAt ? Math.min((now - this.lastFrameAt) / 1000, MAX_STEP_SECONDS) : 0;
		this.draw(seconds);
		const playing = this.action?.paused === false;
		if (playing && this.action && now - this.lastTimeAt >= TIME_REPORT_MS) {
			this.lastTimeAt = now;
			this.events.onTime(this.action.time);
		}
		if (this.controls.autoRotate || playing) {
			this.lastFrameAt = now;
			this.invalidate();
		} else {
			this.lastFrameAt = 0;
		}
	};

	private draw(seconds: number): void {
		if (this.action?.paused === false) {
			this.mixer.update(seconds);
			// A moving model's box moves with it.
			if (this.box.visible) this.box.update();
		}
		// Damping keeps the camera moving after a drag: each move it makes asks for the next frame (`change`).
		this.controls.update(seconds);
		this.renderer.render(this.scene, this.camera);
	}

	private readonly engage = (): void => {
		this.engaged = true;
		this.controls.enableZoom = true;
	};

	private readonly disengage = (): void => {
		this.engaged = false;
		this.controls.enableZoom = this.immersive;
	};

	private readonly gateWheel = (event: WheelEvent): void => {
		this.controls.enableZoom = this.immersive || this.engaged || event.ctrlKey || event.metaKey;
	};

	private readonly ungateWheel = (): void => {
		this.controls.enableZoom = this.immersive || this.engaged;
	};

	private readonly takeOver = (): void => {
		this.touched = true;
		if (!this.controls.autoRotate) return;
		this.controls.autoRotate = false;
		this.events.onTakeOver();
	};

	private readonly lost = (): void => {
		if (!this.disposed) this.events.onLost();
	};
}

export async function openStage(
	host: HTMLElement,
	source: ModelSource,
	events: StageEvents,
	signal?: AbortSignal,
	pose?: CameraPose,
): Promise<Stage> {
	const model = await parseModel(source);
	// Textures and format loaders can finish after the row has left. Avoid constructing
	// a renderer and compiling shaders for a stage that would immediately be released.
	if (signal?.aborted) {
		model.root.traverse(release);
		signal.throwIfAborted();
	}
	return new ModelStage(host, model, events, pose);
}
