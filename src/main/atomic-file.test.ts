import {
	chmodSync,
	closeSync,
	mkdtempSync,
	openSync,
	readdirSync,
	readFileSync,
	rmSync,
	statSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
	AtomicSaver,
	sweepStaleTemps,
	writeFileAtomic,
	writeFileAtomicDeferred,
	writeFileAtomicSync,
} from "./atomic-file";
import { stopCore } from "./core/process";
import { holdOpen } from "./test-hold-open";

afterAll(stopCore);

// Windows refuses to rename over a file another handle has open. Elsewhere nothing is refused: the waiting cases hold
// there too.
describe("atomic file writes", () => {
	let dir: string;
	let file: string;
	beforeEach(() => {
		dir = mkdtempSync(join(tmpdir(), "momo-atomic-"));
		file = join(dir, "state.json");
		writeFileSync(file, "old");
	});
	afterEach(() => rmSync(dir, { recursive: true, force: true }));

	it("the blocking variant waits out a reader in another process and leaves no temp file", async () => {
		const reader = await holdOpen(file, 120);
		writeFileAtomicSync(file, "new", { mode: 0o600 });
		await reader.closed;
		expect(readFileSync(file, "utf8")).toBe("new");
		expect(readdirSync(dir)).toEqual(["state.json"]);
	});

	it("preserves the filesystem error and the old file when its parent cannot be created", async () => {
		const target = join(file, "inside.json");
		const osError = expect.objectContaining({ code: expect.stringMatching(/^E[A-Z]+$/) });
		expect(() => writeFileAtomicSync(target, "x")).toThrow(osError);
		await expect(writeFileAtomic(target, "x")).rejects.toThrow(osError);
		expect(readFileSync(file, "utf8")).toBe("old");
		expect(readdirSync(dir)).toEqual(["state.json"]);
	});

	it("the async variant waits out a reader without blocking and leaves no temp file", async () => {
		const reader = openSync(file, "r");
		const done = writeFileAtomic(file, "new");
		// Real I/O and a real reader: the release has to land between two of the write's attempts, which no fake clock orders.
		setTimeout(() => closeSync(reader), 100);
		await done;
		expect(readFileSync(file, "utf8")).toBe("new");
		expect(readdirSync(dir)).toEqual(["state.json"]);
	});

	it("preserves binary data and pins explicit file and directory modes", async () => {
		const subdir = join(dir, "private");
		const binary = join(subdir, "blob");
		const data = Uint8Array.of(0, 0xff, 0xc0, 0x80, 10);
		await writeFileAtomic(binary, data, { mode: 0o600, dirMode: 0o700 });
		expect(new Uint8Array(readFileSync(binary))).toEqual(data);
		if (process.platform !== "win32") {
			expect(statSync(binary).mode & 0o777).toBe(0o600);
			expect(statSync(subdir).mode & 0o777).toBe(0o700);
		}
	});

	it("the deferred variant writes at once when nothing holds the file", () => {
		writeFileAtomicDeferred(file, "new");
		expect(readFileSync(file, "utf8")).toBe("new");
	});

	it("encodes an unpaired UTF-16 surrogate as a replacement character across the wire", () => {
		writeFileAtomicSync(file, "a\ud800b");
		expect(readFileSync(file, "utf8")).toBe("a\ufffdb");
		writeFileAtomicDeferred(file, "c\udfffd");
		expect(readFileSync(file, "utf8")).toBe("c\ufffdd");
	});

	it("writes the latest snapshot once Windows allows replacement again", async () => {
		// The read-only attribute refuses replacement on Windows even on filesystems where an ordinary reader
		// shares delete access. POSIX allows the rename immediately.
		chmodSync(file, 0o444);
		try {
			const saver = new AtomicSaver(file);
			saver.save("superseded");
			saver.save("new");
			if (process.platform === "win32") expect(readFileSync(file, "utf8")).toBe("old");
		} finally {
			chmodSync(file, 0o600);
		}
		await vi.waitFor(() => expect(readFileSync(file, "utf8")).toBe("new"));
		expect(readdirSync(dir)).toEqual(["state.json"]);
	});

	it("delivers an unrecoverable deferred failure to its caller", () => {
		const failure = vi.fn();
		writeFileAtomicDeferred(join(file, "inside.json"), "new", {}, failure);
		expect(failure).toHaveBeenCalledTimes(1);
		expect(readFileSync(file, "utf8")).toBe("old");
		expect(readdirSync(dir)).toEqual(["state.json"]);
	});

	it.runIf(process.platform === "win32")("reports an exhausted rename and removes a cancelled retry", async () => {
		chmodSync(file, 0o444);
		const failure = vi.fn();
		try {
			writeFileAtomicDeferred(file, "new", {}, failure);
			await vi.waitFor(() => expect(failure).toHaveBeenCalledTimes(1), { timeout: 12_000 });
			expect(readFileSync(file, "utf8")).toBe("old");
			expect(readdirSync(dir)).toEqual(["state.json"]);

			const cancel = writeFileAtomicDeferred(file, "cancelled", {}, failure);
			expect(readdirSync(dir)).toHaveLength(2);
			cancel();
			await vi.waitFor(() => expect(readdirSync(dir)).toEqual(["state.json"]));
		} finally {
			chmodSync(file, 0o600);
		}
		expect(readFileSync(file, "utf8")).toBe("old");
		expect(failure).toHaveBeenCalledTimes(1);
	});
});

describe("temp files a killed writer left", () => {
	it("go once a day old; a fresh one and other files stay", async () => {
		const dir = mkdtempSync(join(tmpdir(), "momo-temps-"));
		try {
			const day = 24 * 60 * 60_000;
			const old = new Date(Date.now() - day - 60_000);
			for (const name of ["prefs.json.123-0.tmp", "prefs.json.456-7.tmp", "prefs.json", "notes.tmp"]) {
				writeFileSync(join(dir, name), "x");
				if (name !== "prefs.json.456-7.tmp") utimesSync(join(dir, name), old, old);
			}
			expect(await sweepStaleTemps(dir)).toBe(1);
			expect(readdirSync(dir).sort()).toEqual(["notes.tmp", "prefs.json", "prefs.json.456-7.tmp"]);
		} finally {
			rmSync(dir, { recursive: true, force: true });
		}
	});
});
