/**
 * Machine operations that still need main's tab, quota or schedule state.
 * The Rust host link serves updates, settings, providers and stats directly.
 */
import type { AccountRotationMode } from "../shared/account-rotation";
import type { IpcBenchmarkRunOptions, IpcBenchmarkRunResult, IpcModelSetupRunResult } from "../shared/ipc-types";
import { MODEL_SETUP_TIMEOUT_MS, type ModelSetupRequest, type ModelSetupStatus } from "../shared/model-setup";
import type { ScheduleCreated, ScheduleDraft, SchedulesRequest, SchedulesState } from "../shared/schedules";
import type { SidebarProjectsRequest, SidebarProjectsState } from "../shared/sidebar-projects";
import { abortBenchmark, BENCHMARK_TIMEOUT_MS, runBenchmark } from "./benchmark-runner";
import {
	abortModelSetup,
	finishModelSetup,
	modelSetupStatus,
	prepareModelSetup,
	runModelSetup,
} from "./model-setup-runner";
import type { OmpResolution } from "./omp-runtime";
import { LINK_SLACK_MS, ModelSetupStatusSchema, SidebarProjectsStateSchema } from "./remote/app-protocol";
import type { ScheduleService } from "./schedules";
import type { SidebarProjects } from "./sidebar-projects";

export interface MachineServices {
	/**
	 * One `omp bench` per `caller` (a window here, a paired device on a host)
	 * at a time. `cwd` null: no workspace on that machine.
	 */
	runBenchmark(caller: string, options: IpcBenchmarkRunOptions, cwd: string | null): Promise<IpcBenchmarkRunResult>;
	abortBenchmark(caller: string): Promise<boolean>;
	/** One model setup research run per `caller`; the request is validated where it runs. */
	runModelSetup(caller: string, request: ModelSetupRequest): Promise<IpcModelSetupRunResult>;
	/** Whether `caller`'s research runs, since when, and its latest tool call (polled for progress). */
	modelSetupStatus(caller: string): Promise<ModelSetupStatus>;
	abortModelSetup(caller: string): Promise<boolean>;
	/**
	 * Settings › Schedules on that machine: its own ScheduleService validates the request and runs the schedules there.
	 * `origin`: on this computer, the paired device whose request it serves (`host.schedules.command`), charged for its runs.
	 */
	schedules(
		request: SchedulesRequest,
		origin?: string,
		hostWindow?: boolean,
		reservationId?: string,
	): Promise<SchedulesState>;
	/** A run's captured output on that machine, tail-capped. */
	scheduleLog(runId: string): Promise<string>;
	/**
	 * Save a new schedule there; the id is the one this save made, so concurrent creates never swap ids. `origin` as
	 * in `schedules`.
	 */
	createSchedule(draft: ScheduleDraft, origin?: string): Promise<ScheduleCreated>;
	/** The sidebar's project list on that machine (sidebar-projects.ts): read it, add a folder, remove one. */
	sidebarProjects(request: SidebarProjectsRequest): Promise<SidebarProjectsState>;
}

export interface LocalMachineDeps {
	/** The system omp `omp bench` and the model setup research run. */
	benchmarkOmp: () => Promise<OmpResolution>;
	/** The whole environment of `omp bench` (the core's `tools.ompRunEnv` over main's own variables and the proxy's). */
	benchmarkEnv: (bin: string) => Promise<Record<string, string>>;
	/** The model setup research run's own variables (main's since the core started, the proxy's): the core lays the
	 * whole environment out (`models.setupRun`). */
	modelSetupEnv: () => Promise<Record<string, string>>;
	accountRotation: AccountRotationDeps;
	creditSpend: { applied(enabled: boolean): void };
	/** Main's quit guard covers turns during pool or peer recovery. */
	desktopBusy(): boolean;
	/** This computer's ScheduleService; it exists once startup has built it. */
	schedules: () => Pick<ScheduleService, "command" | "create" | "readLog"> | null;
	/** This computer's sidebar project list; it exists once startup has built it. */
	sidebarProjects: () => Pick<SidebarProjects, "command"> | null;
}

export interface AccountRotationDeps {
	/** The stored prefs `accountRotation`, unparsed. */
	read(): unknown;
	/** Store the pref and push it to every live omp this machine runs (its own tabs and the ones it hosts). */
	write(mode: AccountRotationMode): void;
	/** The core stored this setting and reached these lanes itself. */
	applied(mode: AccountRotationMode, lanes: string[]): void;
	/** The gui-bridge `accountRotation` probe for this machine's omp; null before one has answered. */
	evenSupported(): Promise<boolean | null>;
}

export class LocalMachine implements MachineServices {
	readonly #deps: LocalMachineDeps;

	constructor(deps: LocalMachineDeps) {
		this.#deps = deps;
	}

	readonly runBenchmark = runBenchmark;
	readonly abortBenchmark = abortBenchmark;
	readonly runModelSetup = runModelSetup;
	readonly modelSetupStatus = modelSetupStatus;
	readonly abortModelSetup = abortModelSetup;

