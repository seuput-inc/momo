/**
 * The page `e2e/terminal-gpu.e2e.ts` drives in Chromium and WebKit: real xterm screens drawn through the app's own GPU
 * lifecycle (`src/renderer/lib/terminal-gpu.ts`), with every WebGL2 context the page makes counted, so a spec can ask
 * how many are still live. `?nowebgl` refuses WebGL as a browser without it does.
 */
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { setTerminalGpu } from "../../../src/renderer/lib/terminal-appearance";
import {
	hardwareWebgl,
	TerminalGpu,
	type TerminalGpuHandle,
	trackTerminalGpu,
	type WebglAddonLike,
} from "../../../src/renderer/lib/terminal-gpu";

const contexts: WebGL2RenderingContext[] = [];
const noWebgl = new URLSearchParams(location.search).has("nowebgl");
const canvasProto = HTMLCanvasElement.prototype as unknown as {
	getContext: (this: HTMLCanvasElement, kind: string, options?: unknown) => unknown;
};
const getContext = canvasProto.getContext;
canvasProto.getContext = function (kind, options) {
	if (noWebgl && (kind === "webgl2" || kind === "webgl")) return null;
	const context = getContext.call(this, kind, options);
	if (kind === "webgl2" && context && !contexts.includes(context as WebGL2RenderingContext))
		contexts.push(context as WebGL2RenderingContext);
	return context;
};

interface Pane {
	host: HTMLElement;
	terminal: Terminal;
	handle: TerminalGpuHandle;
}
const panes = new Map<number, Pane>();
let nextId = 0;

/** A pool whose addon throws when built, as WebglAddon does on an old Safari. */
function throwingPool(): TerminalGpu {
	class Refused {
		constructor() {
			throw new Error("Webgl2 is only supported on Safari 16 and above");
		}
	}
	return new TerminalGpu({
		load: async () => Refused as unknown as new () => WebglAddonLike,
		hardware: () => true,
		doc: document,
		enabled: () => true,
		watch: () => () => {},
	});
}

function pane(id: number): Pane {
	const found = panes.get(id);
	if (!found) throw new Error(`no pane ${id}`);
	return found;
}

function mount(options: { big?: boolean; throwing?: boolean } = {}): number {
	const host = document.createElement("div");
	host.className = options.big ? "pane big" : "pane";
	document.getElementById("panes")?.append(host);
	const terminal = new Terminal({ fontSize: 12, scrollback: 10000, fontFamily: "Menlo, monospace" });
	const fit = new FitAddon();
	terminal.loadAddon(fit);
	terminal.open(host);
	fit.fit();
	const handle = trackTerminalGpu(terminal, options.throwing ? throwingPool() : undefined);
	const id = nextId;
	nextId += 1;
	panes.set(id, { host, terminal, handle });
	return id;
}

function write(id: number, data: string): Promise<void> {
	const { promise, resolve } = Promise.withResolvers<void>();
	pane(id).terminal.write(data, resolve);
	return promise;
}

function frame(): Promise<void> {
	const { promise, resolve } = Promise.withResolvers<void>();
	requestAnimationFrame(() => resolve());
	return promise;
}

/** An application log: timestamps, colored levels, a status per line, one line per request. */
function logLines(count: number): string[] {
	const colors = [31, 32, 33, 34, 35, 36, 90, 91, 92, 93];
	const levels = ["INFO ", "WARN ", "DEBUG", "ERROR"];
	return Array.from({ length: count }, (_, index) => {
		const color = colors[index % colors.length];
		const ok = index % 7 !== 0;
		const stamp = `2026-12-02T10:${String(index % 60).padStart(2, "0")}:00.${String(index % 1000).padStart(3, "0")}Z`;
		return `\x1b[90m${stamp}\x1b[0m \x1b[1;${color}m${levels[index % 4]}\x1b[0m [worker-${index % 16}] request id=${((index * 2654435761) >>> 0).toString(16)} path=/api/v1/items/${index} status=\x1b[${ok ? 32 : 31}m${ok ? 200 : 500}\x1b[0m took=${(index % 997) / 10}ms`;
	});
}

/** 64 KB answers, as the terminal poll's budget cuts them (`TERMINAL_OUTPUT_BUDGET`). */
function chunks(lines: string[]): string[] {
	const out: string[] = [];
	let chunk = "";
	for (const line of lines) {
		chunk += `${line}\r\n`;
		if (chunk.length >= 64 * 1024) {
			out.push(chunk);
			chunk = "";
		}
	}
	if (chunk) out.push(chunk);
	return out;
}

