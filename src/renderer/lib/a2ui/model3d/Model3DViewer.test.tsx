/**
 * The 3D viewer around its stage: it opens the model once, its toolbar and menus drive the stage, a choice follows its
 * prop until the person sets it, the timeline shows only for a model that has clips, the measures, the backdrop, the
 * picture of the view and the window-filling view work, a failure says why, and the stage is freed when the viewer
 * leaves. The stage here is a recorder; three.js draws only in a browser.
 */

import { readFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { RemoteLinkState, RemoteState } from "../../../../shared/ipc-types";
import { BotFilesScope } from "../../../components/bots/rooms/RoomDraftFiles";
import { en } from "../../../locales/en";
import { ko } from "../../../locales/ko";
import { useRemoteStore } from "../../../stores/remote";
import { I18nProvider } from "../../i18n";
import { packModel } from "./gltf-pack";
import { loadModel, type ModelSource } from "./load";
import Model3DViewer, { type Model3DViewerProps, type Model3dEngine } from "./Model3DViewer";
import { ModelError, type ModelFailure } from "./model-files";
import type { ModelStats, Stage, StageClip, StageEvents } from "./scene";

const { document, window, Event, HTMLElement } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, IS_REACT_ACT_ENVIRONMENT: true });
Object.assign(globalThis, { requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0) });
// A menu anchors on its trigger's rect and clamps itself to the window.
const elementPrototype = HTMLElement.prototype as unknown as Record<string, unknown>;
elementPrototype.getBoundingClientRect = () => ({
	bottom: 0,
	height: 0,
	left: 0,
	right: 0,
	top: 0,
	width: 0,
	x: 0,
	y: 0,
});
if (typeof elementPrototype.focus !== "function") elementPrototype.focus = () => {};
if (typeof elementPrototype.scrollIntoView !== "function") elementPrototype.scrollIntoView = () => {};
Object.assign(window, { innerWidth: 1280, innerHeight: 800 });

let root: Root | undefined;
const ownComputedStyle = globalThis.getComputedStyle;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	useRemoteStore.getState().reset();
	document.body.innerHTML = "";
	Object.assign(window, { matchMedia: undefined, omp: undefined });
	Object.assign(globalThis, { getComputedStyle: ownComputedStyle });
});

const STATS: ModelStats = {
	triangles: 12_345,
	vertices: 6_789,
	meshes: 4,
	materials: 3,
	bones: 0,
	size: [1.5, 2, 0.25],
	metres: 1,
};

const SOURCE: ModelSource = {
	format: "glb",
	bytes: new ArrayBuffer(4),
	name: "robot.glb",
	side: async () => undefined,
};

/** An engine whose stage records what the viewer asked of it; `fail` makes the next loads fail with that reason. */
function recorder(clips: StageClip[] = [], { rigged = false, stats = STATS } = {}) {
	const calls: string[] = [];
	const state: { events?: StageEvents; fail?: ModelFailure; fills: Array<string | undefined> } = { fills: [] };
	const stage: Stage = {
		clips,
		stats,
		rigged,
		setRenderMode: mode => void calls.push(`mode:${mode}`),
		setGrid: on => void calls.push(`grid:${on}`),
		setAxes: on => void calls.push(`axes:${on}`),
		setBounds: on => void calls.push(`bounds:${on}`),
		setSkeleton: on => void calls.push(`skeleton:${on}`),
		setAutoRotate: on => void calls.push(`rotate:${on}`),
		setView: view => void calls.push(`view:${view}`),
		resetCamera: () => void calls.push("reset"),
		cameraPose: () => ({ position: [1, 2, 3], target: [0, 0, 0], touched: true }),
		setImmersive: on => void calls.push(`immersive:${on}`),
		play: index => void calls.push(`play:${index}`),
		pause: () => void calls.push("pause"),
		seek: (index, seconds) => void calls.push(`seek:${index}:${seconds}`),
		setSpeed: rate => void calls.push(`speed:${rate}`),
		capture: async fill => {
			state.fills.push(fill);
			calls.push("capture");
			return new Blob([new Uint8Array([1, 2, 3])], { type: "image/png" });
		},
		dispose: () => void calls.push("dispose"),
	};
	const engine: Model3dEngine = {
		load: async (path, format) => {
			calls.push(`load:${path}:${format}`);
			if (state.fail) throw new ModelError(state.fail);
			return SOURCE;
		},
		open: async (host, source, events, _signal, pose) => {
			if (pose) calls.push(`restore:${pose.position.join(",")}`);
			calls.push(
				`open:${host.getAttribute("data-a2ui-model3d-stage") === "" ? "stage" : "elsewhere"}:${source.name}`,
			);
			state.events = events;
			return stage;
		},
	};
	return { engine, calls, state };
}

