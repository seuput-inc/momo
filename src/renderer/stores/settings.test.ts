/**
 * Contract test for the settings store's display-settings sync: every path in
 * DISPLAY_BOOL_MAP must land on its store field (dotted agent paths onto
 * camelCase fields), and non-boolean/absent values must be ignored so stale
 * defaults never clobber live state.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { routeCommands } from "../test-support/route-commands";
import { createSettingsStore, useSettingsStore } from "./settings";

const getSettings = vi.fn<(paths?: string[]) => Promise<RpcResponse>>();

// linkedom-less store test: install a minimal omp bridge on the global scope
// (node env has no `window`; the store resolves it via globalThis).
const ompGlobal = globalThis as unknown as { window: { omp: { rpc: { getSettings: typeof getSettings } } } };
ompGlobal.window = { omp: { rpc: routeCommands({ getSettings }) } };

function success(values: Record<string, unknown>): Promise<RpcResponse> {
	return Promise.resolve({ type: "response", command: "get_settings", success: true, data: { values } });
}

afterEach(() => {
	getSettings.mockReset();
	Reflect.deleteProperty(ompGlobal.window.omp, "prefs");
	useSettingsStore.getState().reset();
});

describe("settings store display sync", () => {
	it("never copies a stale viewer setting into a fresh local or paired tab", async () => {
		const writes = vi.fn();
		const prefs = { get: vi.fn(async () => "write"), set: vi.fn(async () => {}) };
		Reflect.set(ompGlobal.window.omp, "prefs", prefs);
		const command = async (request: RpcCommand): Promise<RpcResponse> => {
			if (request.type === "set_setting") writes(request);
			return {
				type: "response",
				command: request.type,
				success: true,
				data: { values: { "tools.approvalMode": "yolo" }, provenance: { "tools.approvalMode": { layers: [] } } },
			};
		};
		const store = createSettingsStore(command);
		expect(await store.getState().syncApproval()).toBe(true);
		expect(store.getState().approvalMode).toBe("yolo");
		expect(writes).not.toHaveBeenCalled();
		expect(prefs.get).not.toHaveBeenCalled();
		expect(prefs.set).not.toHaveBeenCalled();
	});

	it("keeps Full Access through a concurrent snapshot, then honors the host's next explicit change", async () => {
		const saved = Promise.withResolvers<RpcResponse>();
		const earlier = Promise.withResolvers<RpcResponse>();
		const command = vi
			.fn<(request: RpcCommand) => Promise<RpcResponse>>()
			.mockReturnValueOnce(saved.promise)
			.mockReturnValueOnce(earlier.promise)
			.mockReturnValueOnce(success({ "tools.approvalMode": "always-ask" }));
		const store = createSettingsStore(command);
		store.setState({ approvalMode: "write" });
		const save = store.getState().setApprovalMode("yolo");
		const read = store.getState().syncApproval();
		saved.resolve({
			type: "response",
			command: "set_setting",
			success: true,
			data: { value: "yolo", provenance: { layers: [] } },
		});
		await save;
		earlier.resolve(await success({ "tools.approvalMode": "write" }));
		await read;
		expect(store.getState().approvalMode).toBe("yolo");
		await store.getState().syncApproval();
		expect(store.getState().approvalMode).toBe("always-ask");
	});

	it("isolates tab snapshots and drops a replaced backend's pending replies after reset", async () => {
		const old = Promise.withResolvers<RpcResponse>();
		const active = createSettingsStore(() => old.promise);
		const other = createSettingsStore(() => success({ "tools.approvalMode": "always-ask-cached" }));
		const read = active.getState().syncApproval();
		await other.getState().syncApproval();
		active.getState().reset();
		old.resolve(await success({ "tools.approvalMode": "write" }));
		expect(await read).toBe(false);
		expect(active.getState().approvalMode).toBe("yolo");
		expect(other.getState().approvalMode).toBe("always-ask-cached");
	});

	it("does not report an incomplete display-settings read as fresh", async () => {
		getSettings.mockReturnValue(success({ hideThinkingBlock: true }));
		expect(await useSettingsStore.getState().syncDisplaySettings()).toBe(false);
		expect(useSettingsStore.getState().hideThinkingBlock).toBe(true);
	});

	it("maps display.* and goal.statusInFooter onto store fields", async () => {
		getSettings.mockResolvedValueOnce(
			await success({
				hideThinkingBlock: true,
				proseOnlyThinking: false,
				omitThinking: true,
				"display.showTokenUsage": true,
				"display.collapseCompacted": false,
				"goal.statusInFooter": false,
			}),
		);
		await useSettingsStore.getState().syncDisplaySettings();
		const state = useSettingsStore.getState();
		expect(state.showTokenUsage).toBe(true);
		expect(state.collapseCompacted).toBe(false);
		expect(state.goalStatusInFooter).toBe(false);
		expect(state.hideThinkingBlock).toBe(true);
		expect(state.proseOnlyThinking).toBe(false);
		expect(state.omitThinking).toBe(true);
	});

	it("ignores absent and non-boolean values instead of clobbering state", async () => {
		useSettingsStore.setState({ showTokenUsage: true, goalStatusInFooter: false });
		getSettings.mockResolvedValueOnce(
			await success({ "display.showTokenUsage": "yes", "goal.statusInFooter": "no" }),
		);
		await useSettingsStore.getState().syncDisplaySettings();
		const state = useSettingsStore.getState();
		expect(state.showTokenUsage).toBe(true);
		expect(state.goalStatusInFooter).toBe(false);
	});

	it("keeps current values when the read fails", async () => {
		useSettingsStore.setState({ collapseCompacted: false });
		getSettings.mockRejectedValueOnce(new Error("sidecar down"));
		await useSettingsStore.getState().syncDisplaySettings();
		expect(useSettingsStore.getState().collapseCompacted).toBe(false);
	});

	it("keeps the latest sync when an older sidecar reply arrives last", async () => {
		const older = Promise.withResolvers<RpcResponse>();
		const newer = Promise.withResolvers<RpcResponse>();
		getSettings.mockReturnValueOnce(older.promise).mockReturnValueOnce(newer.promise);

		const firstSync = useSettingsStore.getState().syncDisplaySettings();
		const secondSync = useSettingsStore.getState().syncDisplaySettings();
		newer.resolve({
			type: "response",
			command: "get_settings",
			success: true,
			data: { values: { "goal.statusInFooter": false } },
		});
		await secondSync;
		older.resolve({
			type: "response",
			command: "get_settings",
			success: true,
			data: { values: { "goal.statusInFooter": true } },
		});
		await firstSync;

		expect(useSettingsStore.getState().goalStatusInFooter).toBe(false);
	});

	it("joins the latest read for a session state instead of reading again, until reset", async () => {
		getSettings.mockImplementation(() => success({ "goal.statusInFooter": false }));
		const state = {
			steeringMode: "all",
			followUpMode: "all",
			interruptMode: "immediate",
			autoCompactionEnabled: true,
			autoRetryEnabled: true,
		} as never;
		await useSettingsStore.getState().syncDisplaySettings();
		await useSettingsStore.getState().syncApproval();
		expect(getSettings).toHaveBeenCalledTimes(2);
		// Every get_state lands here (a tab switch's hydration, the run settings): the reads above still hold.
		useSettingsStore.getState().setFromState(state);
		useSettingsStore.getState().setFromState(state);
		expect(getSettings).toHaveBeenCalledTimes(2);
		// A new omp (reset) knows nothing: its first state reads each kind once.
		useSettingsStore.getState().reset();
		useSettingsStore.getState().setFromState(state);
		useSettingsStore.getState().setFromState(state);
		expect(getSettings).toHaveBeenCalledTimes(4);
	});
});
