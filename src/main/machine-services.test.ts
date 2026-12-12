import { afterEach, describe, expect, it, vi } from "vitest";
import type { AccountRotationMode } from "../shared/account-rotation";
import { codedError, ipcErrorCode } from "../shared/ipc-error-codes";
import type { CustomProviderInput, IpcBenchmarkRunOptions, UpdateStatus } from "../shared/ipc-types";
import type { OmpUpdateState } from "../shared/omp-update";
import { MODEL_NOT_STARTED } from "../shared/rpc-types";
import type { ScheduleDraft, SchedulesState } from "../shared/schedules";
import { BENCHMARK_TIMEOUT_MS } from "./benchmark-runner";
import { CorePort } from "./core/ports";
import { core } from "./core/process";
import {
	type AccountRotationDeps,
	type DesktopDeps,
	type HostRequest,
	LocalMachine,
	type MachineServices,
	machineFor,
	type OmpUpdateDriver,
	RemoteMachine,
} from "./machine-services";
import { HOST_STATS_TIMEOUT_MS, LINK_SLACK_MS } from "./remote/app-protocol";
import { DevicesRig } from "./remote/test-devices";
import { IPC_POLICY } from "./web/ipc-policy";

const statsText = (key: "stats.notRunning" | "stats.notReady") => `local:${key}`;
const OPTIONS: IpcBenchmarkRunOptions = { models: ["anthropic/x"], profile: "chat", runs: 1, parallel: 1 };

type StatsFetch = (path: string, params?: Record<string, string>) => Promise<unknown>;

/** prefs `accountRotation` in memory; `write` records each fan-out. */
function rotationPrefs(stored: unknown = undefined, evenSupported: boolean | null = true) {
	const writes: AccountRotationMode[] = [];
	const deps: AccountRotationDeps = {
		read: () => stored,
		write: mode => {
			stored = mode;
			writes.push(mode);
		},
		applied: () => {},
		evenSupported: async () => evenSupported,
	};
	return { deps, writes };
}

const OMP_UPDATE_STATE: OmpUpdateState = {
	enabled: true,
	scheduled: true,
	phase: "idle",
	installed: "18.8.7",
	latest: "18.9.0",
	checkedAt: 1,
	updatedTo: null,
	failure: null,
};

/** An OmpUpdater whose `updateNow` flips to `checking` at once, like the real one, and stays there until `finish`. */
function fakeUpdater() {
	let state: OmpUpdateState = OMP_UPDATE_STATE;
	let settle = () => {};
	return {
		state: () => state,
		updateNow: vi.fn(() => {
			state = { ...state, phase: "checking" };
			return new Promise<void>(resolve => {
				settle = resolve;
			});
		}),
		finish: () => {
			state = { ...state, phase: "idle" };
			settle();
		},
	};
}

