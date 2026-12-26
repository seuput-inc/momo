/**
 * Files drawer viewer: extension dispatch, highlighted code with line numbers,
 * CSV quoting, JSON fallback, notebooks, the hex fallback, the too-large card,
 * and the script-free HTML sandbox. linkedom harness; `window.omp.fs` is a
 * per-test fake.
 */
import JSZip from "jszip";
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { tinyPptx, tinyXlsx } from "../../../../../e2e/file-viewer-fixtures";
import { MODEL3D_FORMATS } from "../../../../../resources/gui-bridge/modes/a2ui-model3d-contracts";
import type { ModelRangeReader } from "../../../../preload/tauri";
import type {
	IpcFsMediaStreamResult,
	IpcFsReadBinaryResult,
	IpcFsReadResult,
	OmpApi,
	RemoteState,
} from "../../../../shared/ipc-types";
import * as chunks from "../../../lib/chunk-load";
import { loadHljs } from "../../../lib/highlight";
import { preloadMarkdownPipeline } from "../../../lib/markdown";
import { useRemoteStore } from "../../../stores/remote";
import {
	activeTabCommand,
	deleteSessionRuntime,
	registerSessionRuntime,
	setFocusedSessionRuntime,
} from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { flushTimeout as flush } from "../../../test-support/clock";
import { mountWithI18n } from "../../../test-support/dom-fixture";
import { parseDelimited } from "./delimited";
import { FileViewer } from "./FileViewer";
import { fileIconKind, viewerKind } from "./file-kind";
import { hexDump, prettyJson } from "./parse";

const { document, window, Event, HTMLElement, Element, Node, MutationObserver } = parseHTML(
	'<html data-theme="dark"><body></body></html>',
);

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.MutationObserver = MutationObserver;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const ompWindow = window as unknown as { omp?: unknown };

interface TestElement {
	tagName: string;
	textContent: string | null;
	remove: () => void;
	getAttribute: (name: string) => string | null;
	hasAttribute: (name: string) => boolean;
	querySelector: (selector: string) => TestElement | null;
	querySelectorAll: (selector: string) => TestElement[];
	dispatchEvent: (event: Event) => boolean;
}

let container: TestElement;
let root: Root | null = null;

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await mountWithI18n(root, element);
	await flush();
}

function textResult(content: string, extra: Partial<IpcFsReadResult> = {}): IpcFsReadResult {
	return { ok: true, content, truncated: false, binary: false, size: content.length, ...extra };
}

function binaryResult(data: Uint8Array, extra: Partial<IpcFsReadBinaryResult> = {}): IpcFsReadBinaryResult {
	return { ok: true, data, mime: "application/octet-stream", size: data.length, truncated: false, ...extra };
}

type ReadFn = (path: string, maxBytes?: number) => Promise<IpcFsReadResult>;
type ReadBinaryFn = (path: string, maxBytes?: number) => Promise<IpcFsReadBinaryResult>;
type MediaStreamFn = (path: string) => Promise<IpcFsMediaStreamResult>;

/** Unset text reads return an empty file. Other reads stay pending in the loading state. */
function installFs(fs: { read?: ReadFn; readBinary?: ReadBinaryFn; mediaStream?: MediaStreamFn }) {
	const pending = () => Promise.withResolvers<never>().promise;
	const readers = {
		read: vi.fn<ReadFn>(fs.read ?? (async () => textResult(""))),
		readBinary: vi.fn<ReadBinaryFn>(fs.readBinary ?? pending),
		stat: vi.fn<OmpApi["fs"]["stat"]>(pending),
		readModelRange: vi.fn<ModelRangeReader["readModelRange"]>(pending),
		mediaStream: vi.fn<MediaStreamFn>(fs.mediaStream ?? pending),
	};
	ompWindow.omp = {
		fs: {
			...readers,
			releaseMediaStream: vi.fn(),
			filePreview: vi.fn(pending),
			readImage: vi.fn(pending),
		},
		system: { openPath: vi.fn(async () => ({ ok: true })) },
	};
	return readers;
}

function view(path: string, line?: number) {
	return <FileViewer line={line} onInfo={() => {}} path={path} tabId={undefined} />;
}

beforeAll(async () => {
	await loadHljs();
});

afterEach(async () => {
	if (root) {
		const mounted = root;
		await act(async () => {
			mounted.unmount();
		});
		root = null;
	}
	container?.remove();
	delete ompWindow.omp;
});

