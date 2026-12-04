import { afterEach, describe, expect, it, vi } from "vitest";
import { writeTerminalInput } from "./terminal-input";

/** `window.omp.terminal.request` whose writes answer only when the test says so. */
function heldWrites() {
	const sent: Array<{ tabId: string; id: string; data: string }> = [];
	const answers: Array<(fail?: Error) => void> = [];
	const request = vi.fn(
		(tabId: string, operation: { id: string; data: string }) =>
			new Promise((resolve, reject) => {
				sent.push({ tabId, id: operation.id, data: operation.data });
				answers.push(fail => (fail ? reject(fail) : resolve([{ id: operation.id }])));
			}),
	);
	vi.stubGlobal("window", { omp: { terminal: { request } } });
	const answer = async (fail?: Error) => {
		answers.shift()?.(fail);
		await new Promise(resolve => setTimeout(resolve, 0));
	};
	return { sent, answer, inFlight: () => answers.length };
}

afterEach(() => vi.unstubAllGlobals());

describe("writeTerminalInput", () => {
	it("keeps one terminal's input in order, one write in flight, whoever sends it", async () => {
		const { sent, answer, inFlight } = heldWrites();
		const results = ["c", "l", "e", "a", "r"].map(key => writeTerminalInput("tab", "pty", key));
		// The first key leaves at once; the rest wait for it and leave together.
		expect(sent.map(write => write.data)).toEqual(["c"]);
		await answer();
		expect(sent.map(write => write.data)).toEqual(["c", "lear"]);
		expect(inFlight()).toBe(1);
		const enter = writeTerminalInput("tab", "pty", "\r");
		await answer();
		await answer();
		expect(sent.map(write => write.data)).toEqual(["c", "lear", "\r"]);
		await expect(Promise.all([...results, enter])).resolves.toHaveLength(6);
	});

	it("keeps separate terminals apart and tells each caller of a failed write, then goes on", async () => {
		const { sent, answer } = heldWrites();
		const first = writeTerminalInput("tab", "pty", "a").catch((error: Error) => error.message);
		const other = writeTerminalInput("tab", "other", "x");
		const second = writeTerminalInput("tab", "pty", "b");
		expect(sent.map(write => `${write.id}:${write.data}`)).toEqual(["pty:a", "other:x"]);
		await answer(new Error("offline"));
		await expect(first).resolves.toBe("offline");
		await answer();
		await answer();
		await expect(other).resolves.toEqual([{ id: "other" }]);
		await expect(second).resolves.toEqual([{ id: "pty" }]);
		// Drained: the next write leaves at once again.
		void writeTerminalInput("tab", "pty", "c");
		expect(sent.at(-1)).toEqual({ tabId: "tab", id: "pty", data: "c" });
	});
});
