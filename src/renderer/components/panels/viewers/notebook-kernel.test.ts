import { describe, expect, it } from "vitest";
import type { NotebookFrame, NotebookOperation, NotebookResult } from "../../../../shared/notebook-types";
import { NotebookKernelSession } from "./notebook-kernel";

const ID = "nb-000000000000000000000001";

/** A kernel the test drives: polls wait until the test hands out frames. */
function fakeKernel(startResult: NotebookResult = { ok: true, id: ID, python: "/usr/bin/python3" }) {
	const calls: NotebookOperation[] = [];
	const waiting: Array<(result: NotebookResult) => void> = [];
	let next = 0;
	const request = (operation: NotebookOperation): Promise<NotebookResult> => {
		calls.push(operation);
		if (operation.action === "start") return Promise.resolve(startResult);
		if (operation.action === "poll") return new Promise(resolve => waiting.push(resolve));
		return Promise.resolve({ ok: true });
	};
	const answer = async (state: string, frames: NotebookFrame[] = []) => {
		while (waiting.length === 0) await new Promise(resolve => setTimeout(resolve, 0));
		next += frames.length;
		waiting.shift()?.({ ok: true, state: state as never, python: "/usr/bin/python3", frames, next, lost: false });
		await new Promise(resolve => setTimeout(resolve, 0));
	};
	const fail = async (code: "failed" | "not_found") => {
		while (waiting.length === 0) await new Promise(resolve => setTimeout(resolve, 0));
		waiting.shift()?.({ ok: false, code, error: code });
		await new Promise(resolve => setTimeout(resolve, 0));
	};
	return { calls, request, answer, fail };
}

function session(kernel: ReturnType<typeof fakeKernel>) {
	const events: string[] = [];
	const s = new NotebookKernelSession(
		{
			request: kernel.request,
			changed: () => {},
			started: key => events.push(`start ${key}`),
			output: (key, frame) => events.push(`${frame.type} ${key}`),
			done: (key, count, status) => events.push(`done ${key} ${count} ${status}`),
			sleep: async () => {},
		},
		"nb/a.ipynb",
	);
	return { s, events };
}

describe("notebook kernel session", () => {
	it("starts on the first run and sends the cells one at a time, in order", async () => {
		const kernel = fakeKernel();
		const { s, events } = session(kernel);
		s.run("a", "1");
		s.run("b", "2");
		await kernel.answer("starting");
		expect(kernel.calls.filter(call => call.action === "execute")).toEqual([]);
		await kernel.answer("ready");
		expect(kernel.calls.filter(call => call.action === "execute")).toEqual([
			{ action: "execute", id: ID, run: 1, code: "1" },
		]);
		expect(s.view).toMatchObject({ status: "ready", running: "a", queued: ["b"] });
		await kernel.answer("ready", [
			{ type: "stream", run: 1, content: { name: "stdout", text: "1" } },
			{ type: "done", run: 1, status: "ok", execution_count: 1 },
		]);
		expect(kernel.calls.filter(call => call.action === "execute").at(-1)).toEqual({
			action: "execute",
			id: ID,
			run: 2,
			code: "2",
		});
		expect(events).toEqual(["start a", "stream a", "done a 1 ok", "start b"]);
		// The poll after a batch asks from where it ended.
		expect(kernel.calls.filter(call => call.action === "poll").at(-1)).toMatchObject({ after: 2 });
	});

	it("interrupts the running cell and drops the waiting ones", async () => {
		const kernel = fakeKernel();
		const { s, events } = session(kernel);
		s.run("a", "while True: pass");
		await kernel.answer("ready");
		s.run("b", "2");
		s.interrupt();
		expect(kernel.calls.at(-1)).toEqual({ action: "interrupt", id: ID });
		expect(events).toContain("done b null aborted");
		await kernel.answer("ready", [
			{ type: "error", run: 1, content: { ename: "KeyboardInterrupt" } },
			{ type: "done", run: 1, status: "error", execution_count: 1 },
		]);
		expect(events.slice(-2)).toEqual(["error a", "done a 1 error"]);
		expect(kernel.calls.filter(call => call.action === "execute")).toHaveLength(1);
	});

	it("stops the kernel when the view closes", async () => {
		const kernel = fakeKernel();
		const { s } = session(kernel);
		s.run("a", "1");
		await kernel.answer("ready");
		s.close();
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(kernel.calls.at(-1)).toEqual({ action: "stop", id: ID });
		expect(s.view.status).toBe("off");
	});

	it("says a Python is missing and leaves the cell unrun", async () => {
		const kernel = fakeKernel({ ok: false, code: "no_python", error: "No Python" });
		const { s, events } = session(kernel);
		s.run("a", "1");
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(s.view).toMatchObject({ status: "missing", failure: "no_python" });
		expect(events).toEqual(["done a null aborted"]);
	});

	it("says ipykernel is missing when the kernel reports it, and frees the core's entry", async () => {
		const kernel = fakeKernel();
		const { s } = session(kernel);
		s.run("a", "1");
		await kernel.answer("missing");
		expect(s.view).toMatchObject({ status: "missing", python: "/usr/bin/python3", running: null, queued: [] });
		expect(kernel.calls.at(-1)).toEqual({ action: "stop", id: ID });
	});

	it("stops a kernel the core may still run when its polls keep failing, and ends the cell running", async () => {
		const kernel = fakeKernel();
		const { s, events } = session(kernel);
		s.run("a", "while True: pass");
		await kernel.answer("ready");
		for (let i = 0; i < 5; i++) await kernel.fail("failed");
		expect(kernel.calls.at(-1)).toEqual({ action: "stop", id: ID });
		expect(s.view).toMatchObject({ status: "exited", running: null });
		expect(events).toContain("done a null aborted");
		// A run later starts a new kernel.
		s.run("a", "1");
		expect(kernel.calls.at(-1)).toEqual({ action: "start", path: "nb/a.ipynb" });
	});

	it("does not stop a kernel the core no longer has", async () => {
		const kernel = fakeKernel();
		const { s } = session(kernel);
		s.run("a", "1");
		await kernel.answer("ready");
		await kernel.fail("not_found");
		expect(kernel.calls.filter(call => call.action === "stop")).toEqual([]);
		expect(s.view.status).toBe("exited");
	});

	it("stops a kernel whose start answered after the view closed", async () => {
		let started: ((result: NotebookResult) => void) | undefined;
		const calls: NotebookOperation[] = [];
		const s = new NotebookKernelSession(
			{
				request: operation => {
					calls.push(operation);
					return operation.action === "start"
						? new Promise(resolve => (started = resolve))
						: Promise.resolve({ ok: true });
				},
				changed: () => {},
				started: () => {},
				output: () => {},
				done: () => {},
			},
			"a.ipynb",
		);
		s.run("a", "1");
		s.close();
		started?.({ ok: true, id: ID });
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(calls.at(-1)).toEqual({ action: "stop", id: ID });
		expect(calls.some(call => call.action === "poll")).toBe(false);
	});
});