/** The readers load as lazy chunks and parse asynchronously; flush until the view settles. */
async function settle(done: () => boolean): Promise<void> {
	for (let i = 0; i < 100 && !done(); i++) await flush();
}

describe("viewer dispatch", () => {
	it("maps extensions to their viewer", () => {
		expect(
			Object.fromEntries(
				[
					"src/app.ts",
					"README.md",
					"logo.PNG",
					"icon.svg",
					"paper.pdf",
					"clip.mp3",
					"tone.wav",
					"movie.mp4",
					"data.csv",
					"data.tsv",
					"config.json",
					"events.jsonl",
					"index.html",
					"analysis.ipynb",
					"flow.mmd",
					"seq.MERMAID",
					"report.docx",
					"budget.XLSX",
					"deck.pptx",
					"legacy.xls",
					"blob.bin",
					"archive.zip",
					"Makefile",
				].map(path => [path, viewerKind(path)]),
			),
		).toEqual({
			"src/app.ts": "code",
			"README.md": "markdown",
			"logo.PNG": "image",
			"icon.svg": "image",
			"paper.pdf": "pdf",
			"clip.mp3": "audio",
			"tone.wav": "audio",
			"movie.mp4": "video",
			"data.csv": "csv",
			"data.tsv": "csv",
			"config.json": "json",
			"events.jsonl": "json",
			"index.html": "html",
			"analysis.ipynb": "notebook",
			"flow.mmd": "mermaid",
			"seq.MERMAID": "mermaid",
			"report.docx": "docx",
			"budget.XLSX": "xlsx",
			"deck.pptx": "pptx",
			"legacy.xls": "office",
			"blob.bin": "binary",
			"archive.zip": "binary",
			Makefile: "code",
		});
	});

	it("picks type-aware tree icons", () => {
		expect(
			["a.ts", "a.png", "a.mov", "a.flac", "a.pdf", "a.tar", "a.csv", "a.json", "notes.txt"].map(fileIconKind),
		).toEqual(["code", "image", "video", "audio", "pdf", "archive", "table", "json", "text"]);
	});

	it("matches the 3D engine formats, gives Hancom documents a text glyph, and ignores inherited keys", () => {
		expect(viewerKind("보고서.HWPX")).toBe("hwpx");
		expect(fileIconKind("보고서.hwpx")).toBe("text");
		for (const format of MODEL3D_FORMATS) {
			expect(viewerKind(`asset.${format.toUpperCase()}`)).toBe("model3d");
			expect(fileIconKind(`asset.${format}`)).toBe("model3d");
		}
		expect(viewerKind("data.constructor")).toBe("code");
		expect(fileIconKind("data.__proto__")).toBe("code");
	});

	it.each(["zip", "JAR", "war"])("opens a .%s directory without the hex fallback", async ext => {
		const data = await new JSZip().file("entry.txt", "ok").generateAsync({ type: "uint8array" });
		const fs = installFs({ readBinary: async () => binaryResult(data) });
		const path = `app.${ext}`;
		await mount(view(path));
		await settle(() => !!container.querySelector('[data-viewer="archive"]'));
		expect(container.querySelector('[data-viewer-kind="archive"] table')?.textContent).toContain("entry.txt");
		expect(container.querySelector("[data-hex-dump]")).toBeNull();
		expect(fs.readBinary).toHaveBeenCalledWith(path, undefined);
	});

	it.each(["tar", "gz", "7z", "rar", "dmg", "iso"])("keeps the hex prefix for .%s", async ext => {
		const fs = installFs({ readBinary: async () => binaryResult(new Uint8Array([1])) });
		const path = `data.${ext}`;
		await mount(view(path));
		expect(container.querySelector('[data-viewer="hex"]')).not.toBeNull();
		expect(fs.readBinary).toHaveBeenCalledWith(path, 65_536);
	});

	it.each(["viewer-host", "other"])("loads a 3D file once on its own tab with %s focused", async focused => {
		await import("../../../lib/a2ui/A2uiSurfaceBody");
		await import("../../../lib/a2ui/model3d/Model3DViewer");
		const canvas = Object.getPrototypeOf(document.createElement("canvas"));
		const webgl = vi.spyOn(canvas, "getContext").mockImplementation(() => ({ getExtension: () => null }));
		const path = "models/%20 설계.OBJ";
		const size = 123;
		const fs = installFs({});
		fs.stat.mockResolvedValue({ ok: true, size, mtimeMs: 1 });
		registerSessionRuntime({ tabId: "viewer-host", command: activeTabCommand, stores: new Map() });
		setFocusedSessionRuntime(focused);
		try {
			await mount(<FileViewer path={path} tabId="viewer-host" onInfo={() => {}} />);
			await settle(() => fs.readModelRange.mock.calls.length > 0);
			expect(container.querySelector('[data-viewer="model3d"] [data-a2ui-model3d-stage]')).not.toBeNull();
			expect(container.querySelector("[data-pinch-area]")).toBeNull();
			expect(fs.stat).toHaveBeenCalledExactlyOnceWith(path, "viewer-host");
			expect(fs.stat).toHaveBeenCalledBefore(fs.readModelRange);
			expect(fs.readModelRange).toHaveBeenCalledExactlyOnceWith(path, 0, size, "viewer-host");
			expect(fs.readBinary).not.toHaveBeenCalled();
			expect(fs.read).not.toHaveBeenCalled();
		} finally {
			webgl.mockRestore();
			await act(async () => {
				setFocusedSessionRuntime(null);
				deleteSessionRuntime("viewer-host");
			});
		}
	});

	it("routes binary kinds to readBinary and text kinds to read", async () => {
		const fs = installFs({});
		await mount(view("docs/paper.pdf"));
		expect(container.querySelector('[data-viewer-kind="pdf"]')).not.toBeNull();
		expect(container.querySelector('[role="status"]')).not.toBeNull();
		expect(fs.readBinary).toHaveBeenCalledWith("docs/paper.pdf", undefined);
		expect(fs.read).not.toHaveBeenCalled();
	});
});

