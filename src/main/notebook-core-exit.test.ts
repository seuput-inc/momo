/**
 * A notebook kernel never outlives the core that started it (unit 5): neither after the app's quit (`stopCore`: the
 * core's stdin closes) nor after the core is killed outright (a crash, a task manager). Runs the real core and a real
 * ipykernel: `MOMO_NOTEBOOK_PYTHON_BIN` names a folder whose `python3` (`python.exe` on Windows) has ipykernel.
 */
import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterAll, describe, expect, it, vi } from "vitest";
import { core, stopCore } from "./core/process";

const bin = process.env.MOMO_NOTEBOOK_PYTHON_BIN;

interface Poll {
	state: string;
	next: number;
	frames: Array<{ type: string; run?: number; content?: { data?: Record<string, string> } }>;
}

function alive(pid: number): boolean {
	try {
		process.kill(pid, 0);
		return true;
	} catch (error) {
		return (error as NodeJS.ErrnoException).code === "EPERM";
	}
}

/** A kernel started in `root`, and its own process id and the bridge's, asked through a cell. */
async function kernel(owner: string, root: string): Promise<{ kernel: number; bridge: number }> {
	const started = await core().call<{ id: string }>("notebook.start", {
		owner,
		root,
		path: path.join(root, "a.ipynb"),
		pathEnv: bin,
	});
	const id = started.result.id;
	let after = 0;
	let sent = false;
	for (let round = 0; round < 120; round++) {
		const { result } = await core().call<Poll>("notebook.poll", { owner, id, after, waitMs: 1000 });
		after = result.next;
		expect(result.state).not.toMatch(/failed|missing|exited/);
		if (result.state === "ready" && !sent) {
			await core().call("notebook.execute", {
				owner,
				id,
				run: 1,
				code: "import os\nf'{os.getpid()} {os.getppid()}'",
			});
			sent = true;
		}
		const answer = result.frames.find(frame => frame.type === "execute_result" && frame.run === 1);
		const text = answer?.content?.data?.["text/plain"];
		if (text) {
			const [own, parent] = text.replace(/'/g, "").split(" ").map(Number);
			return { kernel: own ?? 0, bridge: parent ?? 0 };
		}
	}
	throw new Error("the kernel never answered");
}

const roots: string[] = [];
afterAll(async () => {
	await stopCore();
	for (const root of roots) rmSync(root, { recursive: true, force: true });
});

describe.runIf(Boolean(bin))("a notebook kernel and the core's end", () => {
	it("leaves nothing when the app quits", { timeout: 120_000 }, async () => {
		const root = mkdtempSync(path.join(os.tmpdir(), "momo-nb-quit-"));
		roots.push(root);
		const pids = await kernel("w1:quit", root);
		expect(alive(pids.kernel) && alive(pids.bridge)).toBe(true);
		await stopCore();
		await vi.waitFor(() => expect(alive(pids.bridge)).toBe(false), { timeout: 15_000, interval: 100 });
		await vi.waitFor(() => expect(alive(pids.kernel)).toBe(false), { timeout: 15_000, interval: 100 });
	});

	it("leaves nothing when the core is killed", { timeout: 120_000 }, async () => {
		const root = mkdtempSync(path.join(os.tmpdir(), "momo-nb-kill-"));
		roots.push(root);
		const pids = await kernel("w1:kill", root);
		const pid = core().pid;
		expect(pid).toBeTypeOf("number");
		process.kill(pid as number, "SIGKILL");
		await vi.waitFor(() => expect(alive(pids.bridge)).toBe(false), { timeout: 15_000, interval: 100 });
		await vi.waitFor(() => expect(alive(pids.kernel)).toBe(false), { timeout: 15_000, interval: 100 });
	});
});
