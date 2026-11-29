import {
	closeSync,
	mkdtempSync,
	openSync,
	readdirSync,
	readFileSync,
	rmSync,
	utimesSync,
	writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { sweepStaleTemps, writeFileAtomic, writeFileAtomicDeferred, writeFileAtomicSync } from "./atomic-file";
import { holdOpen } from "./test-hold-open";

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

	it("the blocking variant throws what is not a held file and removes its temp file", () => {
		expect(() => writeFileAtomicSync(join(dir, "state.json", "inside.json"), "x")).toThrow();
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

	it("the deferred variant writes at once when nothing holds the file", () => {
		writeFileAtomicDeferred(file, "new");
		expect(readFileSync(file, "utf8")).toBe("new");
	});

	it("the deferred variant keeps trying while a reader holds on and writes once it lets go", async () => {
		vi.useFakeTimers();
		try {
			const reader = openSync(file, "r");
			writeFileAtomicDeferred(file, "new");
			closeSync(reader);
			await vi.advanceTimersByTimeAsync(5_000);
			expect(readFileSync(file, "utf8")).toBe("new");
			expect(readdirSync(dir)).toEqual(["state.json"]);
		} finally {
			vi.useRealTimers();
		}
	});

	it("the deferred variant reports a write that never went through and cleans up; a call-off leaves the file alone", async () => {
		vi.useFakeTimers();
		try {
			const reader = openSync(file, "r");
			try {
				const failures: unknown[] = [];
				writeFileAtomicDeferred(file, "new", {}, error => failures.push(error));
				await vi.advanceTimersByTimeAsync(60_000);
				// A platform that lets the rename through has nothing to retry.
				if (readFileSync(file, "utf8") === "old") {
					expect(failures).toHaveLength(1);
					expect(readdirSync(dir)).toEqual(["state.json"]);
				}
				writeFileSync(file, "old");
				const cancel = writeFileAtomicDeferred(file, "dropped");
				cancel();
				await vi.advanceTimersByTimeAsync(60_000);
				expect(readdirSync(dir)).toEqual(["state.json"]);
			} finally {
				closeSync(reader);
			}
		} finally {
			vi.useRealTimers();
		}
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
