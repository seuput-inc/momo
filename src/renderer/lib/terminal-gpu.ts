/**
 * The Terminal panel's GPU renderer (unit 14, T05): xterm's WebGL addon over its DOM renderer where the GPU is real
 * hardware, measured to draw a scrolling or streaming screen with a quarter of the renderer's CPU and about half the
 * memory growth (docs/perf/terminal-gpu-renderer.md). The addon is its own chunk, loaded the first time a terminal
 * mounts, so the first screen never carries it.
 *
 * What this module promises, whatever the path that ends a screen:
 * - **One right answer per computer.** A software GPU (SwiftShader, llvmpipe, WARP; main marks `html[data-gpu="software"]`
 *   once Chromium reports software compositing) draws WebGL several times slower than the DOM, so there the DOM
 *   renderer stays. Settings › Appearance › Terminal can turn it off (`omp.terminalGpu`) for a driver whose glyphs look
 *   wrong. Reduce visual effects does not: the GPU renderer lowers the GPU process's work too.
 * - **No held contexts.** xterm's `WebglAddon.dispose` leaves its WebGL context to the garbage collector, and a page has
 *   a ceiling of live contexts (16 in Chromium and WebKit, fewer on a phone) past which the browser drops the oldest.
 *   Every release here also calls `WEBGL_lose_context`, so a closed, unmounted, hidden or evicted pane holds no GPU
 *   memory, and at most {@link MAX_GPU_TERMINALS} panes of a page draw with the GPU at once: one more takes the slot of
 *   the pane used longest ago, which goes back to the DOM renderer until it is used again.
 * - **A lost context costs nothing on screen.** xterm keeps the buffer, scrollback, cursor and selection in its model;
 *   on `onContextLoss` the addon is disposed, xterm puts its DOM renderer back and repaints, selection included. That
 *   screen stays on the DOM for its life, and after {@link MAX_CONTEXT_LOSSES} losses the page stops asking for the GPU,
 *   so a crashing GPU process never loops.
 * - **A hidden page holds nothing.** {@link HIDDEN_RELEASE_MS} after the page is hidden every pane gives its context
 *   back, and takes one again when the page is shown.
 */
import type { IDisposable, ITerminalAddon, Terminal } from "@xterm/xterm";
import { subscribeTerminalAppearance, terminalGpuEnabled } from "./terminal-appearance";

/** How many panes of one page draw with the GPU at once; well under the 16 live contexts Chromium and WebKit allow. */
export const MAX_GPU_TERMINALS = 8;
/** Lost contexts after which the page keeps every terminal on the DOM renderer. */
export const MAX_CONTEXT_LOSSES = 2;
/** How long a hidden page keeps its contexts, so switching away for a moment does not rebuild every glyph atlas. */
export const HIDDEN_RELEASE_MS = 5000;

/** Renderer names of software rasterizers: WebGL there costs more CPU than the DOM renderer. */
const SOFTWARE_RENDERER = /swiftshader|llvmpipe|softpipe|software|basic render|\bwarp\b/i;

/** The part of xterm's `WebglAddon` used here. */
export interface WebglAddonLike extends ITerminalAddon {
	onContextLoss: (listener: () => void) => IDisposable;
}

/** The part of xterm's `Terminal` used here. */
export type GpuTerminal = Pick<Terminal, "element" | "loadAddon" | "rows" | "refresh">;

export type TerminalRenderer = "gpu" | "dom";

export interface TerminalGpuDeps {
	/** The addon's class, from its own chunk. */
	load: () => Promise<new () => WebglAddonLike>;
	/** Whether this page's WebGL is a hardware GPU's (probed once). */
	hardware: () => boolean;
	doc: Document;
	enabled: () => boolean;
	/** Calls `listener` when the setting or the page's software mark changes; returns the stop. */
	watch: (listener: () => void) => () => void;
}

/** One pane's GPU renderer: what the viewport keeps and ends with its screen. */
export interface TerminalGpuHandle {
	/** The pane was used (focused): it takes a GPU slot again, before others. */
	touch(): void;
	renderer(): TerminalRenderer;
	dispose(): void;
}

let probed: boolean | undefined;

/**
 * Whether WebGL here is drawn by a hardware GPU. One throwaway context, released at once: none when the browser
 * says WebGL would be a major performance caveat (Chromium's answer for SwiftShader), and a software renderer's name
 * is the same no.
 */
