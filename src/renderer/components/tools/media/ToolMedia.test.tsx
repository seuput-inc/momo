/**
 * The chat's players, links, embeds and attachments. Audio and video play from
 * the core's `fs.mediaStream` address (any size, seekable), a paired host's too;
 * one too old to read a range sends its bytes through `fs.readBinary` under its cap. Everything
 * reads only once it nears the viewport, for the tab it belongs to; missing,
 * refused, oversized and undecodable recordings show their chip; a player never
 * autoplays or loops and starts muted.
 */
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeAll, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type {
	IpcFsFilePreviewResult,
	IpcFsMediaStreamResult,
	IpcFsReadBinaryResult,
	IpcFsReadImageResult,
	IpcFsReadResult,
} from "../../../../shared/ipc-types";
import { I18nProvider } from "../../../lib/i18n";
import { MarkdownRenderer, preloadMarkdownPipeline } from "../../../lib/markdown";
import { motionMs } from "../../../lib/motion";
import { SessionRuntimeProvider } from "../../../stores/session-runtime-context";
import { useUiStore } from "../../../stores/ui";
import { advance, useTimeoutClock } from "../../../test-support/clock";
import { ChatFilePreview } from "../../chat/ChatFilePreview";
import { MessageBubble } from "../../chat/MessageBubble";
import { FileCard, preloadFileCardPreviews } from "./FileCard";
import { ChatMedia, ToolResultMedia } from "./ToolMedia";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

type MediaStream = (path: string, tabId?: string) => Promise<IpcFsMediaStreamResult>;
type FilePreview = (path: string, tabId?: string) => Promise<IpcFsFilePreviewResult>;
type ReadBinary = (path: string, maxBytes?: number, tabId?: string) => Promise<IpcFsReadBinaryResult>;
type ReadImage = (path: string, tabId?: string, shown?: boolean) => Promise<IpcFsReadImageResult>;
type ReadText = (path: string, maxBytes?: number, tabId?: string) => Promise<IpcFsReadResult>;

interface FsMock {
	mediaStream: Mock<MediaStream>;
	releaseMediaStream: Mock<(url: string) => void>;
	filePreview: Mock<FilePreview>;
	readBinary: Mock<ReadBinary>;
	readImage: Mock<ReadImage>;
	read: Mock<ReadText>;
	stat: Mock<() => Promise<{ ok: boolean; mtimeMs?: number; size?: number; error?: string; code?: string }>>;
}

const openExternal = vi.fn(async () => {});
const openPath = vi.fn(async () => ({ ok: true }));
const PNG = "data:image/png;base64,iVBORw0KGgo=";

function streams(files: Record<string, { mime: string; size: number }>) {
	return vi.fn<MediaStream>(async path => {
		const file = files[path];
		if (path.startsWith("../")) return { ok: false, error: "escape", code: "path_escapes_workspace" };
		if (!file) return { ok: false, error: "missing", code: "file_not_found" };
		return { ok: true, url: `momo-media://stream/${encodeURIComponent(path)}`, ...file };
	});
}

function binaryFailure(code: string, size = 0, mime = "application/octet-stream"): IpcFsReadBinaryResult {
	return {
		ok: false,
		data: new Uint8Array(0),
		mime,
		size,
		truncated: false,
		error: code,
		code,
	} as IpcFsReadBinaryResult;
}

let fs: FsMock;
let container: HTMLElement;
let root: Root;

function install(overrides: Partial<FsMock> = {}): FsMock {
	fs = {
		mediaStream: streams({}),
		filePreview: vi.fn<FilePreview>(async () => ({ ok: false, size: 0, mtimeMs: 0 })),
		releaseMediaStream: vi.fn(),
		readBinary: vi.fn<ReadBinary>(async () => binaryFailure("file_not_found")),
		readImage: vi.fn<ReadImage>(async () => ({ ok: true, dataUrl: PNG, mime: "image/png", size: 8 })),
		stat: vi.fn(async () => ({ ok: true, mtimeMs: 1, size: 8 })),
		read: vi.fn<ReadText>(
			async () =>
				({
					ok: true,
					content: "<h1>Page</h1><script>alert(1)</script>",
					truncated: false,
					size: 40,
				}) as IpcFsReadResult,
		),
		...overrides,
	};
	(window as unknown as Record<string, unknown>).omp = {
		fs,
		system: { openPath, openExternal },
	};
	return fs;
}

