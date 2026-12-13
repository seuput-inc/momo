/**
 * A2UI's `Model3D` component (a2ui-catalog.json, docs/design/a2ui.md §2, §4): what the bridge's validator and the
 * renderer's viewer agree on. Dependency-free; in the renderer only the lazy A2UI views import it, so none of it is on
 * the phone's first screen. The Rust validator (agentctl `service/a2ui.rs` `model3d_format`) spells the same rule.
 */

/**
 * The model formats the viewer reads, each named by its file suffix: glTF 2.0 (`.glb` binary, `.gltf` JSON), Wavefront
 * OBJ (with the `.mtl` beside it), Autodesk FBX, STL, PLY and COLLADA (`.dae`).
 */
export const MODEL3D_FORMATS = ["glb", "gltf", "obj", "fbx", "stl", "ply", "dae"] as const;
export type Model3dFormat = (typeof MODEL3D_FORMATS)[number];

/** The viewer's height in px: the default, and the range any `height` is kept in. */
export const MODEL3D_HEIGHT = { default: 340, min: 160, max: 720 } as const;

/** What the validators tell an agent whose `url` names anything else. */
export const MODEL3D_URL_MESSAGE =
	"Model3D.url must name a .glb, .gltf, .obj, .fbx, .stl, .ply or .dae file: an absolute path, a file:// URL or an https:// URL.";

/** How the model is shaded: lit materials, its base colours alone, its wire mesh, or its surface normals. */
export const MODEL3D_RENDER_MODES = ["pbr", "unlit", "wireframe", "normals"] as const;
export type Model3dRenderMode = (typeof MODEL3D_RENDER_MODES)[number];

/** What is behind the model: a dark or a light backdrop, or a checker that shows what is see-through. */
export const MODEL3D_BACKGROUNDS = ["dark", "light", "checker"] as const;
export type Model3dBackground = (typeof MODEL3D_BACKGROUNDS)[number];

/** The sides the camera can be put on at one press; `iso` is the three-quarter view a model opens in. */
export const MODEL3D_VIEWS = ["front", "back", "left", "right", "top", "iso"] as const;
export type Model3dView = (typeof MODEL3D_VIEWS)[number];

/** The speeds an animation clip plays at. */
export const MODEL3D_SPEEDS = [0.25, 0.5, 1, 1.5, 2] as const;

/**
 * The format a model reference names by its suffix, or undefined when it is not a model file. A URL's query and
 * fragment are not part of its path (`https://host/a.glb?v=2`); in a plain path `?` and `#` are file name characters.
 */
export function model3dFormat(url: string): Model3dFormat | undefined {
	const path = /^(?:[a-z][a-z0-9+.-]*:)?\/\//i.test(url) ? url.replace(/[?#].*$/s, "") : url;
	const suffix = /\.([a-z]+)$/i.exec(path)?.[1]?.toLowerCase();
	return MODEL3D_FORMATS.find(format => format === suffix);
}

/** A `height` prop as the viewer draws it: a finite number kept in range, else the default. */
export function model3dHeight(value: unknown): number {
	if (typeof value !== "number" || !Number.isFinite(value)) return MODEL3D_HEIGHT.default;
	return Math.min(MODEL3D_HEIGHT.max, Math.max(MODEL3D_HEIGHT.min, Math.round(value)));
}

/** A `renderMode` prop the viewer knows, else undefined. */
export function model3dRenderMode(value: unknown): Model3dRenderMode | undefined {
	return MODEL3D_RENDER_MODES.find(mode => mode === value);
}

/** A `background` prop the viewer knows, else undefined (the frame's own surface). */
export function model3dBackground(value: unknown): Model3dBackground | undefined {
	return MODEL3D_BACKGROUNDS.find(background => background === value);
}
