import { execFileSync } from "node:child_process";
import {
	chmodSync,
	existsSync,
	mkdirSync,
	mkdtempSync,
	readdirSync,
	readFileSync,
	realpathSync,
	renameSync,
	rmSync,
	statSync,
	symlinkSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
	fsChangeGone,
	listDirectories,
	listWorkspace,
	mutateLinkFailure,
	mutateWorkspace,
	readWorkspaceBinary,
	readWorkspaceFile,
	readWorkspaceImage,
	readWorkspaceRange,
	resolveWorkspaceFile,
	statWorkspacePath,
} from "./workspace-fs";

const ascii = (text: string) => [...text].map(char => char.charCodeAt(0));
/** A file's leading bytes followed by filler, so nothing depends on the exact header length. */
const fileOf = (head: readonly number[], length = 64) => {
	const bytes = new Uint8Array(Math.max(length, head.length));
	bytes.set(head);
	return bytes;
};

const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
const ZIP = [...ascii("PK"), 3, 4];

let root: string;

beforeEach(() => {
	root = mkdtempSync(join(tmpdir(), "workspace-fs-"));
});

afterEach(() => {
	rmSync(root, { recursive: true, force: true });
});

describe("file viewer MIME", () => {
	it.each([
		["doc.bin", ascii("%PDF-1.7"), "application/pdf"],
		["pic.bin", PNG, "image/png"],
		["pic.bin", [0xff, 0xd8, 0xff, 0xe0], "image/jpeg"],
		["pic.bin", ascii("GIF89a"), "image/gif"],
		["pic.bin", [...ascii("RIFF"), 0, 0, 0, 0, ...ascii("WEBP")], "image/webp"],
		["clip.bin", [0, 0, 0, 0x18, ...ascii("ftypisom")], "video/mp4"],
		["clip.bin", [0, 0, 0, 0x14, ...ascii("ftypqt  ")], "video/quicktime"],
		["clip.bin", [0x1a, 0x45, 0xdf, 0xa3, 0x9f, 0x42, 0x82, 0x84, ...ascii("webm")], "video/webm"],
		["clip.bin", [0x1a, 0x45, 0xdf, 0xa3, 0xa3, 0x42, 0x82, 0x88, ...ascii("matroska")], "video/x-matroska"],
		["song.bin", ascii("ID3"), "audio/mpeg"],
		["song.bin", [0xff, 0xfb, 0x90, 0x64], "audio/mpeg"],
		["song.bin", [...ascii("RIFF"), 0, 0, 0, 0, ...ascii("WAVE")], "audio/wav"],
		["song.bin", ascii("OggS"), "audio/ogg"],
		["song.bin", ascii("fLaC"), "audio/flac"],
		["report.docx", ZIP, "application/vnd.openxmlformats-officedocument.wordprocessingml.document"],
		["sheet.XLSX", ZIP, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"],
		["deck.pptx", ZIP, "application/vnd.openxmlformats-officedocument.presentationml.presentation"],
		["bundle.bin", ZIP, "application/zip"],
		["logs.bin", [0x1f, 0x8b, 0x08], "application/gzip"],
		["app.bin", ascii("SQLite format 3\0"), "application/vnd.sqlite3"],
		["notes.pdf", PNG, "image/png"],
		["notes.mp3", ZIP, "application/zip"],
		["voice.m4a", [0, 0, 0, 0x18, ...ascii("ftypisom")], "audio/mp4"],
		["clip.ogv", ascii("OggS"), "video/ogg"],
		["track.aac", ascii("no magic here"), "audio/aac"],
		["Movie.MKV", ascii("no magic here"), "video/x-matroska"],
		["data.bin", ascii("no magic here"), "application/octet-stream"],
		["empty", [], "application/octet-stream"],
	])("%s starting %j is %s", async (name, head, mime) => {
		writeFileSync(join(root, name), head.length ? fileOf(head) : new Uint8Array(0));
		await expect(readWorkspaceBinary(root, { path: name })).resolves.toMatchObject({ ok: true, mime });
	});
});

describe("readWorkspaceBinary", () => {
	it("returns the whole file as a plain Uint8Array with its sniffed type", async () => {
		const bytes = fileOf(ascii("%PDF-1.4\n%binary"), 300);
		bytes[200] = 0;
		bytes[201] = 0xff;
		writeFileSync(join(root, "paper.pdf"), bytes);
		const result = await readWorkspaceBinary(root, { path: "paper.pdf" });
		expect(result).toMatchObject({ ok: true, mime: "application/pdf", size: 300, truncated: false });
		expect(result.data).toEqual(bytes);
		expect(result.data.byteLength).toBe(result.data.buffer.byteLength);
	});

	it("refuses a file over the cap with file_too_large, its size and type", async () => {
		writeFileSync(join(root, "big.bin"), fileOf(PNG, 4096));
		const result = await readWorkspaceBinary(root, { path: "big.bin" }, 1024);
		expect(result).toMatchObject({
			ok: false,
			code: "file_too_large",
			size: 4096,
			mime: "image/png",
			truncated: false,
		});
		expect(result.data).toHaveLength(0);
		// A maxBytes at or above the cap is not a prefix request: still too large.
		await expect(readWorkspaceBinary(root, { path: "big.bin", maxBytes: 5000 }, 1024)).resolves.toMatchObject({
			ok: false,
			code: "file_too_large",
		});
	});

	it("hands back a prefix for an explicit small maxBytes", async () => {
		const bytes = fileOf(PNG, 4096);
		bytes.fill(7, PNG.length);
		writeFileSync(join(root, "big.png"), bytes);
		const result = await readWorkspaceBinary(root, { path: "big.png", maxBytes: 100 }, 1024);
		expect(result).toMatchObject({ ok: true, mime: "image/png", size: 4096, truncated: true });
		expect(result.data).toEqual(bytes.slice(0, 100));
		writeFileSync(join(root, "big.bin"), bytes);
		await expect(readWorkspaceBinary(root, { path: "big.bin", maxBytes: 1 }, 1024)).resolves.toMatchObject({
			ok: true,
			mime: "application/octet-stream",
			data: bytes.slice(0, 1),
		});
		// A file that fits the prefix is whole.
		writeFileSync(join(root, "small.png"), bytes.subarray(0, 50));
		await expect(readWorkspaceBinary(root, { path: "small.png", maxBytes: 100 })).resolves.toMatchObject({
			ok: true,
			size: 50,
			truncated: false,
		});
	});

	it("keeps relative paths inside the workspace and reports coded failures", async () => {
		const workspace = join(root, "workspace");
		mkdirSync(join(workspace, "sub"), { recursive: true });
		writeFileSync(join(root, "outside.bin"), fileOf(PNG));
		await expect(readWorkspaceBinary(workspace, { path: "../outside.bin" })).resolves.toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
		await expect(readWorkspaceBinary(workspace, { path: "sub/../../outside.bin" })).resolves.toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
		await expect(readWorkspaceBinary(null, { path: "outside.bin" })).resolves.toMatchObject({
			ok: false,
			code: "no_workspace",
		});
		await expect(readWorkspaceBinary(workspace, { path: "missing.bin" })).resolves.toMatchObject({
			ok: false,
			code: "file_not_found",
		});
		await expect(readWorkspaceBinary(workspace, { path: "sub" })).resolves.toMatchObject({
			ok: false,
			code: "not_a_file",
		});
		await expect(readWorkspaceBinary(workspace, { path: "" })).resolves.toMatchObject({
			ok: false,
			code: "invalid_path",
		});
	});
});

describe("readWorkspaceRange", () => {
	const bytes = Uint8Array.from({ length: 1000 }, (_, index) => (index * 7 + 3) % 256);

	it("returns the requested slice with the whole file's size and whether bytes remain", async () => {
		writeFileSync(join(root, "blob.bin"), bytes);
		const middle = await readWorkspaceRange(root, { path: "blob.bin", offset: 100, length: 250 });
		expect(middle).toMatchObject({ ok: true, size: 1000, truncated: true, mime: "application/octet-stream" });
		expect(middle.data).toEqual(bytes.slice(100, 350));
		const tail = await readWorkspaceRange(root, { path: "blob.bin", offset: 900, length: 500 });
		expect(tail).toMatchObject({ ok: true, size: 1000, truncated: false });
		expect(tail.data).toEqual(bytes.slice(900));
	});

	it("sniffs the type from the file's start only, else from the extension", async () => {
		const file = fileOf(PNG, 300);
		file.set(PNG, 100);
		writeFileSync(join(root, "pic.mp3"), file);
		await expect(readWorkspaceRange(root, { path: "pic.mp3", offset: 0, length: 100 })).resolves.toMatchObject({
			mime: "image/png",
		});
		await expect(readWorkspaceRange(root, { path: "pic.mp3", offset: 100, length: 100 })).resolves.toMatchObject({
			mime: "audio/mpeg",
		});
	});

	it("clamps the length to the cap and answers empty data past the end", async () => {
		writeFileSync(join(root, "blob.bin"), bytes);
		const capped = await readWorkspaceRange(root, { path: "blob.bin", offset: 0, length: 900 }, 64);
		expect(capped.data).toEqual(bytes.slice(0, 64));
		expect(capped.truncated).toBe(true);
		const past = await readWorkspaceRange(root, { path: "blob.bin", offset: 1000, length: 10 });
		expect(past).toMatchObject({ ok: true, size: 1000, truncated: false });
		expect(past.data).toHaveLength(0);
		await expect(readWorkspaceRange(root, { path: "blob.bin", offset: 5000, length: 10 })).resolves.toMatchObject({
			ok: true,
			size: 1000,
		});
	});

	it("refuses what readWorkspaceBinary refuses", async () => {
		const workspace = join(root, "ws");
		mkdirSync(join(workspace, "sub"), { recursive: true });
		writeFileSync(join(root, "outside.bin"), bytes);
		const range = { offset: 0, length: 10 };
		await expect(readWorkspaceRange(workspace, { path: "../outside.bin", ...range })).resolves.toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
		await expect(readWorkspaceRange(null, { path: "outside.bin", ...range })).resolves.toMatchObject({
			ok: false,
			code: "no_workspace",
		});
		await expect(readWorkspaceRange(workspace, { path: "missing.bin", ...range })).resolves.toMatchObject({
			ok: false,
			code: "file_not_found",
		});
		await expect(readWorkspaceRange(workspace, { path: "sub", ...range })).resolves.toMatchObject({
			ok: false,
			code: "not_a_file",
		});
		await expect(readWorkspaceRange(workspace, { path: "", ...range })).resolves.toMatchObject({
			ok: false,
			code: "invalid_path",
		});
		await expect(readWorkspaceRange(workspace, { path: "sub", offset: -1, length: 10 })).resolves.toMatchObject({
			ok: false,
			code: "invalid_path",
		});
	});
});

describe("resolveWorkspaceFile", () => {
	it("answers a regular file's absolute path and size, confined like a read", async () => {
		const workspace = join(root, "ws");
		mkdirSync(join(workspace, "sub"), { recursive: true });
		writeFileSync(join(workspace, "a.txt"), "hello");
		await expect(resolveWorkspaceFile(workspace, "a.txt")).resolves.toEqual({
			ok: true,
			abs: join(workspace, "a.txt"),
			size: 5,
		});
		await expect(resolveWorkspaceFile(workspace, "sub")).resolves.toMatchObject({ ok: false, code: "not_a_file" });
		await expect(resolveWorkspaceFile(workspace, "gone.txt")).resolves.toMatchObject({
			ok: false,
			code: "file_not_found",
		});
		await expect(resolveWorkspaceFile(workspace, "../a.txt")).resolves.toMatchObject({
			ok: false,
			code: "path_escapes_workspace",
		});
		await expect(resolveWorkspaceFile(workspace, "")).resolves.toMatchObject({ ok: false, code: "invalid_path" });
	});
});

describe("readWorkspaceImage", () => {
	it("still accepts only image signatures", async () => {
		writeFileSync(join(root, "pic.png"), fileOf(PNG));
		writeFileSync(join(root, "paper.png"), fileOf(ascii("%PDF-1.4")));
		await expect(readWorkspaceImage(root, { path: "pic.png" })).resolves.toMatchObject({
			ok: true,
			mime: "image/png",
		});
		await expect(readWorkspaceImage(root, { path: "paper.png" })).resolves.toMatchObject({
			ok: false,
			code: "unsupported_image",
		});
	});

	it.each([
		["\uFEFF\u00A0<SVG />", true],
		["<?XML bad\uFFFD <SvG/>", true],
		[" ".repeat(508) + "<svg", true],
		[" ".repeat(509) + "<svg", false],
		["\u0085<svg", false],
		["<html><svg", false],
		["%PDF- <svg", false],
		["hello", false],
	] as const)("checks the SVG prolog, not the suffix, for %j", async (text, image) => {
		writeFileSync(join(root, "image.svg"), text);
		const result = await readWorkspaceImage(root, { path: "image.svg" });
		if (image) {
			expect(result).toMatchObject({
				ok: true,
				mime: "image/svg+xml",
				dataUrl: `data:image/svg+xml;base64,${Buffer.from(text).toString("base64")}`,
			});
		} else {
			expect(result).toMatchObject({ ok: false, code: "unsupported_image", mime: null, dataUrl: null });
		}
	});

	it("answers a copy the caller knows as unchanged, without bytes, until the file changes", async () => {
		writeFileSync(join(root, "pic.png"), fileOf(PNG));
		const first = await readWorkspaceImage(root, { path: "pic.png" });
		const { mtimeMs, size } = statSync(join(root, "pic.png"));
		expect(first).toMatchObject({ ok: true, mtimeMs, size });
		await expect(readWorkspaceImage(root, { path: "pic.png", known: { mtimeMs, size } })).resolves.toEqual({
			ok: true,
			dataUrl: null,
			mime: null,
			size,
			mtimeMs,
			unchanged: true,
		});
		// Rewritten in place, same size: its mtime moved, so the bytes come again.
		writeFileSync(join(root, "pic.png"), fileOf(PNG));
		utimesSync(join(root, "pic.png"), new Date(), new Date(mtimeMs + 5_000));
		const again = await readWorkspaceImage(root, { path: "pic.png", known: { mtimeMs, size } });
		expect(again).toMatchObject({ ok: true, mime: "image/png", dataUrl: first.dataUrl });
		expect(again.unchanged).toBeUndefined();
	});
});

describe("natural name order", () => {
	it("lists numbered names by their number, directories first", async () => {
		for (const name of ["file-10.txt", "file-2.txt", "file-1.txt", "Notes.md"]) writeFileSync(join(root, name), "");
		for (const name of ["step-10", "step-9"]) mkdirSync(join(root, name));
		const result = await listWorkspace(root, {});
		expect(result.entries.map(entry => entry.name)).toEqual([
			"step-9",
			"step-10",
			"file-1.txt",
			"file-2.txt",
			"file-10.txt",
			"Notes.md",
		]);
		expect((await listDirectories(root)).entries.map(entry => entry.name)).toEqual(["step-9", "step-10"]);
	});
});

describe("listWorkspace file cap", () => {
	/** Every file path the tree reaches. */
	const filesOf = (entries: { path: string; kind: string; children?: unknown }[]): string[] =>
		entries.flatMap(entry =>
			entry.kind === "file" ? [entry.path] : filesOf((entry.children ?? []) as typeof entries),
		);

	it("walks breadth-first: the cap drops the deepest files, not every file of a folder that sorts late", async () => {
		writeFileSync(join(root, "top.ts"), "");
		mkdirSync(join(root, "a", "deep", "deeper"), { recursive: true });
		mkdirSync(join(root, "z"));
		for (const name of ["a/one.ts", "a/deep/two.ts", "a/deep/deeper/three.ts", "z/four.ts"])
			writeFileSync(join(root, name), "");
		const cut = await listWorkspace(root, { maxEntries: 3 });
		expect(cut.truncated).toBe(true);
		// Shallow files first: `a/deep/deeper/three.ts` is the one that does not fit, `z/four.ts` is kept.
		expect(filesOf(cut.entries).sort()).toEqual(["a/one.ts", "top.ts", "z/four.ts"]);
		const all = await listWorkspace(root, { maxEntries: 10 });
		expect(all.truncated).toBe(false);
		expect(filesOf(all.entries)).toHaveLength(5);
	});

	it("cuts at the default without a maxEntries, at the caller's cap above it, never past the ceiling; ignored folders count nothing", async () => {
		mkdirSync(join(root, "node_modules", "dep"), { recursive: true });
		writeFileSync(join(root, "node_modules", "dep", "index.js"), "");
		for (let pkg = 0; pkg < 3; pkg++) {
			mkdirSync(join(root, `pkg${pkg}`));
			for (let file = 0; file < 4; file++) writeFileSync(join(root, `pkg${pkg}`, `file-${file}.ts`), "");
		}
		// The production pair is 2000 / 20,000 (the `@` list asks for all 20,000): the same rules, scaled down.
		const caps = { default: 5, max: 10 };
		const listed = async (maxEntries: number | undefined, fileCaps = caps) => {
			const result = await listWorkspace(root, { maxDepth: 16, maxEntries }, fileCaps);
			return { truncated: result.truncated, files: filesOf(result.entries).length };
		};
		expect(await listed(undefined)).toEqual({ truncated: true, files: 5 });
		expect(await listed(9)).toEqual({ truncated: true, files: 9 });
		expect(await listed(1000)).toEqual({ truncated: true, files: 10 });
		const all = await listWorkspace(root, { maxDepth: 16, maxEntries: 1000 }, { default: 5, max: 20 });
		expect(all.truncated).toBe(false);
		expect(filesOf(all.entries)).toHaveLength(12);
		expect(filesOf(all.entries).filter(file => file.startsWith("node_modules"))).toEqual([]);
	});

	it("lists one folder on its own, so a file the cut walk missed is still reachable", async () => {
		mkdirSync(join(root, "pkg", "deep"), { recursive: true });
		writeFileSync(join(root, "pkg", "deep", "needle.ts"), "");
		const result = await listWorkspace(root, { path: "pkg", maxEntries: 5 });
		expect(filesOf(result.entries)).toEqual(["pkg/deep/needle.ts"]);
	});
});

describe("listDirectories", () => {
	it("bounds a crowded level and finds the folders past the bound by name", async () => {
		// A crowded temp folder: the picker's target sorts after the 2000 listed names.
		for (let index = 0; index < 2001; index++) mkdirSync(join(root, `cache-${index}`));
		mkdirSync(join(root, "momo-remote-Ab12"));
		writeFileSync(join(root, "momo-remote-file"), "");
		mkdirSync(join(root, ".momo-remote-hidden"));

		const all = await listDirectories(root);
		expect(all.entries).toHaveLength(2000);
		expect(all.truncated).toBe(true);
		expect(all.entries.some(entry => entry.name === "momo-remote-Ab12")).toBe(false);

		const found = await listDirectories(root, "  MOMO-remote ");
		expect(found).toEqual({
			path: root,
			parent: join(root, ".."),
			entries: [{ name: "momo-remote-Ab12", path: join(root, "momo-remote-Ab12") }],
			truncated: false,
		});
		// 2001 folders: the whole file takes 4-6 s on a Windows runner, and this test once passed 20 s there (run
		// 39932292435; which step was slow is not known), so it gets room.
	}, 90_000);
});

describe("Files panel writes", () => {
	const trashed: string[] = [];
	const trash = async (abs: string) => {
		trashed.push(abs);
		rmSync(abs, { recursive: true, force: true });
	};
	it("creates, renames and trashes inside the workspace and never overwrites", async () => {
		mkdirSync(join(root, "src"));
		expect(await mutateWorkspace(root, { op: "createFile", parent: "src", name: "a.ts" }, trash)).toEqual({
			ok: true,
			path: "src/a.ts",
		});
		expect(await mutateWorkspace(root, { op: "createFolder", parent: "", name: "docs" }, trash)).toEqual({
			ok: true,
			path: "docs",
		});
		expect(await mutateWorkspace(root, { op: "createFile", parent: "src", name: "a.ts" }, trash)).toMatchObject({
			ok: false,
			code: "exists",
		});
		writeFileSync(join(root, "src", "b.ts"), "keep");
		expect(await mutateWorkspace(root, { op: "rename", path: "src/a.ts", name: "b.ts" }, trash)).toMatchObject({
			ok: false,
			code: "exists",
		});
		expect(await mutateWorkspace(root, { op: "rename", path: "src/a.ts", name: "c.ts" }, trash)).toEqual({
			ok: true,
			path: "src/c.ts",
		});
		expect(await mutateWorkspace(root, { op: "trash", path: "src/c.ts" }, trash)).toEqual({
			ok: true,
			path: "src/c.ts",
		});
		// The trash gets the checked real path; the answer names the entry as it was asked.
		expect(trashed).toEqual([join(realpathSync.native(root), "src", "c.ts")]);
		expect((await listWorkspace(root, {})).entries.map(entry => entry.path)).toEqual(["docs", "src"]);
	});
	it("moves a selection into a folder, answers each entry, and undoes only what moved (F02)", async () => {
		mkdirSync(join(root, "dest"));
		mkdirSync(join(root, "src"));
		writeFileSync(join(root, "a.txt"), "A");
		writeFileSync(join(root, "b.txt"), "B");
		writeFileSync(join(root, "src", "c.txt"), "C");
		writeFileSync(join(root, "dest", "b.txt"), "taken");
		const moved = await mutateWorkspace(
			root,
			{
				op: "move",
				items: [
					{ path: "a.txt", parent: "dest" },
					{ path: "b.txt", parent: "dest" },
					{ path: "src", parent: "dest" },
					{ path: "../x", parent: "dest" },
				],
			},
			trash,
		);
		expect(moved).toMatchObject({
			ok: true,
			moves: [
				{ path: "a.txt", to: "dest/a.txt" },
				{ path: "b.txt", code: "exists" },
				{ path: "src", to: "dest/src" },
				{ path: "../x", code: "path_escapes_workspace" },
			],
		});
		expect(readFileSync(join(root, "dest", "b.txt"), "utf8")).toBe("taken");
		const undo = await mutateWorkspace(
			root,
			{
				op: "move",
				items: [
					{ path: "dest/a.txt", parent: "" },
					{ path: "dest/src", parent: "" },
				],
			},
			trash,
		);
		expect(undo).toMatchObject({
			ok: true,
			moves: [
				{ path: "dest/a.txt", to: "a.txt" },
				{ path: "dest/src", to: "src" },
			],
		});
		expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("A");
		expect(readFileSync(join(root, "src", "c.txt"), "utf8")).toBe("C");
		expect(await mutateWorkspace(root, { op: "move", items: [] }, trash)).toMatchObject({
			ok: false,
			code: "invalid_path",
		});
	});
	it("refuses escapes, the root itself, bad names and malformed requests", async () => {
		for (const [request, code] of [
			[{ op: "createFile", parent: "..", name: "x" }, "path_escapes_workspace"],
			[{ op: "createFile", parent: "", name: "../x" }, "invalid_name"],
			[{ op: "createFile", parent: "", name: ".." }, "invalid_name"],
			[{ op: "createFile", parent: "", name: " x" }, "invalid_name"],
			[{ op: "trash", path: "" }, "invalid_path"],
			[{ op: "trash", path: "missing.txt" }, "file_not_found"],
			[{ op: "rename", path: "../outside", name: "x" }, "path_escapes_workspace"],
			[{ op: "delete", path: "a" }, "invalid_path"],
		] as const) {
			expect(await mutateWorkspace(root, request, trash)).toMatchObject({ ok: false, code });
		}
		expect(await mutateWorkspace(null, { op: "trash", path: "a" }, trash)).toMatchObject({ code: "no_workspace" });
	});
	it("writes an edited file in place only while it is unchanged on disk, unless forced", async () => {
		const file = join(root, "notes.md");
		writeFileSync(file, "old");
		if (process.platform !== "win32") chmodSync(file, 0o640);
		const loaded = statSync(file).mtimeMs;
		const saved = await mutateWorkspace(
			root,
			{ op: "write", path: "notes.md", content: "new ✓", expectedMtimeMs: loaded },
			trash,
		);
		expect(saved).toMatchObject({ ok: true, path: "notes.md", mtimeMs: statSync(file).mtimeMs });
		expect(readFileSync(file, "utf8")).toBe("new ✓");
		if (process.platform !== "win32") expect(statSync(file).mode & 0o777).toBe(0o640);

		// The editor still holds the first time: someone else's write in between is not overwritten.
		const stale = await mutateWorkspace(
			root,
			{ op: "write", path: "notes.md", content: "mine", expectedMtimeMs: loaded - 1000 },
			trash,
		);
		expect(stale).toMatchObject({ ok: false, code: "changed_on_disk" });
		expect(readFileSync(file, "utf8")).toBe("new ✓");
		expect(
			await mutateWorkspace(
				root,
				{ op: "write", path: "notes.md", content: "mine", expectedMtimeMs: 0, force: true },
				trash,
			),
		).toMatchObject({ ok: true });
		expect(readFileSync(file, "utf8")).toBe("mine");
	});
	it("refuses to write a folder, a missing file, an escape, a link out of the project or too much text", async () => {
		mkdirSync(join(root, "dir"));
		const outsideDir = mkdtempSync(join(tmpdir(), "workspace-fs-outside-"));
		writeFileSync(join(outsideDir, "secret.txt"), "keep");
		writeFileSync(join(root, "big.txt"), "x");
		try {
			const write = (path: string, content = "x") => ({
				op: "write",
				path,
				content,
				expectedMtimeMs: 0,
				force: true,
			});
			expect(await mutateWorkspace(root, write("dir"), trash)).toMatchObject({ ok: false, code: "not_a_file" });
			expect(await mutateWorkspace(root, write("gone.txt"), trash)).toMatchObject({ code: "file_not_found" });
			expect(await mutateWorkspace(root, write("../x"), trash)).toMatchObject({ code: "path_escapes_workspace" });
			if (process.platform !== "win32") {
				symlinkSync(join(outsideDir, "secret.txt"), join(root, "link.txt"));
				expect(await mutateWorkspace(root, write("link.txt"), trash)).toMatchObject({
					code: "path_escapes_workspace",
				});
				expect(readFileSync(join(outsideDir, "secret.txt"), "utf8")).toBe("keep");
			}
			expect(await mutateWorkspace(root, write("big.txt", "x".repeat(2_000_001)), trash)).toMatchObject({
				code: "file_too_large",
			});
		} finally {
			rmSync(outsideDir, { recursive: true, force: true });
		}
	});
	it("stats a file and reports a missing one", async () => {
		writeFileSync(join(root, "a.txt"), "abc");
		expect(await statWorkspacePath(root, "a.txt")).toMatchObject({ ok: true, size: 3, directory: false });
		expect(await statWorkspacePath(root, ".")).toMatchObject({ ok: true, directory: true });
		expect(await statWorkspacePath(root, "gone.txt")).toMatchObject({ ok: false, code: "file_not_found" });
	});
});

describe("moving and trashing confined to the project (F02, the review of 1 Dec 2026)", () => {
	const trash = async () => {};

	it("still undoes a move after the file was edited and saved here (defect 12)", async () => {
		mkdirSync(join(root, "dest"));
		writeFileSync(join(root, "a.txt"), "A");
		const moved = await mutateWorkspace(root, { op: "move", items: [{ path: "a.txt", parent: "dest" }] }, trash);
		const entry = moved.moves?.[0];
		expect(entry).toMatchObject({ path: "a.txt", to: "dest/a.txt", id: expect.any(String) });
		const { mtimeMs } = statSync(join(root, "dest", "a.txt"));
		// The editor's save writes in place: the file keeps its identity, so its undo still names it.
		expect(
			await mutateWorkspace(
				root,
				{ op: "write", path: "dest/a.txt", content: "edited", expectedMtimeMs: mtimeMs },
				trash,
			),
		).toMatchObject({ ok: true });
		const undone = await mutateWorkspace(
			root,
			{ op: "move", items: [{ path: "dest/a.txt", parent: "", ...(entry?.id ? { id: entry.id } : {}) }] },
			trash,
		);
		expect(undone).toMatchObject({ ok: true, moves: [{ path: "dest/a.txt", to: "a.txt" }] });
		expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("edited");
	});

	it("answers a trashed entry by the path it was asked for when the project folder is reached through an alias (defect 25)", async () => {
		// A short (8.3) or linked spelling of the project folder, as Windows runners' temp folder is: the core checks and
		// trashes the real path, and the answer still names the entry inside the folder as the caller spelled it.
		const container = mkdtempSync(join(tmpdir(), "workspace-fs-alias-"));
		const alias = join(container, "project");
		symlinkSync(root, alias, process.platform === "win32" ? "junction" : "dir");
		try {
			mkdirSync(join(root, "src"));
			writeFileSync(join(root, "src", "c.ts"), "x");
			const trashed: string[] = [];
			const result = await mutateWorkspace(alias, { op: "trash", path: "src/c.ts" }, async abs => {
				trashed.push(abs);
			});
			expect(result).toEqual({ ok: true, path: "src/c.ts" });
			expect(trashed).toEqual([join(realpathSync.native(root), "src", "c.ts")]);
		} finally {
			rmSync(container, { recursive: true, force: true });
		}
	});

	it.skipIf(process.platform === "win32")(
		"never hands the trash a file whose folder leads out of the project, and trashes by the real folder (F02)",
		async () => {
			const outside = mkdtempSync(join(tmpdir(), "workspace-fs-outside-"));
			try {
				writeFileSync(join(outside, "theirs.txt"), "keep");
				symlinkSync(outside, join(root, "linked"));
				const trashed: string[] = [];
				const trashIt = async (abs: string) => {
					trashed.push(abs);
				};
				expect(await mutateWorkspace(root, { op: "trash", path: "linked/theirs.txt" }, trashIt)).toMatchObject({
					ok: false,
					code: "path_escapes_workspace",
				});
				expect(trashed).toEqual([]);
				mkdirSync(join(root, "real"));
				writeFileSync(join(root, "real", "mine.txt"), "x");
				symlinkSync(join(root, "real"), join(root, "inside"));
				expect(await mutateWorkspace(root, { op: "trash", path: "inside/mine.txt" }, trashIt)).toMatchObject({
					ok: true,
				});
				expect(trashed).toEqual([join(realpathSync(root), "real", "mine.txt")]);
			} finally {
				rmSync(outside, { recursive: true, force: true });
			}
		},
	);

	it("refuses a move onto a name taken meanwhile, never replacing it (F02)", async () => {
		mkdirSync(join(root, "dest"));
		writeFileSync(join(root, "a.txt"), "mine");
		// Another window (or a sync) made dest/a.txt after the panel checked: the move itself refuses.
		writeFileSync(join(root, "dest", "a.txt"), "theirs");
		expect(
			await mutateWorkspace(root, { op: "move", items: [{ path: "a.txt", parent: "dest" }] }, trash),
		).toMatchObject({
			ok: true,
			moves: [{ path: "a.txt", code: "exists" }],
		});
		expect(readFileSync(join(root, "dest", "a.txt"), "utf8")).toBe("theirs");
		expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("mine");
	});
});

describe("the release review of F02 (blockers 2, 5, 6)", () => {
	const trash = async () => {};
	/** One name: `src`, a backslash, `a` (a plain character on macOS and Linux). */
	const LITERAL = `src${String.fromCharCode(92)}a`;

	it.skipIf(process.platform === "win32")(
		"moves a file whose name holds a literal backslash as itself, never a nested file of the same spelling (blocker 2)",
		async () => {
			mkdirSync(join(root, "src"));
			mkdirSync(join(root, "dest"));
			writeFileSync(join(root, LITERAL), "literal");
			writeFileSync(join(root, "src", "a"), "nested");
			const moved = await mutateWorkspace(root, { op: "move", items: [{ path: LITERAL, parent: "dest" }] }, trash);
			expect(moved).toMatchObject({ ok: true, moves: [{ path: LITERAL, to: `dest/${LITERAL}` }] });
			expect(readFileSync(join(root, "dest", LITERAL), "utf8")).toBe("literal");
			expect(readFileSync(join(root, "src", "a"), "utf8")).toBe("nested");
			expect(existsSync(join(root, LITERAL))).toBe(false);
			expect(existsSync(join(root, "dest", "a"))).toBe(false);
		},
	);

	it("refuses an undo whose old folder is another folder now, and leaves the entry where it went (blocker 5)", async () => {
		mkdirSync(join(root, "original"));
		mkdirSync(join(root, "other"));
		mkdirSync(join(root, "dest"));
		writeFileSync(join(root, "original", "a"), "A");
		const moved = await mutateWorkspace(root, { op: "move", items: [{ path: "original/a", parent: "dest" }] }, trash);
		const entry = moved.moves?.[0];
		expect(entry).toMatchObject({
			path: "original/a",
			to: "dest/a",
			id: expect.any(String),
			parentId: expect.any(String),
		});
		// The folder it came from is renamed away and another folder takes its name.
		renameSync(join(root, "original"), join(root, "kept"));
		renameSync(join(root, "other"), join(root, "original"));
		const undone = await mutateWorkspace(
			root,
			{ op: "move", items: [{ path: "dest/a", parent: "original", id: entry?.id, parentId: entry?.parentId }] },
			trash,
		);
		expect(undone).toMatchObject({ ok: true, moves: [{ path: "dest/a", code: "folder_changed" }] });
		expect(readFileSync(join(root, "dest", "a"), "utf8")).toBe("A");
		expect(existsSync(join(root, "original", "a"))).toBe(false);
		// The same folder back under its name: the undo goes through.
		renameSync(join(root, "original"), join(root, "other"));
		renameSync(join(root, "kept"), join(root, "original"));
		expect(
			await mutateWorkspace(
				root,
				{ op: "move", items: [{ path: "dest/a", parent: "original", id: entry?.id, parentId: entry?.parentId }] },
				trash,
			),
		).toMatchObject({ ok: true, moves: [{ path: "dest/a", to: "original/a" }] });
	});

	it("keeps a move's outcome by its operation id for a caller whose answer was lost (blocker 6)", async () => {
		mkdirSync(join(root, "dest"));
		writeFileSync(join(root, "a.txt"), "A");
		const opId = "op-blocker-6-done";
		const moved = await mutateWorkspace(
			root,
			{ op: "move", opId, items: [{ path: "a.txt", parent: "dest" }] },
			trash,
		);
		expect(moved).toMatchObject({ ok: true, moves: [{ path: "a.txt", to: "dest/a.txt", id: expect.any(String) }] });
		// The answer never reached the caller: it asks what became of the move and hears the same answer, identities too.
		expect(await mutateWorkspace(root, { op: "moveResult", opId }, trash)).toEqual(moved);
		// A resend of the same move answers what it did, and never moves again.
		writeFileSync(join(root, "a.txt"), "new");
		expect(
			await mutateWorkspace(root, { op: "move", opId, items: [{ path: "a.txt", parent: "dest" }] }, trash),
		).toEqual(moved);
		expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("new");
		// Another project folder never reads it.
		const elsewhere = mkdtempSync(join(tmpdir(), "workspace-fs-other-"));
		try {
			expect(await mutateWorkspace(elsewhere, { op: "moveResult", opId }, trash)).toMatchObject({
				ok: false,
				code: "operation_unknown",
			});
		} finally {
			rmSync(elsewhere, { recursive: true, force: true });
		}
	});

	it("answers a move it never saw as unknown and then never runs it (blocker 6)", async () => {
		mkdirSync(join(root, "dest"));
		writeFileSync(join(root, "a.txt"), "A");
		const opId = "op-blocker-6-unknown";
		expect(await mutateWorkspace(root, { op: "moveResult", opId }, trash)).toMatchObject({
			ok: false,
			code: "operation_unknown",
		});
		// The move arrives after the caller was told it never ran: it is refused, so what the caller heard stays true.
		expect(
			await mutateWorkspace(root, { op: "move", opId, items: [{ path: "a.txt", parent: "dest" }] }, trash),
		).toMatchObject({ ok: false, code: "operation_unknown" });
		expect(readFileSync(join(root, "a.txt"), "utf8")).toBe("A");
		expect(existsSync(join(root, "dest", "a.txt"))).toBe(false);
	});

	it("tells a lost link from a host's refusal (blocker 6)", () => {
		expect(mutateLinkFailure("Host went offline", "remote_offline")).toEqual({
			ok: false,
			error: "Host went offline",
			code: "remote_offline",
			uncertain: true,
		});
		expect(mutateLinkFailure("fs.mutate timed out after 30000 ms", "remote_timeout")).toMatchObject({
			uncertain: true,
		});
		expect(mutateLinkFailure("Not paired", "remote_unknown_device")).toEqual({
			ok: false,
			error: "Not paired",
			code: "remote_unknown_device",
		});
	});
});

it("names what a landed write took away for the other windows, and nothing for a write that changed no entries (delta review 3, blocker 1)", () => {
	const move = {
		op: "move" as const,
		items: [
			{ path: "A", parent: "src" },
			{ path: "b", parent: "src" },
		],
	};
	expect(
		fsChangeGone(move, {
			ok: true,
			moves: [
				{ path: "A", to: "src/A" },
				{ path: "b", code: "exists" },
			],
		}),
	).toEqual(["A"]);
	expect(fsChangeGone({ op: "moveResult", opId: "x" }, { ok: true, moves: [{ path: "src/A", to: "A" }] })).toEqual([
		"src/A",
	]);
	expect(fsChangeGone({ op: "trash", path: "B" }, { ok: true, path: "B" })).toEqual(["B"]);
	expect(fsChangeGone({ op: "rename", path: "A", name: "kept" }, { ok: true, path: "kept" })).toEqual(["A"]);
	expect(fsChangeGone({ op: "createFolder", parent: "", name: "new" }, { ok: true, path: "new" })).toEqual([]);
	expect(fsChangeGone(move, { ok: false, uncertain: true })).toBeNull();
	expect(fsChangeGone({ op: "trash", path: "B" }, { ok: false, error: "denied" })).toBeNull();
	expect(
		fsChangeGone({ op: "write", path: "a", content: "", expectedMtimeMs: 1 }, { ok: true, path: "a" }),
	).toBeNull();
});

describe("saving an edited file (F01, the review of 1 Dec 2026)", () => {
	const trash = async () => {};
	const save = async (dir: string, content: string, expectedVersion: string | undefined) =>
		mutateWorkspace(
			dir,
			{
				op: "write",
				path: "notes.md",
				content,
				expectedMtimeMs: 0,
				...(expectedVersion ? { expectedVersion } : {}),
			},
			trash,
		);

	it("lets one of two editors that read the same version win, every time", async () => {
		writeFileSync(join(root, "notes.md"), "start");
		for (let round = 0; round < 12; round++) {
			const read = await readWorkspaceFile(root, { path: "notes.md", maxBytes: 2_000_000 });
			expect(read.version).toMatch(/^[0-9a-f]{64}$/);
			const [left, right] = await Promise.all([
				save(root, `left ${round}`, read.version),
				save(root, `right ${round}`, read.version),
			]);
			const winners = [left, right].filter(result => result.ok);
			expect(winners, `round ${round}`).toHaveLength(1);
			expect([left, right].filter(result => result.code === "changed_on_disk")).toHaveLength(1);
			const onDisk = readFileSync(join(root, "notes.md"), "utf8");
			expect(winners[0]?.version).toBe((await readWorkspaceFile(root, { path: "notes.md" })).version);
			expect([`left ${round}`, `right ${round}`]).toContain(onDisk);
		}
	});

	it.skipIf(process.platform !== "darwin")(
		"keeps the original bytes when the disk is full, and says the save failed",
		async () => {
			// A real full disk: a 32 MB volume of its own, filled before the save (the reviewer's repro).
			const image = join(root, "full.dmg");
			const volume = join(root, "volume");
			mkdirSync(volume);
			execFileSync("hdiutil", ["create", "-size", "32m", "-fs", "HFS+", "-volname", "momo-full", image], {
				stdio: "ignore",
			});
			execFileSync("hdiutil", ["attach", "-nobrowse", "-mountpoint", volume, image], { stdio: "ignore" });
			try {
				writeFileSync(join(volume, "notes.md"), "seventeen bytes!\n");
				const read = await readWorkspaceFile(volume, { path: "notes.md" });
				try {
					execFileSync("dd", ["if=/dev/zero", `of=${join(volume, "filler")}`, "bs=1m", "count=64"], {
						stdio: "ignore",
					});
				} catch {
					// dd stops at the full disk: exactly what this needs.
				}
				const result = await save(volume, "x".repeat(1_000_000), read.version);
				expect(result.ok).toBe(false);
				expect(readFileSync(join(volume, "notes.md"), "utf8")).toBe("seventeen bytes!\n");
				expect(readdirSync(volume).filter(name => name.includes("momo-save"))).toEqual([]);
			} finally {
				execFileSync("hdiutil", ["detach", volume, "-force"], { stdio: "ignore" });
			}
		},
		60_000,
	);
});
