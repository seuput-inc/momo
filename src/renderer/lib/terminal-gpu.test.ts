/**
 * The terminal GPU renderer's lifecycle (unit 14): a pane draws with WebGL only on a hardware GPU and with the setting
 * on; every way a pane stops drawing with it (unmount, context loss, eviction past the cap, a hidden page, the setting,
 * a software mark) disposes the addon and ends its WebGL context, so no context outlives its use; a refused or
 * throwing addon leaves the DOM renderer. The same paths run in Chromium and WebKit in `e2e/terminal-gpu.e2e.ts`.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
	HIDDEN_RELEASE_MS,
	hardwareWebgl,
	MAX_CONTEXT_LOSSES,
	MAX_GPU_TERMINALS,
	resetHardwareProbe,
	TerminalGpu,
	type TerminalGpuDeps,
	type WebglAddonLike,
} from "./terminal-gpu";

/** The WebGL contexts not yet lost, across every fake canvas. */
const live = new Set<object>();

function glContext() {
	let lost = false;
	const gl = {
		isContextLost: () => lost,
		getExtension: (name: string) =>
			name === "WEBGL_lose_context"
				? {
						loseContext: () => {
							lost = true;
							live.delete(gl);
						},
					}
				: null,
	};
	live.add(gl);
	return gl;
}

interface FakeCanvas {
	getContext: (kind: string) => unknown;
}

class FakeElement {
	canvases: FakeCanvas[] = [];
	listeners = new Map<string, () => void>();
	querySelectorAll(selector: string) {
		return selector === "canvas" ? this.canvases : [];
	}
	addEventListener(type: string, listener: () => void) {
		this.listeners.set(type, listener);
	}
	removeEventListener(type: string) {
		this.listeners.delete(type);
	}
}

class FakeTerminal {
	element = new FakeElement();
	rows = 24;
	refresh = vi.fn();
	addons: Array<{ dispose(): void }> = [];
	loadAddon(addon: { activate(terminal: unknown): void; dispose(): void }) {
		addon.activate(this);
		this.addons.push(addon);
	}
	/** xterm disposes its addons, the last loaded first. */
	dispose() {
		for (const addon of [...this.addons].reverse()) addon.dispose();
	}
}

const made: FakeWebgl[] = [];
let failActivate = false;
let failConstruct = false;

class FakeWebgl implements WebglAddonLike {
	disposed = false;
	loss: (() => void) | null = null;
	canvas: FakeCanvas | null = null;
	terminal: FakeTerminal | null = null;
	constructor() {
		if (failConstruct) throw new Error("Webgl2 is only supported on Safari 16 and above");
		made.push(this);
	}
	onContextLoss(listener: () => void) {
		this.loss = listener;
		return { dispose: () => (this.loss = null) };
	}
	activate(terminal: unknown) {
		this.terminal = terminal as FakeTerminal;
		// The screen's canvas gets its context; a refused one throws after the canvas went in, as xterm's does.
		const gl = glContext();
		const canvas = { getContext: (kind: string) => (kind === "webgl2" ? gl : null) };
		this.canvas = canvas;
		this.terminal.element.canvases.push(canvas);
		// The link layer's canvas holds a 2D context.
		this.terminal.element.canvases.push({ getContext: () => null });
		if (failActivate) throw new Error("WebGL2 not supported null");
	}
	dispose() {
		if (this.disposed) return;
		this.disposed = true;
		// As xterm's: the canvases leave the screen, the context is left to the collector.
		if (this.terminal) this.terminal.element.canvases = [];
	}
	/** What the addon does 3 s after `webglcontextlost` with no restore. */
	lose() {
		const gl = this.canvas?.getContext("webgl2") as
			| { getExtension(name: string): { loseContext(): void } }
			| undefined;
		gl?.getExtension("WEBGL_lose_context").loseContext();
		this.loss?.();
	}
}

class FakeDoc {
	visibilityState: "visible" | "hidden" = "visible";
	documentElement = { dataset: {} as Record<string, string> };
	listeners = new Set<() => void>();
	addEventListener(_type: string, listener: () => void) {
		this.listeners.add(listener);
	}
	removeEventListener(_type: string, listener: () => void) {
		this.listeners.delete(listener);
	}
	setVisible(visible: boolean) {
		this.visibilityState = visible ? "visible" : "hidden";
		for (const listener of this.listeners) listener();
	}
}

