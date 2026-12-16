import JSZip from "jszip";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createDomRoot, dispatch, mountWithI18n } from "../../../test-support/dom-fixture";
import { ArchiveView } from "./ArchiveView";
import { readArchive } from "./archive";

const { document, window, HTMLElement, Node, Event } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, HTMLElement, Node, Event, IS_REACT_ACT_ENVIRONMENT: true });
let root: Root | undefined;

async function mount(data: Uint8Array) {
	const readBinary = vi.fn(async () => ({
		ok: true,
		data,
		mime: "application/zip",
		size: data.length,
		truncated: false,
	}));
	Object.assign(window, { omp: { fs: { readBinary } } });
	const mounted = createDomRoot(document, createRoot);
	root = mounted.root;
	await mountWithI18n(root, <ArchiveView path="app.jar" tabId="host-tab" />);
	expect(readBinary).toHaveBeenCalledWith("app.jar", undefined, "host-tab");
	return mounted.container;
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = undefined;
	document.body.replaceChildren();
	Reflect.deleteProperty(window, "omp");
});

describe("ZIP directory preview", () => {
	it("uses the central directory even with no usable local headers or member data", async () => {
		const zip = new JSZip().file("자료/문서.txt", "a".repeat(1024)).file("empty", "");
		const data = await zip.generateAsync({ type: "uint8array", compression: "DEFLATE", streamFiles: true });
		const central = new DataView(data.buffer, data.byteOffset).getUint32(data.length - 6, true);
		data.fill(0, 0, central);
		const result = readArchive(data);
		expect(result.original).toBe(1024);
		expect(result.packed).toBeGreaterThan(0);
		expect(result.packed).toBeLessThan(1024);
		expect(result.entries).toEqual([
			{ path: "자료/", directory: true, original: 0, packed: 0 },
			{ path: "자료/문서.txt", directory: false, original: 1024, packed: result.packed },
			{ path: "empty", directory: false, original: 0, packed: 0 },
		]);
		const container = await mount(data);
		const rows = container.querySelectorAll('[data-viewer="archive"] tbody tr');
		expect([...rows].map(row => row.querySelector("th")?.textContent)).toEqual(["자료/", "자료/문서.txt", "empty"]);
		expect(container.querySelector("thead tr:last-child th")?.textContent).toContain("3");
		expect([...rows[1].querySelectorAll("td")].map(cell => cell.textContent)).toEqual([
			"1.0 KB",
			`${result.packed} B`,
			`${((1 - result.packed / 1024) * 100).toFixed(1)}%`,
		]);
		expect(rows[2].textContent).toContain("—");
	});

	it("keeps names inert and reveals the rest of a large directory without rereading it", async () => {
		const zip = new JSZip().file("<img src=x>", "text");
		for (let i = 1; i <= 250; i++) zip.file(`file-${i}`, "");
		const container = await mount(await zip.generateAsync({ type: "uint8array" }));
		expect(container.querySelector("img")).toBeNull();
		expect(container.querySelector("tbody th")?.textContent).toBe("<img src=x>");
		expect(container.querySelectorAll("tbody tr")).toHaveLength(250);
		const more = container.querySelector("button");
		if (!more) throw new Error("Missing Load more");
		await dispatch(more, new Event("click", { bubbles: true }));
		expect(container.querySelectorAll("tbody tr")).toHaveLength(251);
		expect(container.querySelector("button")).toBeNull();
		expect(window.omp.fs.readBinary).toHaveBeenCalledTimes(1);
	});

	it("accepts an empty directory and rejects invalid or excessive directory counts", async () => {
		const data = await new JSZip().generateAsync({ type: "uint8array" });
		expect(readArchive(data)).toEqual({ entries: [], original: 0, packed: 0 });
		new DataView(data.buffer, data.byteOffset).setUint16(10, 60_000, true);
		expect(() => readArchive(data)).toThrow(RangeError);
		const container = await mount(new Uint8Array(10));
		expect(container.textContent).toContain("Couldn't read this archive.");
	});

	it("keeps duplicate directory records and unsigned sizes and refuses a false record count", async () => {
		const zip = new JSZip().file("a", "one").file("b", "two");
		const data = await zip.generateAsync({ type: "uint8array" });
		const view = new DataView(data.buffer, data.byteOffset);
		const second = view.getUint32(data.length - 6, true) + 46 + 1;
		data[second + 46] = "a".charCodeAt(0);
		view.setUint32(second + 24, 3_000_000_000, true);
		const result = readArchive(data);
		expect(result.entries.map(entry => entry.path)).toEqual(["a", "a"]);
		expect(result.original).toBe(3_000_000_003);
		view.setUint16(data.length - 12, 1, true);
		expect(() => readArchive(data)).toThrow();
	});
});
