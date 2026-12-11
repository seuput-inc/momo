/** gui_visualize open, its window callbacks and the tab's judge through the real visual.check. */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { core } from "../core/process";
import { createTabCheck, PREVIEW_CHECK_BEHIND_MS, type PreviewCheckOutcome, type PreviewImage } from "./preview-check";
import { runVisualizeTool, type VisualPages, VisualStore } from "./visuals";

const IMAGE: PreviewImage = { data: "cG5n", mimeType: "image/png" };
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

/** What `gui_visualize open` answers for a fresh visual, the id masked; `check` is the context's (none = no check). */
async function open(
	check?: (id: string, version: number, capture: boolean) => Promise<PreviewCheckOutcome | null>,
	source: { html: string } | { target: string } = { html: "<p>hi</p>" },
) {
	const store = new VisualStore(path.join(root, `visuals-${++stores}`));
	const pages: VisualPages = {
		close: () => {},
		inspect: async () => null,
		choose: async () => "none",
		capture: async () => null,
		flag: () => {},
	};
	const revealed: string[] = [];
	const result = await runVisualizeTool(
		{ tabId: "tab", cwd: root, store, pages, reveal: id => revealed.push(id), ...(check ? { check } : {}) },
		{ action: "open", ...source },
	);
	const id = /visual ([0-9a-f]{16})/.exec(result.text)?.[1] ?? "";
	return { id, revealed, isError: result.isError, text: result.text.replace(id, "<id>") };
}

function tab(options: { enabled?: boolean; available?: unknown; inFront?: boolean; judge?: unknown } = {}) {
	const capture = vi.fn<VisualPages["capture"]>(async () => IMAGE);
	const flag = vi.fn<VisualPages["flag"]>();
	const command = vi.fn(
		async (request: RpcCommand, _budgetMs?: number): Promise<RpcResponse> => ({
			type: "response",
			command: request.type,
			success: true,
			data: request.type === "judge_available" ? { available: options.available ?? true } : options.judge,
		}),
	);
	const config = {
		enabled: () => options.enabled ?? true,
		inFront: () => options.inFront ?? true,
		pages: { capture, flag },
		rpc: { command },
	};
	return { check: createTabCheck(config), config, command, capture, flag };
}

