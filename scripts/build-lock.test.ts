import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { nativeBinPath } from "../src/main/native-bin";
import { removeWhenFree } from "../src/main/test-folders";
import { describeExit, run } from "./build-lock";
import { type LockLogEntry, readLockLog } from "./lock-log";
import { HEAVY_HELD_ENV, type HeavyStatus } from "./lock-slots";

describe("run", () => {
	it("delivers spaces, quotes, %PATH%, & and ^ to a native child unchanged", async () => {
		const args = ["a b", 'say "hi"', "%PATH%", "x&y", "c^d", ""];
		const script = "process.stdout.write(JSON.stringify(process.argv.slice(1)))";
		const result = await run(["node", "-e", script, ...args], { capture: true });
		expect(result.code).toBe(0);
		expect(JSON.parse(result.output)).toEqual(args);
	});

	it.skipIf(process.platform === "win32")("names the signal that ended a step, never a bare exit code", async () => {
		const result = await run(["node", "-e", "process.kill(process.pid, 'SIGKILL')"], { capture: true });
		expect(result.signal).toBe("SIGKILL");
		expect(result.code).toBe(137);
		expect(describeExit(result)).toBe("killed by SIGKILL before it finished");
		expect(describeExit({ code: 2, ms: 0, output: "" })).toBe("exit 2");
	});
});

const LOCK = path.join(import.meta.dirname, "build-lock.ts");
let dir: string;

// Every `locked` run here takes its heavy slot from the real momo, on a pool of the test's own (one slot unless a case
// says more), so no run waits for, or is waited on by, whatever else the computer is running.
const env = (extra: Record<string, string> = {}): NodeJS.ProcessEnv => ({
	...process.env,
	MOMO_HEAVY_DIR: path.join(dir, "heavy"),
	MOMO_HEAVY_SLOTS: "1",
	[HEAVY_HELD_ENV]: "",
	MOMO_LOCK_ROOT: path.join(dir, "locks"),
	MOMO_LOCK_LOG: path.join(dir, "lock.log"),
	MOMO_LOCK_OWNER: "test@lock",
	MOMO_LOCK_POLL_MS: "20",
	MOMO_LOCK_REPORT_MS: "1",
	MOMO_BUILD_LOCK_HELD: "",
	// The caller's own count (an agent's OMP_GUI_WORKERS=2) would win over the share these cases measure.
	OMP_GUI_WORKERS: "",
	...extra,
});

const locked = (args: string[], extra: Record<string, string> = {}) =>
	spawnSync("bun", [LOCK, ...args], { env: env(extra), encoding: "utf8" });
const heavyNow = () =>
	JSON.parse(
		spawnSync(nativeBinPath("momo"), ["heavy", "status", "--json"], { env: env(), encoding: "utf8" }).stdout,
	) as HeavyStatus;
const entries = (): LockLogEntry[] => readLockLog(path.join(dir, "lock.log"));
/** `node <file>`: node takes what follows a script file as the script's own arguments, unlike after `-e`. */
const nodeScript = (code: string) => {
	const file = path.join(dir, "script.cjs");
	fs.writeFileSync(file, code);
	return ["node", file];
};

beforeEach(() => {
	dir = fs.mkdtempSync(path.join(os.tmpdir(), "momo-build-lock-"));
});
// A released `momo heavy hold` removes its slot's owner file a moment after the locked command exits; on Windows
// that pending delete refuses the folder's removal (EPERM) until the hold is gone.
afterEach(async () => {
	await removeWhenFree(dir);
});

