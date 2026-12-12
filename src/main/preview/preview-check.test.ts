/**
 * gui_visualize's Preview check through the real core (`preview.visualize`): the tab's judge answered here over main's
 * port, the page's picture and notice asked of the shell's tab table, played by this connection.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { stopCore } from "../core/process";
import { playShell } from "./test-shell-port";
import { runVisualizeTool } from "./visuals";

const IMAGE = { data: "cG5n", mimeType: "image/png" };
/** A background tab's capture waits this long for a window to show the page (`ipc/preview.rs` `CHECK_BEHIND_MS`). */
const BEHIND_MS = 400;
const HINT_ERROR = "Preview check: the page shows an error message. Look at it with gui_visualize or fix the page.";
const HINT_UNCHECKED =
	"Preview check: could not check the page in time, so nobody has seen how it looks. Look at it with gui_visualize before you rely on it.";
const HINT_BLANK =
	"Preview check: the page looks blank (nothing rendered). Look at it with gui_visualize or fix the page.";

let root: string;
let stores = 0;

beforeEach(async () => {
	root = await fs.mkdtemp(path.join(os.tmpdir(), "omp-preview-check-"));
});
afterEach(async () => {
	await fs.rm(root, { recursive: true, force: true });
});
afterAll(stopCore);

interface Tab {
	enabled?: boolean;
	available?: unknown;
	judge?: unknown;
	/** What the shell's tab table answers a capture (a throw is its failure). */
	picture?: () => unknown;
	/** No omp RPC client: no judge at all. */
	noRpc?: boolean;
}

/** A tab whose omp judges, and the pages the shell shows: what each was asked. */
function tab(options: Tab = {}) {
	const command = vi.fn(
		async (request: RpcCommand, _budgetMs?: number): Promise<RpcResponse> => ({
			type: "response",
			command: request.type,
			success: true,
			data: request.type === "judge_available" ? { available: options.available ?? true } : options.judge,
		}),
	);
	const captures: Array<Record<string, unknown>> = [];
	const flags: Array<Record<string, unknown>> = [];
	const pages = (method: string, args: Record<string, unknown>) => {
		if (method !== "previewTabs.visual") throw new Error(`unexpected shell ask ${method}`);
		if (args.op === "capture") {
			captures.push(args);
			return options.picture ? options.picture() : IMAGE;
		}
		if (args.op === "flag") flags.push(args);
		return null;
	};
	const judge = options.noRpc ? undefined : { enabled: () => options.enabled ?? true, rpc: { command } };
	return { command, captures, flags, pages, judge };
}

/** What `gui_visualize open` answers for a fresh visual, the id masked, with the tab's judge (none = no check). */
async function open(
	checked?: ReturnType<typeof tab>,
	source: { html: string } | { target: string } = { html: "<p>hi</p>" },
) {
	const stop = await playShell(root, checked?.pages ?? (() => null));
	try {
		const result = await runVisualizeTool(
			{
				dir: path.join(root, `visuals-${++stores}`),
				tabId: "tab",
				win: 1,
				cwd: root,
				...(checked?.judge ? { judge: checked.judge } : {}),
			},
			{ action: "open", ...source },
		);
		const id = /visual ([0-9a-f]{16})/.exec(result.text)?.[1] ?? "";
		return { id, isError: result.isError, text: result.text.replace(id, "<id>") };
	} finally {
		stop();
	}
}