	/** Profile-specific launch facts and the request/reply contract shared with the page. */
	runnerFacts() {
		return {
			launch: async ({ args }: { args: ["benchmark" | "modelSetup"] }) => {
				const resolution = await this.#deps.benchmarkOmp();
				if (!resolution.ok) return { error: resolution.error };
				const bin = resolution.runtime.bin;
				const env = args[0] === "benchmark" ? await this.#deps.benchmarkEnv(bin) : await this.#deps.modelSetupEnv();
				return { bin, env };
			},
			modelPrepare: ({ args }: { args: [unknown] }) => prepareModelSetup(args[0]),
			modelFinish: ({ args }: { args: [ModelSetupRequest, string] }) => finishModelSetup(...args),
		};
	}

	rotationSupport(): Promise<boolean | null> {
		return this.#deps.accountRotation.evenSupported();
	}

	rotationApplied(mode: AccountRotationMode, lanes: string[]): void {
		this.#deps.accountRotation.applied(mode, lanes);
	}

	creditSpendApplied(enabled: boolean): void {
		this.#deps.creditSpend.applied(enabled);
	}

	/** Work runs here (the core's `host-desktop:update` asks before a device's install restarts this computer). */
	desktopBusy(): boolean {
		return this.#deps.desktopBusy();
	}

	async schedules(
		request: SchedulesRequest,
		origin?: string,
		hostWindow?: boolean,
		reservationId?: string,
	): Promise<SchedulesState> {
		return this.#scheduleService().command(request, origin, hostWindow, reservationId);
	}

	async scheduleLog(runId: string): Promise<string> {
		return this.#scheduleService().readLog(runId);
	}

	async createSchedule(draft: ScheduleDraft, origin?: string): Promise<ScheduleCreated> {
		return this.#scheduleService().create(draft, origin);
	}

	async sidebarProjects(request: SidebarProjectsRequest): Promise<SidebarProjectsState> {
		const projects = this.#deps.sidebarProjects();
		if (!projects) throw new Error("The project list is not available yet");
		return projects.command(request);
	}

	#scheduleService(): Pick<ScheduleService, "command" | "create" | "readLog"> {
		const service = this.#deps.schedules();
		if (!service) throw new Error("Scheduled runs are not available yet");
		return service;
	}
}

/** One host-level call on a paired host (RemoteDevices.request). */
export type HostRequest = <T>(device: string, method: string, params: unknown, timeoutMs?: number) => Promise<T>;

export interface RemoteMachineOptions {
	request: HostRequest;
	device: string;
	/** The caller's tab on that host: its cwd roots a benchmark there. */
	tab?: { rtab: string; cwd: string };
}

export class RemoteMachine implements MachineServices {
	readonly #options: RemoteMachineOptions;

	constructor(options: RemoteMachineOptions) {
		this.#options = options;
	}

	#request<T>(method: string, params: object, timeoutMs?: number): Promise<T> {
		return this.#options.request<T>(this.#options.device, method, params, timeoutMs);
	}

	runBenchmark(_caller: string, options: IpcBenchmarkRunOptions): Promise<IpcBenchmarkRunResult> {
		const { tab } = this.#options;
		return this.#request(
			"host.bench.run",
			tab ? { options, rtab: tab.rtab, cwd: tab.cwd } : { options },
			BENCHMARK_TIMEOUT_MS + LINK_SLACK_MS,
		);
	}

	abortBenchmark(): Promise<boolean> {
		return this.#request("host.bench.abort", {});
	}

	runModelSetup(_caller: string, request: ModelSetupRequest): Promise<IpcModelSetupRunResult> {
		return this.#request("host.modelSetup.run", { request }, MODEL_SETUP_TIMEOUT_MS + LINK_SLACK_MS);
	}

	async modelSetupStatus(): Promise<ModelSetupStatus> {
		return ModelSetupStatusSchema.parse(await this.#request<unknown>("host.modelSetup.status", {}));
	}

	abortModelSetup(): Promise<boolean> {
		return this.#request("host.modelSetup.abort", {});
	}

	async schedules(
		request: SchedulesRequest,
		_origin?: string,
		_hostWindow?: boolean,
		requestId?: string,
	): Promise<SchedulesState> {
		return this.#request<SchedulesState>("host.schedules.command", { request, ...(requestId ? { requestId } : {}) });
	}

	async scheduleLog(runId: string): Promise<string> {
		return this.#request<string>("host.schedules.log", { runId });
	}

	async createSchedule(draft: ScheduleDraft): Promise<ScheduleCreated> {
		return this.#request<ScheduleCreated>("host.schedules.create", { draft });
	}

	async sidebarProjects(request: SidebarProjectsRequest): Promise<SidebarProjectsState> {
		return SidebarProjectsStateSchema.parse(await this.#request<unknown>("host.projects.command", { request }));
	}
}

/** The machine a call acts on: this computer, or the paired host `device` names. */
export function machineFor(
	device: string | undefined,
	local: MachineServices,
	remote: Omit<RemoteMachineOptions, "device">,
): MachineServices {
	return device ? new RemoteMachine({ ...remote, device }) : local;
}
