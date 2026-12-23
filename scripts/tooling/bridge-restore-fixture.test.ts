import { EventEmitter } from "node:events";
import { existsSync } from "node:fs";
import { PassThrough } from "node:stream";
import { expect, it, type TestContext, vi } from "vitest";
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
vi.mock("node:child_process", async importOriginal => ({
	...(await importOriginal<object>()),
	spawn: () => child,
}));

it("keeps both folders until the daemon exits and budgets the lookup separately", async t => {
	const onTestFinished = vi.fn<TestContext["onTestFinished"]>();
	const { isolated, root } = testFolders({ expect, onTestFinished }, "restore-daemon");
	const [cleanup, timeout] = onTestFinished.mock.calls[0];
	t.onTestFinished(() => vi.restoreAllMocks());
	const stop = vi.spyOn(daemon, "requestDaemonStop").mockResolvedValue(123);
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
	expect(stop).toHaveBeenCalledWith(isolated);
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
		vi.restoreAllMocks();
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