describe("code view", () => {
	it("highlights with line numbers", async () => {
		installFs({ read: async () => textResult("const answer = 42;\nexport { answer };") });
		await mount(view("src/answer.ts"));
		const code = container.querySelector("[data-code-view]");
		expect(code?.getAttribute("data-highlighted")).toBe("true");
		expect(code?.querySelector(".hljs-keyword")?.textContent).toBe("const");
		expect(container.querySelectorAll("[data-line-number]").map(n => n.textContent)).toEqual(["1", "2"]);
		expect(code?.textContent).toContain("const answer = 42;");
	});

	it("offers Load more for a truncated read", async () => {
		const read = vi.fn(async (_path: string, maxBytes?: number) =>
			textResult("line\n", { truncated: maxBytes !== 2_000_000, size: 500_000 }),
		);
		installFs({ read });
		await mount(view("notes.txt"));
		expect(container.querySelector("[data-truncated-note]")?.textContent).toContain("Load more");
		expect(read).toHaveBeenCalledWith("notes.txt", 200_000);
	});

	it("hands NUL-byte text to the hex view", async () => {
		installFs({
			read: async () => textResult("", { binary: true, size: 4 }),
			readBinary: async () => binaryResult(new Uint8Array([0, 1, 2, 3])),
		});
		await mount(view("weird.txt"));
		expect(container.querySelector("[data-hex-dump]")?.textContent).toContain("00 01 02 03");
	});

	it("marks and scrolls to the linked line, past the first painted batch", async () => {
		const scrolled: string[] = [];
		const proto = HTMLElement.prototype as unknown as { scrollIntoView?: (this: TestElement) => void };
		proto.scrollIntoView = function () {
			scrolled.push(this.textContent ?? "");
		};
		try {
			const lines = Array.from({ length: 6000 }, (_, index) => `row ${index + 1}`).join("\n");
			installFs({ read: async () => textResult(lines) });
			await mount(view("big.txt", 5500));
			const marked = container.querySelectorAll("[data-target-line]");
			expect(marked.map(row => row.querySelector("[data-line-number]")?.textContent)).toEqual(["5500"]);
			expect(scrolled).toEqual(["5500row 5500\n"]);
			expect(container.textContent).not.toContain("Show all");
		} finally {
			delete proto.scrollIntoView;
		}
	});

	it("paints ANSI colours in a .log file", async () => {
		installFs({ read: async () => textResult("\u001b[31mfailed\u001b[0m ok") });
		await mount(view("build.log"));
		const log = container.querySelector("[data-ansi-log]");
		expect(log?.textContent).toBe("failed ok");
		expect(container.querySelector("[data-code-view]")).toBeNull();
	});
});