function setup(overrides: Partial<TerminalGpuDeps> = {}) {
	const doc = new FakeDoc();
	let enabled = true;
	let hardware = true;
	let changed: (() => void) | null = null;
	const load = vi.fn(async () => FakeWebgl as unknown as new () => WebglAddonLike);
	const pool = new TerminalGpu({
		load,
		hardware: () => hardware && doc.documentElement.dataset.gpu !== "software",
		doc: doc as unknown as Document,
		enabled: () => enabled,
		watch: listener => {
			changed = listener;
			return () => {
				changed = null;
			};
		},
		...overrides,
	});
	const mount = () => {
		const terminal = new FakeTerminal();
		const handle = pool.track(terminal as never);
		terminal.loadAddon({ activate: () => {}, dispose: () => handle.dispose() });
		return { terminal, handle };
	};
	return {
		doc,
		pool,
		load,
		mount,
		setEnabled: (on: boolean) => {
			enabled = on;
			changed?.();
		},
		setHardware: (on: boolean) => {
			hardware = on;
		},
		watching: () => changed !== null,
	};
}

/** The addon's chunk resolves on a later microtask. */
async function flush(): Promise<void> {
	for (let index = 0; index < 5; index += 1) await Promise.resolve();
}

afterEach(() => {
	live.clear();
	made.length = 0;
	failActivate = false;
	failConstruct = false;
	vi.useRealTimers();
});

describe("terminal GPU renderer", () => {
	it("draws a mounted pane with WebGL and ends its context when the pane unmounts", async () => {
		const { mount, pool, doc, watching } = setup();
		const { terminal, handle } = mount();
		expect(handle.renderer()).toBe("dom");
		await flush();
		expect(handle.renderer()).toBe("gpu");
		expect(live.size).toBe(1);
		expect(watching()).toBe(true);
		terminal.dispose();
		expect(made[0]?.disposed).toBe(true);
		expect(live.size).toBe(0);
		expect(pool.active()).toBe(0);
		// The last pane gone, the page listens to nothing.
		expect(doc.listeners.size).toBe(0);
		expect(watching()).toBe(false);
	});

	it("falls back to the DOM renderer on a lost context, repaints, and keeps that screen there", async () => {
		const { mount } = setup();
		const { terminal, handle } = mount();
		await flush();
		made[0]?.lose();
		expect(handle.renderer()).toBe("dom");
		expect(made[0]?.disposed).toBe(true);
		expect(live.size).toBe(0);
		expect(terminal.refresh).toHaveBeenCalledWith(0, 23);
		handle.touch();
		await flush();
		expect(handle.renderer()).toBe("dom");
		expect(made).toHaveLength(1);
	});

	it(`stops asking for the GPU after ${MAX_CONTEXT_LOSSES} lost contexts`, async () => {
		const { mount } = setup();
		const panes = [mount(), mount(), mount()];
		await flush();
		expect(live.size).toBe(3);
		made[0]?.lose();
		expect(panes[1]?.handle.renderer()).toBe("gpu");
		made[1]?.lose();
		// The second loss takes every pane off the GPU, and a new one never gets it.
		expect(panes.map(pane => pane.handle.renderer())).toEqual(["dom", "dom", "dom"]);
		expect(live.size).toBe(0);
		const late = mount();
		await flush();
		expect(late.handle.renderer()).toBe("dom");
	});

	it(`draws at most ${MAX_GPU_TERMINALS} panes with the GPU; a pane used again takes the oldest slot`, async () => {
		const { mount, pool } = setup();
		const panes = Array.from({ length: MAX_GPU_TERMINALS + 2 }, () => mount());
		await flush();
		expect(pool.active()).toBe(MAX_GPU_TERMINALS);
		expect(live.size).toBe(MAX_GPU_TERMINALS);
		// The two oldest gave theirs to the two newest.
		expect(panes.map(pane => pane.handle.renderer())).toEqual([
			"dom",
			"dom",
			...Array.from({ length: MAX_GPU_TERMINALS }, () => "gpu"),
		]);
		panes[0]?.handle.touch();
		await flush();
		expect(panes[0]?.handle.renderer()).toBe("gpu");
		expect(panes[2]?.handle.renderer()).toBe("dom");
		expect(live.size).toBe(MAX_GPU_TERMINALS);
		for (const pane of panes) pane.terminal.dispose();
		expect(live.size).toBe(0);
		expect(made.every(addon => addon.disposed)).toBe(true);
	});

	it("gives every context back a while after the page is hidden and takes them again when shown", async () => {
		vi.useFakeTimers();
		const { mount, doc } = setup();
		const panes = [mount(), mount()];
		await flush();
		expect(live.size).toBe(2);
		doc.setVisible(false);
		vi.advanceTimersByTime(HIDDEN_RELEASE_MS - 1);
		expect(live.size).toBe(2);
		// Shown again before the release: nothing was rebuilt.
		doc.setVisible(true);
		vi.advanceTimersByTime(HIDDEN_RELEASE_MS);
		expect(made).toHaveLength(2);
		doc.setVisible(false);
		vi.advanceTimersByTime(HIDDEN_RELEASE_MS);
		expect(live.size).toBe(0);
		expect(panes.map(pane => pane.handle.renderer())).toEqual(["dom", "dom"]);
		doc.setVisible(true);
		await flush();
		expect(panes.map(pane => pane.handle.renderer())).toEqual(["gpu", "gpu"]);
		expect(live.size).toBe(2);
	});

	it("follows the setting and the page's software mark under open panes", async () => {
		const { mount, setEnabled, doc } = setup();
		const { handle } = mount();
		await flush();
		setEnabled(false);
		expect(handle.renderer()).toBe("dom");
		expect(live.size).toBe(0);
		setEnabled(true);
		await flush();
		expect(handle.renderer()).toBe("gpu");
		doc.documentElement.dataset.gpu = "software";
		setEnabled(true);
		expect(handle.renderer()).toBe("dom");
		expect(live.size).toBe(0);
	});

	it("never loads the addon without a hardware GPU or with the setting off", async () => {
		const off = setup();
		off.setHardware(false);
		expect(off.mount().handle.renderer()).toBe("dom");
		const disabled = setup();
		disabled.setEnabled(false);
		disabled.mount();
		await flush();
		expect(off.load).not.toHaveBeenCalled();
		expect(disabled.load).not.toHaveBeenCalled();
		expect(live.size).toBe(0);
	});

	it("keeps the DOM renderer when the addon throws, building or activating, and ends what it made", async () => {
		failConstruct = true;
		const built = setup().mount();
		await flush();
		expect(built.handle.renderer()).toBe("dom");
		failConstruct = false;
		failActivate = true;
		const activated = setup().mount();
		await flush();
		expect(activated.handle.renderer()).toBe("dom");
		expect(made[0]?.disposed).toBe(true);
		expect(live.size).toBe(0);
		// A chunk that fails to load is the same.
		const broken = setup({ load: () => Promise.reject(new Error("chunk")) }).mount();
		await flush();
		expect(broken.handle.renderer()).toBe("dom");
	});

	it("loads nothing for a pane closed while the addon's chunk was loading", async () => {
		const { mount } = setup();
		const { terminal } = mount();
		terminal.dispose();
		await flush();
		expect(made).toHaveLength(0);
		expect(live.size).toBe(0);
	});
});

