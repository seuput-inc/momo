import { EventEmitter } from "node:events";
import { PassThrough } from "node:stream";
import { expect, it, type TestContext, vi } from "vitest";
import { GuiBridgeClient } from "./bridge-client";
import { restoreFolders, startTestOmp } from "./bridge-restore-fixture";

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

it("allows the EOF cleanup hook to force a slow omp to exit before Vitest times out", async t => {
	const onTestFinished = vi.fn<TestContext["onTestFinished"]>();
	vi.spyOn(GuiBridgeClient.prototype, "connect").mockResolvedValue();
	t.onTestFinished(() => {
		vi.useRealTimers();
		vi.restoreAllMocks();
	});
	const started = startTestOmp(
		{ expect, onTestFinished },
		{ ...restoreFolders("restore-hook"), url: "http://localhost", resume: false },
	);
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