describe("bun scripts/build-lock.ts", () => {
	it("runs a command in a slot of its kind and logs the hold with its slot", () => {
		const result = locked(["--kind", "playwright", "--", "node", "-e", "process.exit(3)"]);
		expect(result.status).toBe(3);
		expect(entries()).toMatchObject([{ kind: "playwright", slot: 0, exit: 3, owner: "test@lock" }]);
	});

	it("runs a nested command of a kind an ancestor holds without waiting or logging", () => {
		const result = locked([
			"--kind",
			"playwright",
			"--",
			"bun",
			LOCK,
			"--kind",
			"playwright",
			"--",
			"node",
			"-e",
			"console.log([process.env.MOMO_BUILD_LOCK_HELD,process.env.MOMO_HEAVY_HELD].join('|'))",
		]);
		expect(result.status).toBe(0);
		// The kinds held, and the pid of the momo heavy hold that keeps the slot: the nested run waited for neither.
		expect(result.stdout.trim()).toMatch(/^playwright\|\d+$/);
		expect(entries()).toHaveLength(1);
		expect(result.stderr).not.toContain("waiting for");
	});

	it("takes the slot of another kind for a nested command, so the build inside a Playwright run is exclusive", () => {
		const result = locked(["--kind", "playwright", "--", "bun", LOCK, "--kind", "build", "--", "node", "-e", "0"]);
		expect(result.status).toBe(0);
		expect(entries().map(entry => entry.kind)).toEqual(["build", "playwright"]);
	});

	it("treats the old marker MOMO_BUILD_LOCK_HELD=1 as every kind held", () => {
		const result = locked(["--kind", "vitest", "--", "node", "-e", "0"], { MOMO_BUILD_LOCK_HELD: "1" });
		expect(result.status).toBe(0);
		expect(entries()).toHaveLength(0);
	});

	it("runs gate and check:changed without a slot of their own", () => {
		const result = locked(["--", "node", "-e", "0", "check:changed"]);
		expect(result.status).toBe(0);
		expect(entries()).toHaveLength(0);
	});

	it("gives a Playwright run fewer workers when others hold slots, and leaves a caller's own count alone", () => {
		const print = ["--kind", "playwright", "--", ...nodeScript("console.log(process.env.OMP_GUI_WORKERS)")];
		expect(locked(print, { MOMO_LOCK_SLOTS: "playwright=4", MOMO_LOCK_RAM_GB: "64" }).stdout.trim()).toBe("4");
		for (const slot of [0, 1]) {
			const held = path.join(dir, "locks", `playwright.${slot}`);
			fs.mkdirSync(held, { recursive: true });
			fs.writeFileSync(path.join(held, "owner"), `other${slot}@checkout 10:00:00 pid 1\n`);
		}
		expect(locked(print, { MOMO_LOCK_SLOTS: "playwright=4", MOMO_LOCK_RAM_GB: "64" }).stdout.trim()).toBe("2");
		expect(
			locked(print, {
				MOMO_LOCK_SLOTS: "playwright=4",
				MOMO_LOCK_RAM_GB: "64",
				OMP_GUI_WORKERS: "1",
			}).stdout.trim(),
		).toBe("1");
		// A 16 GB machine never gives a run more than two.
		fs.rmSync(path.join(dir, "locks"), { recursive: true });
		expect(locked(print, { MOMO_LOCK_SLOTS: "playwright=4", MOMO_LOCK_RAM_GB: "16" }).stdout.trim()).toBe("2");
	});

	it("runs a nested command of another kind under a heavy holder at once, on a one-heavy-slot machine", () => {
		const result = locked(["--kind", "playwright", "--", "bun", LOCK, "--kind", "build", "--", "node", "-e", "0"]);
		expect(result.status).toBe(0);
		expect(entries().map(entry => entry.kind)).toEqual(["build", "playwright"]);
	});

	it("never deadlocks two holders that each nest the other's kind", async () => {
		// Two heavy slots: a build holder nests vitest while a vitest holder nests a build. Had the nested
		// vitest waited for the vitest slot, each would wait on the other for ever.
		const x = path.join(dir, "x");
		const y = path.join(dir, "y");
		const waitFor = (file: string) =>
			`const fs=require("fs");const until=Date.now()+20000;while(!fs.existsSync(${JSON.stringify(file)})&&Date.now()<until){Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,20)}`;
		const nested = (kind: string) =>
			`const r=require("child_process").spawnSync("bun",[${JSON.stringify(LOCK)},"--kind","${kind}","--","node","-e","0"],{stdio:"inherit"});process.exit(r.status??1)`;
		const second = path.join(dir, "second.cjs");
		fs.writeFileSync(second, `require("fs").writeFileSync(${JSON.stringify(x)},"");${waitFor(y)};${nested("build")}`);
		const first = path.join(dir, "first.cjs");
		fs.writeFileSync(first, `${waitFor(x)};require("fs").writeFileSync(${JSON.stringify(y)},"");${nested("vitest")}`);
		const start = (args: string[]) => {
			const child = spawn("bun", [LOCK, ...args], { env: env({ MOMO_HEAVY_SLOTS: "2" }) });
			return new Promise<number | null>(resolve => child.once("close", resolve));
		};
		const vitestHolder = start(["--kind", "vitest", "--", "node", second]);
		await vi.waitFor(() => expect(fs.existsSync(x)).toBe(true), { timeout: 15_000 });
		const buildHolder = start(["--kind", "build", "--", "node", first]);
		expect(await Promise.all([buildHolder, vitestHolder])).toEqual([0, 0]);
	}, 30_000);

	it("--chunk n runs the command as n shards, one logged hold each", () => {
		const result = locked(["--kind", "vitest", "--chunk", "3", "--", ...nodeScript("console.log(process.argv[2])")]);
		expect(result.status).toBe(0);
		expect(result.stdout.trim().split("\n")).toEqual(["--shard=1/3", "--shard=2/3", "--shard=3/3"]);
		expect(entries().map(entry => [entry.kind, entry.via])).toEqual(Array(3).fill(["vitest", "chunk"]));
	});

	it("--chunk keeps going after a failed chunk and exits with its code", () => {
		const result = locked([
			"--kind",
			"vitest",
			"--chunk",
			"2",
			"--",
			...nodeScript("process.exit(process.argv[2] === '--shard=1/2' ? 4 : 0)"),
		]);
		expect(result.status).toBe(4);
		expect(entries().map(entry => entry.exit)).toEqual([4, 0]);
	});

	it("--chunk refuses kinds that cannot shard and commands that shard already", () => {
		expect(locked(["--kind", "build", "--chunk", "2", "--", "true"]).status).toBe(2);
		expect(locked(["--kind", "vitest", "--chunk", "2", "--", "vitest", "--shard=1/2"]).status).toBe(2);
		expect(locked(["--chunk", "0", "--", "true"]).status).toBe(2);
	});

	it("warns once about a non-gate hold past the limit and says how to split it", () => {
		// `shell: true` on Windows hands cmd.exe the words unquoted: no spaces or `>` inside the script.
		const result = locked(["--kind", "playwright", "--", "node", "-e", "setTimeout(Function.prototype,900)"], {
			MOMO_LOCK_MAX_HOLD_MS: "100",
			MOMO_LOCK_HEARTBEAT_MS: "50",
		});
		expect(result.status).toBe(0);
		expect(result.stderr.match(/\[lock\] WARNING/g)).toHaveLength(1);
		expect(result.stderr).toMatch(/--chunk <n> -- node -e/);
	});

	it("waits behind a holder of the old single lock and logs the wait", async () => {
		const legacy = path.join(dir, "locks.legacy");
		fs.mkdirSync(legacy);
		fs.writeFileSync(path.join(legacy, "owner"), "old@checkout 10:00:00 pid 1\n");
		const child = spawn("bun", [LOCK, "--kind", "playwright", "--", "node", "-e", "0"], { env: env() });
		let stderr = "";
		child.stderr.on("data", chunk => {
			stderr += chunk;
		});
		const exited = new Promise<number | null>(resolve => child.once("close", resolve));
		// A loaded Windows runner takes over a second to start bun and print the line (vi.waitFor's default).
		await vi.waitFor(() => expect(stderr).toMatch(/waiting for .*\.legacy \(held by old@checkout 10:00:00 pid 1/), {
			timeout: 15_000,
		});
		expect(entries()).toHaveLength(0);
		fs.rmSync(legacy, { recursive: true });
		expect(await exited).toBe(0);
		expect(stderr).toMatch(/\[lock\] waited \d+\.\ds for old@checkout 10:00:00 pid 1/);
		expect(entries()[0]?.waitedMs).toBeGreaterThan(0);
	});

	it("names the old lock's holder although its owner file goes before its folder", async () => {
		const legacy = path.join(dir, "locks.legacy");
		fs.mkdirSync(legacy);
		fs.writeFileSync(path.join(legacy, "owner"), "old@checkout 10:00:00 pid 1\n");
		const child = spawn("bun", [LOCK, "--kind", "playwright", "--", "node", "-e", "0"], { env: env() });
		let stderr = "";
		child.stderr.on("data", chunk => {
			stderr += chunk;
		});
		const exited = new Promise<number | null>(resolve => child.once("close", resolve));
		await vi.waitFor(() => expect(stderr).toMatch(/waiting for .*\.legacy/), { timeout: 15_000 });
		// Windows removes a folder's files first: the waiter sees the folder without its owner for a while. The waiter
		// touches its queue ticket on every poll, so a touch after the owner went means it looked at least once.
		// The heavy pool is free, so the first queue this waiter joins is its kind's.
		const queue = path.join(dir, "locks", "playwright.queue");
		const ticket = path.join(queue, fs.readdirSync(queue)[0] ?? "");
		fs.rmSync(path.join(legacy, "owner"));
		const removedAt = Date.now();
		await vi.waitFor(() => expect(fs.statSync(ticket).mtimeMs).toBeGreaterThan(removedAt + 25), { timeout: 15_000 });
		fs.rmSync(legacy, { recursive: true });
		expect(await exited).toBe(0);
		expect(stderr).not.toMatch(/no owner file yet/);
		expect(stderr).toMatch(/\[lock\] waited \d+\.\ds for old@checkout 10:00:00 pid 1/);
	});

	it("serializes two locked commands on a one-slot pool and shows the holder while one runs", async () => {
		const sleeper = nodeScript("setTimeout(Function.prototype, 1500)");
		const said: string[] = [];
		const start = (owner: string) => {
			const child = spawn("bun", [LOCK, "--kind", "other", "--", ...sleeper], {
				env: env({ MOMO_LOCK_OWNER: owner }),
			});
			child.stderr.on("data", chunk => said.push(`${owner}: ${chunk}`));
			return new Promise<number | null>(resolve => child.once("close", resolve));
		};
		const first = start("first@checkout");
		await vi.waitFor(
			() => expect(heavyNow().slots[0]?.owner?.command).toMatch(/^first@checkout pid \d+: node .*script\.cjs$/),
			{ timeout: 20_000 },
		);
		const second = start("second@checkout");
		expect(await Promise.all([first, second]), said.join("")).toEqual([0, 0]);
		const [one, two] = entries();
		if (!one || !two) throw new Error("two holds expected");
		expect([one.owner, two.owner]).toEqual(["first@checkout", "second@checkout"]);
		// A hold runs from the moment its slot was taken (the log's time + wait) for its heldMs: the second starts after the first ends.
		const started = (entry: LockLogEntry) => Date.parse(entry.time) + entry.waitedMs;
		expect(started(two)).toBeGreaterThanOrEqual(started(one) + one.heldMs - 100);
		expect(two.waitedMs).toBeGreaterThan(one.waitedMs);
	}, 60_000);

	it("frees the slot at once when a holder is killed, so the next waiter never waits for a stale timeout", async () => {
		// The killed holder's command keeps running for 8 s in its own process group; its slot is free from the kill on.
		const holder = spawn(
			"bun",
			[LOCK, "--kind", "other", "--", ...nodeScript("setTimeout(Function.prototype, 8000)")],
			{
				env: env(),
			},
		);
		await vi.waitFor(() => expect(heavyNow().slots[0]?.owner).toBeTruthy(), { timeout: 20_000 });
		// "exit", not "close": the command left running keeps the holder's pipes open.
		const ended = new Promise(resolve => holder.once("exit", resolve));
		holder.kill("SIGKILL");
		await ended;
		const result = locked(["--kind", "build", "--", "node", "-e", "0"]);
		expect(result.status).toBe(0);
		expect(entries().at(-1)?.waitedMs).toBeLessThan(4_000);
	}, 60_000);

	it("lets a script that takes the lock and simply ends exit, and gives its slots back", async () => {
		// build-cache's build path: acquireLock, work, fall off the end. The hold child kept the script alive while
		// it waited for the script's stdin to close, so both waited forever (13 Nov 2026, six hours).
		const script = path.join(dir, "falls-off.ts");
		fs.writeFileSync(
			script,
			`import { acquireLock } from ${JSON.stringify(path.join(import.meta.dirname, "build-lock.ts"))};\nawait acquireLock(["bun", "run", "build"], { kind: "build" });\nconsole.log("held");\n`,
		);
		const result = spawnSync("bun", [script], { env: env(), encoding: "utf8", timeout: 20_000 });
		expect(result.error).toBeUndefined();
		expect(result.status).toBe(0);
		expect(result.stdout).toContain("held");
		// The hold sees its stdin end a moment after the script exits.
		await vi.waitFor(() => expect(heavyNow().slots.every(slot => !slot.held)).toBe(true), { timeout: 5_000 });
		expect(locked(["--kind", "build", "--", "node", "-e", "0"]).status).toBe(0);
		expect(entries().at(-1)?.waitedMs).toBeLessThan(4_000);
	}, 60_000);
});
