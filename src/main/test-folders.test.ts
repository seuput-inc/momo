import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { removeWhenFree } from "./test-folders";

function errno(code: string, message = code): NodeJS.ErrnoException {
	const error = new Error(message) as NodeJS.ErrnoException;
	error.code = code;
	return error;
}

describe("removeWhenFree", () => {
	it("succeeds immediately without sleeping when removal succeeds on the first try", async () => {
		const waits: number[] = [];
		let attempts = 0;
		await removeWhenFree("/tmp/fake", {
			rm: () => {
				attempts++;
			},
			sleep: async ms => {
				waits.push(ms);
			},
		});
		expect(attempts).toBe(1);
		expect(waits).toEqual([]);
	});

	it.each(["ENOTEMPTY", "EBUSY", "EPERM", "EACCES", "EMFILE", "ENFILE"])(
		"retries transient %s with bounded exponential backoff until removal succeeds",
		async code => {
			let clock = 0;
			const waits: number[] = [];
			let attempts = 0;
			await removeWhenFree("/tmp/fake", {
				timeoutMs: 5_000,
				initialDelayMs: 50,
				maxDelayMs: 400,
				now: () => clock,
				sleep: async ms => {
					waits.push(ms);
					clock += ms;
				},
				rm: () => {
					attempts++;
					if (attempts <= 4) throw errno(code, `transient ${code}`);
				},
			});
			expect(attempts).toBe(5);
			expect(waits).toEqual([50, 100, 200, 400]);
		},
	);

	it("fails immediately without sleeping on non-retryable errors", async () => {
		const waits: number[] = [];
		let attempts = 0;
		await expect(
			removeWhenFree("/tmp/fake", {
				rm: () => {
					attempts++;
					throw errno("EROFS", "read-only filesystem");
				},
				sleep: async ms => {
					waits.push(ms);
				},
			}),
		).rejects.toThrow("read-only filesystem");
		expect(attempts).toBe(1);
		expect(waits).toEqual([]);
	});

	it("clamps the final wait to the deadline and rethrows the last error once timeout elapses", async () => {
		let clock = 0;
		const waits: number[] = [];
		let attempts = 0;
		await expect(
			removeWhenFree("/tmp/fake", {
				timeoutMs: 220,
				initialDelayMs: 50,
				maxDelayMs: 400,
				now: () => clock,
				sleep: async ms => {
					waits.push(ms);
					clock += ms;
				},
				rm: () => {
					attempts++;
					throw errno("ENOTEMPTY", `still busy #${attempts}`);
				},
			}),
		).rejects.toThrow("still busy #4");
		expect(waits).toEqual([50, 100, 70]);
		expect(attempts).toBe(4);
	});

	it("removes a real temporary directory tree", async () => {
		const dir = mkdtempSync(join(tmpdir(), "momo-test-folders-"));
		mkdirSync(join(dir, "nested"), { recursive: true });
		writeFileSync(join(dir, "nested", "file.txt"), "hello");
		await removeWhenFree(dir);
		expect(existsSync(dir)).toBe(false);
	});
});
