/**
 * Regression tests for Tauri preload resize coalescing, hit-region deduplication,
 * and zero-double-JSON binary decode/encode paths.
 */
import * as path from "node:path";
import vm from "node:vm";
import { parseHTML } from "linkedom";
import { describe, expect, it, vi } from "vitest";
import type { OmpApi } from "../shared/ipc-types";

const SOURCE = path.resolve(import.meta.dirname, "tauri.ts");

async function buildPreloadScript(): Promise<string> {
	const { build } = await import("vite");
	const result = await build({
		configFile: false,
		logLevel: "silent",
		build: {
			write: false,
			minify: false,
			lib: {
				entry: SOURCE,
				formats: ["iife"],
				name: "OmpTauriPreload",
				fileName: () => "tauri.js",
			},
		},
	});
	const output = Array.isArray(result) ? result[0] : result;
	if (!("output" in output)) throw new Error("Expected rollup build output");
	const chunk = output.output.find(item => item.type === "chunk");
	if (chunk?.type !== "chunk") throw new Error("Missing preload chunk");
	return chunk.code;
}

const preloadScriptPromise = buildPreloadScript();

interface PreloadHarnessOptions {
	initialWidth?: number;
	platform?: string;
	onRegions?: (payload: { width: number; height: number; cells: unknown[] }) => unknown | Promise<unknown>;
	onWindowControl?: (payload: Record<string, unknown>) => unknown | Promise<unknown>;
	onInvoke?: (channel: string, args: unknown[]) => unknown | Promise<unknown>;
	invokeError?: string;
}

async function createPreloadHarness(options: PreloadHarnessOptions = {}) {
	const script = await preloadScriptPromise;
	const dom = parseHTML(
		`<html><body><header data-desktop-titlebar=""><button data-caption="minimize"></button><button data-caption="maximize"></button><button data-caption="close"></button></header></body></html>`,
	);
	let innerWidth = options.initialWidth ?? 1000;
	Object.defineProperty(dom.document, "readyState", { value: "complete", configurable: true });
	// linkedom's css-select does not recognize the CSS Popover `:popover-open` pseudo-class.
	const origMatches = dom.Element.prototype.matches;
	dom.Element.prototype.matches = function (this: Element, selector: string) {
		return origMatches.call(this, selector.replaceAll(",[popover]:popover-open", ""));
	} as typeof origMatches;
	const bar = dom.document.querySelector("[data-desktop-titlebar]") as HTMLElement;
	const minBtn = dom.document.querySelector('[data-caption="minimize"]') as HTMLElement;
	const maxBtn = dom.document.querySelector('[data-caption="maximize"]') as HTMLElement;
	const closeBtn = dom.document.querySelector('[data-caption="close"]') as HTMLElement;
	const rect = (left: number, top: number, right: number, bottom: number) =>
		({ left, top, right, bottom, width: right - left, height: bottom - top }) as DOMRect;
	bar.getBoundingClientRect = () => rect(0, 0, innerWidth, 36);
	minBtn.getBoundingClientRect = () => rect(innerWidth - 138, 0, innerWidth - 92, 36);
	maxBtn.getBoundingClientRect = () => rect(innerWidth - 92, 0, innerWidth - 46, 36);
	closeBtn.getBoundingClientRect = () => rect(innerWidth - 46, 0, innerWidth, 36);
	dom.document.elementFromPoint = () => null;

	let nextFrame = 1;
	const frames = new Map<number, () => void>();
	const runFrames = () => {
		const pending = [...frames.values()];
		frames.clear();
		for (const fn of pending) fn();
	};

	const regionPayloads: Array<{ width: number; height: number; cells: unknown[] }> = [];
	const windowControls: Array<Record<string, unknown>> = [];
	const resizeListeners: Array<() => void> = [];
	const mutations: Array<(records: Array<{ target: Node }>) => void> = [];
	const context: Record<string, unknown> = {
		console,
		Uint8Array,
		ArrayBuffer,
		Promise,
		Map,
		Set,
		Object,
		Number,
		Math,
		JSON,
		Error,
		String,
		Date,
		btoa,
		atob,
		Element: dom.Element,
		document: dom.document,
		navigator: { userAgent: "test", platform: options.platform ?? "Win32" },
		location: { protocol: "http:", host: "app.localhost", pathname: "/index.html" },
		devicePixelRatio: 1,
		setTimeout: globalThis.setTimeout,
		clearTimeout: globalThis.clearTimeout,
		requestAnimationFrame: (cb: () => void) => {
			const id = nextFrame++;
			frames.set(id, cb);
			return id;
		},
		cancelAnimationFrame: (id: number) => {
			frames.delete(id);
		},
		getComputedStyle: () => ({ visibility: "visible", pointerEvents: "auto" }),
		MutationObserver: class {
			constructor(callback: (records: Array<{ target: Node }>) => void) {
				mutations.push(callback);
			}
			observe(): void {}
			disconnect(): void {}
		},
		ResizeObserver: class {
			observe(): void {}
			unobserve(): void {}
			disconnect(): void {}
		},
		addEventListener: (event: string, listener: () => void) => {
			if (event === "resize") resizeListeners.push(listener);
		},
		removeEventListener: () => {},
		__TAURI_INTERNALS__: {
			invoke: async (_command: string, args: { kind: string; payload: string }) => {
				const payload = JSON.parse(args.payload);
				if (args.kind === "ready") return { generation: 1 };
				if (args.kind === "windowControl") {
					windowControls.push(payload);
					if (payload.action === "regions") {
						const entry = { width: payload.width, height: payload.height, cells: payload.cells };
						regionPayloads.push(entry);
						return options.onRegions ? await options.onRegions(entry) : null;
					}
					return options.onWindowControl ? await options.onWindowControl(payload) : null;
				}
				if (args.kind === "invoke" && options.invokeError) return { error: { message: options.invokeError } };
				if (args.kind === "invoke" && options.onInvoke) {
					return { value: await options.onInvoke(payload.channel, payload.args) };
				}
				return { value: null };
			},
		},
	};
	Object.defineProperty(context, "innerWidth", { get: () => innerWidth });
	context.window = context;
	context.top = context;

	const flushMicrotasks = async () => {
		for (let i = 0; i < 8; i++) await Promise.resolve();
	};
	vm.runInNewContext(`{const OMP_WINDOW_KEY = "test-key";\n${script}\n}`, context);
	const push = context.__ompTauriPush as (gen: number, msg: unknown) => Promise<void>;
	return {
		context,
		dom,
		bar,
		frames,
		regionPayloads,
		windowControls,
		resizeListeners,
		runFrames,
		flushMicrotasks,
		push,
		setWidth: (w: number) => {
			innerWidth = w;
		},
		mutate: (target: Node) => {
			for (const callback of mutations) callback([{ target }]);
		},
		fireResize: () => {
			for (const listener of resizeListeners) listener();
		},
	};
}