describe("hardwareWebgl", () => {
	function probeDoc(renderer: string | null, gpu?: string) {
		const lose = vi.fn();
		const doc = {
			documentElement: { dataset: gpu ? { gpu } : {} },
			createElement: () => ({
				getContext: (_kind: string, options: { failIfMajorPerformanceCaveat?: boolean }) =>
					renderer === null || !options.failIfMajorPerformanceCaveat
						? null
						: {
								RENDERER: 0x1f01,
								getExtension: (name: string) =>
									name === "WEBGL_debug_renderer_info"
										? { UNMASKED_RENDERER_WEBGL: 0x9246 }
										: name === "WEBGL_lose_context"
											? { loseContext: lose }
											: null,
								getParameter: () => renderer,
							},
			}),
		};
		return { doc: doc as unknown as Document, lose };
	}

	it("is a hardware GPU's renderer, probed once with a context it ends at once", () => {
		resetHardwareProbe();
		const apple = probeDoc("Apple GPU");
		expect(hardwareWebgl(apple.doc)).toBe(true);
		expect(apple.lose).toHaveBeenCalledOnce();
		resetHardwareProbe();
		expect(hardwareWebgl(probeDoc("ANGLE (Apple, ANGLE Metal Renderer: Apple M5 Pro)").doc)).toBe(true);
	});

	it("is no for a software rasterizer, a refused context or the page's software mark", () => {
		for (const name of [
			"ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (LLVM 10.0.0)), SwiftShader driver)",
			"llvmpipe (LLVM 15.0.7, 256 bits)",
			"ANGLE (Microsoft, Microsoft Basic Render Driver Direct3D11)",
		]) {
			resetHardwareProbe();
			expect(hardwareWebgl(probeDoc(name).doc)).toBe(false);
		}
		resetHardwareProbe();
		expect(hardwareWebgl(probeDoc(null).doc)).toBe(false);
		resetHardwareProbe();
		expect(hardwareWebgl(probeDoc("Apple GPU", "software").doc)).toBe(false);
	});
});
