import { EventEmitter } from "node:events";
import { existsSync } from "node:fs";
import { PassThrough } from "node:stream";
import { afterEach, expect, it, type TestContext, vi } from "vitest";
import * as processes from "../process-alive";
import { GuiBridgeClient } from "./bridge-client";
import { restoreFolders, startTestOmp, testFolders } from "./bridge-restore-fixture";
import * as daemon from "./test-bridge-probe";
import { removeWhenFree } from "./test-folders";

// A ready omp that ignores EOF and exits only when killed.
const child = Object.assign(new EventEmitter(), {
	stdin: new PassThrough(),
	stdout: new PassThrough(),
	stderr: new PassThrough(),
	exitCode: null,
	signalCode: null,
	kill: vi.fn((): boolean => child.emit("exit")),
});
const run = vi.hoisted(() => {
	// The native stage imports test-bridge-probe before this file's child-process mock.
	vi.resetModules();
	return vi.fn();
});
vi.mock("node:child_process", async importOriginal => {
	const { promisify } = await import("node:util");
	return {
		...(await importOriginal<object>()),
		spawn: () => child,
		execFile: Object.assign(vi.fn(), { [promisify.custom]: run }),
	};
});

afterEach(() => {
	run.mockReset();
	vi.restoreAllMocks();
});

it.for([
	["ps fails", Object.assign(new Error("ps failed"), { code: 1 }), "code 1"],
	["ps returns malformed JSON", "not JSON", "invalid JSON"],
	["ps is unavailable", Object.assign(new Error("missing"), { code: "ENOENT" }), "code ENOENT"],
	["ps times out", Object.assign(new Error("timeout"), { code: null, signal: "SIGTERM" }), "signal SIGTERM"],
	["ps reports no daemon", "{}", ""],
] as const)("removes both restore folders when %s", async ([, result, reason], t) => {
	const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
	if (result instanceof Error) run.mockRejectedValueOnce(result);
	else run.mockResolvedValueOnce({ stdout: result });
	const onTestFinished = vi.fn<TestContext["onTestFinished"]>();
	const { isolated, root } = testFolders({ expect, onTestFinished }, "restore-ps");
	t.onTestFinished(async () => {
		await Promise.all([isolated, root].map(folder => removeWhenFree(folder)));
	});
	await onTestFinished.mock.calls[0][0](t);
	expect(run).toHaveBeenCalledTimes(1);
	expect(run.mock.calls[0][1]).toEqual([...daemon.OMP_COMMAND.args, "ps", "--json"]);
	if (reason) expect(warn).toHaveBeenCalledWith(expect.stringContaining(reason));
	else expect(warn).not.toHaveBeenCalled();
	expect(existsSync(isolated)).toBe(false);
	expect(existsSync(root)).toBe(false);
});

it.for([false, true])("checks a failed stop against the daemon's liveness (alive=%s)", async alive => {
	const error = new Error("stop failed");
	run.mockResolvedValueOnce({ stdout: '{"daemon":{"pid":123}}' }).mockRejectedValueOnce(error);
	const kill = process.kill;
	const check = vi.spyOn(process, "kill").mockImplementation((pid, signal) => {
		if (pid !== 123) return kill(pid, signal);
		if (signal === 0 && alive) return true;
		throw error;
	});
	const stop = daemon.requestDaemonStop("restore-ps");
	if (alive) await expect(stop).rejects.toBe(error);
	else await expect(stop).resolves.toBe(123);
	expect(check).toHaveBeenCalledWith(123, 0);
});

it("keeps both folders until the daemon exits and budgets the lookup separately", async t => {
	const onTestFinished = vi.fn<TestContext["onTestFinished"]>();
	const { isolated, root } = testFolders({ expect, onTestFinished }, "restore-daemon");
	const [cleanup, timeout] = onTestFinished.mock.calls[0];
	run.mockResolvedValueOnce({ stdout: '{"daemon":{"pid":123}}' }).mockResolvedValueOnce({});
	const kill = process.kill;
	vi.spyOn(process, "kill").mockImplementation((pid, signal) => (pid === 123 ? true : kill(pid, signal)));
	const alive = vi
		.spyOn(processes, "processAlive")
		.mockImplementationOnce(() => true)
		.mockImplementation(() => {
			expect(existsSync(isolated)).toBe(true);
			expect(existsSync(root)).toBe(true);
			return false;
		});
	await cleanup(t);
	expect(timeout).toBeGreaterThan(daemon.DAEMON_COMMAND_MS * (process.platform === "win32" ? 2 : 1));
	expect(run.mock.calls[0][2].env.PI_CONFIG_DIR).toBe(daemon.configDirName(isolated));
	expect(alive).toHaveBeenCalledWith(123);
	expect(alive).toHaveBeenCalledTimes(2);
	expect(existsSync(isolated)).toBe(false);
	expect(existsSync(root)).toBe(false);
});

it("allows the EOF cleanup hook to force a slow omp to exit before Vitest times out", async t => {
	const onTestFinished = vi.fn<TestContext["onTestFinished"]>();
	vi.spyOn(GuiBridgeClient.prototype, "connect").mockResolvedValue();
	const folders = restoreFolders("restore-hook");
	t.onTestFinished(async () => {
		vi.useRealTimers();
		await Promise.all(Object.values(folders).map(folder => removeWhenFree(folder)));
	});
	const started = startTestOmp({ expect, onTestFinished }, { ...folders, url: "http://localhost", resume: false });
	child.stdout.end('{"type":"ready"}\n');
	await started;

	const [cleanup, timeout] = onTestFinished.mock.calls[0];
	vi.useFakeTimers({ now: 0 });
	const finished = cleanup(t);
	expect(child.stdin.writableEnded).toBe(true);
	vi.advanceTimersToNextTimer();
	expect(child.kill).toHaveBeenCalledWith("SIGKILL");
	await finished;
	expect(timeout).toBeGreaterThanOrEqual(Date.now() + 15_000);
});