describe("tauri preload refusals", () => {
	it.each(["rejected", "answered"])("keeps %s vault failures out of diagnostics and renderer errors", async kind => {
		const secret = "synthetic-test-only";
		const reflected = new Error(`vault failure ${secret}`);
		const harness = await createPreloadHarness(
			kind === "rejected" ? { onInvoke: () => Promise.reject(reflected) } : { invokeError: reflected.message },
		);
		const { omp, __ompDiagnostics } = harness.context as {
			omp: OmpApi;
			__ompDiagnostics: { events: string[]; calls: { failed: number } };
		};
		if (!omp.preview.vault) throw new Error("Native vault unavailable");
		const failure = await omp.preview
			.vault({ action: "vaultSave", url: "https://example.org/", account: "Test", field: "password", secret })
			.then(
				() => "",
				(error: Error) => error.message,
			);
		expect(__ompDiagnostics.calls.failed).toBe(1);
		expect(JSON.stringify(__ompDiagnostics.events).includes(secret)).toBe(false);
		expect(failure).toBe("Preview vault operation failed");
	});

	it("names a refusal's code in its message once, and only a code the page words", async () => {
		const refusals: Record<string, { code: string; message: string }> = {
			"a:known": { code: "already_answered", message: "Another window already answered this request" },
			"a:named": { code: "port_error", message: "[remote_offline] Studio is offline" },
			"a:unknown": { code: "tool_error", message: "No such tool" },
		};
		let channel = "";
		const h = await createPreloadHarness({ onInvoke: () => Promise.reject(refusals[channel]) });
		const api = (h.context as { omp: OmpApi }).omp;
		const refused = async (name: string) => {
			channel = name;
			return api.tabs.list().then(
				() => "",
				(error: Error) => error.message,
			);
		};
		expect(await refused("a:known")).toBe("[already_answered] Another window already answered this request");
		expect(await refused("a:named")).toBe("[remote_offline] Studio is offline");
		expect(await refused("a:unknown")).toBe("No such tool");
	});
});