describe("Preview check on gui_visualize open", () => {
	it.each([true, false])("leaves a web visual uncaptured when judge availability is %s", async available => {
		const { check, capture, command, flag } = tab({ available });
		const source = { target: "https://example.com/" };
		const checked = await open(check, source);
		const plain = await open(undefined, source);
		expect(checked.text).toBe(available ? `${plain.text}\n${HINT_UNCHECKED}` : plain.text);
		expect(command.mock.calls.map(([request]) => request.type)).toEqual(["judge_available"]);
		expect(capture).not.toHaveBeenCalled();
		expect(flag).not.toHaveBeenCalled();
	});

	it.each([
		["blank", HINT_BLANK],
		["error", HINT_ERROR],
	])("flags the opened version for %s and appends its hint", async (problem, hint) => {
		const { check, command, capture, flag } = tab({ judge: { judged: true, problem } });
		const checked = await open(check);
		const plain = await open();
		expect(checked.text).toBe(`${plain.text}\n${hint}`);
		expect(checked.isError).toBe(false);
		expect(checked.revealed).toEqual([checked.id]);
		expect(capture).toHaveBeenCalledWith(checked.id, 1, expect.any(Number), expect.any(Number));
		expect(command).toHaveBeenCalledWith({ type: "judge_preview_check", image: IMAGE }, expect.any(Number));
		expect(flag.mock.calls).toEqual([[checked.id, 1, problem]]);
	});

	it.each([
		["a fine page", { judged: true, problem: null }, ""],
		["an unknown problem", { judged: true, problem: "other" }, ""],
		["an undecided judge", { judged: false, problem: "error" }, HINT_UNCHECKED],
		["missing data", undefined, HINT_UNCHECKED],
		["a malformed decision", { judged: "yes", problem: "error" }, HINT_UNCHECKED],
	] as const)("answers for %s without a notice", async (_name, judge, hint) => {
		const { check, flag } = tab({ judge });
		const checked = await open(check);
		const plain = await open();
		expect(checked.text).toBe(hint ? `${plain.text}\n${hint}` : plain.text);
		expect(flag).not.toHaveBeenCalled();
	});

	it("skips an unavailable tab and a disabled switch before probing or capturing", async () => {
		const { check, config, command, capture } = tab({ enabled: false });
		expect(await check("v", 1)).toBeNull();
		expect(await createTabCheck({ ...config, enabled: () => true, rpc: null })("v", 1)).toBeNull();
		expect(command).not.toHaveBeenCalled();
		expect(capture).not.toHaveBeenCalled();
	});

	it.each([false, "yes"])("stops at the probe when it answers %s", async available => {
		const { check, command, capture } = tab({ available });
		expect(await check("v", 1)).toBeNull();
		expect(command).toHaveBeenCalledTimes(1);
		expect(capture).not.toHaveBeenCalled();
	});

	it("gives the tab in front the page budget and a background tab its shorter wait", async () => {
		for (const inFront of [true, false]) {
			const { check, command, capture } = tab({ inFront });
			await check("v", 1);
			const [, , budgetMs, appearMs] = capture.mock.calls[0]!;
			expect(budgetMs).toBeGreaterThan(0);
			expect(budgetMs).toBeLessThanOrEqual(3000);
			expect(appearMs).toBe(inFront ? budgetMs : PREVIEW_CHECK_BEHIND_MS);
			expect(command.mock.calls[0]?.[1]).toBeLessThanOrEqual(1500);
		}
	});

	it("keeps a failed probe silent and reports a failed judge as unchecked", async () => {
		const failure: RpcResponse = { type: "response", command: "judge_available", success: false, error: "no bridge" };
		const { check, command, capture, flag } = tab();
		command.mockResolvedValueOnce(failure);
		expect(await check("v", 1)).toBeNull();
		command.mockRejectedValueOnce(new Error("closed"));
		expect(await check("v", 1)).toBeNull();
		expect(capture).not.toHaveBeenCalled();
		command
			.mockResolvedValueOnce({
				type: "response",
				command: "judge_available",
				success: true,
				data: { available: true },
			})
			.mockResolvedValueOnce({ ...failure, command: "judge_preview_check" });
		expect(await check("v", 1)).toBe("unchecked");
		expect(flag).not.toHaveBeenCalled();
	});

	it.each(["capture", "judge"])("drops a late %s at the host transport deadline", async hung => {
		await core().waitReady();
		const { check, capture, command, flag } = tab();
		const entered = Promise.withResolvers<void>();
		const release = Promise.withResolvers<void>();
		const wait = async () => {
			entered.resolve();
			await release.promise;
		};
		if (hung === "capture") {
			capture.mockImplementationOnce(async () => {
				await wait();
				return IMAGE;
			});
		} else {
			command
				.mockResolvedValueOnce({
					type: "response",
					command: "judge_available",
					success: true,
					data: { available: true },
				})
				.mockImplementationOnce(async () => {
					await wait();
					return {
						type: "response",
						command: "judge_preview_check",
						success: true,
						data: { judged: true, problem: "error" },
					};
				});
		}
		vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
		try {
			const outcome = check("v", 2);
			await entered.promise;
			await vi.advanceTimersByTimeAsync(4000);
			expect(await outcome).toBe("unchecked");
			release.resolve();
			await vi.advanceTimersByTimeAsync(0);
			expect(command).toHaveBeenCalledTimes(hung === "capture" ? 1 : 2);
			expect(flag).not.toHaveBeenCalled();
		} finally {
			release.resolve();
			vi.useRealTimers();
		}
	});

	it("reports a missing or destroyed page as unchecked without asking the judge", async () => {
		const { check, capture, flag, command } = tab();
		capture.mockResolvedValueOnce(null).mockRejectedValueOnce(new Error("destroyed"));
		expect(await check("v", 1)).toBe("unchecked");
		expect(await check("v", 1)).toBe("unchecked");
		expect(command.mock.calls.map(([request]) => request.type)).toEqual(["judge_available", "judge_available"]);
		expect(flag).not.toHaveBeenCalled();
	});
});