describe("document modes", () => {
	afterEach(() => useUiStore.setState({ fileViewModes: new Map() }));

	it("opens a linked Markdown line in source and remembers a chosen mode per path", async () => {
		installFs({ read: async () => textResult("# Title\n\nbody\n") });
		await mount(view("README.md", 3));
		expect(container.querySelector("[data-target-line]")?.textContent).toContain("body");
		await act(async () => root?.unmount());
		root = null;
		container.remove();

		useUiStore.getState().setFileViewMode("README.md", "source");
		installFs({ read: async () => textResult("# Title\n") });
		await mount(view("README.md"));
		expect(container.querySelector("[data-code-view]")).not.toBeNull();
		expect(container.querySelector("[data-markdown-rendered]")).toBeNull();
	});

	it("keeps at most 200 remembered paths, dropping the oldest", () => {
		for (let i = 0; i < 205; i++) useUiStore.getState().setFileViewMode(`doc${i}.md`, "source");
		const modes = useUiStore.getState().fileViewModes;
		expect(modes.size).toBe(200);
		expect(modes.has("doc4.md")).toBe(false);
		expect(modes.has("doc5.md")).toBe(true);
	});

	it("populates an outline opened before the first Markdown render finishes", async () => {
		const ready = Promise.withResolvers<void>();
		const load = vi.spyOn(chunks, "loadChunk").mockImplementationOnce(async importChunk => {
			await ready.promise;
			return importChunk();
		});
		try {
			installFs({ read: async () => textResult("# First\n\n## Second\n\n<h3>Third</h3>\n") });
			await mount(view("first.md"));
			expect(load).toHaveBeenCalledTimes(1);
			const outline = container.querySelector('button[aria-label="Outline"]') as unknown as HTMLElement;
			await act(async () => outline.click());
			expect(container.querySelector("[data-markdown-rendered]")?.textContent).toContain("# First");
			expect(container.querySelector("[data-markdown-outline] button")).toBeNull();
		} finally {
			load.mockRestore();
			await act(async () => {
				ready.resolve();
				await vi.dynamicImportSettled();
			});
		}
		// The raw-HTML step starts after the Markdown parser has mounted.
		await act(async () => vi.dynamicImportSettled());
		expect(container.querySelector("[data-markdown-rendered] h3")?.textContent).toBe("Third");
		const items = container.querySelectorAll("[data-markdown-outline] button");
		expect(items.map(item => item.textContent)).toEqual(["First", "Second", "Third"]);
	});

	it("lists rendered headings as an outline", async () => {
		await preloadMarkdownPipeline();
		installFs({ read: async () => textResult("# Intro\n\n## Setup steps\n\ntext\n") });
		await mount(view("guide.md"));
		const outline = container.querySelector('button[aria-label="Outline"]') as unknown as HTMLElement;
		await act(async () => outline.click());
		await flush();
		const items = container.querySelectorAll("[data-markdown-outline] button");
		expect(items.map(item => item.textContent)).toEqual(["Intro", "Setup steps"]);
	});

	it("clears the open outline if the file was emptied before loading the rest", async () => {
		await preloadMarkdownPipeline();
		const fs = installFs({});
		fs.read.mockResolvedValueOnce(textResult("# Old", { truncated: true, size: 500_000 }));
		await mount(view("updated.md"));
		const outline = container.querySelector('button[aria-label="Outline"]') as unknown as HTMLElement;
		await act(async () => outline.click());
		expect(container.querySelector("[data-markdown-outline] button")?.textContent).toBe("Old");
		const more = container.querySelector("[data-truncated-note] button") as unknown as HTMLElement;
		await act(async () => more.click());
		expect(container.querySelector("[data-markdown-rendered]")?.textContent).toBe("");
		expect(container.querySelector("[data-markdown-outline] button")).toBeNull();
	});
});

describe("table view", () => {
	it("parses quoted fields, doubled quotes and quoted newlines", () => {
		expect(parseDelimited('name,quote\n"Smith, J","He said ""hi"""\r\nplain,"two\nlines"\n', ",", 10)).toEqual({
			rows: [
				["name", "quote"],
				["Smith, J", 'He said "hi"'],
				["plain", "two\nlines"],
			],
			clipped: false,
		});
		expect(parseDelimited("a\tb\n1\t2", "\t", 10).rows).toEqual([
			["a", "b"],
			["1", "2"],
		]);
		expect(parseDelimited("h\n1\n2\n3\n", ",", 2)).toEqual({ rows: [["h"], ["1"]], clipped: true });
	});

	it("renders a sticky-header table with the quoted cells intact", async () => {
		installFs({ read: async () => textResult('name,quote\n"Smith, J","He said ""hi"""\n') });
		await mount(view("people.csv"));
		const table = container.querySelector("[data-table-view]");
		expect(table?.querySelectorAll("thead th").map(th => th.textContent)).toEqual(["", "name", "quote"]);
		expect(table?.querySelectorAll("tbody td").map(td => td.textContent)).toEqual(["Smith, J", 'He said "hi"']);
	});
});