function localMachine(
	port: number,
	revive: "scheduled" | "exhausted" = "scheduled",
	fetch: StatsFetch = async () => ({ ok: 1 }),
	accountRotation: AccountRotationDeps = rotationPrefs().deps,
	updater: OmpUpdateDriver = fakeUpdater(),
	desktop?: DesktopDeps,
	localEngines: ConstructorParameters<typeof LocalMachine>[0]["localEngines"] = {
		read: () => undefined,
		set: async () => {},
	},
	modelSetupPick: ConstructorParameters<typeof LocalMachine>[0]["modelSetupPick"] = {
		read: () => undefined,
		write: () => {},
	},
	creditSpend: ConstructorParameters<typeof LocalMachine>[0]["creditSpend"] = {
		read: () => undefined,
		write: () => {},
		applied: () => {},
	},
) {
	return new LocalMachine({
		stats: async (path, params) =>
			port ? { ready: true, data: await fetch(path, params) } : { ready: false, exhausted: revive === "exhausted" },
		statsText,
		benchmarkOmp: async () => ({ ok: false, error: "omp missing" }),
		benchmarkEnv: async () => ({}),
		modelSetupEnv: async () => ({}),
		accountRotation,
		creditSpend,
		localEngines,
		modelSetupPick,
		desktop: desktop ?? {
			version: () => "1.2.3",
			update: {
				status: () => ({ state: "idle" }),
				check: async () => ({ state: "checking" }),
				download: async () => ({ state: "idle" }),
				restartable: () => false,
				restart: () => {},
				postpone: () => {},
			},
			appearance: () => ({ themeName: "dark", language: 3 }),
			busy: () => false,
		},
		ompUpdater: () => updater,
		schedules: () => null,
		sidebarProjects: () => null,
		bridgeHealth: () => ({ results: [] }),
		cliTools: {
			state: async () => ({ autoUpdate: true, tools: [] }),
			setAutoUpdate: async () => {},
			run: async () => ({ autoUpdate: true, tools: [] }),
		},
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
		const local: MachineServices = localMachine(0);
		const host = fakeHost(method =>
			method === "host.models.list" ? { providers: [{ id: "host-only" }], options: { apis: ["stock-api"] } } : null,
		);
		expect(machineFor(undefined, local, { request: host.request, statsText })).toBe(local);

		const remote = machineFor("host-b", local, {
			request: host.request,
			statsText,
			tab: { rtab: "tab-1", cwd: "/Users/b/project" },
		});
		expect(remote).toBeInstanceOf(RemoteMachine);
		await expect(remote.listProviders()).resolves.toEqual({
			providers: [{ id: "host-only" }],
			options: { apis: ["stock-api"] },
		});
		const input: CustomProviderInput = { id: "lan", api: "openai-completions", baseUrl: "http://x/v1", models: [] };
		await remote.upsertProvider(input);
		await remote.deleteProvider("lan");
		await remote.fetchStats("/api/stats/overview", { range: "24h" });
		await remote.runBenchmark("window:1", OPTIONS, "/ignored/local/cwd");
		await remote.abortBenchmark("window:1");
		expect(host.calls).toEqual([
			{ device: "host-b", method: "host.models.list", params: {}, timeoutMs: undefined },
			{ device: "host-b", method: "host.models.upsert", params: { input }, timeoutMs: undefined },
			{ device: "host-b", method: "host.models.delete", params: { id: "lan" }, timeoutMs: undefined },
			{
				device: "host-b",
				method: "host.stats.fetch",
				params: { path: "/api/stats/overview", params: { range: "24h" } },
				timeoutMs: HOST_STATS_TIMEOUT_MS,
			},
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

	it("words a host's stats down-state in this computer's language and turns link failures into a reply", async () => {
		const down = fakeHost(() => ({ error: "host text", unavailable: false, stopped: true }));
		const remote = new RemoteMachine({ request: down.request, statsText, device: "host-b" });
		await expect(remote.fetchStats("/api/stats/overview")).resolves.toEqual({
			error: "local:stats.notRunning",
			unavailable: false,
			stopped: true,
		});
		expect(down.calls[0]?.params).toEqual({ path: "/api/stats/overview" });

		const offline = new RemoteMachine({
			request: async () => {
				throw codedError("remote_offline", "Host B is offline");
			},
			statsText,
			device: "host-b",
		});
		const reply = (await offline.fetchStats("/api/stats/overview")) as { error: string; unavailable: boolean };
		expect(reply.unavailable).toBe(false);
		expect(ipcErrorCode(reply)).toBe("remote_offline");
	});

	it("reads and writes a paired host's own account-rotation pref and checks the reply", async () => {
		const host = fakeHost((method, params) =>
			method === "host.accountRotation.set" && typeof params === "object" && params !== null && "mode" in params
				? { mode: params.mode, evenSupported: false }
				: { mode: "drain", evenSupported: true },
		);
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
		await expect(remote.accountRotation()).resolves.toEqual({ mode: "drain", evenSupported: true });
		await expect(remote.setAccountRotation("quota")).resolves.toEqual({ mode: "quota", evenSupported: false });
		expect(host.calls.map(({ method, params }) => ({ method, params }))).toEqual([
			{ method: "host.accountRotation.get", params: {} },
			{ method: "host.accountRotation.set", params: { mode: "quota" } },
		]);
		const garbled = new RemoteMachine({
			request: fakeHost(() => ({ mode: "fastest" })).request,
			device: "host-b",
			statsText,
		});
		await expect(garbled.accountRotation()).rejects.toThrow();
	});

	it("reads and writes a paired host's own credit-use switch and checks the reply", async () => {
		const host = fakeHost((method, params) =>
			method === "host.creditSpend.set" && typeof params === "object" && params !== null && "enabled" in params
				? { enabled: params.enabled }
				: { enabled: false },
		);
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
		await expect(remote.creditSpend()).resolves.toEqual({ enabled: false });
		await expect(remote.setCreditSpend(true)).resolves.toEqual({ enabled: true });
		expect(host.calls.map(({ method, params }) => ({ method, params }))).toEqual([
			{ method: "host.creditSpend.get", params: {} },
			{ method: "host.creditSpend.set", params: { enabled: true } },
		]);
		const garbled = new RemoteMachine({
			request: fakeHost(() => ({ enabled: "yes" })).request,
			device: "host-b",
			statsText,
		});
		await expect(garbled.creditSpend()).rejects.toThrow();
	});

	it("reads this computer's credit-use switch as off unless stored on, and stores a change through its deps", async () => {
		const writes: boolean[] = [];
		const machine = (value: unknown) =>
			localMachine(0, "scheduled", undefined, undefined, undefined, undefined, undefined, undefined, {
				read: () => value,
				write: enabled => writes.push(enabled),
				applied: () => {},
			});
		for (const value of [undefined, null, "true", 1, false]) {
			await expect(machine(value).creditSpend()).resolves.toEqual({ enabled: false });
		}
		await expect(machine(true).creditSpend()).resolves.toEqual({ enabled: true });
		await machine(undefined).setCreditSpend(true);
		expect(writes).toEqual([true]);
		await expect(machine(undefined).setCreditSpend("yes" as unknown as boolean)).rejects.toThrow(/credit use/);
	});

	it("reads and sets a machine's local engine detection: on until stored off, own switch on each host", async () => {
		const stored: unknown[] = [undefined];
		const followed: boolean[] = [];
		const local = localMachine(0, "scheduled", undefined, undefined, undefined, undefined, {
			read: () => stored.at(-1),
			set: async enabled => {
				stored.push(enabled);
				followed.push(enabled);
			},
		});
		await expect(local.localEngineDetect()).resolves.toEqual({ enabled: true });
		await expect(local.setLocalEngineDetect(false)).resolves.toEqual({ enabled: false });
		await expect(local.localEngineDetect()).resolves.toEqual({ enabled: false });
		expect(followed).toEqual([false]);
		await expect(local.setLocalEngineDetect("no" as unknown as boolean)).rejects.toThrow(/Invalid local engine/);
		expect(followed).toEqual([false]);

		const host = fakeHost((method, params) =>
			method === "host.localEngines.set" && typeof params === "object" && params !== null && "enabled" in params
				? { enabled: params.enabled }
				: { enabled: true },
		);
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
		await expect(remote.localEngineDetect()).resolves.toEqual({ enabled: true });
		await expect(remote.setLocalEngineDetect(false)).resolves.toEqual({ enabled: false });
		expect(host.calls.map(({ method, params }) => ({ method, params }))).toEqual([
			{ method: "host.localEngines.get", params: {} },
			{ method: "host.localEngines.set", params: { enabled: false } },
		]);
		const garbled = new RemoteMachine({
			request: fakeHost(() => ({ enabled: "yes" })).request,
			device: "host-b",
			statsText,
		});
		await expect(garbled.localEngineDetect()).rejects.toThrow();
	});

	it("keeps one research pick per machine in its own pref, and a paired host's in the host's", async () => {
		const stored: unknown[] = [undefined];
		const local = localMachine(0, "scheduled", undefined, undefined, undefined, undefined, undefined, {
			read: () => stored.at(-1),
			write: pick => stored.push(pick ?? undefined),
		});
		await expect(local.modelSetupResearchPick()).resolves.toEqual({ pick: null });
		await expect(local.setModelSetupResearchPick("anthropic/claude-opus-4-1")).resolves.toEqual({
			pick: "anthropic/claude-opus-4-1",
		});
		await expect(local.setModelSetupResearchPick(null)).resolves.toEqual({ pick: null });
		await expect(local.setModelSetupResearchPick("not a selector")).rejects.toThrow(/Invalid research model/);
		expect(stored).toEqual([undefined, "anthropic/claude-opus-4-1", undefined]);

		const host = fakeHost((method, params) =>
			method === "host.modelSetup.pick.set" && typeof params === "object" && params !== null && "pick" in params
				? { pick: params.pick }
				: { pick: "openai/gpt-5" },
		);
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
		await expect(remote.modelSetupResearchPick()).resolves.toEqual({ pick: "openai/gpt-5" });
		await expect(remote.setModelSetupResearchPick(null)).resolves.toEqual({ pick: null });
		expect(host.calls.map(({ method, params }) => ({ method, params }))).toEqual([
			{ method: "host.modelSetup.pick.get", params: {} },
			{ method: "host.modelSetup.pick.set", params: { pick: null } },
		]);
		const garbled = new RemoteMachine({
			request: fakeHost(() => ({ pick: 3 })).request,
			device: "host-b",
			statsText,
		});
		await expect(garbled.modelSetupResearchPick()).rejects.toThrow();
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
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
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
		await expect(localMachine(0).schedules({ action: "get" })).rejects.toThrow(/not available yet/);
	});

	it("reads a paired host's omp update state, starts its update there and checks the replies", async () => {
		const host = fakeHost(method =>
			method === "host.ompUpdate.now"
				? { ...OMP_UPDATE_STATE, phase: "updating" }
				: { ...OMP_UPDATE_STATE, failure: { reason: "install", detail: "exit 1" } },
		);
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
		await expect(remote.ompUpdate()).resolves.toMatchObject({ failure: { reason: "install", detail: "exit 1" } });
		await expect(remote.startOmpUpdate()).resolves.toMatchObject({ phase: "updating" });
		expect(host.calls.map(({ method, params }) => ({ method, params }))).toEqual([
			{ method: "host.ompUpdate.get", params: {} },
			{ method: "host.ompUpdate.now", params: {} },
		]);
		const garbled = new RemoteMachine({
			request: fakeHost(() => ({ ...OMP_UPDATE_STATE, phase: "installing" })).request,
			device: "host-b",
			statsText,
		});
		await expect(garbled.ompUpdate()).rejects.toThrow();
	});

	it("writes the tool update switch on the named host", async () => {
		const host = fakeHost();
		const remote = new RemoteMachine({ request: host.request, device: "host-b", statsText });
		await remote.setToolsAutoUpdate(false);
		expect(host.calls).toEqual([
			{ device: "host-b", method: "host.cliTools.setAutoUpdate", params: { enabled: false }, timeoutMs: undefined },
		]);
	});
});

/** This computer's updater for a paired device, with an update ready and a turn running here. */
function busyHost(status: UpdateStatus) {
	const restart = vi.fn();
	const postpone = vi.fn();
	const desktop: DesktopDeps = {
		version: () => "1.2.3",
		update: {
			status: () => status,
			check: async () => status,
			download: async () => status,
			restartable: () => true,
			restart,
			postpone,
		},
		appearance: () => ({ themeName: null, language: null }),
		busy: () => true,
	};
	const machine = localMachine(0, "scheduled", undefined, undefined, undefined, desktop);
	return { machine, restart, postpone };
}

describe("a paired device on this computer's automatic-install countdown", () => {
	const ready: UpdateStatus = { state: "downloaded", version: "2.0.0", mode: "automatic" };

	it("restarts on the countdown's Restart now though work runs, as on this computer", async () => {
		vi.useFakeTimers();
		try {
			const host = busyHost({ ...ready, restartAt: 5 });
			await host.machine.desktopUpdate("restart-now");
			await vi.runAllTimersAsync();
			expect(host.restart).toHaveBeenCalledTimes(1);
		} finally {
			vi.useRealTimers();
		}
	});

	it("still refuses a plain install, or Restart now without a notice, while work runs", async () => {
		const withNotice = busyHost({ ...ready, restartAt: 5 });
		await expect(withNotice.machine.desktopUpdate("install")).rejects.toSatisfy(
			error => ipcErrorCode(error) === "host_busy",
		);
		const without = busyHost(ready);
		await expect(without.machine.desktopUpdate("restart-now")).rejects.toSatisfy(
			error => ipcErrorCode(error) === "host_busy",
		);
		expect([withNotice.restart, without.restart].map(restart => restart.mock.calls.length)).toEqual([0, 0]);
	});

	it("puts the countdown off on Later", async () => {
		const host = busyHost({ ...ready, restartAt: 5 });
		await host.machine.desktopUpdate("postpone");
		expect(host.postpone).toHaveBeenCalledTimes(1);
	});
});

let factsPort: CorePort | undefined;
async function bindRunnerFacts(machine: LocalMachine): Promise<void> {
	factsPort = new CorePort(machine.runnerFacts());
	await core().call("stats.runnerFacts", { port: factsPort.id });
}
afterEach(() => {
	factsPort?.close();
	factsPort = undefined;
});

describe("LocalMachine", () => {
	it("asks for a stats server revive while one is possible, and says it stopped once none is", async () => {
		await expect(localMachine(0, "scheduled").fetchStats("/api/stats/overview")).resolves.toEqual({
			error: "local:stats.notReady",
			unavailable: true,
			stopped: false,
		});
		await expect(localMachine(0, "exhausted").fetchStats("/api/stats/overview")).resolves.toEqual({
			error: "local:stats.notRunning",
			unavailable: false,
			stopped: true,
		});
	});

	it("reads a running stats server and reports a failed request as a failure, not a boot", async () => {
		const fetch = vi.fn(async (path: string, params?: Record<string, string>) => ({ path, params }));
		await expect(
			localMachine(4321, "scheduled", fetch).fetchStats("/api/stats/costs", { range: "7d" }),
		).resolves.toEqual({ path: "/api/stats/costs", params: { range: "7d" } });
		const failing = vi.fn(async () => {
			throw codedError("stats_api_error", "Stats API error: 500");
		});
		const reply = await localMachine(4321, "scheduled", failing).fetchStats("/api/stats/costs");
		expect(reply).toMatchObject({ error: expect.stringContaining("Stats API error: 500"), unavailable: false });
		expect(ipcErrorCode(reply)).toBe("stats_api_error");
	});

	it("needs a workspace and a usable omp to benchmark", async () => {
		const machine = localMachine(0);
		await bindRunnerFacts(machine);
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
		const machine = localMachine(0);
		await bindRunnerFacts(machine);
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

	it("reads the account-rotation pref as quota unless it is a known mode, and stores and pushes a change", async () => {
		for (const stored of [undefined, "round-robin", 3]) {
			await expect(
				localMachine(0, "scheduled", undefined, rotationPrefs(stored).deps).accountRotation(),
			).resolves.toEqual({ mode: "quota", evenSupported: true });
		}
		const prefs = rotationPrefs("quota", null);
		const machine = localMachine(0, "scheduled", undefined, prefs.deps);
		await expect(machine.setAccountRotation("drain")).resolves.toEqual({ mode: "drain", evenSupported: null });
		expect(prefs.writes).toEqual(["drain"]);
		// What a renderer could send over IPC: the type says nothing about it.
		const bad = "round-robin" as AccountRotationMode;
		await expect(machine.setAccountRotation(bad)).rejects.toThrow(/Invalid account rotation/);
		expect(prefs.writes).toEqual(["drain"]);
	});

	it("starts the host's own OmpUpdater in the background and answers with its state at that moment", async () => {
		const updater = fakeUpdater();
		const machine = localMachine(0, "scheduled", undefined, rotationPrefs().deps, updater);
		await expect(machine.ompUpdate()).resolves.toMatchObject({ phase: "idle" });
		expect(updater.updateNow).not.toHaveBeenCalled();

		const started = await machine.startOmpUpdate();
		expect(updater.updateNow).toHaveBeenCalledTimes(1);
		expect(started.phase).toBe("checking");
		// The run keeps going after the reply: nothing waits for it.
		updater.finish();
	});

	it("does not reject the device's request when the host's update run fails", async () => {
		const updater = fakeUpdater();
		updater.updateNow.mockRejectedValueOnce(new Error("boom"));
		const machine = localMachine(0, "scheduled", undefined, rotationPrefs().deps, updater);
		await expect(machine.startOmpUpdate()).resolves.toMatchObject({ phase: "idle" });
	});
});

it("serves machine settings over the paired link without opening a main IPC port", async () => {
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
			[
				"cli-tools:check",
				[null, hostId],
				"host.cliTools.run",
				{ action: "check" },
				{ autoUpdate: true, tools: [], ignored: 1 },
				{ autoUpdate: true, tools: [] },
			],
			["host-omp-update:get", [hostId], "host.ompUpdate.get", {}, OMP_UPDATE_STATE, OMP_UPDATE_STATE],
			[
				"prefs:get-launch-profile",
				[{ cwd: "/project", device: hostId }],
				"launchProfile.get",
				{ cwd: "/project" },
				{ noRules: true },
				{ noRules: true },
			],
			[
				"credit-spend:set",
				[true, hostId],
				"host.creditSpend.set",
				{ enabled: true },
				{ enabled: true, extra: "drop" },
				{ enabled: true },
			],
			[
				"stats:fetch",
				[{ path: "/api/summary", device: hostId }],
				"host.stats.fetch",
				{ path: "/api/summary" },
				{ total: 42 },
				{ total: 42 },
			],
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
			[
				"model-setup:pick-set",
				["p/model", hostId],
				"host.modelSetup.pick.set",
				{ pick: "p/model" },
				{ pick: "p/model" },
				{ pick: "p/model" },
			],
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
		b.services.call.mockResolvedValue({ autoUpdate: true, tools: [{}] });
		await expect(invoke("cli-tools:get-state", hostId)).rejects.toThrow("Invalid host.cliTools.get reply");
	} finally {
		await rig.dispose();
	}
});
