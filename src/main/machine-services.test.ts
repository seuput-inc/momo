import { afterEach, describe, expect, it } from "vitest";
import type { IpcBenchmarkRunOptions } from "../shared/ipc-types";
import { MODEL_NOT_STARTED } from "../shared/rpc-types";
import type { ScheduleDraft, SchedulesState } from "../shared/schedules";
import { BENCHMARK_TIMEOUT_MS } from "./benchmark-runner";
import { core } from "./core/process";
import { type HostRequest, LocalMachine, machineFor, RemoteMachine } from "./machine-services";
import { runnerProfile } from "./machine-services-fixture";
import { LINK_SLACK_MS } from "./remote/app-protocol";
import { DevicesRig } from "./remote/test-devices";
import { IPC_POLICY } from "./web/ipc-policy";

const OPTIONS: IpcBenchmarkRunOptions = { models: ["anthropic/x"], profile: "chat", runs: 1, parallel: 1 };

function localMachine() {
	return new LocalMachine({
		accountRotation: { applied: () => {} },
		creditSpend: { applied: () => {} },
		schedules: () => null,
		sidebarProjects: () => null,
	});
}

/** A paired host's answers, recording every call A makes. */
function fakeHost(reply: (method: string, params: unknown) => unknown = () => null) {
	const calls: Array<{ device: string; method: string; params: unknown; timeoutMs: number | undefined }> = [];
	const request: HostRequest = async <T>(device: string, method: string, params: unknown, timeoutMs?: number) => {
		calls.push({ device, method, params, timeoutMs });
		return reply(method, params) as T;
	};
	return { calls, request };
}

describe("machineFor", () => {
	it("serves this computer without a device and the paired host with one", async () => {
		const local = localMachine();
		const host = fakeHost();
		expect(machineFor(undefined, local, { request: host.request })).toBe(local);
		const remote = machineFor("host-b", local, {
			request: host.request,
			tab: { rtab: "tab-1", cwd: "/Users/b/project" },
		});
		expect(remote).toBeInstanceOf(RemoteMachine);
		await remote.runBenchmark("window:1", OPTIONS, "/ignored/local/cwd");
		await remote.abortBenchmark("window:1");
		expect(host.calls).toEqual([
			// The host roots the run at A's tab there; this computer's cwd never crosses.
			{
				device: "host-b",
				method: "host.bench.run",
				params: { options: OPTIONS, rtab: "tab-1", cwd: "/Users/b/project" },
				timeoutMs: BENCHMARK_TIMEOUT_MS + LINK_SLACK_MS,
			},
			{ device: "host-b", method: "host.bench.abort", params: {}, timeoutMs: undefined },
		]);
	});

	it("sends Settings › Schedules to a paired host's own service", async () => {
		const draft: ScheduleDraft = {
			name: "Nightly",
			prompt: "p",
			cwd: "C:\\work",
			frequency: { kind: "daily", time: "09:00", days: [1] },
			model: null,
			autoApprove: false,
			enabled: true,
		};
		const state: SchedulesState = {
			paused: false,
			schedules: [{ ...draft, id: "s1", createdAt: "2026-10-19T00:00:00Z" }],
			runs: [],
			nextRuns: { s1: null },
		};
		const host = fakeHost(method =>
			method === "host.schedules.log" ? "tail" : method === "host.schedules.create" ? { id: "s1", state } : state,
		);
		const remote = new RemoteMachine({ request: host.request, device: "host-b" });
		await expect(remote.schedules({ action: "setEnabled", id: "s1", enabled: false })).resolves.toEqual(state);
		await expect(remote.scheduleLog("r1")).resolves.toBe("tail");
		await expect(remote.createSchedule(draft)).resolves.toEqual({ id: "s1", state });
		expect(host.calls.map(({ device, method, params }) => ({ device, method, params }))).toEqual([
			{
				device: "host-b",
				method: "host.schedules.command",
				params: { request: { action: "setEnabled", id: "s1", enabled: false } },
			},
			{ device: "host-b", method: "host.schedules.log", params: { runId: "r1" } },
			{ device: "host-b", method: "host.schedules.create", params: { draft } },
		]);
		const runNow = { action: "runNow" as const, id: "s1" };
		await remote.schedules(runNow, undefined, undefined, "web-receipt");
		expect(host.calls.at(-1)?.params).toEqual({ request: runNow, requestId: "web-receipt" });
		await expect(localMachine().schedules({ action: "get" })).rejects.toThrow(/not available yet/);
	});
});