async function settle(): Promise<void> {
	for (let i = 0; i < 6; i += 1) await act(async () => {});
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
	await settle();
}

async function unmount(): Promise<void> {
	await act(async () => root.unmount());
	container.remove();
	await settle();
}

beforeEach(() => {
	vi.spyOn(URL, "createObjectURL").mockImplementation(() => `blob:test/${Math.random()}`);
	vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
});

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	useUiStore.setState({
		filePreviewPath: null,
		fileTabs: [],
		filePreviewLine: null,
		panelVisible: false,
		linkPreview: false,
	});
	vi.useRealTimers();
	vi.clearAllMocks();
	vi.restoreAllMocks();
	Reflect.deleteProperty(globalThis, "IntersectionObserver");
});

describe("chat media player", () => {
	it("streams a local video from main: controls, first frame, muted, no autoplay or loop, no bytes in the renderer", async () => {
		install({ mediaStream: streams({ "out/demo.webm": { mime: "video/webm", size: 600 } }) });
		await mount(<ChatMedia kind="video" path="out/demo.webm" />);
		const video = container.querySelector("video") as unknown as HTMLVideoElement | null;
		expect(video?.getAttribute("src")).toBe("momo-media://stream/out%2Fdemo.webm");
		expect(video?.hasAttribute("controls")).toBe(true);
		expect(video?.getAttribute("preload")).toBe("metadata");
		expect(video?.hasAttribute("poster")).toBe(false);
		expect(video?.muted).toBe(true);
		expect(video?.hasAttribute("autoplay")).toBe(false);
		expect(video?.hasAttribute("loop")).toBe(false);
		expect(fs.readBinary).not.toHaveBeenCalled();
		expect(URL.createObjectURL).not.toHaveBeenCalled();
		expect(container.querySelector(".omp-chat-media-name")?.textContent).toBe("demo.webm");
	});

	it("reads none of a video before it plays once its computer drew a poster, and nothing for one still drawn", async () => {
		const drawn = Promise.withResolvers<IpcFsFilePreviewResult>();
		install({
			mediaStream: streams({ "demo.mp4": { mime: "video/mp4", size: 600 } }),
			filePreview: vi.fn<FilePreview>(() => drawn.promise),
		});
		await mount(<ChatMedia kind="video" path="demo.mp4" />);
		const video = container.querySelector("video");
		expect(video?.getAttribute("preload")).toBe("none");
		await act(async () => drawn.resolve({ ok: true, size: 600, mtimeMs: 1, thumbnailDataUrl: PNG }));
		expect(container.querySelector("video")).toBe(video);
		expect(video?.getAttribute("poster")).toBe(PNG);
		expect(video?.getAttribute("preload")).toBe("none");
	});

	it("plays a file of any size on this device: the stream has no cap", async () => {
		install({ mediaStream: streams({ "long.mp4": { mime: "video/mp4", size: 4 * 1024 ** 3 } }) });
		await mount(<ChatMedia kind="video" path="long.mp4" />);
		expect(container.querySelector("video")).not.toBeNull();
		expect(container.querySelector("[data-chat-media-too-large]")).toBeNull();
	});

	it("plays audio with native controls and no autoplay", async () => {
		install({ mediaStream: streams({ "tone.mp3": { mime: "audio/mpeg", size: 5 } }) });
		await mount(<ChatMedia kind="audio" path="tone.mp3" />);
		const audio = container.querySelector("audio");
		expect(audio?.hasAttribute("controls")).toBe(true);
		expect(audio?.hasAttribute("autoplay")).toBe(false);
	});

	it("waits for the viewport before asking for anything", async () => {
		const observers: { callback: IntersectionObserverCallback }[] = [];
		class FakeObserver {
			constructor(public callback: IntersectionObserverCallback) {
				observers.push(this);
			}
			observe() {}
			disconnect() {}
		}
		(globalThis as Record<string, unknown>).IntersectionObserver = FakeObserver;
		install({ mediaStream: streams({ "out/demo.webm": { mime: "video/webm", size: 600 } }) });
		await mount(<ChatMedia kind="video" path="out/demo.webm" />);
		expect(fs.mediaStream).not.toHaveBeenCalled();
		expect(container.querySelector("[data-chat-media='video']")?.getAttribute("data-state")).toBe("idle");
		await act(async () => {
			observers[0]?.callback([{ isIntersecting: true } as IntersectionObserverEntry], {} as IntersectionObserver);
		});
		await settle();
		expect(fs.mediaStream).toHaveBeenCalledTimes(1);
		expect(container.querySelector("video")).not.toBeNull();
	});

	it("shows a missing file, or one outside the workspace, as its chip", async () => {
		install();
		for (const path of ["gone.mp4", "../escape.mp4"]) {
			await mount(<ChatMedia kind="video" path={path} />);
			expect(container.querySelector("video")).toBeNull();
			const chip = container.querySelector("[data-chat-media-unavailable='video']");
			expect(chip?.textContent).toContain(path.split("/").at(-1));
			expect(chip?.textContent).toContain("File unavailable");
			await unmount();
		}
	});

	it("reads a file whole from a host too old to stream it: a blob under the host's cap, the cap as a chip", async () => {
		const remote = vi.fn<MediaStream>(async () => ({ ok: false, error: "remote", code: "remote_path_native" }));
		install({
			mediaStream: remote,
			readBinary: vi.fn<ReadBinary>(async path =>
				path === "big.mp4"
					? binaryFailure("file_too_large", 12_000_000, "video/mp4")
					: {
							ok: true,
							data: new Uint8Array([0x1a, 0x45, 0xdf, 0xa3]),
							mime: "video/webm",
							size: 4,
							truncated: false,
						},
			),
		});
		const runtime = { tabId: "remote-tab", command: vi.fn(), stores: new Map() };
		await mount(
			<SessionRuntimeProvider runtime={runtime}>
				<ChatMedia kind="video" path="clip.webm" />
				<ChatMedia kind="video" path="big.mp4" />
			</SessionRuntimeProvider>,
		);
		expect(remote.mock.calls).toEqual([
			["clip.webm", "remote-tab"],
			["big.mp4", "remote-tab"],
		]);
		expect(fs.readBinary.mock.calls).toEqual([
			["clip.webm", undefined, "remote-tab"],
			["big.mp4", undefined, "remote-tab"],
		]);
		expect(container.querySelector("video")?.getAttribute("src")).toMatch(/^blob:test\//);
		expect(container.querySelector("[data-chat-media-too-large='video']")?.textContent).toContain(
			"Too large to play here (11.4 MB)",
		);
	});

	it("falls back to the chip when the file does not decode", async () => {
		install({ mediaStream: streams({ "odd.mkv": { mime: "video/x-matroska", size: 10 } }) });
		await mount(<ChatMedia kind="video" path="odd.mkv" />);
		await act(async () => container.querySelector("video")?.dispatchEvent(new Event("error")));
		expect(container.querySelector("video")).toBeNull();
		expect(container.querySelector("[data-chat-media-unavailable='video']")?.textContent).toContain(
			"Can't play this file here",
		);
	});

	it("opens the file in the Files viewer from its menu", async () => {
		install({ mediaStream: streams({ "out/demo.webm": { mime: "video/webm", size: 600 } }) });
		await mount(<ChatMedia kind="video" path="out/demo.webm" />);
		const more = container.querySelector("button[aria-label='More for demo.webm']") as unknown as HTMLButtonElement;
		await act(async () => more.dispatchEvent(new Event("click", { bubbles: true })));
		const preview = [...document.querySelectorAll("[role='menuitem']")].find(item => item.textContent === "Preview");
		await act(async () => preview?.dispatchEvent(new Event("click", { bubbles: true })));
		expect(useUiStore.getState().filePreviewPath).toBe("out/demo.webm");
	});

	it("shares one stream between players of the same file and releases it after the last", async () => {
		install({ mediaStream: streams({ "/w/out/demo.webm": { mime: "video/webm", size: 600 } }) });
		const read = { content: [], details: { mediaPath: "/w/out/demo.webm" } };
		await mount(
			<>
				<ToolResultMedia args={{ path: "out/demo.webm" }} result={read} toolName="read" />
				<ChatMedia kind="video" path="/w/out/demo.webm" />
			</>,
		);
		expect(container.querySelectorAll("video")).toHaveLength(2);
		expect(fs.mediaStream).toHaveBeenCalledTimes(1);
		await unmount();
		expect(fs.releaseMediaStream.mock.calls).toEqual([["momo-media://stream/%2Fw%2Fout%2Fdemo.webm"]]);
	});
});

describe("files a reply names", () => {
	beforeAll(() => Promise.all([preloadMarkdownPipeline(), preloadFileCardPreviews()]));

	const render = (content: string) =>
		renderToStaticMarkup(
			<I18nProvider>
				<MarkdownRenderer content={content} />
			</I18nProvider>,
		);

	it("embeds a local video image as the player, a PDF as its first page and a page as its preview", () => {
		const html = parseHTML(
			`<div>${render("![demo](out/demo.mp4)\n\n![report](docs/report.pdf)\n\n![site](site/index.html)")}</div>`,
		).document;
		expect(html.querySelector("[data-chat-media='video']")).not.toBeNull();
		expect(html.querySelector("img")).toBeNull();
		expect(html.querySelector("[data-file-card='pdf'] .omp-file-card-name")?.textContent).toBe("report");
		expect(html.querySelector("[data-file-card='html'] .omp-file-card-name")?.textContent).toBe("site");
	});

	it("embeds a 3D model as its card, never as a picture that cannot be read", () => {
		const html = parseHTML(`<div>${render("The bracket: ![bracket](out/bracket.glb)")}</div>`).document;
		expect(html.querySelector("[data-file-card='model3d'] .omp-file-card-name")?.textContent).toBe("bracket");
		expect(html.querySelector("img, p [data-file-card]")).toBeNull();
	});

	it("renders raw <video>/<audio> only as the chat player: no autoplay, loop, poster or handlers survive", () => {
		const html = render(
			'<video src="out/demo.mp4" autoplay loop poster="https://evil.example/p.png" onplay="alert(1)"></video>\n\n<audio src="file:///tmp/tone.mp3" autoplay></audio>',
		);
		const doc = parseHTML(`<div>${html}</div>`).document;
		expect(doc.querySelector("[data-chat-media='video']")).not.toBeNull();
		expect(doc.querySelector("[data-chat-media='audio'] .omp-chat-media-name")?.textContent).toBe("tone.mp3");
		expect(html).not.toMatch(/autoplay|loop|poster|onplay|evil\.example/);
	});

	it("never loads a remote or script media source", () => {
		const remote = render('<video src="https://cdn.example.com/clip.mp4"></video>');
		expect(remote).not.toContain("<video");
		expect(remote).toContain("Remote media not loaded");
		const script = render('<video src="javascript:alert(1)"></video>');
		expect(script).not.toContain("javascript:");
		expect(script).not.toContain("data-chat-media");
	});

	it("keeps the same dialog and loading placeholder while a first preview loads and closes on Escape", async () => {
		const pending = Promise.withResolvers<IpcFsReadImageResult>();
		install({ readImage: vi.fn<ReadImage>(() => pending.promise) });
		await mount(
			<ChatFilePreview>
				<MarkdownRenderer content="[pic](out/pic.png)" />
			</ChatFilePreview>,
		);
		await act(async () => container.querySelector("a")?.click());
		const dialog = document.querySelector('[role="dialog"]');
		expect(dialog?.getAttribute("aria-label")).toBe("pic.png");
		expect(dialog?.querySelector("[data-dialog-close]")).not.toBeNull();
		const loading = dialog?.querySelector('[role="status"]');
		expect(loading).toBeTruthy();
		await act(async () => vi.dynamicImportSettled());
		expect(document.querySelector('[role="dialog"]')).toBe(dialog);
		expect(dialog?.querySelector('[role="status"]')?.innerHTML).toBe(loading?.innerHTML);
		await act(async () =>
			document.dispatchEvent(Object.assign(new Event("keydown", { bubbles: true }), { key: "Escape" })),
		);
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		await act(async () => pending.resolve({ ok: true, dataUrl: PNG, mime: "image/png", size: 8 }));
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it("keeps links and quoted paths inline and opens the linked file on click", async () => {
		install();
		const text = [
			"[shot.png](file:///other/my%20shot.png) [app.zip](file:///other/app.zip)",
			"[ipc.ts](file:///other/ipc.ts) [src](file:///other/src)",
			"[clip](out/demo.webm) `out/tone.mp3` `out/report.pdf` out/chart.svg [page][site]",
			"",
			"[site]: site/index.html",
		].join("\n");
		await mount(
			<ChatFilePreview>
				<MessageBubble message={{ role: "assistant", content: text }} />
			</ChatFilePreview>,
		);
		expect(container.querySelector("[data-reply-files], [data-file-card], [data-chat-media], img")).toBeNull();
		expect(fs.readImage).not.toHaveBeenCalled();
		expect(fs.mediaStream).not.toHaveBeenCalled();
		expect(fs.stat).not.toHaveBeenCalled();
		for (const name of ["app.zip", "ipc.ts", "src"]) {
			expect(container.querySelector(`a[href="file:///other/${name}"]`)?.textContent).toBe(name);
		}
		const link = container.querySelector('a[href="file:///other/my%20shot.png"]');
		expect(link?.textContent).toBe("shot.png");
		await act(async () => link?.dispatchEvent(new Event("click", { bubbles: true })));
		await act(async () => vi.dynamicImportSettled());
		expect(fs.readImage).toHaveBeenCalledWith("/other/my shot.png", undefined, true);
		expect(document.querySelector('[role="dialog"] img')?.getAttribute("src")).toBe(PNG);
		expect(useUiStore.getState().filePreviewPath).toBeNull();
		await act(async () => document.querySelector<HTMLElement>("[data-dialog-close]")?.click());
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it("plays a file URL in the originating tab and releases its stream on Escape", async () => {
		install({ mediaStream: streams({ "/work/demo.mp4": { mime: "video/mp4", size: 100 } }) });
		const runtime = { tabId: "video-tab", command: vi.fn(), stores: new Map() };
		await mount(
			<SessionRuntimeProvider runtime={runtime}>
				<ChatFilePreview>
					<MarkdownRenderer content="[demo](file:///work/demo.mp4)" />
				</ChatFilePreview>
			</SessionRuntimeProvider>,
		);
		await act(async () => container.querySelector("a")?.click());
		await act(async () => vi.dynamicImportSettled());
		expect(fs.mediaStream).toHaveBeenCalledWith("/work/demo.mp4", "video-tab");
		expect(document.querySelector('[role="dialog"] video[controls]')?.getAttribute("src")).toMatch(/^momo-media:/);
		expect(useUiStore.getState()).toMatchObject({ panelVisible: false, filePreviewPath: null });
		expect(openPath).not.toHaveBeenCalled();
		useTimeoutClock();
		await act(async () =>
			document.dispatchEvent(Object.assign(new Event("keydown", { bubbles: true }), { key: "Escape" })),
		);
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		await advance(motionMs("fast"));
		expect(fs.releaseMediaStream).toHaveBeenCalledOnce();
	});

	it("previews the inline audio caption and only opens natively on request", async () => {
		install({ mediaStream: streams({ "out/sample.mp3": { mime: "audio/mpeg", size: 80 } }) });
		await mount(
			<ChatFilePreview>
				<ChatMedia path="out/sample.mp3" kind="audio" />
			</ChatFilePreview>,
		);
		await act(async () => container.querySelector<HTMLElement>(".omp-chat-media-name")?.click());
		await act(async () => vi.dynamicImportSettled());
		expect(document.querySelector('[role="dialog"] audio[controls]')).not.toBeNull();
		expect(openPath).not.toHaveBeenCalled();
		await act(async () => document.querySelector<HTMLElement>('[aria-label="Open in default app"]')?.click());
		expect(openPath).toHaveBeenCalledWith("out/sample.mp3", undefined);
		expect(useUiStore.getState().filePreviewPath).toBeNull();
	});

	it("keeps HTTPS external and dismisses a local preview on backdrop press", async () => {
		install();
		await mount(
			<ChatFilePreview>
				<MarkdownRenderer content="[web](https://example.com/a.png) [pic](out/pic.png)" />
			</ChatFilePreview>,
		);
		const [web, pic] = container.querySelectorAll("a");
		await act(async () => web?.click());
		expect(openExternal).toHaveBeenCalledWith("https://example.com/a.png");
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		await act(async () => pic?.click());
		expect(document.querySelector('[role="dialog"] [data-dialog-close]')).not.toBeNull();
		await act(async () =>
			document.querySelector(".omp-dialog-overlay")?.dispatchEvent(new Event("mousedown", { bubbles: true })),
		);
		expect(document.querySelector('[role="dialog"]')).toBeNull();
	});

	it("opens a source link at its line in Files only on explicit request", async () => {
		install();
		await mount(
			<ChatFilePreview>
				<MarkdownRenderer content="[code](src/app.ts#L3)" />
			</ChatFilePreview>,
		);
		await act(async () => container.querySelector("a")?.click());
		await act(async () => vi.dynamicImportSettled());
		expect(document.querySelector('[role="dialog"] [data-viewer-scroll]')?.textContent).toContain("<script>");
		expect(document.querySelector('[role="dialog"] script')).toBeNull();
		expect(document.querySelector('[role="dialog"]')?.getAttribute("aria-label")).toBe("app.ts");
		expect(useUiStore.getState()).toMatchObject({ panelVisible: false, filePreviewPath: null });
		await act(async () => document.querySelector<HTMLElement>('[aria-label="Open in side panel"]')?.click());
		expect(document.querySelector('[role="dialog"]')).toBeNull();
		expect(useUiStore.getState()).toMatchObject({
			panelVisible: true,
			filePreviewPath: "src/app.ts",
			filePreviewLine: 3,
		});
	});

	it("shows a picture it cannot read as a compact file chip, never a broken image", async () => {
		install({
			readImage: vi.fn<ReadImage>(async () => ({
				ok: false,
				dataUrl: null,
				mime: null,
				size: 0,
				code: "file_not_found",
			})),
		});
		await mount(<FileCard path="gone.png" />);
		expect(container.querySelector("img")).toBeNull();
		expect(container.querySelector("[data-file-card='image']")?.getAttribute("data-shape")).toBe("row");
		expect(container.querySelector("[data-file-card='image'] .omp-file-card-chip-icon")).not.toBeNull();
		expect(container.querySelector("[data-file-card='image'] .omp-file-card-name")?.textContent).toBe("gone.png");
	});

	it("draws the files a prompt attached as cards under it, without the line that only named them", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [
							{
								type: "text",
								text: 'Read this\n@photo.png\n@"/up/this-computer/u1/report v2.docx"\nand @notes.md too, with @"C:\\Users\\kim\\My Docs\\plan.docx" and @kim',
							},
						],
						timestamp: "2026-10-14T00:00:00Z",
					}}
				/>
			</I18nProvider>,
		);
		const doc = parseHTML(`<div>${html}</div>`).document;
		const cards = [...doc.querySelectorAll("[data-prompt-files] [data-file-card]")];
		expect(cards.map(card => card.querySelector(".omp-file-card-name")?.textContent)).toEqual([
			"photo.png",
			"report v2.docx",
			"notes.md",
			"plan.docx",
		]);
		const text = doc.querySelector(".omp-user-text")?.textContent ?? "";
		expect(text).not.toContain("this-computer");
		// A file a sentence names reads as its name, linking to the file.
		// A file a sentence names by its whole path reads as its name, linking to it; a relative one stays as written.
		const links = [...doc.querySelectorAll(".omp-user-text a")];
		expect(links.map(link => [link.textContent, link.getAttribute("href")])).toEqual([
			["plan.docx", `file://${encodeURIComponent("C:\\Users\\kim\\My Docs\\plan.docx")}`],
		]);
		expect(text).toBe("Read this\nand @notes.md too, with plan.docx and @kim");
	});

	it("shows a picture the reply embeds once, in place, and leaves other files as links", async () => {
		install();
		const text = [
			"![after](/shots/mail-attachments-top-after.png)",
			"",
			"[mail-attachments-top-after.png](file:///shots/mail-attachments-top-after.png)",
			"[linked.png](file:///shots/linked.png) [report.pdf](file:///shots/report.pdf)",
		].join("\n");
		await mount(
			<MessageBubble
				message={{ role: "assistant", content: [{ type: "text", text }], timestamp: "2026-12-11T00:00:00Z" }}
			/>,
		);
		expect(container.querySelector("[data-file-card]")).toBeNull();
		expect(container.querySelectorAll("img")).toHaveLength(1);
		expect(container.querySelector('img[alt="after"]')).not.toBeNull();
	});
});