describe("tauri preload watchCaptionRegions resize coalescing & deduplication", () => {
	it("coalesces 50 rapid resize events into one bounded regions IPC call and flushes immediately on resize-settled", async () => {
		vi.useFakeTimers();
		try {
			const h = await createPreloadHarness({ initialWidth: 1000 });
			// Initial mount syncs once after ready resolves.
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(1);
			expect(h.regionPayloads[0]?.width).toBe(1000);

			// 50 rapid resize events (every 5ms) must coalesce without spamming IPC mid-burst.
			for (let i = 1; i <= 50; i++) {
				h.setWidth(1000 + i * 10);
				h.fireResize();
				vi.advanceTimersByTime(5);
				h.runFrames();
			}
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(1);

			// Once resize settles (60ms), exactly one regions IPC fires with the final width (1500).
			vi.advanceTimersByTime(60);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(2);
			expect(h.regionPayloads[1]?.width).toBe(1500);

			// Subsequent identical resize triggers no redundant IPC after settling (deduplicated).
			h.fireResize();
			vi.advanceTimersByTime(60);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(2);

			// Native WM_EXITSIZEMOVE push (`window-chrome:resize-settled`) flushes immediately on next rAF.
			h.setWidth(1280);
			await h.push(1, { channel: "window-chrome:resize-settled", args: [] });
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(3);
			expect(h.regionPayloads[2]?.width).toBe(1280);
		} finally {
			vi.useRealTimers();
		}
	});

	it("never lets an out-of-order late-resolving or deferred in-drag response clobber a newer resize-settled invalidation", async () => {
		vi.useFakeTimers();
		try {
			const pendingResolvers: Array<(value: unknown) => void> = [];
			const h = await createPreloadHarness({
				initialWidth: 900,
				onRegions: () =>
					new Promise(resolve => {
						pendingResolvers.push(resolve);
					}),
			});

			// 1. Start an initial 900px regions request and keep it in-flight.
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(1);
			expect(h.regionPayloads[0]?.width).toBe(900);
			expect(pendingResolvers).toHaveLength(1);

			// 2. While 900px is still in-flight, user finishes resizing to 1200px and native sends resize-settled.
			h.setWidth(1200);
			await h.push(1, { channel: "window-chrome:resize-settled", args: [] });
			// Even a stray resize while in-flight must not delay the pending immediate flush.
			h.fireResize();
			await h.flushMicrotasks();

			// 3. Earlier 900px request resolves late. Its stale sequence must NOT poison `sent` or block 1200px.
			pendingResolvers.shift()?.(null);
			await h.flushMicrotasks();
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(2);
			expect(h.regionPayloads[1]?.width).toBe(1200);

			// 4. Resolve 1200px as deferred (in_size_move on native): must NOT cache `sent`, so even
			//    an identical 1200px settled sync re-sends instead of being skipped.
			pendingResolvers.shift()?.({ deferred: true });
			await h.flushMicrotasks();
			await h.push(1, { channel: "window-chrome:resize-settled", args: [] });
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(3);
			expect(h.regionPayloads[2]?.width).toBe(1200);

			// 5. Same-width out-of-order race: 1200px request in-flight, resize-settled arrives (e.g. bounced
			//    1200 -> 1400 -> 1200), then old 1200px resolves with null -> must still send fresh 1200px!
			await h.push(1, { channel: "window-chrome:resize-settled", args: [] });
			pendingResolvers.shift()?.(null);
			await h.flushMicrotasks();
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(4);
			expect(h.regionPayloads[3]?.width).toBe(1200);

			// Resolving the latest request caches `sent`; an idle duplicate resize is then skipped.
			pendingResolvers.shift()?.(null);
			await h.flushMicrotasks();
			h.fireResize();
			vi.advanceTimersByTime(60);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(4);
		} finally {
			vi.useRealTimers();
		}
	});

	it("does not cancel an already-scheduled immediate flush frame when resize fires before rAF", async () => {
		vi.useFakeTimers();
		try {
			const h = await createPreloadHarness({ initialWidth: 1000 });
			// Initial mount already scheduled an immediate first-paint rAF.
			expect(h.frames.size).toBe(1);

			// A resize event arriving before that rAF must NOT cancel the immediate first-paint flush.
			h.fireResize();
			expect(h.frames.size).toBe(1);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(1);
			expect(h.regionPayloads[0]?.width).toBe(1000);

			// Same for maximize/restore (`window-chrome:state`) followed immediately by a window resize event.
			h.setWidth(1600);
			await h.push(1, { channel: "window-chrome:state", args: [{ maximized: true, fullscreen: false }] });
			expect(h.frames.size).toBe(1);
			h.fireResize();
			expect(h.frames.size).toBe(1);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads).toHaveLength(2);
			expect(h.regionPayloads[1]?.width).toBe(1600);
		} finally {
			vi.useRealTimers();
		}
	});

	it("decode ignores inherited $bin properties, decodes nested own $bin on non-plain objects into plain objects, and preserves null-prototype and built-in objects", async () => {
		const protoWithBin = Object.create({ $bin: btoa("evil"), secret: "hidden" }) as Record<string, unknown>;
		protoWithBin.label = "inherited";
		protoWithBin.nested = { $bin: btoa("nested") };
		const nullProto = Object.assign(Object.create(null) as Record<string, unknown>, {
			data: { $bin: btoa("ok") },
			name: "null-proto",
		});
		const timestamp = new Date("2026-11-30T00:00:00.000Z");

		const h = await createPreloadHarness({
			onInvoke: () => ({ protoWithBin, nullProto, timestamp }),
		});
		await h.flushMicrotasks();

		const api = h.context.omp as {
			terminal: { shells: (tabId: string) => Promise<unknown> };
		};
		const invokeOut = (await api.terminal.shells("tab-1")) as {
			protoWithBin: Record<string, unknown>;
			nullProto: Record<string, unknown>;
			timestamp: unknown;
		};
		expect(invokeOut.protoWithBin).not.toBeInstanceOf(Uint8Array);
		expect("$bin" in invokeOut.protoWithBin).toBe(false);
		expect("secret" in invokeOut.protoWithBin).toBe(false);
		expect(invokeOut.protoWithBin.label).toBe("inherited");
		expect(invokeOut.protoWithBin.nested).toBeInstanceOf(Uint8Array);
		expect(Array.from(invokeOut.protoWithBin.nested as Uint8Array)).toEqual([110, 101, 115, 116, 101, 100]);
		expect(invokeOut.timestamp).toBe(timestamp);
		expect(Object.getPrototypeOf(invokeOut.nullProto)).toBeNull();
		expect(invokeOut.nullProto.data).toBeInstanceOf(Uint8Array);
		expect(Array.from(invokeOut.nullProto.data as Uint8Array)).toEqual([111, 107]);
		expect(invokeOut.nullProto.name).toBe("null-proto");
	});

	it("does not measure the row again for what moves inside a no-drag box, such as a bot's breathing face", async () => {
		const h = await createPreloadHarness();
		const strip = h.dom.document.createElement("div");
		strip.innerHTML = '<span class="omp-face-breath"></span>';
		const buttons = h.dom.document.createElement("div");
		buttons.append(...h.bar.querySelectorAll("[data-caption]"));
		for (const box of [strip, buttons]) {
			box.className = "no-drag";
			box.getBoundingClientRect = () => ({ left: 0, top: 0, right: 100, bottom: 36 }) as DOMRect;
		}
		h.bar.append(strip, buttons);
		h.runFrames();
		await h.flushMicrotasks();
		expect(h.frames.size).toBe(0);

		const breath = strip.querySelector(".omp-face-breath");
		h.mutate(breath as unknown as Node);
		expect(h.frames.size).toBe(0);

		// The box itself, a caption button and the row still count.
		for (const target of [strip, buttons.querySelector("[data-caption]"), h.bar]) {
			h.mutate(target as unknown as Node);
			expect(h.frames.size).toBe(1);
			h.runFrames();
			await h.flushMicrotasks();
		}
	});

	it("clears cached sent key on regions invoke failure so A -> B(fail) -> A sends all 3 calls", async () => {
		vi.useFakeTimers();
		try {
			let failNext = false;
			const h = await createPreloadHarness({
				initialWidth: 1000,
				onRegions: () => {
					if (failNext) {
						failNext = false;
						throw new Error("SetWindowPos failed");
					}
					return null;
				},
			});

			// 1. Send A (1000px) -> succeeds and caches key A.
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads.map(p => p.width)).toEqual([1000]);

			// 2. Resize to B (1200px) -> fails, clearing cached sent key.
			failNext = true;
			h.setWidth(1200);
			h.fireResize();
			vi.advanceTimersByTime(60);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads.map(p => p.width)).toEqual([1000, 1200]);

			// 3. Return to A (1000px) -> must NOT be skipped; sends 3rd call.
			h.setWidth(1000);
			h.fireResize();
			vi.advanceTimersByTime(60);
			h.runFrames();
			await h.flushMicrotasks();
			expect(h.regionPayloads.map(p => p.width)).toEqual([1000, 1200, 1000]);
		} finally {
			vi.useRealTimers();
		}
	});
});