describe("json view", () => {
	it("pretty-prints valid JSON and JSON Lines", () => {
		expect(prettyJson('{"a":[1,2]}', false)).toBe('{\n  "a": [\n    1,\n    2\n  ]\n}');
		expect(prettyJson('{"a":1}\n\n{"b":2}\n', true)).toBe('{\n  "a": 1\n}\n{\n  "b": 2\n}');
	});

	it("falls back to raw text for invalid JSON", async () => {
		installFs({ read: async () => textResult('{"a": 1,,}') });
		await mount(view("broken.json"));
		expect(container.querySelector("[data-json-invalid]")).not.toBeNull();
		const code = container.querySelector("[data-code-view]");
		expect(code?.getAttribute("data-language")).toBe("plaintext");
		expect(code?.textContent).toContain('{"a": 1,,}');
	});
});

describe("notebook view", () => {
	it("renders markdown cells, highlighted code cells and their outputs", async () => {
		await preloadMarkdownPipeline();
		const notebook = {
			cells: [
				{ cell_type: "markdown", source: ["# Analysis\n", "Some *notes*."] },
				{
					cell_type: "code",
					execution_count: 3,
					source: "print('hi')",
					outputs: [
						{ output_type: "stream", name: "stdout", text: ["hi\n"] },
						{ output_type: "display_data", data: { "image/png": "iVBORw0KGgo=\n", "text/plain": "<Figure>" } },
					],
				},
			],
			metadata: { language_info: { name: "python" } },
		};
		installFs({ read: async () => textResult(JSON.stringify(notebook)) });
		await mount(view("analysis.ipynb"));
		expect(container.querySelector('[data-cell="markdown"] h1')?.textContent).toBe("Analysis");
		const code = container.querySelector('[data-cell="code"]');
		expect(code?.textContent).toContain("In [3]");
		expect(code?.textContent).toContain("print('hi')");
		expect(code?.querySelector(".hljs-built_in, .hljs-string")).not.toBeNull();
		expect(code?.querySelector('[data-cell-output="text"]')?.textContent).toContain("hi");
		expect(code?.querySelector('[data-cell-output="image"] img')?.getAttribute("src")).toBe(
			"data:image/png;base64,iVBORw0KGgo=",
		);
	});
});

describe("notebook HTML output", () => {
	it("shows a cell's HTML only in a frame that runs no script", async () => {
		const notebook = {
			cells: [
				{
					cell_type: "code",
					execution_count: 1,
					source: "df",
					outputs: [
						{
							output_type: "execute_result",
							data: {
								"text/html": ["<table><tr><td>1</td></tr></table>", "<script>alert(1)</script>"],
								"text/plain": "df",
							},
						},
					],
				},
			],
			metadata: {},
		};
		installFs({ read: async () => textResult(JSON.stringify(notebook)) });
		await mount(view("frame.ipynb"));
		const frame = container.querySelector('[data-cell-output="html"]');
		expect(frame?.tagName).toBe("IFRAME");
		expect(frame?.getAttribute("sandbox")).toBe("");
		// A browser reads attribute names in any case; linkedom keeps React's `srcDoc`.
		const doc = frame?.getAttribute("srcdoc") ?? frame?.getAttribute("srcDoc") ?? "";
		expect(doc).toContain("<table>");
		// Its own policy comes first, so no image, style sheet or font loads from anywhere, the app's origin included.
		expect(doc.startsWith('<meta http-equiv="Content-Security-Policy"')).toBe(true);
		expect(doc).toContain("default-src 'none'");
		// No base URL or form target of its own either.
		expect(doc).toContain("base-uri 'none'; form-action 'none'");
		expect(doc).not.toMatch(/img-src[^;]*(https?:|\*|'self')/);
		// The markup never enters this page.
		expect(container.querySelector("script, table")).toBeNull();
	});
});