let closeProfile: (() => void) | undefined;
afterEach(() => {
	closeProfile?.();
	closeProfile = undefined;
});

describe("LocalMachine", () => {
	it("refuses a disabled profile before asking for a launcher", async () => {
		let asked = false;
		closeProfile = await runnerProfile(() => {
			asked = true;
			return null;
		}, false);
		const result = await localMachine().runBenchmark("window:1", OPTIONS, "/tmp");
		expect(result).toMatchObject({
			success: false,
			error: "No enabled omp account in this profile.",
			[MODEL_NOT_STARTED]: true,
		});
		expect(asked).toBe(false);
	});

	it("needs a workspace and a usable omp to benchmark", async () => {
		const machine = localMachine();
		closeProfile = await runnerProfile(() => null);
		await expect(machine.runBenchmark("window:1", OPTIONS, null)).resolves.toEqual({
			success: false,
			error: "No active workspace",
			code: "no_workspace",
		});
		await expect(machine.runBenchmark("window:1", OPTIONS, "/tmp")).resolves.toEqual({
			success: false,
			error: "omp missing",
		});
		await expect(machine.abortBenchmark("window:1")).resolves.toBe(false);
	});

	it("reserves the caller before resolving omp and refunds a run withdrawn during preparation", async () => {
		const machine = localMachine();
		closeProfile = await runnerProfile(() => null);
		const first = machine.runBenchmark("peer", OPTIONS, "/tmp");
		const busy = machine.runBenchmark("peer", OPTIONS, "/tmp");
		const stopped = machine.abortBenchmark("peer");
		const replacement = machine.runBenchmark("peer", OPTIONS, "/tmp");
		await expect(busy).resolves.toMatchObject({ code: "benchmark_running" });
		await expect(stopped).resolves.toBe(true);
		const cancelled = await first;
		expect(cancelled).toEqual({ success: false, error: "Benchmark cancelled" });
		expect(MODEL_NOT_STARTED in cancelled).toBe(true);
		await expect(replacement).resolves.toEqual({ success: false, error: "omp missing" });
	});
});

it("sends metered runs over the paired link without opening a main IPC port", async () => {
	const rig = new DevicesRig();
	try {
		const { a, b, hostId } = await rig.connected();
		const process = core();
		await process.call("ipc.start", { policy: IPC_POLICY, userData: a.userData });
		const invoke = async (channel: string, ...args: unknown[]) =>
			(
				await process.call<{ value?: unknown }>("ipc.call", {
					channel,
					dir: "invoke",
					caller: { key: "w17", window: 17 },
					args,
				})
			).result.value;
		const operations: [string, unknown[], string, object, unknown, unknown][] = [
			["bench:run", [OPTIONS, hostId], "host.bench.run", { options: OPTIONS }, { success: true }, { success: true }],
			["bench:abort", [hostId], "host.bench.abort", {}, false, false],
			[
				"model-setup:run",
				[{}, hostId],
				"host.modelSetup.run",
				{ request: {} },
				{ success: false },
				{ success: false },
			],
			[
				"model-setup:status",
				[hostId],
				"host.modelSetup.status",
				{},
				{ running: false, extra: true },
				{ running: false },
			],
			["model-setup:abort", [hostId], "host.modelSetup.abort", {}, false, false],
		];
		for (const [channel, args, method, params, reply, expected] of operations) {
			b.services.call.mockImplementation(async (_peer, name, input) => {
				expect([name, input]).toEqual([method, params]);
				return reply;
			});
			expect(await invoke(channel, ...args)).toEqual(expected);
		}
		const sent = Promise.withResolvers<void>();
		const finished = Promise.withResolvers<void>();
		b.services.call.mockImplementation(async (_peer, method) => {
			if (method === "host.modelSetup.run") {
				sent.resolve();
				await finished.promise;
				return { success: false, cancelled: true };
			}
			expect(method).toBe("host.modelSetup.abort");
			finished.resolve();
			return true;
		});
		const running = invoke("model-setup:run", {}, hostId);
		await sent.promise;
		await expect(invoke("model-setup:run", {}, hostId)).resolves.toMatchObject({ code: "model_setup_running" });
		await process.call("stats.windowClosed", { window: 17 });
		await expect(running).resolves.toMatchObject({ cancelled: true });
		expect(await invoke("model-setup:pick-get")).toEqual({ pick: null });
		expect(await invoke("credit-spend:get")).toEqual({ enabled: false });
		await expect(invoke("prefs:get", { key: null })).rejects.toThrow("[invalid_preference_key]");
	} finally {
		await rig.dispose();
	}
});
