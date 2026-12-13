/**
 * The catalog's `Model3D` (docs/design/a2ui.md §4): a remote model is never fetched, only a local path with a model's
 * suffix (glb, gltf, obj, fbx, stl, ply, dae) is read, a page with no WebGL says so without loading the viewer, and the viewer reads the file through
 * `fs.readBinary` under the viewer's own limit.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { MODEL3D_MAX_BYTES } from "../model3d/model-files";
import { click, mounted, sessionOf } from "./views-test-kit";

type Read = { path: string; maxBytes: unknown; tabId: unknown };

/**
 * A `window.omp` that records every file read and link opened; `answer` is what a read gives. linkedom's window reads
 * what it does not define from the global object, so the fake is there before a surface mounts.
 */
function installOmp(answer: (path: string) => unknown = () => undefined) {
	const reads: Read[] = [];
	const opened: string[] = [];
	const omp = {
		fs: {
			readBinary: async (path: string, maxBytes?: unknown, tabId?: unknown) => {
				reads.push({ path, maxBytes, tabId });
				return answer(path);
			},
		},
		system: { openExternal: async (url: string) => void opened.push(url) },
	};
	Object.assign(globalThis, { omp });
	return { reads, opened };
}

afterEach(() => {
	Reflect.deleteProperty(globalThis, "omp");
});

const model = (props: Record<string, unknown>) => sessionOf([{ id: "root", component: "Model3D", ...props }]);
const failure = (document: Document) =>
	document.querySelector("[data-a2ui-model3d-failed]")?.getAttribute("data-a2ui-model3d-failed");
const frameHeight = (document: Document) =>
	(document.querySelector("[data-a2ui-model3d-frame]") as HTMLElement | null)?.style.height;

