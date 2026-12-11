/**
 * Side-panel terminals across a restart (D92) as main still takes part: it hands the core its history settings (again
 * on every core), asks for the quit's last pass once, and from the quit on disposes no paired device's terminals. The
 * core restores, checkpoints and disposes this computer's terminals (`crates/services/src/terminal`, tested in Rust).
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TerminalSnapshot } from "../../shared/terminal-types";
import { configureTerminalHistory, saveTerminalsForQuit } from "./history";
import { disposeTerminals, terminalRequest } from "./requests";

const calls: Array<{ method: string; params: Record<string, unknown> }> = [];
const helper: Array<{ method: string; params: Record<string, unknown> }> = [];
const ready: Array<() => void> = [];
/** What the worker answers each method; a function is called with the params. */
const answers = new Map<string, (params: Record<string, unknown>) => unknown>();

vi.mock("../core/process", () => ({
	core: () => ({
		call: async (method: string, params: Record<string, unknown>) => {
			calls.push({ method, params });
			return { result: null };
		},
		on: (event: string, listener: () => void) => {
			if (event === "ready") ready.push(listener);
			return () => {};
		},
	}),
}));
vi.mock("../stock-helper", () => ({
	stockHelperRequest: async (method: string, params: Record<string, unknown>) => {
		helper.push({ method, params });
		const answer = answers.get(method);
		return answer ? answer(params) : [];
	},
}));

const peer = (rtab: string) => ({ deviceId: "phone", rtab });
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
const asked = (method: string) => helper.filter(call => call.method === method).map(call => call.params);

describe("terminal history", () => {
	beforeEach(() => {
		calls.length = 0;
		helper.length = 0;
		answers.clear();
	});
	afterEach(() => configureTerminalHistory(null));

	it("hands the core its settings with the restored line in every language, again on each core", () => {
		configureTerminalHistory({ userData: "/user", locale: "ko-KR" });
		const sent = {
			method: "terminal.history",
			params: {
				userData: "/user",
				notices: expect.objectContaining({ en: expect.any(String), ko: expect.any(String) }),
				language: "ko",
			},
		};
		expect(calls).toEqual([sent]);
		for (const listener of ready) listener();
		expect(calls).toEqual([sent, sent]);
	});

	it("asks the core for the quit's last pass once, and disposes no paired terminal from then on", async () => {
		configureTerminalHistory({ userData: "/user", locale: "en" });
		calls.length = 0;
		await saveTerminalsForQuit();
		await saveTerminalsForQuit();
		expect(calls.map(call => call.method)).toEqual(["terminal.saveForQuit"]);
		disposeTerminals(peer("q"));
		await settle();
		expect(helper).toEqual([]);
	});

	it("disposes a paired device's closed tab's terminals", async () => {
		disposeTerminals(peer("a"));
		await settle();
		expect(helper).toEqual([{ method: "terminal.peerDispose", params: { owner: peer("a") } }]);
	});

	it("leaves no terminal of a paired tab that closed while its create was on its way (P89)", async () => {
		const owner = peer("p");
		const created = Promise.withResolvers<TerminalSnapshot[]>();
		answers.set("terminal.peerRequest", () => created.promise);
		const reply = terminalRequest(owner, "/project", { action: "create", cols: 80, rows: 24 }, {});
		await settle();
		disposeTerminals(owner);
		created.resolve([{ id: "late", output: "", offset: 0, exited: false }]);
		expect(await reply).toEqual([]);
		expect(asked("terminal.peerDispose")).toHaveLength(2);
		// A request after the close is the tab's again (a reopened owner), not refused by the time it started.
		answers.set("terminal.peerRequest", () => [{ id: "next", output: "", offset: 0, exited: false }]);
		expect(await terminalRequest(owner, "/project", { action: "list" }, {})).toHaveLength(1);
	});
});