const PROPS: Omit<Model3DViewerProps, "engine"> = {
	path: "/models/robot.glb",
	format: "glb",
	title: "Robot",
	renderMode: undefined,
	wireframe: false,
	showGrid: false,
	showAxes: false,
	showBounds: false,
	showSkeleton: false,
	showStats: false,
	background: undefined,
	autoRotate: false,
	animation: undefined,
};

/** The calls a freshly opened stage gets, in the order the viewer makes them. */
const OPENED = [
	"load:/models/robot.glb:glb",
	"open:stage:robot.glb",
	"mode:pbr",
	"grid:false",
	"axes:false",
	"bounds:false",
	"skeleton:false",
	"rotate:false",
	"speed:1",
	"immersive:false",
];

async function render(engine: Model3dEngine | undefined, props: Partial<Model3DViewerProps> = {}): Promise<void> {
	if (!root) {
		const container = document.createElement("div");
		document.body.appendChild(container);
		root = createRoot(container as unknown as Element);
	}
	await act(async () =>
		root?.render(
			<I18nProvider>
				<Model3DViewer {...PROPS} {...props} engine={engine} />
			</I18nProvider>,
		),
	);
	// The load and the stage each resolve a turn later.
	await act(async () => {});
}

const button = (label: string) => document.querySelector(`button[aria-label="${label}"]`);
const pressed = (label: string) => button(label)?.getAttribute("aria-pressed");
const failed = () => document.querySelector("[data-a2ui-model3d-failed]")?.getAttribute("data-a2ui-model3d-failed");
const menuItems = () => [...document.querySelectorAll("[data-menu-item]")];

async function click(element: Element | null | undefined): Promise<void> {
	if (!element) throw new Error("nothing to click");
	await act(async () => {
		element.dispatchEvent(new window.Event("click", { bubbles: true }));
	});
	await act(async () => {});
}

/** Opens the menu behind `menu` and gives its items as [label, checked]; the menu stays open. */
async function openMenu(menu: string): Promise<Array<[string, string | null]>> {
	await click(button(menu));
	return menuItems().map(item => [item.textContent ?? "", item.getAttribute("aria-checked")]);
}

/** Chooses `item` from the menu behind `menu`. */
async function choose(menu: string, item: string): Promise<void> {
	await click(button(menu));
	await click(menuItems().find(entry => entry.textContent === item));
}

/** Calls a control's React `onChange` the way a change of its value would. */
async function change(element: Element | null | undefined, value: string): Promise<void> {
	if (!element) throw new Error("nothing to change");
	const key = Object.getOwnPropertyNames(element).find(name => name.startsWith("__reactProps$")) ?? "";
	const props = (element as unknown as Record<string, { onChange(event: object): void }>)[key];
	await act(async () => props.onChange({ target: { value } }));
}

const clips = (...names: string[]): StageClip[] => names.map(name => ({ name, duration: 2 }));
const select = (label: string) => document.querySelector(`select[aria-label="${label}"]`);

