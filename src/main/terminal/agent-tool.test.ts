import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { codedError } from "../../shared/ipc-error-codes";
import type { TerminalOperation, TerminalSnapshot } from "../../shared/terminal-types";
import { TERMINAL_READ_DEFINITION } from "./agent-tool";
import { agentTerminals, readTabTerminals } from "./local";
import { terminalTestHelper } from "./test-helper";

const tab = { tabId: "t", webContentsId: 1, device: "host", cwd: "/" };

describe("gui_terminal_read", () => {
	it("reads only the chosen PTY's plain-text tail, without cutting a requested line", async ({ onTestFinished }) => {
		const dir = await mkdtemp(join(tmpdir(), "terminal-read-"));
		const helper = await terminalTestHelper(dir);
		onTestFinished(async () => {
			try {
				await helper.stop();
			} finally {
				await rm(dir, { recursive: true, force: true });
			}
		});
		const tabArgs = { owner: "tab", cwd: dir, env: {} };
		const request = (operation: TerminalOperation) =>
			helper.request<TerminalSnapshot[]>("terminal.request", { ...tabArgs, operation });
		const read = (pick: string) =>
			helper.request<string | null>("terminal.request", {
				...tabArgs,
				operation: { action: "list" },
				read: { pick, lines: 2 },
			});

		expect(await read("1")).toBeNull();
		const [{ id: first }] = await request({ action: "create", cols: 80, rows: 24 });
		const [, { id: second }] = await request({ action: "create", cols: 80, rows: 24 });
		const header = "Terminal 1: running\nTerminal 2: running\n\n";
		const longLine = "x".repeat(100_000);
		await request({ action: "write", id: second, data: longLine });
		await request({
			action: "write",
			id: first,
			data: "$ npm test\r\nprogress 10%\r\x1b[31mFAIL\x1b[0m \ud800\r\r\n\u0085\r\n\ufeff\u00a0\n",
		});
		expect(await read("1")).toBe(`${header}Terminal 1, last 2 of 3 lines:\nFAIL \ud800\n\u0085`);
		expect(await read("2")).toBe(`${header}Terminal 2, 1 lines:\n${longLine}`);
		expect(await read("1e+21")).toBe(`${header}There is no terminal 1e+21.`);
		await request({ action: "clear", id: first });
		expect(await read("1")).toBe(`${header}Terminal 1, 0 lines:\n`);
	});

	it("requests text from a paired host and lists snapshots only for an unsupported read", async () => {
		const body = "finished 😀\ud800";
		const text = `Terminal 1: exited 0\nTerminal 2: exited ?\nTerminal 3: failed: launch\n\nTerminal 1, 1 lines:\n${body}`;
		const readCall = ["host", "terminal.read", { rtab: "t", read: { pick: "1", lines: 200 } }];
		const request = vi.fn().mockResolvedValueOnce(text);
		expect(await readTabTerminals({ request }, tab, {})).toBe(text);
		expect(request.mock.calls).toEqual([readCall]);

		request.mockClear();
		const rows: TerminalSnapshot[] = [
			{ id: "a", output: `${body}\r\n`, offset: body.length + 2, exited: true, exitCode: 0 },
			{ id: "b", output: "", offset: 0, exited: true },
			{ id: "c", output: "", offset: 0, exited: true, error: "launch" },
		];
		request
			.mockRejectedValueOnce(codedError("unsupported", "Unknown method terminal.read"))
			.mockResolvedValueOnce(rows);
		expect(await readTabTerminals({ request }, tab, {})).toBe(text);
		expect(request.mock.calls).toEqual([
			readCall,
			["host", "terminal.request", { rtab: "t", operation: { action: "list" } }],
		]);
	});

	it("propagates other paired-host errors without requesting output again", async () => {
		const error = new Error("connection closed");
		const request = vi.fn().mockRejectedValue(error);
		await expect(readTabTerminals({ request }, tab, {})).rejects.toBe(error);
		expect(request).toHaveBeenCalledTimes(1);
	});

	it("is registered read-only with a JSON schema stock accepts", () => {
		expect(TERMINAL_READ_DEFINITION.name).toBe("gui_terminal_read");
		expect(TERMINAL_READ_DEFINITION.parameters).toMatchObject({ type: "object", additionalProperties: false });
	});
});

describe("agentTerminals (momo terminal, read only)", () => {
	const snapshot = (id: string, extra: Partial<TerminalSnapshot> = {}): TerminalSnapshot => ({
		id,
		output: "",
		offset: 5,
		exited: false,
		...extra,
	});

	it("lists only visible tabs' terminals, asks output only from the offsets given, and never writes", async () => {
		const request = vi.fn(async (owner: unknown, _cwd: string, operation: TerminalOperation) => {
			expect(operation.action).toBe("list");
			if (owner === "1:a") return [snapshot("p1", { title: "build", shell: "zsh", output: "ok \ud800", gap: true })];
			if (owner === "2:b") return [snapshot("p2", { exited: true, exitCode: 3, incarnation: "run-2" })];
			return [snapshot("secret")];
		});
		const owners = ["1:a", "2:b", "3:hidden", "1:~scratch"];
		const tabs = [
			{ tabId: "a", title: "Alpha" },
			{ tabId: "b", title: "Beta" },
		];
		const listed = await agentTerminals(tabs, { offsets: { p1: 2 } }, { owners, request });
		expect(request.mock.calls.map(call => [call[0], call[2]])).toEqual([
			["1:a", { action: "list", offsets: { p1: 2 } }],
			["2:b", { action: "list", offsets: { p1: 2 } }],
		]);
		expect(listed.terminals).toEqual([
			{
				terminal: "p1",
				tab: "a",
				sessionTitle: "Alpha",
				name: "build",
				shell: "zsh",
				exited: false,
				exitCode: null,
				error: null,
				incarnation: null,
				offset: 5,
				output: "ok �",
				gap: true,
			},
			{
				terminal: "p2",
				tab: "b",
				sessionTitle: "Beta",
				name: null,
				shell: null,
				exited: true,
				exitCode: 3,
				error: null,
				// An exited shell keeps the run it was, so a wait bound to it tells a restart from its exit.
				incarnation: "run-2",
				offset: 5,
				output: "",
				gap: false,
			},
		]);
		expect(typeof listed.host).toBe("string");

		request.mockClear();
		const one = await agentTerminals(tabs, { tab: "b", offsets: {} }, { owners, request });
		expect(request.mock.calls.map(call => call[0])).toEqual(["2:b"]);
		expect(one.terminals).toHaveLength(1);
	});
});
