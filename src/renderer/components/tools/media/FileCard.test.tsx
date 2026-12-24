/**
 * File cards (draft attachments, the files a reply or prompt names): what the
 * card reads off the tab's files (fs.stat / fs.filePreview / fs.read / fs.readImage) and how it
 * draws them (a card with what it holds, a row for the rest); what a person can
 * do with the file from where they sit (show it in Finder here, save it here
 * from a paired host); the draft strip's mention parsing, hidden non-files and
 * removal. Linkedom harness.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type {
	IpcFsFilePreviewResult,
	IpcFsReadImageResult,
	IpcFsReadResult,
	IpcFsStatResult,
} from "../../../../shared/ipc-types";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../../lib/i18n";
import { SessionRuntimeProvider } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";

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

const thumbnail = "data:image/jpeg;base64,/9j/2Q==";
const small = { ok: true, mtimeMs: 1, size: 1024 };
const large = { ...small, size: 32 * 1024 * 1024 };
const files: Record<string, { stat: IpcFsStatResult; content?: string; preview?: Partial<IpcFsFilePreviewResult> }> = {
	"poster.pptx": { stat: small, preview: { thumbnailDataUrl: thumbnail, countKind: "slides", count: 1 } },
	"talk.pptx": { stat: large, preview: { title: "Design", lines: ["One idea"], countKind: "slides", count: 12 } },
	"brief.hwpx": { stat: small, preview: { lines: ["개요", "서울"], countKind: "sections", count: 2 } },
	"paper.docx": { stat: small, preview: { lines: ["First paragraph"], countKind: "pages", count: 8 } },
	"data.xlsx": {
		stat: large,
		preview: {
			tableRows: [
				["City", "Qty"],
				["Seoul", "7"],
			],
			countKind: "sheets",
			count: 3,
		},
	},
	"bundle.zip": { stat: large, preview: { lines: ["images/", "LICENSE"], countKind: "files", count: 24 } },
	"table.tsv": { stat: small, content: "city\tprice\nParis\t56" },
	"guide.mdx": { stat: large, content: "# **Guide**\n\n- [First](link)\nSecond\nThird\nFourth\nHidden" },
	"logo.svg": { stat: small },
	"clip.mp4": { stat: large },
	"voice.flac": { stat: large },
	"scene.glb": { stat: large },
	"data/rows.csv": { stat: { ok: true, mtimeMs: 1, size: 2_048 }, content: "name,qty\nbolt,3\nnut,9\n" },
	"data/very-long-measurement-sheet.csv": { stat: { ok: true, mtimeMs: 1, size: 128 } },
	"notes.md": { stat: { ok: true, mtimeMs: 1, size: 40 }, content: "# Notes\nline two\nline three\n" },
	"dist/app.zip": { stat: { ok: true, mtimeMs: 1, size: 1_024 } },
	"/tmp/board.html": {
		stat: { ok: true, mtimeMs: 1, size: 7_900 },
		content: "<h1>Board</h1><script>alert(1)</script>",
	},
	"shots/home.png": { stat: { ok: true, mtimeMs: 1, size: 8 } },
};
const missing: IpcFsStatResult = { ok: false, mtimeMs: 0, size: 0, error: "gone", code: "file_not_found" };
const stat = vi.fn(async (path: string): Promise<IpcFsStatResult> => files[path]?.stat ?? missing);
const filePreview = vi.fn(async (path: string): Promise<IpcFsFilePreviewResult> => {
	const file = files[path];
	return file ? { ...file.stat, ...file.preview } : missing;
});
const readBinary = vi.fn();
const mediaStream = vi.fn(async () => ({
	ok: true,
	url: "momo-media://stream/clip",
	size: large.size,
	mime: "video/mp4",
}));
const releaseMediaStream = vi.fn();
const read = vi.fn(
	async (path: string): Promise<IpcFsReadResult> => ({
		ok: true,
		content: files[path]?.content ?? "",
		truncated: false,
		binary: false,
		size: files[path]?.stat.size ?? 0,
	}),
);
const readImage = vi.fn(
	async (): Promise<IpcFsReadImageResult> => ({
		ok: true,
		dataUrl: "data:image/png;base64,iVBORw0KGgo=",
		mime: "image/png",
		size: 8,
	}),
);
const saveCopy = vi.fn(async () => ({ ok: true, savedTo: "/Users/me/Downloads/app.zip" }));
const revealCopy = vi.fn(async () => ({ ok: true }));
const revealPath = vi.fn(async () => ({ ok: true }));
const openPath = vi.fn(async () => ({ ok: true }));
Object.assign(window, {
	omp: {
		fs: { stat, read, readImage, filePreview, readBinary, mediaStream, releaseMediaStream, saveCopy, revealCopy },
		system: { revealPath, openPath },
	},
});

// After the linkedom globals above: react-dom and the components read `document`/`window` when they load.
const { createRoot } = await import("react-dom/client");
const { FileCard, preloadFileCardPreviews, splitFileName } = await import("./FileCard");
const { DraftFileCards } = await import("../../layout/composer/DraftFileCards");

beforeAll(() => preloadFileCardPreviews());

let container: InstanceType<typeof HTMLElement>;
let root: Root;

async function render(node: React.ReactNode): Promise<void> {
	container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container);
	await act(async () => {
		root.render(<I18nProvider>{node}</I18nProvider>);
	});
	for (let i = 0; i < 4; i++) {
		await act(async () => {
			await Promise.resolve();
		});
	}
}

function meta(): string[] {
	return [...container.querySelectorAll("[data-file-card-meta]")].map(node => node.textContent ?? "");
}

afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.resetAllMocks();
	setLanguageOverride(null);
	useUiStore.setState(useUiStore.getInitialState());
	useTabsStore.setState({ tabs: [], activeTabId: null });
	useToastStore.setState({ toasts: [] });
});

async function click(selector: string): Promise<void> {
	const target = container.querySelector(selector);
	if (!target) throw new Error(`no ${selector}`);
	await act(async () => {
		target.dispatchEvent(new Event("click", { bubbles: true }));
	});
	for (let i = 0; i < 3; i++) await act(async () => await Promise.resolve());
}

function menuLabels(): string[] {
	return [...document.querySelectorAll("[role='menuitem']")].map(item => item.textContent ?? "");
}

describe("FileCard", () => {
	it("shows a CSV's first rows with its row count and size", async () => {
		await render(<FileCard path="data/rows.csv" />);
		expect(meta()).toEqual(["CSV · 3 rows · 2.0 KB"]);
		expect(container.querySelector("th")?.textContent).toBe("name");
		expect(container.querySelector("td")?.textContent).toBe("bolt");
		expect(container.querySelector("[data-file-card]")?.getAttribute("data-file-card")).toBe("csv");
	});

	it("shows a picture-only cover and a 32 MB deck from the owning tab without reading either deck", async () => {
		await render(
			<SessionRuntimeProvider runtime={{ tabId: "paired-tab", command: vi.fn(), stores: new Map() }}>
				<FileCard path="poster.pptx" />
				<FileCard path="talk.pptx" />
			</SessionRuntimeProvider>,
		);
		expect(filePreview.mock.calls).toEqual([
			["poster.pptx", "paired-tab"],
			["talk.pptx", "paired-tab"],
		]);
		expect(readBinary).not.toHaveBeenCalled();
		const cards = container.querySelectorAll('[data-shape="card"]');
		expect(cards).toHaveLength(2);
		expect(cards[0]?.querySelector("img")?.getAttribute("src")).toBe(thumbnail);
		expect(cards[1]?.textContent).toContain("Design");
		expect(cards[1]?.textContent).toContain("One idea");
		expect(meta()).toEqual(["PPTX · 1 slide · 1.0 KB", "PPTX · 12 slides · 32.0 MB"]);
	});

	it("draws paragraphs, a sheet with headers, and the archive directory with their own units", async () => {
		await render(
			<>
				<FileCard path="brief.hwpx" />
				<FileCard path="paper.docx" />
				<FileCard path="data.xlsx" />
				<FileCard path="bundle.zip" />
			</>,
		);
		const cards = container.querySelectorAll('[data-shape="card"]');
		expect(cards).toHaveLength(4);
		expect(cards[0]?.textContent).toContain("서울");
		expect(cards[1]?.textContent).toContain("First paragraph");
		expect(cards[2]?.querySelector("th")?.textContent).toBe("City");
		expect(cards[2]?.querySelector("td")?.textContent).toBe("Seoul");
		expect(cards[3]?.textContent).toContain("LICENSE");
		expect(meta()).toEqual([
			"HWPX · 2 sections · 1.0 KB",
			"Word · 8 pages · 1.0 KB",
			"Excel · 3 sheets · 32.0 MB",
			"ZIP · 24 files · 32.0 MB",
		]);
		expect(readBinary).not.toHaveBeenCalled();
	});

	it("uses short Korean count labels for each format", async () => {
		await loadLocale("ko");
		setLanguageOverride("ko");
		await render(
			["talk.pptx", "data.xlsx", "paper.docx", "brief.hwpx", "bundle.zip"].map(path => (
				<FileCard key={path} path={path} />
			)),
		);
		expect(meta().map(text => text.split(" · ")[1])).toEqual(["12장", "3시트", "8페이지", "2구역", "24개 파일"]);
	});

	it("uses the host thumbnail for OpenDocument, iWork, legacy Office, Hangul and HEIC", async () => {
		const extensions = ["odt", "ods", "odp", "key", "pages", "numbers", "ppt", "doc", "xls", "hwp", "heic"];
		for (const _ext of extensions) filePreview.mockResolvedValueOnce({ ...small, thumbnailDataUrl: thumbnail });
		await render(extensions.map(ext => <FileCard key={ext} path={`sample.${ext}`} />));
		expect(stat).not.toHaveBeenCalled();
		expect(container.querySelectorAll('[data-shape="card"] img')).toHaveLength(extensions.length);
		expect(readBinary).not.toHaveBeenCalled();
	});

	it("prefers the thumbnail then uses a table or text if decoding fails, and collapses empty or failed reads", async () => {
		filePreview
			.mockResolvedValueOnce({ ...small, thumbnailDataUrl: thumbnail, tableRows: [["Header"]], title: "Title" })
			.mockResolvedValueOnce({ ...small, lines: [" "] })
			.mockRejectedValueOnce(new Error("offline"));
		stat.mockResolvedValueOnce(small);
		await render(
			<>
				<FileCard path="a.xls" />
				<FileCard path="b.doc" />
				<FileCard path="c.ppt" />
			</>,
		);
		expect(container.querySelectorAll('[data-shape="row"]')).toHaveLength(2);
		const image = container.querySelector("img");
		expect(image).not.toBeNull();
		expect(container.querySelector("table")).toBeNull();
		await act(async () => {
			image?.dispatchEvent(new Event("error"));
		});
		expect(container.querySelector("th")?.textContent).toBe("Header");
	});

	it("renders bounded Markdown text, a TSV header and a zoomable SVG", async () => {
		await render(
			<>
				<FileCard path="guide.mdx" />
				<FileCard path="table.tsv" />
				<FileCard path="logo.svg" />
			</>,
		);
		expect(read).toHaveBeenCalledWith("guide.mdx", 4096);
		const excerpt = container.querySelector('[data-file-card="markdown"] .omp-file-card-view');
		expect(excerpt?.textContent).toContain("Guide");
		expect(excerpt?.textContent).toContain("First");
		expect(excerpt?.textContent).not.toMatch(/Hidden|\*\*|\[First/);
		expect(container.querySelector("th")?.textContent).toBe("city");
		expect(container.querySelector("[data-zoomable-image] img.omp-file-card-svg")).not.toBeNull();
	});

	it("shows a video's poster and length and a model's format from their host, with none of their bytes read", async () => {
		filePreview.mockResolvedValueOnce({ ...large, thumbnailDataUrl: thumbnail, durationMs: 72_400 });
		await render(
			<>
				<FileCard path="clip.mp4" />
				<FileCard path="voice.flac" />
				<FileCard path="scene.glb" />
			</>,
		);
		expect(container.querySelectorAll('[data-shape="card"]')).toHaveLength(3);
		expect(container.querySelector('[data-preview="video"] img')?.getAttribute("src")).toBe(thumbnail);
		expect(container.querySelector('[data-preview="video"] .lucide-play')).not.toBeNull();
		expect(container.querySelector('[data-file-card="video"] [data-file-card-meta]')?.textContent).toBe(
			"MP4 · 1:12 · 32.0 MB",
		);
		expect(container.querySelector('[data-preview="audio"] svg')).not.toBeNull();
		expect(container.querySelector('[data-preview="model3d"] .omp-file-card-model')?.textContent).toContain("GLB");
		expect(container.querySelector("canvas, audio, video")).toBeNull();
		expect(mediaStream).not.toHaveBeenCalled();
		expect(readBinary).not.toHaveBeenCalled();
	});

	it("shows a video and a model ready to open before their computer has drawn them", async () => {
		const drawing = Promise.withResolvers<IpcFsFilePreviewResult>();
		filePreview.mockReturnValueOnce(drawing.promise);
		await render(<FileCard path="scene.glb" />);
		const card = container.querySelector('[data-file-card="model3d"]');
		expect(card?.getAttribute("data-shape")).toBe("card");
		expect(meta()[0]).toContain("32.0 MB");
		expect(container.querySelector('[data-live][data-preview="model3d"]')).not.toBeNull();
		expect(container.querySelector('[data-preview="model3d"] img')).toBeNull();
		await act(async () => drawing.resolve({ ...large, thumbnailDataUrl: thumbnail }));
		expect(container.querySelector('[data-preview="model3d"] img')?.getAttribute("src")).toBe(thumbnail);
	});

	it.each([undefined, "host-1"])(
		"plays a video in its card on a press and lets go of it (device %s)",
		async device => {
			useTabsStore.setState({ tabs: [{ id: "t1", ...(device && { device }) } as never], activeTabId: "t1" });
			filePreview.mockResolvedValueOnce({ ...large, thumbnailDataUrl: thumbnail });
			await render(<FileCard path="clip.mp4" />);
			const play = container.querySelector(".omp-file-card-open");
			expect(play?.getAttribute("aria-label")).toBe("Play clip.mp4");
			expect(play?.hasAttribute("tabindex")).toBe(false);
			await click(".omp-file-card-open");
			const video = container.querySelector<HTMLVideoElement>("[data-live] video[controls]");
			expect(video?.getAttribute("src")).toBe("momo-media://stream/clip");
			expect(video?.getAttribute("poster")).toBe(thumbnail);
			expect(readBinary).not.toHaveBeenCalled();
			expect(useUiStore.getState().filePreviewPath).toBeNull();
			await act(async () => root.render(null));
			expect(video?.hasAttribute("src")).toBe(false);
			expect(releaseMediaStream).toHaveBeenCalledExactlyOnceWith("momo-media://stream/clip");
		},
	);

	it("is a model's viewer at once, with nothing to press first", async () => {
		await render(<FileCard path="scene.glb" />);
		expect(container.querySelector(".omp-file-card-open")).toBeNull();
		await act(async () => vi.dynamicImportSettled());
		expect(container.querySelector('[data-live] [data-viewer="model3d"]')).not.toBeNull();
		expect(useUiStore.getState().filePreviewPath).toBeNull();
	});

	it("never requests a network thumbnail from metadata", async () => {
		filePreview.mockResolvedValueOnce({
			...large,
			thumbnailDataUrl: "https://example.org/image",
			lines: ["Safe text"],
		});
		await render(<FileCard path="paper.docx" />);
		expect(container.querySelector("img")).toBeNull();
		expect(container.querySelector('[data-shape="card"]')?.textContent).toContain("Safe text");
	});

	it("waits for the viewport and discards a late host response after the file changes", async () => {
		const requests: Array<(entries: Array<{ isIntersecting: boolean }>) => void> = [];
		const disconnect = vi.fn();
		vi.stubGlobal(
			"IntersectionObserver",
			class {
				constructor(callback: (typeof requests)[number]) {
					requests.push(callback);
				}
				observe() {}
				disconnect = disconnect;
			},
		);
		const pending = Promise.withResolvers<IpcFsFilePreviewResult>();
		filePreview.mockReturnValueOnce(pending.promise);
		await render(<FileCard path="talk.pptx" />);
		expect(filePreview).not.toHaveBeenCalled();
		expect(stat).not.toHaveBeenCalled();
		await act(async () => requests[0]?.([{ isIntersecting: true }]));
		expect(filePreview).toHaveBeenCalledTimes(1);
		expect(disconnect).toHaveBeenCalled();
		await act(async () =>
			root.render(
				<I18nProvider>
					<FileCard path="paper.docx" />
				</I18nProvider>,
			),
		);
		await act(async () => requests[1]?.([{ isIntersecting: true }]));
		await act(async () => pending.resolve({ ...large, title: "Old file" }));
		expect(container.textContent).toContain("First paragraph");
		expect(container.textContent).not.toContain("Old file");
	});

	it("hands a video it cannot play to the preview and keeps the play badge", async () => {
		await render(<FileCard path="clip.mp4" />);
		await click(".omp-file-card-open");
		await act(async () => {
			container.querySelector("video")?.dispatchEvent(new Event("error"));
		});
		expect(releaseMediaStream).toHaveBeenCalledTimes(1);
		expect(container.querySelector("video")).toBeNull();
		expect(container.querySelector('[data-preview="video"] .lucide-play')).not.toBeNull();
		expect(useUiStore.getState().filePreviewPath).toBe("clip.mp4");
	});

	it("keeps a title alone and falls back to rows for an invalid image, empty Markdown and unreadable Office files", async () => {
		filePreview
			.mockResolvedValueOnce({ ...small, title: "Opening" })
			.mockResolvedValueOnce({ ...small, thumbnailDataUrl: thumbnail })
			.mockResolvedValueOnce({ ...small, ok: false });
		read.mockResolvedValueOnce({ ok: true, content: "  ", size: 2, truncated: false, binary: false });
		await render(
			<>
				<FileCard path="talk.pptx" />
				<FileCard path="poster.pptx" />
				<FileCard path="notes.md" />
				<FileCard path="paper.docx" />
			</>,
		);
		await act(async () => {
			container.querySelector("img")?.dispatchEvent(new Event("error"));
		});
		expect(container.querySelectorAll('[data-shape="card"]')).toHaveLength(1);
		expect(container.querySelector('[data-shape="card"]')?.textContent).toContain("Opening");
		expect(container.querySelectorAll('[data-shape="row"]')).toHaveLength(3);
	});

	it("does not load previews for draft chips or forced rows", async () => {
		await render(
			<>
				<FileCard compact onRemove={vi.fn()} path="talk.pptx" />
				<FileCard row path="data.xlsx" />
			</>,
		);
		expect(filePreview).not.toHaveBeenCalled();
		expect(container.querySelector(".omp-file-card-view")).toBeNull();
	});

	it("reads Deleted once the file is gone, or hides when the caller asks", async () => {
		await render(<FileCard path="out/report.xlsx" />);
		expect(meta()).toEqual(["Deleted"]);
		expect(container.querySelector("button")?.hasAttribute("disabled")).toBe(true);
		await act(async () => root.unmount());
		await render(<FileCard hideMissing path="out/report.xlsx" />);
		expect(container.querySelector("[data-file-card]")).toBeNull();
	});

	it("draws what a file holds as a card and anything else as a row named by its extension", async () => {
		await render(
			<>
				<FileCard path="/tmp/board.html" />
				<FileCard path="shots/home.png" />
				<FileCard path="dist/app.zip" />
			</>,
		);
		const cards = [...container.querySelectorAll("[data-file-card]")];
		expect(cards.map(card => [card.getAttribute("data-file-card"), card.getAttribute("data-shape")])).toEqual([
			["html", "card"],
			["image", "card"],
			["archive", "row"],
		]);
		expect(meta()).toEqual(["Web page · 7.7 KB", "Image · 8 B", "ZIP · 1.0 KB"]);
		// The page is drawn in an empty sandbox that takes no click; the picture is the file's own bytes.
		const frame = cards[0]?.querySelector("iframe");
		expect(frame?.getAttribute("sandbox")).toBe("");
		expect(frame?.getAttribute("srcDoc")).toContain("<h1>Board</h1>");
		expect(cards[1]?.querySelector("img")?.getAttribute("src")).toBe("data:image/png;base64,iVBORw0KGgo=");
		expect(cards[2]?.querySelector("iframe, img, table")).toBeNull();
	});

	it("on this computer, reveals the file in Finder and offers to open it in its app", async () => {
		useTabsStore.setState({ tabs: [{ id: "t1" } as never], activeTabId: "t1" });
		await render(<FileCard path="dist/app.zip" />);
		await click("[data-file-card-action='reveal']");
		expect(revealPath).toHaveBeenCalledWith("dist/app.zip", undefined);
		await click("button[aria-label='More for app.zip']");
		expect(menuLabels()).toEqual(["Preview", "Open in default app", "Reveal in Finder", "Save a copy…", "Copy path"]);
	});

	it("on a paired computer's tab, saves the file here and offers nothing native", async () => {
		useTabsStore.setState({ tabs: [{ id: "t1", device: "host-1" } as never], activeTabId: "t1" });
		await render(<FileCard path="dist/app.zip" />);
		expect(container.querySelector("[data-file-card-action='reveal']")).toBeNull();
		await click("[data-file-card-action='save']");
		expect(saveCopy).toHaveBeenCalledWith("dist/app.zip", undefined);
		const [saved] = useToastStore.getState().toasts;
		expect(saved?.message).toBe("Saved to /Users/me/Downloads/app.zip");
		// Its reveal shows the copy on this computer, never asking the host's tab in front.
		await act(async () => saved?.action?.run());
		expect(revealCopy).toHaveBeenCalledWith("/Users/me/Downloads/app.zip");
		expect(revealPath).not.toHaveBeenCalled();
		await click("button[aria-label='More for app.zip']");
		expect(menuLabels()).toEqual(["Preview", "Save to this computer", "Copy path"]);
	});

	it("collapses a file whose preview fails into a compact inline chip preserving its extension", async () => {
		read.mockResolvedValueOnce({ ok: false, content: "", truncated: false, binary: false, size: 0 });
		await render(<FileCard path="data/very-long-measurement-sheet.csv" />);
		const card = container.querySelector("[data-file-card]");
		expect(card?.getAttribute("data-shape")).toBe("row");
		expect(card?.querySelector(".omp-file-card-view")).toBeNull();
		expect(card?.querySelector(".omp-file-card-name-stem")?.textContent).toBe("very-long-measurement-sheet");
		expect(card?.querySelector(".omp-file-card-name-ext")?.textContent).toBe(".csv");
		expect(card?.querySelector("[data-file-card-meta]")?.classList.contains("sr-only")).toBe(true);
		const iconButtons = [...(card?.querySelectorAll("[data-icon-button]") ?? [])];
		expect(iconButtons.length).toBeGreaterThan(0);
		for (const btn of iconButtons) expect(btn.getAttribute("data-icon-size")).toBe("inline");
	});

	it("splits filenames so extensions stay intact under truncation", () => {
		expect(splitFileName("report-v3.pdf")).toEqual(["report-v3", ".pdf"]);
		expect(splitFileName("Component.test.tsx")).toEqual(["Component.test", ".tsx"]);
		expect(splitFileName("Makefile")).toEqual(["Makefile", ""]);
		expect(splitFileName(".gitignore")).toEqual([".gitignore", ""]);
	});
});

describe("DraftFileCards", () => {
	it("chips the draft's existing mentions after it settles, removes one or all, and hands focus back", async () => {
		const onRemove = vi.fn();
		const onRemoveAll = vi.fn();
		const focusField = vi.fn();
		const cards = (text: string) => (
			<DraftFileCards focusField={focusField} onRemove={onRemove} onRemoveAll={onRemoveAll} text={text} />
		);
		await render(cards(""));
		vi.useFakeTimers();
		const draft = "compare @notes.md with @nothing-here and @data/rows.csv";
		await act(async () => {
			root.render(<I18nProvider>{cards(draft)}</I18nProvider>);
		});
		// Settling: nothing is stat'ed for a draft still being typed.
		expect(stat).not.toHaveBeenCalled();
		await act(async () => {
			vi.advanceTimersByTime(300);
		});
		vi.useRealTimers();
		for (let i = 0; i < 4; i++) {
			await act(async () => {
				await Promise.resolve();
			});
		}
		expect(stat.mock.calls.map(call => call[0])).toEqual(["notes.md", "nothing-here", "data/rows.csv"]);
		// `@nothing-here` names no file, so it gets no chip; a chip reads no preview of the file.
		expect([...container.querySelectorAll("[data-file-card]")]).toHaveLength(2);
		expect(read).not.toHaveBeenCalled();
		expect(container.querySelector("table, pre, canvas")).toBeNull();
		expect(container.querySelector("[data-file-card]")?.textContent).toContain("notes.md");
		// Two chips: one tab stop each strip comes from the roving hook; Remove all takes both.
		const removeAll = container.querySelector("button[data-strip-stop]:not([aria-label])");
		expect(removeAll?.textContent).toBe("Remove all");
		await act(async () => {
			removeAll?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(onRemoveAll).toHaveBeenCalledWith(["notes.md", "data/rows.csv"]);
		const remove = container.querySelector('button[aria-label="Remove notes.md"]');
		await act(async () => {
			remove?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(onRemove).toHaveBeenCalledWith("notes.md");
		expect(focusField).toHaveBeenCalledTimes(2);
	});
});
