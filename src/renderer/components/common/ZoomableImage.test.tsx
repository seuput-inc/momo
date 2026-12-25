import { parseHTML } from "linkedom";
import { act, type ComponentProps, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { motionMs } from "../../lib/motion";
import { SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { useToastStore } from "../../stores/toast";
import { createGalleryRows, GalleryRowsContext } from "./gallery-rows";
import { preloadImageViewer, ZoomableImage } from "./ZoomableImage";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

let container: HTMLElement;
let root: Root;

async function settle(ms = 0): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, ms);
		await promise;
	});
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as Element);
	await act(async () => root.render(<I18nProvider>{element}</I18nProvider>));
	await settle();
}

async function click(element: Element | null): Promise<void> {
	if (!element) throw new Error("missing element");
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});
	await settle();
}

beforeAll(() => preloadImageViewer());

const viewer = () => document.body.querySelector('[role="dialog"]');

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	document.body.innerHTML = "";
	Reflect.deleteProperty(window, "omp");
	vi.unstubAllGlobals();
	useToastStore.setState({ toasts: [] });
});

describe("ZoomableImage", () => {
	describe("of a large file", () => {
		const COPY = "data:image/jpeg;base64,AAAA";
		const releaseMediaStream = vi.fn();
		const mediaStream = vi.fn();
		const decode = vi.fn();
		const image = (props: Partial<ComponentProps<typeof ZoomableImage>> = {}) => (
			<ZoomableImage alt="shot" path="/up/shot.png" reduced src={COPY} {...props} />
		);
		const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("src");

		beforeEach(() => {
			releaseMediaStream.mockReset();
			decode.mockReset().mockResolvedValue(undefined);
			mediaStream.mockReset().mockImplementation(async (path: string) => ({
				ok: true,
				url: `momo-media://stream${path}`,
				mime: "image/png",
				size: 1,
			}));
			vi.stubGlobal(
				"Image",
				class {
					src = "";
					decode = decode;
				},
			);
			Reflect.set(window, "omp", { fs: { mediaStream, releaseMediaStream } });
		});

		it("draws the copy in the chat and the file in the viewer, and lets go of it on close", async () => {
			await mount(image());
			expect(mediaStream).not.toHaveBeenCalled();
			await click(container.querySelector("[data-zoomable-image]"));
			expect(mediaStream).toHaveBeenCalledExactlyOnceWith("/up/shot.png");
			expect(shown()).toBe("momo-media://stream/up/shot.png");
			expect(container.querySelector("img")?.getAttribute("src")).toBe(COPY);
			await click(viewer()?.querySelector('button[aria-label="Close"]') ?? null);
			expect(releaseMediaStream).toHaveBeenCalledExactlyOnceWith("momo-media://stream/up/shot.png");
		});

		it("keeps the copy when the file is gone or does not decode", async () => {
			mediaStream.mockResolvedValueOnce({ ok: false, code: "file_not_found" });
			await mount(image());
			await click(container.querySelector("[data-zoomable-image]"));
			expect(shown()).toBe(COPY);
			await click(viewer()?.querySelector('button[aria-label="Close"]') ?? null);
			decode.mockRejectedValue(new Error("corrupt"));
			await click(container.querySelector("[data-zoomable-image]"));
			expect(shown()).toBe(COPY);
		});

		it("holds one file at a time as the gallery steps", async () => {
			await mount(
				<div className="markdown-body">
					{image()}
					{image({ path: "/up/next.png", alt: "next" })}
					{image({ path: "/up/small.png", alt: "small", reduced: false })}
				</div>,
			);
			await click(container.querySelector("[data-zoomable-image]"));
			await click(viewer()?.querySelector('[aria-label="Next image"]') ?? null);
			expect(shown()).toBe("momo-media://stream/up/next.png");
			expect(releaseMediaStream.mock.calls).toEqual([["momo-media://stream/up/shot.png"]]);
			await click(viewer()?.querySelector('[aria-label="Next image"]') ?? null);
			expect(shown()).toBe(COPY);
			expect(mediaStream).toHaveBeenCalledTimes(2);
			expect(releaseMediaStream).toHaveBeenCalledTimes(2);
		});
	});

	it("opens the picture full size on click, toggles actual size, and closes", async () => {
		await mount(<ZoomableImage alt="screenshot" className="max-h-48" src="data:image/png;base64,AAAA" />);
		expect(viewer()).toBeNull();

		await click(container.querySelector("[data-zoomable-image]"));
		const dialog = viewer();
		expect(dialog?.getAttribute("aria-label")).toBe("screenshot");
		expect(dialog?.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,AAAA");

		const toggle = dialog?.querySelector("[data-image-viewer]") ?? null;
		expect(toggle?.getAttribute("aria-pressed")).toBe("false");
		await click(toggle);
		expect(viewer()?.querySelector("[data-image-viewer]")?.getAttribute("aria-pressed")).toBe("true");

		await click(viewer()?.querySelector('button[aria-label="Close"]') ?? null);
		await settle(motionMs("med") + 20);
		expect(viewer()).toBeNull();

		// Reopening starts fitted again.
		await click(container.querySelector("[data-zoomable-image]"));
		expect(viewer()?.querySelector("[data-image-viewer]")?.getAttribute("aria-pressed")).toBe("false");
	});

	it("zooms, pans by mouse and saves the current slide from the viewport lightbox", async () => {
		const saved: unknown[][] = [];
		Reflect.set(window, "omp", {
			system: {
				saveImage: async (...args: unknown[]) => {
					saved.push(args);
					return { saved: true };
				},
			},
		});
		const gallery = ["First", "Second"].map((alt, i) => ({
			alt,
			src: `data:image/png;base64,${i ? "Ag==" : "AQ=="}`,
		}));
		await mount(<ZoomableImage {...gallery[0]} gallery={gallery} viewport />);
		await click(container.querySelector("[data-zoomable-image]"));
		const target = viewer()?.querySelector<HTMLElement>("[data-image-viewer]");
		if (!target) throw new Error("missing image");
		Object.assign(target, { getBoundingClientRect: () => ({ left: 0, top: 0, width: 400, height: 300 }) });
		const image = target.querySelector("img");
		if (!image) throw new Error("missing picture");
		Object.defineProperties(image, { naturalWidth: { value: 1200 }, naturalHeight: { value: 300 } });
		await click(viewer()?.querySelector('[aria-label="Zoom in"]') ?? null);
		expect(target.querySelector("img")?.style.transform).toBe("translate(-100px, -75px) scale(1.5)");
		const pointer = (type: string, x: number) =>
			act(async () => {
				const e = new Event(type, { bubbles: true });
				Object.assign(e, { pointerId: 1, pointerType: "mouse", button: 0, clientX: x, clientY: x });
				target.dispatchEvent(e);
			});
		await pointer("pointerdown", 150);
		await pointer("pointermove", 200);
		await pointer("pointerup", 200);
		await click(target);
		expect(target.querySelector("img")?.style.transform).toBe("translate(-50px, -75px) scale(1.5)");
		await click(viewer()?.querySelector('[aria-label="Next image"]') ?? null);
		expect(target.hasAttribute("data-pinch-zoomed")).toBe(false);
		await click(viewer()?.querySelector('[aria-label="Save image as…"]') ?? null);
		await vi.waitFor(() => expect(saved).toEqual([["Second.png", "image/png", "Ag=="]]));
	});

	it("saves the displayed picture from a paired tab even when fetch is blocked and the host is offline", async () => {
		const fetch = vi.fn().mockRejectedValue(new TypeError("Failed to fetch"));
		vi.stubGlobal("fetch", fetch);
		const saveImage = vi.fn().mockResolvedValue({ saved: true });
		const readImage = vi.fn().mockRejectedValue(new Error("offline"));
		Reflect.set(window, "omp", { system: { saveImage }, fs: { readImage } });
		await mount(
			<SessionRuntimeProvider runtime={{ tabId: "paired", command: vi.fn(), stores: new Map() }}>
				<div className="markdown-body">
					<ZoomableImage viewport alt="one" path="/shots/one.png" src="data:image/png;base64,AQ==" />
					<ZoomableImage viewport alt="two" path={"C:\\shots\\둘.JPEG"} src="data:image/jpeg;base64,/9j/" />
					<ZoomableImage viewport alt="three" path="/shots/three.png" src="data:image/png;base64,Aw==" />
				</div>
			</SessionRuntimeProvider>,
		);
		await click(container.querySelector("[data-zoomable-image]"));
		expect(viewer()?.textContent).toContain("1 / 3");
		await click(viewer()?.querySelector('[aria-label="Next image"]') ?? null);
		await click(viewer()?.querySelector('[aria-label="Save image as…"]') ?? null);
		expect(useToastStore.getState().toasts).toEqual([]);
		expect(saveImage).toHaveBeenCalledWith("둘.JPEG", "image/jpeg", "/9j/");
		expect(fetch).not.toHaveBeenCalled();
		expect(readImage).not.toHaveBeenCalled();
	});

	it.each(["momo-media://host/preview", "blob:revoked", "/blob/expired"])(
		"recovers %s from the picture's tab and keeps a cancelled save quiet",
		async src => {
			vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new TypeError("Failed to fetch")));
			const saveImage = vi.fn().mockResolvedValue({ saved: false });
			const readImage = vi.fn().mockResolvedValue({ ok: true, dataUrl: "data:image/png;base64,Ag==" });
			Reflect.set(window, "omp", { system: { saveImage }, fs: { readImage } });
			await mount(
				<SessionRuntimeProvider runtime={{ tabId: "paired", command: vi.fn(), stores: new Map() }}>
					<ZoomableImage viewport alt="Shot" path="/shots/shot.png" src={src} />
				</SessionRuntimeProvider>,
			);
			await click(container.querySelector("[data-zoomable-image]"));
			await click(viewer()?.querySelector('[aria-label="Save image as…"]') ?? null);
			expect(readImage).toHaveBeenCalledWith("/shots/shot.png", "paired");
			expect(saveImage).toHaveBeenCalledWith("shot.png", "image/png", "Ag==");
			expect(useToastStore.getState().toasts).toEqual([]);
		},
	);

	it("saves the visible pixels when a pathless web picture's token has expired", async () => {
		vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response("gone", { status: 404 })));
		const saveImage = vi.fn().mockResolvedValue({ saved: true });
		Reflect.set(window, "omp", { system: { saveImage } });
		const drawImage = vi.fn();
		vi.stubGlobal(
			"OffscreenCanvas",
			class {
				getContext() {
					return { drawImage };
				}
				async convertToBlob() {
					return new Blob([Uint8Array.of(3)], { type: "image/png" });
				}
			},
		);
		await mount(<ZoomableImage viewport alt="Screen" src="/blob/expired" />);
		await click(container.querySelector("[data-zoomable-image]"));
		const image = viewer()?.querySelector("[data-image-viewer] img");
		if (!image) throw new Error("missing picture");
		Object.defineProperties(image, {
			complete: { value: true },
			naturalWidth: { value: 32 },
			naturalHeight: { value: 16 },
		});
		await click(viewer()?.querySelector('[aria-label="Save image as…"]') ?? null);
		expect(drawImage).toHaveBeenCalledWith(image, 0, 0);
		expect(saveImage).toHaveBeenCalledWith("Screen.png", "image/png", "Aw==");
	});

	it("covers only the chat pane it sits in, not the whole window", async () => {
		container = document.createElement("div");
		document.body.appendChild(container);
		const pane = document.createElement("div");
		pane.className = "omp-session-pane";
		const sidebar = document.createElement("aside");
		container.append(sidebar, pane);
		root = createRoot(pane as unknown as Element);
		await act(async () =>
			root.render(
				<I18nProvider>
					<ZoomableImage alt="chart" src="data:image/png;base64,AAAA" />
				</I18nProvider>,
			),
		);
		await settle();

		await click(pane.querySelector("[data-zoomable-image]"));
		const overlay = viewer()?.parentElement;
		expect(overlay?.parentElement).toBe(pane);
		expect(overlay?.className).toContain("absolute");
		expect(overlay?.className).not.toContain("fixed");
		expect(sidebar.contains(viewer())).toBe(false);
		// A pane sits under the title bar: no room to leave for the window's controls.
		expect(viewer()?.querySelector("[data-image-viewer-head]")?.getAttribute("style") ?? "").not.toContain(
			"--sc-caption-buttons",
		);
	});

	it("keeps its own bar, named for the file, clear of the window's controls when it covers the window", async () => {
		await mount(<ZoomableImage alt="shot" path="C:\\shots\\login.png" src="data:image/png;base64,AAAA" />);
		await click(container.querySelector("[data-zoomable-image]"));
		const bar = viewer()?.querySelector<HTMLElement>("[data-image-viewer-head]");
		expect(bar?.textContent).toContain("login.png");
		expect(bar?.querySelector('button[aria-label="Close"]')).not.toBeNull();
		// The bar is not the picture's scroller: an actual-size picture scrolls under it.
		expect(bar?.contains(viewer()?.querySelector("[data-image-viewer]") ?? null)).toBe(false);
		// Windows draws its caption buttons over the window's top right, macOS its traffic lights over the top left.
		expect(bar?.getAttribute("style")).toContain("--sc-caption-buttons");
		expect(bar?.getAttribute("style")).toContain("--sc-traffic-lights");
	});

	it("steps through a gallery with its buttons and arrow keys, opening on the clicked picture", async () => {
		const gallery = ["a", "b", "c"].map(name => ({ src: `data:image/png;base64,${name}`, alt: `Picture ${name}` }));
		const openPath = async () => ({ ok: true });
		Reflect.set(window, "omp", { system: { openPath } });
		await mount(
			<div>
				{gallery.map(image => (
					<ZoomableImage alt={image.alt} gallery={gallery} key={image.src} src={image.src} />
				))}
			</div>,
		);
		await click(container.querySelectorAll("[data-zoomable-image]")[1] ?? null);
		const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt");
		expect(shown()).toBe("Picture b");
		expect(viewer()?.textContent).toContain("2 / 3");
		const next = () => viewer()?.querySelector('[aria-label="Next image"]') ?? null;
		const press = async (name: string) =>
			act(async () => {
				const key = new Event("keydown", { bubbles: true, cancelable: true });
				Object.assign(key, { key: name });
				viewer()?.querySelector("[data-image-viewer]")?.dispatchEvent(key);
			});
		await click(next());
		expect(shown()).toBe("Picture c");
		// Orca's gallery stops at its ends, and says each step.
		expect(next()?.hasAttribute("disabled")).toBe(true);
		await press("ArrowRight");
		expect(shown()).toBe("Picture c");
		expect(viewer()?.querySelector("[aria-live='polite']")?.textContent).toBe("Image 3 of 3: Picture c");
		await press("ArrowLeft");
		expect(shown()).toBe("Picture b");
		// No file behind these pictures: no default-app button.
		expect(viewer()?.querySelector('[aria-label="Open in default app"]')).toBeNull();
	});

	it("steps through every picture loaded in the transcript, as Orca's chat gallery does, from the one clicked", async () => {
		await mount(
			<div className="omp-transcript-editorial">
				<div>
					<ZoomableImage alt="First reply's chart" src="data:image/png;base64,a" />
				</div>
				<div>
					<ZoomableImage alt="Second reply's screenshot" src="data:image/png;base64,b" />
				</div>
			</div>,
		);
		await click(container.querySelectorAll("[data-zoomable-image]")[1] ?? null);
		const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt");
		expect(shown()).toBe("Second reply's screenshot");
		expect(viewer()?.textContent).toContain("2 / 2");
		await click(viewer()?.querySelector('[aria-label="Previous image"]') ?? null);
		expect(shown()).toBe("First reply's chart");
	});

	it("shows a strip of thumbnails under a gallery: the one shown is marked and followed, a click jumps to another fitted", async () => {
		const gallery = ["a", "b", "c", "d"].map(name => ({
			src: `data:image/png;base64,${name}`,
			alt: `Picture ${name}`,
		}));
		const followed: unknown[] = [];
		Object.assign(HTMLElement.prototype, {
			scrollIntoView(this: Element, options: unknown) {
				followed.push([this.getAttribute("aria-label"), options]);
			},
		});
		try {
			await mount(<ZoomableImage {...gallery[0]} gallery={gallery} />);
			await click(container.querySelector("[data-zoomable-image]"));
			const thumbs = () => [...(viewer()?.querySelectorAll("[data-image-strip] [data-image-thumb]") ?? [])];
			const current = () => thumbs().map(thumb => thumb.getAttribute("aria-current") === "true");
			const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt");
			expect(thumbs().map(thumb => thumb.querySelector("img")?.getAttribute("src"))).toEqual(
				gallery.map(image => image.src),
			);
			expect(current()).toEqual([true, false, false, false]);
			// Actual size does not follow the picture to another one.
			await click(viewer()?.querySelector("[data-image-viewer]") ?? null);
			expect(viewer()?.querySelector("[data-image-viewer]")?.getAttribute("aria-pressed")).toBe("true");
			await click(thumbs()[2] ?? null);
			expect(shown()).toBe("Picture c");
			expect(current()).toEqual([false, false, true, false]);
			expect(viewer()?.textContent).toContain("3 / 4");
			expect(viewer()?.querySelector("[data-image-viewer]")?.getAttribute("aria-pressed")).toBe("false");
			expect(followed.at(-1)).toEqual([
				"Image 3 of 4: Picture c",
				{ inline: "center", block: "nearest", behavior: "smooth" },
			]);
			// The arrow keys work from the strip too, and the strip follows them.
			await act(async () => {
				const key = new Event("keydown", { bubbles: true, cancelable: true });
				Object.assign(key, { key: "ArrowRight" });
				thumbs()[2]?.dispatchEvent(key);
			});
			expect(shown()).toBe("Picture d");
			expect(current()).toEqual([false, false, false, true]);
		} finally {
			Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
		}
	});

	it("shows no strip, counter or arrows for a single picture", async () => {
		await mount(<ZoomableImage alt="Alone" src="data:image/png;base64,a" />);
		await click(container.querySelector("[data-zoomable-image]"));
		expect(viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt")).toBe("Alone");
		expect(viewer()?.querySelector("[data-image-strip]")).toBeNull();
		expect(viewer()?.querySelector("[data-image-thumb]")).toBeNull();
		expect(viewer()?.querySelector("[data-image-step]")).toBeNull();
		expect(viewer()?.textContent).not.toContain("1 / 1");
	});

	it("gathers the pictures scattered through one reply's text into one gallery, in reading order", async () => {
		await mount(
			<div className="omp-transcript-editorial">
				<div className="markdown-body">
					<p>Here is the first screen.</p>
					<ZoomableImage alt="Login" path="/tmp/shots/login.png" src="data:image/png;base64,a" />
					<ul>
						<li>
							The list: <ZoomableImage alt="List" src="data:image/png;base64,b" />
						</li>
						<li>
							The detail: <ZoomableImage alt="Detail" src="data:image/png;base64,c" />
						</li>
					</ul>
					<p>And the same login screen again.</p>
					<ZoomableImage alt="Login again" path="/tmp/shots/login.png" src="data:image/png;base64,a" />
				</div>
			</div>,
		);
		await click(container.querySelectorAll("[data-zoomable-image]")[2] ?? null);
		const thumbs = [...(viewer()?.querySelectorAll("[data-image-thumb]") ?? [])];
		expect(thumbs.map(thumb => thumb.getAttribute("aria-label"))).toEqual([
			"Image 1 of 4: Login",
			"Image 2 of 4: List",
			"Image 3 of 4: Detail",
			"Image 4 of 4: Login again",
		]);
		expect(thumbs.map(thumb => thumb.getAttribute("aria-current"))).toEqual([null, null, "true", null]);
		expect(viewer()?.textContent).toContain("3 / 4");
		// The bar names the picture shown: its file when it has one.
		await click(thumbs[0] ?? null);
		expect(viewer()?.querySelector("[data-image-viewer-head]")?.textContent).toContain("login.png");
		expect(viewer()?.textContent).toContain("1 / 4");
	});

	it("steps with one finger swiped sideways, not with a short or a mostly vertical move", async () => {
		const gallery = ["a", "b", "c"].map(name => ({ src: `data:image/png;base64,${name}`, alt: `Picture ${name}` }));
		await mount(<ZoomableImage {...gallery[0]} gallery={gallery} />);
		await click(container.querySelector("[data-zoomable-image]"));
		const target = viewer()?.querySelector<HTMLElement>("[data-image-viewer]");
		if (!target) throw new Error("missing image");
		Object.assign(target, { getBoundingClientRect: () => ({ left: 0, top: 0, width: 400, height: 300 }) });
		const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt");
		const drag = async (from: [number, number], to: [number, number]) => {
			for (const [type, [x, y]] of [
				["pointerdown", from],
				["pointermove", to],
				["pointerup", to],
			] as const)
				await act(async () => {
					const event = new Event(type, { bubbles: true });
					Object.assign(event, { pointerId: 7, pointerType: "touch", button: 0, clientX: x, clientY: y });
					target.dispatchEvent(event);
				});
		};
		await drag([300, 150], [200, 160]);
		expect(shown()).toBe("Picture b");
		// The lift's click does not zoom the picture it arrived at.
		await click(target);
		expect(target.getAttribute("aria-pressed")).toBe("false");
		expect(target.hasAttribute("data-pinch-zoomed")).toBe(false);
		await drag([300, 150], [270, 150]);
		await drag([300, 50], [220, 250]);
		expect(shown()).toBe("Picture b");
		await drag([100, 150], [220, 150]);
		expect(shown()).toBe("Picture a");
	});

	it("drops a picture whose message left the transcript from the open gallery, and closes on the one shown", async () => {
		const rows = createGalleryRows();
		rows.set(["a", "b", "c"]);
		await mount(
			<GalleryRowsContext.Provider value={rows}>
				<div className="omp-transcript-editorial">
					{["a", "b", "c"].map(key => (
						<div data-row-key={key} key={key}>
							<ZoomableImage alt={`Picture ${key}`} src={`data:image/png;base64,${key}`} />
						</div>
					))}
				</div>
			</GalleryRowsContext.Provider>,
		);
		await click(container.querySelectorAll("[data-zoomable-image]")[0] ?? null);
		const shown = () => viewer()?.querySelector("[data-image-viewer] img")?.getAttribute("alt");
		await click(viewer()?.querySelector('[aria-label="Next image"]') ?? null);
		expect(shown()).toBe("Picture b");
		// A picture not shown leaves the count and the steps.
		await act(async () => rows.set(["a", "b"]));
		expect(viewer()?.textContent).toContain("2 / 2");
		expect(viewer()?.querySelector('[aria-label="Next image"]')?.hasAttribute("disabled")).toBe(true);
		// The one shown leaves: the viewer closes.
		await act(async () => rows.set(["a"]));
		expect(viewer()).toBeNull();
	});

	it("opens a file-backed picture in the default app", async () => {
		const opened: string[] = [];
		Reflect.set(window, "omp", {
			system: {
				openPath: async (path: string) => {
					opened.push(path);
					return { ok: true };
				},
			},
		});
		await mount(<ZoomableImage alt="Shot" path="/tmp/shot.png" src="data:image/png;base64,a" />);
		await click(container.querySelector("[data-zoomable-image]"));
		await click(viewer()?.querySelector('[aria-label="Open in default app"]') ?? null);
		expect(opened).toEqual(["/tmp/shot.png"]);
	});

	it("reads, opens and saves each picture of a gallery by its own tab, as a group's bots are on several computers", async () => {
		const by: string[][] = [];
		const seen = (method: string, answer: object) => async (path: string, tabId?: string) => {
			by.push([method, path, tabId ?? "the active tab"]);
			return answer;
		};
		vi.stubGlobal(
			"Image",
			class {
				src = "";
				decode = async () => {};
			},
		);
		Reflect.set(window, "omp", {
			fs: {
				mediaStream: seen("full", { ok: true, url: "momo-media://1", mime: "image/png", size: 1 }),
				releaseMediaStream: () => {},
				saveCopy: seen("save", { ok: true, saved: true }),
			},
			system: { openPath: seen("open", { ok: true }) },
		});
		const picture = (tabId: string) => (
			<SessionRuntimeProvider runtime={{ tabId, command: vi.fn(), stores: new Map() }}>
				<ZoomableImage alt={tabId} path="shot.png" reduced src="data:image/png;base64,a" viewport />
			</SessionRuntimeProvider>
		);
		await mount(
			<div className="omp-transcript-editorial">
				{picture("~bots::ada")}
				{picture("~bots:peer-win:win")}
			</div>,
		);
		await click(container.querySelector("[data-zoomable-image]"));
		await click(viewer()?.querySelector('[aria-label="Next image"]') ?? null);
		await click(viewer()?.querySelector('[aria-label="Open in default app"]') ?? null);
		await click(viewer()?.querySelector('[aria-label="Save image as…"]') ?? null);
		expect(by).toEqual([
			["full", "shot.png", "~bots::ada"],
			["full", "shot.png", "~bots:peer-win:win"],
			["open", "shot.png", "~bots:peer-win:win"],
			["save", "shot.png", "~bots:peer-win:win"],
		]);
	});

	it("right-click offers open, copy, save and, for an attachment, remove", async () => {
		const saved: unknown[][] = [];
		Reflect.set(window, "omp", {
			system: {
				saveImage: async (...args: unknown[]) => {
					saved.push(args);
					return { saved: true };
				},
			},
		});
		const fetch = vi.fn().mockRejectedValue(new TypeError("Failed to fetch"));
		vi.stubGlobal("fetch", fetch);
		let removed = 0;
		await mount(
			<ZoomableImage
				alt="Pasted"
				onRemove={() => {
					removed++;
				}}
				src="data:image/png;base64,AQI="
			/>,
		);
		const contextMenu = async () => {
			await act(async () => {
				const event = new Event("contextmenu", { bubbles: true, cancelable: true });
				Object.assign(event, { clientX: 10, clientY: 10 });
				container.querySelector("[data-zoomable-image]")?.dispatchEvent(event);
			});
		};
		await contextMenu();
		const labels = Array.from(document.body.querySelectorAll('[role="menuitem"]')).map(item => item.textContent);
		expect(labels).toEqual(["Open", "Copy image", "Save image as…", "Remove"]);
		await click(
			Array.from(document.body.querySelectorAll('[role="menuitem"]')).find(
				item => item.textContent === "Save image as…",
			) ?? null,
		);
		expect(saved).toEqual([["Pasted.png", "image/png", "AQI="]]);
		expect(fetch).not.toHaveBeenCalled();
		await contextMenu();
		await click(
			Array.from(document.body.querySelectorAll('[role="menuitem"]')).find(item => item.textContent === "Remove") ??
				null,
		);
		expect(removed).toBe(1);
	});
});