describe("A2UI Model3D", () => {
	it("keeps a remote model one click away and never reads or fetches it", async () => {
		const url = "https://example.com/models/robot.glb";
		const { reads, opened } = installOmp();
		await mounted(model({ url, description: "The robot" }), false, async document => {
			const chip = document.querySelector('[data-a2ui-model3d="remote"]');
			expect(chip?.getAttribute("title")).toBe(url);
			expect(chip?.textContent).toBe("The robotOpen");
			expect(document.querySelector("[data-a2ui-model3d-frame], canvas, figure")).toBeNull();
			await click(chip?.querySelector("a") ?? null);
			expect(opened).toEqual([url]);
			expect(reads).toEqual([]);
		});
		await mounted(model({ url: "//example.com/robot.gltf?v=2" }), false, document => {
			const chip = document.querySelector('[data-a2ui-model3d="remote"]');
			expect(chip?.textContent).toBe("Remote 3D model not loadedOpen");
			expect(chip?.querySelector("a")?.getAttribute("href")).toBe("https://example.com/robot.gltf?v=2");
		});
	});

	it("refuses anything but a local model path without a read", async () => {
		const refused = [
			"data:model/gltf-binary;base64,Z2xURgIAAAA=",
			"blob:https://example.com/3f0c",
			"\\\\server\\share\\robot.glb",
			"file://server/share/robot.glb",
			"/etc/passwd",
			"/models/robot.glb.txt",
			"/models/robot.glb?raw=1",
			"/models/robot.glb%00.png",
			"/models/robot.mtl",
			"/models/robot.usdz",
			"/models/robot.obj.bak",
		];
		for (const url of refused) {
			const { reads } = installOmp();
			await mounted(model({ url, description: "A model" }), false, async document => {
				await act(async () => {});
				expect(document.querySelector("[data-a2ui-model3d]")?.getAttribute("data-a2ui-model3d"), url).toBe(
					"refused",
				);
				expect(failure(document)).toBe("unreadable");
				expect(document.querySelector("[data-a2ui-model3d-frame], canvas")).toBeNull();
				expect(reads).toEqual([]);
			});
		}
		// A url the data model would build, or none at all, names no file: nothing is drawn as a viewer or read.
		for (const url of [{ "@path": "/url" }, undefined, 7]) {
			const session = sessionOf([{ id: "root", component: "Model3D", url }], { url: "/models/robot.glb" });
			const { reads } = installOmp();
			await mounted(session, false, async document => {
				await act(async () => {});
				expect(document.querySelector('[data-a2ui-model3d="local"], [data-a2ui-model3d-frame], canvas')).toBeNull();
				expect(reads).toEqual([]);
			});
		}
	});

	it("says a page with no WebGL cannot draw 3D, without loading the viewer or reading the file", async () => {
		for (const url of [
			"/models/robot.glb",
			"file:///models/Robot%20Arm.GLTF",
			"out/robot.glb",
			"/models/crate.obj",
			"/models/hero.FBX",
			"/scans/part.stl",
			"/scans/cloud.ply",
			"/models/room.dae",
		]) {
			const { reads } = installOmp();
			await mounted(model({ url, height: 600 }), false, async document => {
				await act(async () => {});
				expect(document.querySelector("[data-a2ui-model3d]")?.getAttribute("data-a2ui-model3d")).toBe("local");
				expect(failure(document)).toBe("webgl");
				expect(document.querySelector("[data-a2ui-model3d-failed]")?.textContent).toBe(
					"3D can't be drawn on this device.",
				);
				// A frame that shows only a reason is as short as a viewer may be.
				expect(frameHeight(document)).toBe("160px");
				expect(document.querySelector("[data-a2ui-model3d-stage], [data-a2ui-model3d-controls]")).toBeNull();
				expect(document.querySelector("figure")?.getAttribute("aria-label")).toBe("3D model");
				expect(reads).toEqual([]);
			});
		}
		await mounted(model({ url: "/models/robot.glb", description: "Robot arm" }), false, document => {
			const figure = document.querySelector("figure");
			expect(figure?.hasAttribute("aria-label")).toBe(false);
			expect(figure?.querySelector("figcaption")?.textContent).toBe("Robot arm");
		});
	});

	// Last in this file: once a page has given a WebGL 2 context the view remembers it for every later frame.
	it("loads the viewer for a page with WebGL: a frame of the asked height that reads the model from the tab", async () => {
		// The viewer's chunk is in the module cache, so the lazy view resolves while the surface mounts.
		await import("../model3d/Model3DViewer");
		// linkedom's canvas has no context; this one answers the view's probe and nothing three.js could draw on.
		const canvas = Object.getPrototypeOf(parseHTML("<html></html>").document.createElement("canvas")) as {
			getContext: (kind: string) => unknown;
		};
		const original = canvas.getContext;
		canvas.getContext = kind => (kind === "webgl2" ? { getExtension: () => null } : null);
		const missing = {
			ok: false,
			data: new Uint8Array(),
			mime: "application/octet-stream",
			size: 0,
			truncated: false,
			code: "file_not_found",
		};
		try {
			for (const [height, drawn] of [
				[undefined, "340px"],
				[9999, "720px"],
				[12, "160px"],
				[412.4, "412px"],
			] as const) {
				let answer: (() => void) | undefined;
				const { reads } = installOmp(() => new Promise(resolve => (answer = () => resolve(missing))));
				const session = model({ url: "file:///models/Robot%20Arm.glb", height, showGrid: true });
				await mounted(session, false, async document => {
					// While the file is read the frame has the asked height, kept in range.
					expect(frameHeight(document)).toBe(drawn);
					expect(failure(document)).toBeUndefined();
					expect(reads).toEqual([
						{ path: "/models/Robot Arm.glb", maxBytes: MODEL3D_MAX_BYTES, tabId: undefined },
					]);
					expect(document.querySelector("[data-a2ui-model3d-stage]")).not.toBeNull();

					// The file is not there: the frame says so, as short as a reason needs, with no toolbar.
					await act(async () => answer?.());
					expect(failure(document)).toBe("unreadable");
					expect(frameHeight(document)).toBe("160px");
					expect(document.querySelector("[data-a2ui-model3d-controls]")).toBeNull();

					// Retry reads it again, at the asked height.
					const retry = [...document.querySelectorAll("button")].find(button => button.textContent === "Retry");
					await click(retry ?? null);
					expect(reads).toHaveLength(2);
					expect(frameHeight(document)).toBe(drawn);
				});
			}
		} finally {
			canvas.getContext = original;
		}
	});
});