describe("binary fallback", () => {
	it("hex-dumps an unknown binary with file info and an open button", async () => {
		const bytes = new TextEncoder().encode("Hello, binary!\u0000\u0001");
		const readBinary = vi.fn(async () => binaryResult(bytes, { size: 100_000, truncated: true }));
		installFs({ readBinary });
		await mount(view("blob.bin"));
		expect(readBinary).toHaveBeenCalledWith("blob.bin", 65_536);
		expect(container.querySelector("[data-hex-dump]")?.textContent).toBe(hexDump(bytes));
		expect(hexDump(bytes)).toContain("48 65 6c 6c 6f 2c 20 62  69 6e 61 72 79 21 00 01  |Hello, binary!..|");
		const card = container.querySelector("[data-viewer-fallback]");
		expect(card?.textContent).toContain("application/octet-stream");
		expect(card?.textContent).toContain("Open with default app");
	});

	it("streams a video of any size on this device, with no read into the renderer", async () => {
		const fs = installFs({
			mediaStream: async () => ({
				ok: true,
				url: "momo-media://stream/t",
				mime: "video/mp4",
				size: 300 * 1024 * 1024,
			}),
		});
		await mount(view("movie.mp4"));
		expect(container.querySelector("video")?.getAttribute("src")).toBe("momo-media://stream/t");
		expect(fs.readBinary).not.toHaveBeenCalled();
	});

	it("shows the too-large card when a paired host refuses the whole file", async () => {
		installFs({
			mediaStream: async () => ({ ok: false, error: "remote", code: "remote_path_native" }),
			readBinary: async () => ({
				ok: false,
				data: new Uint8Array(),
				mime: "video/mp4",
				size: 300 * 1024 * 1024,
				truncated: false,
				code: "file_too_large",
				error: "too large",
			}),
		});
		await mount(view("movie.mp4"));
		expect(container.querySelector("[data-viewer-fallback]")?.textContent).toContain("too large to preview");
		expect(container.querySelector("video")).toBeNull();
	});

	it("offers no open on this computer for a paired host's file: it names the host instead", async () => {
		installFs({
			mediaStream: async () => ({ ok: false, error: "remote", code: "remote_path_native" }),
			readBinary: async () => ({
				ok: false,
				data: new Uint8Array(),
				mime: "video/mp4",
				size: 300 * 1024 * 1024,
				truncated: false,
				code: "file_too_large",
				error: "too large",
			}),
		});
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "host-b", name: "Studio", state: "online" }] } as unknown as RemoteState,
		});
		useTabsStore.setState({
			activeTabId: "t1",
			tabs: [{ id: "t1", cwd: "/work", status: "ready", kind: "agent", unreadDone: false, device: "host-b" }],
		});
		setFocusedSessionRuntime("t1");
		try {
			await mount(view("movie.mp4"));
			const card = container.querySelector("[data-viewer-fallback]");
			expect(card?.textContent).toContain("It's on Studio. Open it there.");
			expect(card?.textContent).not.toContain("Open with default app");
			expect(card?.querySelector("a, button")).toBeNull();
		} finally {
			await act(async () => {
				setFocusedSessionRuntime(null);
				useTabsStore.setState({ activeTabId: null, tabs: [] });
				useRemoteStore.getState().reset();
			});
		}
	});
});