export function hardwareWebgl(doc: Document = document): boolean {
	if (doc.documentElement.dataset.gpu === "software") return false;
	if (probed !== undefined) return probed;
	probed = false;
	try {
		const gl = doc.createElement("canvas").getContext("webgl2", { failIfMajorPerformanceCaveat: true });
		if (gl) {
			const info = gl.getExtension("WEBGL_debug_renderer_info");
			const name = info
				? String(gl.getParameter(info.UNMASKED_RENDERER_WEBGL))
				: String(gl.getParameter(gl.RENDERER));
			probed = !SOFTWARE_RENDERER.test(name);
			gl.getExtension("WEBGL_lose_context")?.loseContext();
		}
	} catch {
		probed = false;
	}
	return probed;
}

/** For tests: probe again. */
export function resetHardwareProbe(): void {
	probed = undefined;
}

/** Ends a WebGL context now instead of whenever its canvas is collected. */
function loseContexts(canvases: readonly HTMLCanvasElement[]): void {
	for (const canvas of canvases) {
		try {
			// The addon's canvases already hold their contexts (WebGL for the screen, 2D for links); this returns the
			// screen's and null for a 2D one.
			const gl = canvas.getContext("webgl2");
			if (gl && !gl.isContextLost()) gl.getExtension("WEBGL_lose_context")?.loseContext();
		} catch {}
	}
}

function canvasesOf(terminal: GpuTerminal): HTMLCanvasElement[] {
	return [...(terminal.element?.querySelectorAll("canvas") ?? [])];
}

class Pane implements TerminalGpuHandle {
	addon: WebglAddonLike | null = null;
	canvases: HTMLCanvasElement[] = [];
	lossListener: IDisposable | null = null;
	/** Holds or is loading a slot. */
	slot = false;
	/** Its context was lost: this screen stays on the DOM renderer. */
	lost = false;
	disposed = false;
	used = 0;

	constructor(
		readonly terminal: GpuTerminal,
		readonly pool: TerminalGpu,
	) {}

	touch(): void {
		if (this.disposed) return;
		this.used = this.pool.tick();
		if (!this.slot) this.pool.attach(this);
	}

	renderer(): TerminalRenderer {
		return this.addon ? "gpu" : "dom";
	}

	dispose(): void {
		if (this.disposed) return;
		this.disposed = true;
		this.pool.release(this);
		this.pool.forget(this);
	}
}

/** Every pane of a page, the slots they share and what makes them give one back. */
export class TerminalGpu {
	private readonly panes = new Set<Pane>();
	private clock = 0;
	private losses = 0;
	private hiddenTimer: ReturnType<typeof setTimeout> | undefined;
	private stop: (() => void) | null = null;
	private addonClass: Promise<(new () => WebglAddonLike) | null> | null = null;

	constructor(private readonly deps: TerminalGpuDeps) {}

	/** Starts drawing `terminal` with the GPU where it can; the handle ends that with the screen. */
	track(terminal: GpuTerminal): TerminalGpuHandle {
		const pane = new Pane(terminal, this);
		pane.used = this.tick();
		this.panes.add(pane);
		if (this.panes.size === 1) this.listen();
		this.attach(pane);
		return pane;
	}

	tick(): number {
		this.clock += 1;
		return this.clock;
	}

	/** How many panes hold a context or are loading one. */
	active(): number {
		let count = 0;
		for (const pane of this.panes) if (pane.slot) count += 1;
		return count;
	}

	private usable(): boolean {
		return (
			this.losses < MAX_CONTEXT_LOSSES &&
			this.deps.enabled() &&
			this.deps.doc.visibilityState !== "hidden" &&
			this.deps.hardware()
		);
	}

	attach(pane: Pane): void {
		if (pane.slot || pane.lost || pane.disposed || !this.usable()) return;
		if (this.active() >= MAX_GPU_TERMINALS) {
			let oldest: Pane | null = null;
			for (const other of this.panes)
				if (other.slot && other !== pane && (!oldest || other.used < oldest.used)) oldest = other;
			// Every slot is newer than this pane: it stays on the DOM until it is used.
			if (!oldest || oldest.used > pane.used) return;
			this.release(oldest);
		}
		pane.slot = true;
		this.addonClass ??= this.deps.load().catch(() => null);
		void this.addonClass.then(Addon => this.load(pane, Addon));
	}

