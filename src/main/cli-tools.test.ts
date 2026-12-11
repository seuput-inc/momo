/**
 * Main subscribes to the core's CLI tools state at launch and again whenever a restarted core is ready (a new core
 * has no subscriber and no timer), and every state, the subscribe's answer included, goes to the windows.
 */
import { describe, expect, it, vi } from "vitest";
import type { CliToolsState } from "../shared/cli-tools";
import { type CliToolsCoreClient, connectCliTools } from "./cli-tools";

function fakeCore() {
	const listeners = new Map<string, Set<(data: unknown) => void>>();
	const calls: { method: string; params?: Record<string, unknown> }[] = [];
	const state: CliToolsState = { autoUpdate: true, tools: [] };
	const client: CliToolsCoreClient = {
		call: async <T>(method: string, params?: Record<string, unknown>) => {
			calls.push({ method, params });
			return { result: state as T };
		},
		on: (event, listener) => {
			const set = listeners.get(event) ?? new Set();
			listeners.set(event, set);
			set.add(listener);
			return () => set.delete(listener);
		},
	};
	const fire = (event: string, data?: unknown) => {
		for (const listener of listeners.get(event) ?? []) listener(data);
	};
	return { client, calls, fire, listeners, state };
}

describe("connectCliTools", () => {
	it("keeps a detection push that beats the subscribe reply", async () => {
		const core = fakeCore();
		const push = vi.fn();
		const off = connectCliTools(core.client, { userData: "/data", scheduled: true, push });
		const detected = { ...core.state, autoUpdate: false };
		core.fire("cliTools.state", detected);
		await Promise.resolve();
		expect(push.mock.calls).toEqual([[detected]]);
		off();
	});

	it("subscribes at launch and again when a restarted core is ready", async () => {
		const core = fakeCore();
		const push = vi.fn();
		const off = connectCliTools(core.client, { userData: "/data", scheduled: true, push });
		await Promise.resolve();
		expect(core.calls).toEqual([{ method: "cliTools.subscribe", params: { userData: "/data", scheduled: true } }]);
		expect(push).toHaveBeenCalledWith(core.state);

		core.fire("ready");
		await Promise.resolve();
		expect(core.calls.map(call => call.method)).toEqual(["cliTools.subscribe", "cliTools.subscribe"]);

		const pushed: CliToolsState = { autoUpdate: false, tools: [] };
		core.fire("cliTools.state", pushed);
		expect(push).toHaveBeenLastCalledWith(pushed);

		off();
		core.fire("ready");
		core.fire("cliTools.state", pushed);
		expect(core.calls).toHaveLength(2);
		expect([...core.listeners.values()].every(set => set.size === 0)).toBe(true);
	});
});