describe("Model3DViewer", () => {
	it("gives back the offscreen context and restores the camera on return", async () => {
		const { engine, calls } = recorder();
		await render(engine, { near: false });
		expect(calls).toEqual([]);
		await render(engine);
		expect(calls).toEqual(OPENED);
		calls.length = 0;
		await render(engine, { near: false });
		expect(calls).toEqual(["dispose"]);
		await render(engine);
		expect(calls.slice(1, 4)).toEqual([OPENED[0], "restore:1,2,3", OPENED[1]]);
	});

	it("opens the model on its stage with the props' choices, words only in tooltips, and frees it when it leaves", async () => {
		const { engine, calls } = recorder();
		await render(engine, { showGrid: true, autoRotate: true, renderMode: "normals", showAxes: true });
		expect(calls).toEqual([
			"load:/models/robot.glb:glb",
			"open:stage:robot.glb",
			"mode:normals",
			"grid:true",
			"axes:true",
			"bounds:false",
			"skeleton:false",
			"rotate:true",
			"speed:1",
			"immersive:false",
		]);
		const controls = document.querySelector("[data-a2ui-model3d-controls]");
		expect(controls?.classList.contains("omp-floating")).toBe(true);
		expect(controls?.getAttribute("role")).toBe("group");
		expect([...(controls?.querySelectorAll("button") ?? [])].map(entry => entry.getAttribute("aria-label"))).toEqual([
			"View",
			"Shading",
			"Overlays",
			"Auto-rotate",
			"Background",
			"Save a picture of this view",
			"Fill the window",
		]);
		// The row holds icons only, and a model with no clip has no timeline; no measures until asked.
		expect(controls?.textContent).toBe("");
		expect(document.querySelector("[data-a2ui-model3d-timeline]")).toBeNull();
		expect(document.querySelector("[data-a2ui-model3d-stats]")).toBeNull();
		expect(document.querySelector("[data-a2ui-model3d-view]")?.getAttribute("data-a2ui-model3d-background")).toBe(
			"surface",
		);

		await act(async () => root?.unmount());
		root = undefined;
		expect(calls.at(-1)).toBe("dispose");
		expect(calls.filter(call => call === "dispose")).toHaveLength(1);
	});

	it("turns the camera to a named side from the View menu, and a chosen side stops the model turning", async () => {
		const { engine, calls } = recorder();
		await render(engine, { autoRotate: true });
		expect(await openMenu("View")).toEqual([
			["Front", null],
			["Back", null],
			["Left", null],
			["Right", null],
			["Top", null],
			["Three-quarter", null],
			["Reset view", null],
		]);
		calls.length = 0;
		await click(menuItems().find(entry => entry.textContent === "Left"));
		expect(calls).toEqual(["view:left", "rotate:false"]);
		expect(pressed("Auto-rotate")).toBe("false");
		// The menu closed on the choice.
		expect(menuItems()).toHaveLength(0);
		await choose("View", "Reset view");
		expect(calls.at(-1)).toBe("reset");
		await choose("View", "Top");
		expect(calls.at(-1)).toBe("view:top");
	});

	it("switches the shading, and follows `renderMode` and `wireframe` until the person picks one", async () => {
		const { engine, calls } = recorder();
		await render(engine, { wireframe: true });
		expect(calls).toContain("mode:wireframe");
		expect(await openMenu("Shading")).toEqual([
			["Lit", "false"],
			["Unlit", "false"],
			["Wireframe", "true"],
			["Normals", "false"],
		]);
		await click(menuItems().find(entry => entry.textContent === "Unlit"));
		expect(calls.at(-1)).toBe("mode:unlit");
		// The same props keep the person's pick; a changed one is followed.
		await render(engine, { wireframe: true });
		expect(calls.at(-1)).toBe("mode:unlit");
		await render(engine, { wireframe: true, renderMode: "normals" });
		expect(calls.at(-1)).toBe("mode:normals");
		await render(engine, { wireframe: false, renderMode: undefined });
		expect(calls.at(-1)).toBe("mode:pbr");
	});

	it("toggles grid, axes, bounding box and measures, and offers bones only for a rigged model", async () => {
		const { engine, calls } = recorder();
		await render(engine, { showSkeleton: true });
		expect(await openMenu("Overlays")).toEqual([
			["Grid", "false"],
			["Axes", "false"],
			["Bounding box", "false"],
			["Model info", "false"],
		]);
		await click(menuItems().find(entry => entry.textContent === "Grid"));
		await choose("Overlays", "Axes");
		await choose("Overlays", "Bounding box");
		expect(calls.slice(-3)).toEqual(["grid:true", "axes:true", "bounds:true"]);
		expect((await openMenu("Overlays")).map(([, checked]) => checked)).toEqual(["true", "true", "true", "false"]);
		await click(menuItems().find(entry => entry.textContent === "Model info"));

		const stats = document.querySelector("[data-a2ui-model3d-stats]");
		expect(stats?.classList.contains("omp-floating")).toBe(true);
		expect(stats?.classList.contains("text-sc-xs")).toBe(true);
		expect(stats?.getAttribute("aria-label")).toBe("Model info");
		expect([...(stats?.querySelectorAll("dt") ?? [])].map(entry => entry.textContent)).toEqual([
			"Triangles",
			"Vertices",
			"Meshes",
			"Materials",
			"Bones",
			"Size",
		]);
		expect([...(stats?.querySelectorAll("dd") ?? [])].map(entry => entry.textContent)).toEqual([
			"12,345",
			"6,789",
			"4",
			"3",
			"0",
			"1.5 × 2 × 0.25 m",
		]);
		// A prop the agent changes is followed again.
		await render(engine, { showSkeleton: true, showGrid: true });
		await render(engine, { showSkeleton: true, showGrid: false });
		expect(calls.at(-1)).toBe("grid:false");

		await act(async () => root?.unmount());
		root = undefined;
		const rigged = recorder([], {
			rigged: true,
			stats: { ...STATS, bones: 24, metres: undefined, size: [120, 80, 40] },
		});
		await render(rigged.engine, { showSkeleton: true, showStats: true });
		expect(rigged.calls).toContain("skeleton:true");
		expect(await openMenu("Overlays")).toContainEqual(["Skeleton", "true"]);
		await click(menuItems().find(entry => entry.textContent === "Skeleton"));
		expect(rigged.calls.at(-1)).toBe("skeleton:false");
		// A model in no stated unit shows bare lengths.
		expect(document.querySelector("[data-a2ui-model3d-size]")?.textContent).toBe("120 × 80 × 40");
	});

	it("puts a backdrop behind the model, and choosing the one that is on takes it off", async () => {
		const { engine } = recorder();
		await render(engine, { background: "checker" });
		const backdrop = () =>
			document.querySelector("[data-a2ui-model3d-view]")?.getAttribute("data-a2ui-model3d-background");
		expect(backdrop()).toBe("checker");
		expect(await openMenu("Background")).toEqual([
			["Dark", "false"],
			["Light", "false"],
			["Checker", "true"],
		]);
		await click(menuItems().find(entry => entry.textContent === "Light"));
		expect(backdrop()).toBe("light");
		await choose("Background", "Light");
		expect(backdrop()).toBe("surface");
		await render(engine, { background: "dark" });
		expect(backdrop()).toBe("dark");
	});

	it("saves a picture of the view over its backdrop, see-through over the checker", async () => {
		const saved: unknown[][] = [];
		Object.assign(window, {
			omp: {
				system: {
					saveImage: async (...args: unknown[]) => {
						saved.push(args);
						return {};
					},
				},
			},
		});
		Object.assign(globalThis, { getComputedStyle: () => ({ backgroundColor: "rgb(22, 24, 28)" }) });
		const { engine, state } = recorder();
		await render(engine, { path: "/models/Robot Arm.fbx", format: "fbx" });
		await click(button("Save a picture of this view"));
		await act(async () => {});
		expect(saved).toEqual([["Robot Arm.png", "image/png", "AQID"]]);
		expect(state.fills).toEqual(["rgb(22, 24, 28)"]);

		await choose("Background", "Checker");
		await click(button("Save a picture of this view"));
		await act(async () => {});
		expect(state.fills.at(-1)).toBeUndefined();
		expect(saved).toHaveLength(2);
	});

	it("fills the window with the same stage, and gives the frame back", async () => {
		const { engine, calls } = recorder();
		await render(engine);
		const stage = document.querySelector("[data-a2ui-model3d-stage]");
		calls.length = 0;
		await click(button("Fill the window"));
		expect(calls).toEqual(["immersive:true"]);
		const sheet = document.querySelector('[role="dialog"]');
		expect(sheet?.textContent).toContain("Robot");
		// The very element the stage draws in moved into the window-filling view: nothing was opened again.
		expect(sheet?.querySelector("[data-a2ui-model3d-stage]")).toBe(stage);
		expect(pressed("Leave the full view")).toBe("true");
		await render(engine, { near: false });
		expect(calls).toEqual(["immersive:true"]);
		await render(engine);

		await click(button("Leave the full view"));
		expect(calls).toEqual(["immersive:true", "immersive:false"]);
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		expect(document.querySelector("[data-a2ui-model3d-stage]")).toBe(stage);
		expect(calls.some(call => call.startsWith("load") || call.startsWith("open") || call === "dispose")).toBe(false);
	});

	it("keeps toolbar and playback buttons at least one touch row across and high", () => {
		const css = readFileSync(new URL("./viewer.css", import.meta.url), "utf8");
		for (const [bar, width] of [
			["controls", "min-inline-size"],
			["timeline", "width"],
		]) {
			const rule = css
				.split(`html[data-input="touch"] [data-a2ui-model3d-${bar}] [data-icon-button] {`)[1]
				?.split("}")[0];
			expect(rule).toContain(`${width}: var(--sc-row-touch)`);
			expect(rule).toContain("height: var(--sc-row-touch)");
		}
	});

	it("plays the clip the agent names, with a timeline, speeds and a clip picker only for a model with clips", async () => {
		const { engine, calls, state } = recorder(clips("Walk", "", "Run"));
		await render(engine, { animation: "Run" });
		expect(calls.at(-1)).toBe("play:2");
		expect(button("Pause animation")).not.toBeNull();
		const picker = select("Animation clip");
		expect([...(picker?.querySelectorAll("option") ?? [])].map(option => option.textContent)).toEqual([
			"Walk",
			"Clip 2",
			"Run",
		]);
		expect((picker as unknown as { value: string }).value).toBe("2");
		expect(
			[...(select("Playback speed")?.querySelectorAll("option") ?? [])].map(option => option.textContent),
		).toEqual(["0.25x", "0.5x", "1x", "1.5x", "2x"]);

		await click(button("Pause animation"));
		expect(calls.at(-1)).toBe("pause");
		await click(button("Play animation"));
		expect(calls.at(-1)).toBe("play:2");

		// The stage says where the clip stands; dragging the timeline moves it there.
		await act(async () => state.events?.onTime(1.25));
		const timeline = document.querySelector('input[aria-label="Position in the clip"]');
		expect(timeline?.getAttribute("aria-valuetext")).toBe("1.3 / 2.0");
		await change(timeline, "0.5");
		expect(calls.at(-1)).toBe("seek:2:0.5");
		await change(select("Playback speed"), "0.25");
		expect(calls.at(-1)).toBe("speed:0.25");

		// Picking a clip plays it from its start.
		await change(select("Animation clip"), "0");
		expect(calls.slice(-2)).toEqual(["seek:0:0", "play:0"]);
		expect(button("Pause animation")).not.toBeNull();

		// The agent names another clip: the viewer follows it over the person's pick.
		await render(engine, { animation: "Walk" });
		await render(engine, { animation: true });
		expect(calls.at(-1)).toBe("play:0");
		await render(engine, { animation: "No such clip" });
		expect(calls.at(-1)).toBe("pause");
		expect(button("Play animation")).not.toBeNull();
	});

	it("leaves one clip without a picker and nothing playing until asked", async () => {
		const { engine, calls } = recorder(clips("Spin"));
		await render(engine);
		expect(calls.at(-1)).toBe("pause");
		expect(select("Animation clip")).toBeNull();
		expect(document.querySelector("[data-a2ui-model3d-timeline]")).not.toBeNull();
		await click(button("Play animation"));
		expect(calls.at(-1)).toBe("play:0");
	});

	it("starts nothing moving under reduced motion, and the person can still start it", async () => {
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query.includes("prefers-reduced-motion"),
				addEventListener() {},
				removeEventListener() {},
			}),
		});
		const { engine, calls } = recorder(clips("Spin"));
		await render(engine, { autoRotate: true, animation: true });
		expect(calls).toContain("rotate:false");
		expect(calls).not.toContain("rotate:true");
		expect(calls).not.toContain("play:0");
		expect(pressed("Auto-rotate")).toBe("false");

		await click(button("Auto-rotate"));
		await click(button("Play animation"));
		expect(calls.slice(-2)).toEqual(["rotate:true", "play:0"]);
	});

	it("uses the theme surface for a failure even on a light model backdrop", async () => {
		const { engine, state } = recorder();
		state.fail = "tooLarge";
		await render(engine, { background: "light" });
		expect(failed()).toBe("tooLarge");
		const view = document.querySelector<HTMLElement>("[data-a2ui-model3d-view]");
		expect(view?.style.backgroundColor).not.toBe("#eef0f3");
		expect(view?.getAttribute("data-a2ui-model3d-background")).toBe("surface");
	});

	it("keeps the failure and its height through viewport changes without another file read", async () => {
		const reads: string[] = [];
		Object.assign(window, {
			omp: {
				fs: {
					stat: async (path: string) => {
						reads.push(path);
						return { ok: true, size: 512 * 1024 * 1024 };
					},
				},
			},
		});
		const transitions: boolean[] = [];
		const onFailure = (failed: boolean) => void transitions.push(failed);
		await render(undefined, { near: true, onFailure });
		expect(failed()).toBe("tooLarge");
		const card = document.querySelector("[data-a2ui-model3d-failed]");
		for (const near of [false, true, false, true]) {
			await render(undefined, { near, onFailure });
			expect(document.querySelector("[data-a2ui-model3d-failed]")).toBe(card);
			expect(document.querySelector(".omp-skeleton")).toBeNull();
		}
		expect(reads).toEqual([PROPS.path]);
		expect(transitions).toEqual([false, true]);
	});

	it.each(["offline", "unknown"])(
		"reads a group bot's GLB after an %s link, keeping it only for its owner",
		async start => {
			const path = "C:/models/robot.glb";
			const gltf = new TextEncoder().encode('{"asset":{"version":"2.0"}}');
			const data = new Uint8Array((await packModel("gltf", gltf, "robot.gltf", async () => new Uint8Array())).bytes);
			const size = data.byteLength;
			const stat = vi.fn(async () => ({ ok: true, size }));
			const readModelRange = vi.fn(async () => ({ ok: true, data, size, truncated: false }));
			Object.assign(window, { omp: { fs: { stat, readModelRange } } });
			const { engine, calls } = recorder();
			engine.load = loadModel;
			const host = (state: RemoteLinkState) =>
				act(async () => {
					const hosts = [{ deviceId: "peer-win", name: "Win", state }];
					useRemoteStore.setState({ state: { hosts } as RemoteState });
				});
			root = createRoot(document.body as unknown as Element);
			const show = (device: string | undefined) =>
				act(async () =>
					root?.render(
						<I18nProvider>
							<BotFilesScope bot="win" device={device}>
								<Model3DViewer {...PROPS} path={path} engine={engine} />
							</BotFilesScope>
						</I18nProvider>,
					),
				);

			if (start === "offline") await host("offline");
			else stat.mockResolvedValueOnce({ ok: false, size: 0 });
			await show("peer-win");
			if (start === "offline") expect(stat).not.toHaveBeenCalled();
			else expect(failed()).toBe("unreadable");
			stat.mockClear();
			await host("online");
			expect(stat).toHaveBeenCalledExactlyOnceWith(path, "~bots:peer-win:win");
			expect(readModelRange).toHaveBeenCalledExactlyOnceWith(path, 0, size, "~bots:peer-win:win");
			expect(calls).toContain("open:stage:robot.glb");
			await host("offline");
			await host("online");
			expect(stat).toHaveBeenCalledTimes(1);
			expect(calls).not.toContain("dispose");

			await show(undefined);
			expect(calls).toContain("dispose");
			expect(stat).toHaveBeenLastCalledWith(path, "~bots::win");
			expect(readModelRange).toHaveBeenLastCalledWith(path, 0, size, "~bots::win");
		},
	);

	it.each([true, false])(
		"retries once after reconnect (near=%s) and keeps the working stage on the next reconnect",
		async near => {
			const { engine, calls, state } = recorder();
			state.fail = "unreadable";
			await render(engine);
			expect(failed()).toBe("unreadable");
			state.fail = undefined;
			await act(async () => useRemoteStore.setState({ awaitingReconnectState: true }));
			await render(engine, { near });
			await act(async () => useRemoteStore.setState({ awaitingReconnectState: false }));
			if (!near) {
				expect(calls).toEqual([OPENED[0]]);
				await render(engine);
			}
			expect(failed()).toBeUndefined();
			await act(async () => useRemoteStore.setState({ awaitingReconnectState: true }));
			await act(async () => useRemoteStore.setState({ awaitingReconnectState: false }));
			expect(calls).toEqual([OPENED[0], ...OPENED]);
		},
	);

	it("does not list Meshopt as universally unsupported in either language", () => {
		for (const locale of [en, ko]) {
			const message = locale["a2ui.model3d.unsupported"];
			expect(message).toContain("Draco");
			expect(message).not.toMatch(/\bMeshopt\b/i);
		}
	});

	it("says why a model is not shown, and retries only what a second try can mend", async () => {
		const { engine, calls, state } = recorder();
		state.fail = "unsupported";
		await render(engine);
		expect(failed()).toBe("unsupported");
		expect(document.querySelector("[data-a2ui-model3d-failed]")?.textContent).toContain("FBX");
		expect(document.querySelector("[data-a2ui-model3d-controls]")).toBeNull();
		expect([...document.querySelectorAll("button")]).toHaveLength(0);
		await act(async () => root?.unmount());
		root = undefined;

		// A file that could not be read may be there now.
		state.fail = "unreadable";
		calls.length = 0;
		await render(engine);
		expect(failed()).toBe("unreadable");
		state.fail = undefined;
		await click([...document.querySelectorAll("button")].find(element => element.textContent === "Retry"));
		expect(calls).toEqual(["load:/models/robot.glb:glb", ...OPENED]);
		expect(failed()).toBeUndefined();
		expect(button("View")).not.toBeNull();
	});

	it("frees a stage whose WebGL context was lost and opens a new one on retry", async () => {
		const { engine, calls, state } = recorder();
		await render(engine);
		calls.length = 0;
		await act(async () => state.events?.onLost());
		expect(calls).toEqual(["dispose"]);
		expect(failed()).toBe("lost");
		await render(engine, { near: false });
		await render(engine);
		expect(calls).toEqual(["dispose"]);
		expect(failed()).toBe("lost");
		expect(document.querySelector("[data-a2ui-model3d-controls]")).toBeNull();

		await click([...document.querySelectorAll("button")].find(element => element.textContent === "Retry"));
		expect(calls.slice(0, 3)).toEqual(["dispose", "load:/models/robot.glb:glb", "open:stage:robot.glb"]);
		expect(failed()).toBeUndefined();
		// The lost stage was freed once; the new one lives until the viewer leaves.
		expect(calls.filter(call => call === "dispose")).toHaveLength(1);
	});

	it("frees a stage that opens after the viewer has left", async () => {
		const { engine, calls } = recorder();
		let open: (() => void) | undefined;
		const slow: Model3dEngine = {
			load: engine.load,
			open: (host, source, events) =>
				new Promise(resolve => {
					open = () => resolve(engine.open(host, source, events));
				}),
		};
		await render(slow);
		expect(document.querySelector(".omp-skeleton")).not.toBeNull();
		await act(async () => root?.unmount());
		root = undefined;
		await act(async () => open?.());
		expect(calls).toEqual(["load:/models/robot.glb:glb", "open:stage:robot.glb", "dispose"]);
	});
});