	private load(pane: Pane, Addon: (new () => WebglAddonLike) | null): void {
		// Another attach of this slot (released and taken again while the chunk loaded) already drew it.
		if (pane.addon) return;
		// Released, closed or no longer wanted while the chunk loaded.
		if (!pane.slot || pane.disposed || !this.usable()) {
			pane.slot = false;
			return;
		}
		if (!Addon) {
			pane.slot = false;
			return;
		}
		const before = new Set(canvasesOf(pane.terminal));
		let addon: WebglAddonLike | null = null;
		try {
			addon = new Addon();
			const loaded = addon;
			pane.lossListener = loaded.onContextLoss(() => {
				if (pane.addon !== loaded) return;
				this.losses += 1;
				pane.lost = true;
				this.release(pane);
				if (this.losses >= MAX_CONTEXT_LOSSES) this.releaseAll();
			});
			pane.terminal.loadAddon(loaded);
			pane.addon = loaded;
			pane.canvases = canvasesOf(pane.terminal).filter(canvas => !before.has(canvas));
		} catch {
			// No WebGL2 after all (the context was refused, a driver blocklisted it): this screen keeps the DOM renderer.
			pane.lossListener?.dispose();
			pane.lossListener = null;
			pane.canvases = canvasesOf(pane.terminal).filter(canvas => !before.has(canvas));
			try {
				addon?.dispose();
			} catch {}
			loseContexts(pane.canvases);
			pane.canvases = [];
			pane.slot = false;
			pane.lost = true;
		}
	}

	/** Back to the DOM renderer: xterm swaps it in and repaints from its buffer, selection included. */
	release(pane: Pane): void {
		pane.slot = false;
		const addon = pane.addon;
		if (!addon) return;
		pane.addon = null;
		pane.lossListener?.dispose();
		pane.lossListener = null;
		const canvases = pane.canvases;
		pane.canvases = [];
		try {
			addon.dispose();
		} catch {}
		loseContexts(canvases);
		if (!pane.disposed) {
			try {
				pane.terminal.refresh(0, Math.max(0, pane.terminal.rows - 1));
			} catch {}
		}
	}

	private releaseAll(): void {
		for (const pane of this.panes) this.release(pane);
	}

	/** Most recently used first, so a page shown again gives its slots to the panes last used. */
	private attachAll(): void {
		for (const pane of [...this.panes].sort((a, b) => b.used - a.used)) this.attach(pane);
	}

	forget(pane: Pane): void {
		this.panes.delete(pane);
		if (this.panes.size === 0) this.unlisten();
	}

	private listen(): void {
		const doc = this.deps.doc;
		const onVisibility = () => {
			clearTimeout(this.hiddenTimer);
			this.hiddenTimer = undefined;
			if (doc.visibilityState === "hidden")
				this.hiddenTimer = setTimeout(() => {
					this.hiddenTimer = undefined;
					this.releaseAll();
				}, HIDDEN_RELEASE_MS);
			else this.attachAll();
		};
		doc.addEventListener("visibilitychange", onVisibility);
		// The setting, the page's software mark: either can turn the GPU off (or on again) under open panes.
		const stopWatch = this.deps.watch(() => {
			if (this.usable()) this.attachAll();
			else this.releaseAll();
		});
		this.stop = () => {
			clearTimeout(this.hiddenTimer);
			this.hiddenTimer = undefined;
			doc.removeEventListener("visibilitychange", onVisibility);
			stopWatch();
		};
	}

	private unlisten(): void {
		this.stop?.();
		this.stop = null;
	}
}

let shared: TerminalGpu | null = null;

/** The page's pool, created with the first terminal. */
export function terminalGpu(): TerminalGpu {
	shared ??= new TerminalGpu({
		load: () => import("@xterm/addon-webgl").then(module => module.WebglAddon),
		hardware: () => hardwareWebgl(document),
		doc: document,
		enabled: terminalGpuEnabled,
		watch: listener => {
			const stopSetting = subscribeTerminalAppearance(listener);
			const marks = new MutationObserver(listener);
			marks.observe(document.documentElement, { attributes: true, attributeFilter: ["data-gpu"] });
			return () => {
				stopSetting();
				marks.disconnect();
			};
		},
	});
	return shared;
}

/**
 * Draws `terminal` with the GPU where it can, for as long as the terminal lives: the returned addon goes with
 * `terminal.dispose()`, which releases the context, so every path that ends a screen gives it back. A focus inside the
 * screen counts as a use.
 */
export function trackTerminalGpu(terminal: Terminal, pool: TerminalGpu = terminalGpu()): TerminalGpuHandle {
	const handle = pool.track(terminal);
	const onFocus = () => handle.touch();
	terminal.element?.addEventListener("focusin", onFocus);
	terminal.loadAddon({
		activate: () => {},
		dispose: () => {
			terminal.element?.removeEventListener("focusin", onFocus);
			handle.dispose();
		},
	});
	return handle;
}
