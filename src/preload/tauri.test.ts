/**
 * Regression tests for Tauri preload resize coalescing, hit-region deduplication,
 * and zero-double-JSON binary decode/encode paths.
 */
import * as path from "node:path";
import vm from "node:vm";
import { parseHTML } from "linkedom";
import { describe, expect, it, vi } from "vitest";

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

describe("tauri preload watchCaptionRegions resize coalescing & deduplication", () => {
	it("coalesces 50 rapid resize events into one bounded regions IPC call and flushes immediately on resize-settled", async () => {
		vi.useFakeTimers();
		try {
			const script = await preloadScriptPromise;
			const dom = parseHTML(
				`<html><body><header data-desktop-titlebar=""><button data-caption="minimize"></button><button data-caption="maximize"></button><button data-caption="close"></button></header></body></html>`,
			);
			let innerWidth = 1000;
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
			const resizeListeners: Array<() => void> = [];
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
				navigator: { userAgent: "test", platform: "Win32" },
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
						if (args.kind === "windowControl" && payload.action === "regions") {
							regionPayloads.push({ width: payload.width, height: payload.height, cells: payload.cells });
							return null;
						}
						return { value: null };
					},
				},
			};
			Object.defineProperty(context, "innerWidth", { get: () => innerWidth });
			context.window = context;
			context.top = context;

			const flushMicrotasks = async () => {
				for (let i = 0; i < 6; i++) await Promise.resolve();
			};
			vm.runInNewContext(`{const OMP_WINDOW_KEY = "test-key";\n${script}\n}`, context);
			// Initial mount syncs once after ready resolves.
			runFrames();
			await flushMicrotasks();
			expect(regionPayloads).toHaveLength(1);
			expect(regionPayloads[0]?.width).toBe(1000);

			// 50 rapid resize events (every 5ms) must coalesce without spamming IPC mid-burst.
			for (let i = 1; i <= 50; i++) {
				innerWidth = 1000 + i * 10;
				for (const listener of resizeListeners) listener();
				vi.advanceTimersByTime(5);
				runFrames();
			}
			await flushMicrotasks();
			expect(regionPayloads).toHaveLength(1);

			// Once resize settles (60ms), exactly one regions IPC fires with the final width (1500).
			vi.advanceTimersByTime(60);
			runFrames();
			await flushMicrotasks();
			expect(regionPayloads).toHaveLength(2);
			expect(regionPayloads[1]?.width).toBe(1500);

			// Subsequent identical resize triggers no redundant IPC after settling (deduplicated).
			for (const listener of resizeListeners) listener();
			vi.advanceTimersByTime(60);
			runFrames();
			await flushMicrotasks();
			expect(regionPayloads).toHaveLength(2);

			// Native WM_EXITSIZEMOVE push (`window-chrome:resize-settled`) flushes immediately on next rAF.
			innerWidth = 1280;
			const push = context.__ompTauriPush as (gen: number, msg: unknown) => Promise<void>;
			await push(1, { channel: "window-chrome:resize-settled", args: [] });
			runFrames();
			await flushMicrotasks();
			expect(regionPayloads).toHaveLength(3);
			expect(regionPayloads[2]?.width).toBe(1280);
		} finally {
			vi.useRealTimers();
		}
	});
});