describe("tauri preload macOS watchMacDrag double-click and drag routing", () => {
	function makeMouse(
		DomEvent: typeof Event,
		type: "mousedown" | "mousemove" | "mouseup",
		detail: number,
		clientX: number,
		clientY: number,
	) {
		const event = new DomEvent(type, { bubbles: true, cancelable: true }) as Event & {
			isTrusted: boolean;
			button: number;
			ctrlKey: boolean;
			detail: number;
			clientX: number;
			clientY: number;
		};
		Object.defineProperties(event, {
			isTrusted: { value: true },
			button: { value: 0 },
			ctrlKey: { value: false },
			detail: { value: detail },
			clientX: { value: clientX },
			clientY: { value: clientY },
		});
		return event;
	}

	it("sends drag only on detail=1, prevents default on detail=2, tolerates <=4px trackpad jitter, and rejects >4px drag", async () => {
		const h = await createPreloadHarness({ platform: "MacIntel" });
		await h.flushMicrotasks();

		// Click 1: mousedown(detail=1) triggers drag; mouseup(detail=1) does not trigger doubleClick.
		const down1 = makeMouse(h.dom.Event, "mousedown", 1, 240, 18);
		h.bar.dispatchEvent(down1);
		expect(down1.defaultPrevented).toBe(true);
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mouseup", 1, 240, 18));
		await h.flushMicrotasks();
		expect(h.windowControls.map(c => c.action)).toEqual(["drag"]);

		// Click 2 with 3px jitter: mousedown(detail=2) prevents default and does NOT send drag;
		// mouseup(detail=2) sends doubleClick with mouseup coordinates.
		const down2 = makeMouse(h.dom.Event, "mousedown", 2, 240, 18);
		h.bar.dispatchEvent(down2);
		expect(down2.defaultPrevented).toBe(true);
		await h.flushMicrotasks();
		expect(h.windowControls.map(c => c.action)).toEqual(["drag"]);

		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mouseup", 2, 243, 20));
		await h.flushMicrotasks();
		expect(h.windowControls.map(c => ({ action: c.action, x: c.x, y: c.y }))).toEqual([
			{ action: "drag", x: 240, y: 18 },
			{ action: "doubleClick", x: 243, y: 20 },
		]);

		// Click 2 moved >4px between down and up: treated as drag/cancel, not doubleClick.
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousedown", 2, 240, 18));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mouseup", 2, 250, 18));
		await h.flushMicrotasks();
		expect(h.windowControls).toHaveLength(2);
	});

	it("cancels doubleClick when pointer moves >4px away and returns near start (x=240 -> 265 -> 243)", async () => {
		const h = await createPreloadHarness({ platform: "MacIntel" });
		await h.flushMicrotasks();

		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousedown", 2, 240, 18));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousemove", 0, 265, 18));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mouseup", 2, 243, 18));
		await h.flushMicrotasks();
		expect(h.windowControls).toHaveLength(0);

		// Also rejects vertical excursion >4px that returns within tolerance.
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousedown", 2, 240, 18));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousemove", 0, 240, 25));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mouseup", 2, 240, 19));
		await h.flushMicrotasks();
		expect(h.windowControls).toHaveLength(0);

		// Movement staying within <=4px still fires doubleClick.
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousedown", 2, 240, 18));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mousemove", 0, 244, 21));
		h.bar.dispatchEvent(makeMouse(h.dom.Event, "mouseup", 2, 242, 19));
		await h.flushMicrotasks();
		expect(h.windowControls.map(c => ({ action: c.action, x: c.x, y: c.y }))).toEqual([
			{ action: "doubleClick", x: 242, y: 19 },
		]);
	});
});