describe("Preview check on gui_visualize open", () => {
	it.each([true, false])("leaves a web visual uncaptured when judge availability is %s", async available => {
		const checked = tab({ available });
		const source = { target: "https://example.com/" };
		const said = await open(checked, source);
		const plain = await open(undefined, source);
		expect(said.text).toBe(available ? `${plain.text}\n${HINT_UNCHECKED}` : plain.text);
		expect(checked.command.mock.calls.map(([request]) => request.type)).toEqual(["judge_available"]);
		expect(checked.captures).toEqual([]);
		expect(checked.flags).toEqual([]);
	});

	it.each([
		["blank", HINT_BLANK],
		["error", HINT_ERROR],
	])("flags the opened version for %s and appends its hint", async (problem, hint) => {
		const checked = tab({ judge: { judged: true, problem } });
		const said = await open(checked);
		const plain = await open();
		expect(said.text).toBe(`${plain.text}\n${hint}`);
		expect(said.isError).toBe(false);
		// A background tab (the core's pool names no tab in front here) gives a window its shorter wait.
		expect(checked.captures).toEqual([
			{ op: "capture", visual: said.id, version: 1, budgetMs: expect.any(Number), appearMs: BEHIND_MS },
		]);
		expect(checked.captures[0]?.budgetMs).toBeLessThanOrEqual(3000);
		expect(checked.command).toHaveBeenCalledWith({ type: "judge_preview_check", image: IMAGE }, expect.any(Number));
		expect(checked.command.mock.calls[0]?.[1]).toBeLessThanOrEqual(1500);
		expect(checked.flags).toEqual([{ op: "flag", visual: said.id, version: 1, problem }]);
	});

	it.each([
		["a fine page", { judged: true, problem: null }, ""],
		["an unknown problem", { judged: true, problem: "other" }, ""],
		["an undecided judge", { judged: false, problem: "error" }, HINT_UNCHECKED],
		["missing data", undefined, HINT_UNCHECKED],
		["a malformed decision", { judged: "yes", problem: "error" }, HINT_UNCHECKED],
	] as const)("answers for %s without a notice", async (_name, judge, hint) => {
		const checked = tab({ judge });
		const said = await open(checked);
		const plain = await open();
		expect(said.text).toBe(hint ? `${plain.text}\n${hint}` : plain.text);
		expect(checked.flags).toEqual([]);
	});

	it("skips a disabled switch and a tab without omp before probing or capturing", async () => {
		const plain = await open();
		for (const options of [{ enabled: false }, { noRpc: true }]) {
			const checked = tab(options);
			expect((await open(checked)).text).toBe(plain.text);
			expect(checked.command).not.toHaveBeenCalled();
			expect(checked.captures).toEqual([]);
		}
	});

	it.each([false, "yes"])("stops at the probe when it answers %s", async available => {
		const checked = tab({ available });
		expect((await open(checked)).text).toBe((await open()).text);
		expect(checked.command).toHaveBeenCalledTimes(1);
		expect(checked.captures).toEqual([]);
	});

	it("keeps a failed probe silent and reports a failed judge as unchecked", async () => {
		const plain = await open();
		const failure: RpcResponse = { type: "response", command: "judge_available", success: false, error: "no bridge" };
		const silent = tab();
		silent.command.mockResolvedValueOnce(failure);
		expect((await open(silent)).text).toBe(plain.text);
		const thrown = tab();
		thrown.command.mockRejectedValueOnce(new Error("closed"));
		expect((await open(thrown)).text).toBe(plain.text);
		expect([...silent.captures, ...thrown.captures]).toEqual([]);
		const judged = tab();
		judged.command
			.mockResolvedValueOnce({
				type: "response",
				command: "judge_available",
				success: true,
				data: { available: true },
			})
			.mockResolvedValueOnce({ ...failure, command: "judge_preview_check" });
		expect((await open(judged)).text).toBe(`${plain.text}\n${HINT_UNCHECKED}`);
		expect(judged.flags).toEqual([]);
	});

	it("reports a missing or failed page as unchecked without asking the judge", async () => {
		const plain = await open();
		for (const picture of [
			() => null,
			() => {
				throw new Error("destroyed");
			},
		]) {
			const checked = tab({ picture });
			expect((await open(checked)).text).toBe(`${plain.text}\n${HINT_UNCHECKED}`);
			expect(checked.command.mock.calls.map(([request]) => request.type)).toEqual(["judge_available"]);
			expect(checked.flags).toEqual([]);
		}
	});
});