async function waitRenderer(id: number, want: "gpu" | "dom", ms = 3000): Promise<boolean> {
	const end = performance.now() + ms;
	while (performance.now() < end) {
		if (pane(id).handle.renderer() === want) return true;
		await frame();
	}
	return pane(id).handle.renderer() === want;
}

/**
 * Replays the same log through one big screen and times every frame meanwhile. `burst`: 64 KB answers back to back;
 * `paced`: 100 lines a frame, a log that keeps coming; `scroll`: the full scrollback, then 600 frames of scrolling back
 * through it three lines at a time.
 */
async function bench(renderer: "gpu" | "dom", lines: number, mode: "burst" | "paced" | "scroll") {
	setTerminalGpu(renderer === "gpu");
	const id = mount({ big: true });
	const drawn = await waitRenderer(id, renderer);
	const { terminal } = pane(id);
	const log = logLines(lines);
	await frame();
	await frame();
	const frames: number[] = [];
	let last = performance.now();
	let running = true;
	const tick = (now: number) => {
		frames.push(now - last);
		last = now;
		if (running) requestAnimationFrame(tick);
	};
	requestAnimationFrame(now => {
		last = now;
		requestAnimationFrame(tick);
	});
	const started = performance.now();
	let measuredFrom = started;
	if (mode === "paced") {
		for (let index = 0; index < log.length; index += 100) {
			await write(id, `${log.slice(index, index + 100).join("\r\n")}\r\n`);
			await frame();
		}
	} else {
		for (const chunk of chunks(log)) await write(id, chunk);
		if (mode === "scroll") {
			await frame();
			frames.length = 0;
			measuredFrom = performance.now();
			for (let step = 0; step < 600; step += 1) {
				terminal.scrollLines(-3);
				await frame();
			}
		}
	}
	await frame();
	await frame();
	const totalMs = performance.now() - measuredFrom;
	running = false;
	const sorted = [...frames].sort((a, b) => a - b);
	const at = (share: number) => sorted[Math.min(sorted.length - 1, Math.floor(share * sorted.length))] ?? 0;
	const result = {
		renderer: pane(id).handle.renderer(),
		drawn,
		cols: terminal.cols,
		rows: terminal.rows,
		frames: frames.length,
		totalMs,
		p50: at(0.5),
		p95: at(0.95),
		p99: at(0.99),
		max: sorted.at(-1) ?? 0,
		// A frame past 1.5 vsyncs at 60 Hz missed at least one.
		dropped: frames.filter(ms => ms > 25).length,
		bufferLines: terminal.buffer.active.length,
	};
	return result;
}

const harness = {
	hardware: () => hardwareWebgl(document),
	mount,
	write,
	bench,
	setGpu: setTerminalGpu,
	renderer: (id: number) => pane(id).handle.renderer(),
	waitRenderer,
	/** WebGL2 contexts made on this page that are not lost (the hardware probe's is lost at once). */
	live: () => contexts.filter(context => !context.isContextLost()).length,
	made: () => contexts.length,
	select: (id: number, column: number, row: number, length: number) => pane(id).terminal.select(column, row, length),
	state: (id: number) => {
		const { terminal, host } = pane(id);
		const buffer = terminal.buffer.active;
		const text: string[] = [];
		for (let row = 0; row < buffer.length; row += 1) text.push(buffer.getLine(row)?.translateToString(true) ?? "");
		return {
			text: text.join("\n").trimEnd(),
			length: buffer.length,
			cursor: { x: buffer.cursorX, y: buffer.cursorY, base: buffer.baseY },
			selection: terminal.getSelection(),
			// The DOM renderer paints a selection as boxes in `.xterm-selection`; WebGL draws it on its canvas.
			selectionBoxes: host.querySelectorAll(".xterm-selection div").length,
			// What the DOM renderer drew on screen: its rows' text.
			domRows: [...host.querySelectorAll(".xterm-rows > div")].map(row => row.textContent ?? ""),
			canvases: host.querySelectorAll("canvas").length,
		};
	},
	/** Loses the pane's WebGL context, as a GPU process crash or a driver reset does. */
	loseContext: (id: number) => {
		for (const canvas of pane(id).host.querySelectorAll("canvas")) {
			const context = contexts.find(candidate => candidate.canvas === canvas);
			if (context && !context.isContextLost()) {
				context.getExtension("WEBGL_lose_context")?.loseContext();
				return true;
			}
		}
		return false;
	},
	focus: (id: number) => pane(id).terminal.focus(),
	dispose: (id: number) => {
		const { terminal, host } = pane(id);
		terminal.dispose();
		host.remove();
		panes.delete(id);
	},
};

declare global {
	interface Window {
		gpuHarness: typeof harness;
	}
}
window.gpuHarness = harness;