describe("html view", () => {
	it("renders in an empty sandbox with no scripts, then shows source on request", async () => {
		installFs({ read: async () => textResult("<h1>Hi</h1><script>alert(1)</script>") });
		await mount(view("page.html"));
		const frame = container.querySelector("iframe[data-html-rendered]");
		expect(frame?.getAttribute("sandbox")).toBe("");
		expect(frame?.getAttribute("sandbox")).not.toContain("allow-scripts");
		// linkedom keeps React's attribute spelling; a real DOM lowercases it to `srcdoc`.
		expect(frame?.getAttribute("srcDoc")).toContain("<h1>Hi</h1>");
		expect(container.querySelector("[data-code-view]")).toBeNull();

		const source = container.querySelector('[data-figure-mode-button="code"]');
		await act(async () => {
			source?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(container.querySelector("iframe")).toBeNull();
		expect(container.querySelector("[data-code-view]")?.textContent).toContain("<script>alert(1)</script>");
	});
});

describe("mermaid view", () => {
	it("renders the diagram through MermaidBlock, then shows source on request", async () => {
		installFs({ read: async () => textResult("graph TD\n  A --> B\n") });
		await mount(view("docs/flow.mmd"));
		expect(container.querySelector('[data-viewer-kind="mermaid"]')).not.toBeNull();
		// MermaidBlock: rendering, or (mermaid needs a real browser) its source fallback; the figure's own header names it.
		expect(container.querySelector("[data-mermaid-rendered]")?.textContent).toMatch(/Rendering diagram|^Mermaid/);
		// One header: no separate viewer toolbar above the figure.
		expect(container.querySelector('[role="toolbar"]')).toBeNull();

		// A figure whose picture has not drawn has no switch (it already shows the source).
		const source = container.querySelector('[data-figure-mode-button="code"]');
		await act(async () => {
			source?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(container.querySelector("[data-code-view]")?.textContent).toContain("A --> B");
	});
});

describe("office views", () => {
	it("shows workbook sheets as tabs and switches between them", async () => {
		const bytes = new Uint8Array(await tinyXlsx());
		const fs = installFs({ readBinary: async () => binaryResult(bytes) });
		await mount(view("budget.xlsx"));
		expect(fs.readBinary).toHaveBeenCalledWith("budget.xlsx", undefined);
		await settle(() => container.querySelector("[data-sheet-grid]") !== null);
		const tabs = () => container.querySelectorAll('[role="tab"]');
		expect(tabs().map(tab => tab.textContent)).toEqual(["Summary", "Regions"]);
		const cells = () => container.querySelectorAll("[data-sheet-grid] tbody td").map(td => td.textContent);
		expect(cells()).toContain('Said "hello", then left');
		expect(container.querySelectorAll("[data-sheet-grid] thead th").map(th => th.textContent)).toEqual([
			"",
			"A",
			"B",
		]);

		await act(async () => {
			tabs()[1]?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		await settle(() => cells().includes("North"));
		expect(cells()).toEqual(["Region", "Total", "North", "1,234.50"]);
		expect(tabs()[1]?.getAttribute("aria-selected")).toBe("true");
	});

	it("renders HWPX paragraphs, a table, and a zoomable package picture whose URL is released", async () => {
		const zip = new JSZip();
		zip.file(
			"Contents/section0.xml",
			`<hs:sec><hp:p><hp:run>
			<hp:t>첫 문단</hp:t>
			<hp:tbl><hp:tr><hp:tc><hp:subList><hp:p><hp:run><hp:t>한 셀</hp:t></hp:run></hp:p></hp:subList></hp:tc></hp:tr></hp:tbl>
			<hp:pic><hc:img binaryItemIDRef="image1"/></hp:pic>
		</hp:run></hp:p></hs:sec>`,
		);
		zip.file("BinData/image1.png", new Uint8Array([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10]));
		const data = await zip.generateAsync({ type: "uint8array" });
		const fs = installFs({ readBinary: async () => binaryResult(data) });
		const revoke = vi.spyOn(URL, "revokeObjectURL");
		try {
			await mount(<FileViewer path="문서.hwpx" tabId="host" onInfo={() => {}} />);
			await settle(() => !!container.querySelector("[data-zoomable-image] img"));
			const page = container.querySelector('[data-viewer="hwpx"] article');
			expect(page?.querySelector("p")?.textContent).toBe("첫 문단");
			expect(page?.querySelector("table tr td")?.textContent).toBe("한 셀");
			expect(page?.textContent?.split("한 셀")).toHaveLength(2);
			const src = page?.querySelector("[data-zoomable-image] img")?.getAttribute("src");
			expect(src).toMatch(/^blob:/);
			expect(fs.readBinary).toHaveBeenCalledExactlyOnceWith("문서.hwpx", undefined, "host");
			await act(async () => root?.unmount());
			root = null;
			expect(revoke).toHaveBeenCalledWith(src);
		} finally {
			revoke.mockRestore();
		}
	});

	it("shows the HWPX plain-text preview as text when a section is invalid", async () => {
		const zip = new JSZip()
			.file("Contents/section0.xml", "<hs:sec>")
			.file("Preview/PrvText.txt", "<script>본문</script>");
		const data = await zip.generateAsync({ type: "uint8array" });
		installFs({ readBinary: async () => binaryResult(data) });
		await mount(view("document.hwpx"));
		await settle(() => !!container.querySelector('[data-viewer="hwpx"]'));
		expect(container.querySelector("p")?.textContent).toBe("<script>본문</script>");
		expect(container.querySelector("script")).toBeNull();
	});

	it("shows widescreen slides with number badges, folding notes and zoomable images", async () => {
		const bytes = new Uint8Array(await tinyPptx());
		installFs({ readBinary: async () => binaryResult(bytes) });
		await mount(view("deck.pptx"));
		await settle(() => container.querySelector("[data-slide-image]") !== null);
		expect(container.textContent).not.toContain("Simplified preview");
		expect(container.querySelector("select")).toBeNull();
		expect(
			container
				.querySelectorAll("[data-slide-frame]")
				.map(frame => frame.getAttribute("class")?.includes("aspect-video")),
		).toEqual([true, true]);
		expect(container.querySelectorAll("[data-slide-number]").map(slide => slide.textContent)).toEqual([
			"Slide 1",
			"Slide 2",
		]);
		expect(container.querySelector('[data-slide="1"] h3')?.textContent).toBe("Roadmap 2025");
		const notes = container.querySelector('[data-slide="1"] [data-slide-notes]');
		const toggle = notes?.querySelector("button");
		expect(toggle?.getAttribute("aria-expanded")).toBe("false");
		expect(notes?.textContent).not.toContain("Mention remote tabs");
		await act(async () => {
			toggle?.dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(notes?.textContent).toContain("Mention remote tabs");
		expect(container.querySelectorAll('[data-slide="2"] [data-zoomable-image] img[data-slide-image]')).toHaveLength(
			1,
		);
	});

	it("previews the cover, draws table cells and jumps to the requested slide", async () => {
		const zip = new JSZip();
		const grid = `<p:graphicFrame><a:graphic><a:graphicData><a:tbl>
			<a:tblPr firstRow="1"/>
			<a:tr><a:tc><a:txBody><a:p><a:t>Revenue</a:t></a:p></a:txBody></a:tc></a:tr>
			<a:tr><a:tc><a:txBody><a:p><a:t>123</a:t></a:p></a:txBody></a:tc></a:tr>
		</a:tbl></a:graphicData></a:graphic></p:graphicFrame>`;
		for (let i = 1; i <= 5; i++) {
			zip.file(
				`ppt/slides/slide${i}.xml`,
				`<p:sld><p:cSld><p:spTree>${i === 1 ? "<p:sp><p:spPr/></p:sp>" : grid}</p:spTree></p:cSld></p:sld>`,
			);
		}
		zip.file("docProps/thumbnail.png", new Uint8Array([0x89, 0x50, 0x4e, 0x47, 13, 10, 26, 10]));
		const data = await zip.generateAsync({ type: "uint8array" });
		installFs({ readBinary: async () => binaryResult(data) });
		await mount(view("sales.pptx"));
		await settle(() => !!container.querySelector("[data-slide-cover]"));
		expect(
			container.querySelector('[data-slide="1"] [data-zoomable-image] img[data-slide-cover]')?.getAttribute("src"),
		).toMatch(/^blob:/);
		expect(container.querySelector('[data-slide="2"] table th')?.textContent).toBe("Revenue");
		expect(container.querySelector('[data-slide="2"] table td')?.textContent).toBe("123");
		const select = container.querySelector('select[aria-label="Go to slide"]');
		expect(select?.querySelectorAll("option")).toHaveLength(6);
		const scrollIntoView = vi.fn();
		Object.assign(container.querySelectorAll("ol > li")[4], { scrollIntoView });
		Object.defineProperty(select, "value", { value: "5" });
		await act(async () => {
			select?.dispatchEvent(new Event("change", { bubbles: true }));
		});
		expect(scrollIntoView).toHaveBeenCalledWith({ block: "start" });
	});

	it("ends in the too-large card or an error, never a spinner", async () => {
		installFs({
			readBinary: async () => ({
				ok: false,
				data: new Uint8Array(),
				mime: "application/zip",
				size: 200 * 1024 * 1024,
				truncated: false,
				code: "file_too_large",
				error: "too large",
			}),
		});
		await mount(view("deck.pptx"));
		expect(container.querySelector("[data-viewer-fallback]")?.textContent).toContain("too large to preview");
		await act(async () => root?.unmount());
		root = null;
		container.remove();

		installFs({ readBinary: async () => binaryResult(new TextEncoder().encode("not a zip")) });
		await mount(view("broken.xlsx"));
		await settle(() => container.querySelector('[role="alert"]') !== null);
		expect(container.querySelector('[role="alert"]')?.textContent).toContain("Couldn't read this document.");
		expect(container.querySelector('[role="status"]')).toBeNull();
	});

	it("keeps the fallback card for formats without a reader", async () => {
		installFs({ readBinary: async () => binaryResult(new Uint8Array([0xd0, 0xcf, 0x11, 0xe0])) });
		await mount(view("legacy.xls"));
		expect(container.querySelector("[data-viewer-fallback]")?.textContent).toContain(
			"This document format can't be previewed here.",
		);
	});
});
