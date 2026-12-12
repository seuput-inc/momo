import * as fs from "node:fs/promises";
import * as path from "node:path";
import { describe, expect, it, vi } from "vitest";
import { DISK_CARE_PRESSURE_FREE_BYTES } from "../../shared/disk-care";
import { CorePort } from "../core/ports";
import { core } from "../core/process";
import { advanceCoreTimers, fakeCoreTimers, realCoreTimers } from "../core/test-clock";
import { gitSync } from "../local/git/test-repos";
import { volumeFreeBytes } from "./care";
import { diskCareWorld, exists, SLOW, write } from "./disk-care-fixture";

// Disk pressure (#260): parallel Rust workers' `target/` folders filled a small disk and held every heavy command
// under its free-space floor; disk care must give that space back within hours, never touching a worker's own work.
const w = diskCareWorld();
const HOUR_MS = 60 * 60_000;
const CACHEDIR_TAG = "Signature: 8a477f597d28d172789f06886806bc55\n# cargo\n";

/** A worktree with a Rust build's `target/` (cargo tags it) and an uncommitted edit. */
async function rustWorktree(name: string): Promise<string> {
	const dir = await w.worktree(name);
	await fs.appendFile(path.join(dir, ".gitignore"), "target/\n");
	gitSync(dir, "commit", "-q", "-am", "ignore target");
	await write(dir, "target/CACHEDIR.TAG", CACHEDIR_TAG);
	await write(dir, "target/debug/app", "binary\n");
	await write(dir, "src/lib.rs", "pub fn wip() {}\n");
	return dir;
}

const low = async () => DISK_CARE_PRESSURE_FREE_BYTES - 1;
const plenty = async () => DISK_CARE_PRESSURE_FREE_BYTES * 10;

describe("disk care: disk pressure", () => {
	it(
		"under pressure drops a closed worktree's target/ idle three hours, keeps its uncommitted work",
		async () => {
			const dir = await rustWorktree("closed");
			await w.care(Date.now() + 3 * HOUR_MS, { freeBytes: low }).run("pressure");
			expect(await exists(path.join(dir, "target"))).toBe(false);
			expect(await fs.readFile(path.join(dir, "src/lib.rs"), "utf8")).toBe("pub fn wip() {}\n");
			expect(w.listed()).toContain(dir);
			const line = w.logs.find(([message]) => message === "artifacts");
			expect(String(line?.[1].entries)).toContain("target/ (cachedir-tag)");
		},
		SLOW,
	);

	it(
		"with plenty free keeps the same worktree's target/ until the idle days pass",
		async () => {
			const dir = await rustWorktree("plenty");
			await w.care(Date.now() + 3 * HOUR_MS, { freeBytes: plenty }).run("user");
			expect(await exists(path.join(dir, "target/debug/app"))).toBe(true);
		},
		SLOW,
	);

	it(
		"under pressure keeps an active worker's target/: open tab, running process, or changed within the hour",
		async () => {
			const tab = await rustWorktree("tab");
			const proc = await rustWorktree("proc");
			w.open = [tab];
			w.processes = [proc];
			const care = (now: number) => w.care(now, { freeBytes: low });
			await care(Date.now() + 3 * HOUR_MS).run("pressure");
			expect(await exists(path.join(tab, "target/debug/app"))).toBe(true);
			expect(await exists(path.join(proc, "target/debug/app"))).toBe(true);
			const kept = w.logs.filter(([message]) => message === "kept").map(([, details]) => details.path);
			expect(kept).toContain(proc);
			// Changed half an hour "ago", with no tab or process: still a worker's.
			const fresh = await rustWorktree("fresh");
			await care(Date.now() + HOUR_MS / 2).run("pressure");
			expect(await exists(path.join(fresh, "target/debug/app"))).toBe(true);
			expect(await fs.readFile(path.join(fresh, "src/lib.rs"), "utf8")).toBe("pub fn wip() {}\n");
		},
		SLOW,
	);

	it("starts a pressure run only when free space is low and no run ended lately", async () => {
		const now = Date.now();
		await fakeCoreTimers(["setTimeout", "clearTimeout"]);
		const run = vi.fn();
		const state = { automatic: true, running: false, lastRun: { endedAt: now } };
		const port = new CorePort({ run }, () => state);
		try {
			await core().call("disk.carePort", {
				port: port.id,
				...port.first(),
				now,
				pressure: { folders: [w.root], belowBytes: Number.MAX_SAFE_INTEGER },
			});
			await advanceCoreTimers(25 * 60_000);
			expect(run).not.toHaveBeenCalled();
			await advanceCoreTimers(5 * 60_000);
			await vi.waitFor(() =>
				expect(run).toHaveBeenCalledWith({ trigger: "pressure", freeBytes: expect.any(Number) }),
			);
			port.close();
			await advanceCoreTimers(5 * 60_000);
			expect(run).toHaveBeenCalledTimes(1);
		} finally {
			port.close();
			await realCoreTimers();
		}
	});

	it("reads the least free space of the folders' volumes", async () => {
		const free = await volumeFreeBytes([w.root, path.join(w.root, "missing")]);
		expect(free).toBeGreaterThan(0);
		expect(await volumeFreeBytes([path.join(w.root, "missing")])).toBeNull();
	});
});
