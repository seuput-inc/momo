/**
 * Machine-scoped services behind Settings, Usage and Stats: the agent's
 * models.yml custom providers, the omp-stats dashboard, `omp bench`, the
 * model setup research run and the account-rotation pref. Each computer
 * serves its own. `LocalMachine` is this computer's — for its own windows
 * (ipc.ts) and for the devices paired with it (host-services.ts `host.*`
 * calls) — and `RemoteMachine` asks a paired host for its own. ipc.ts picks
 * one per call with `machineFor(device)`, `device` being the paired host the
 * caller's focused tab runs on (absent = this computer).
 */
import {
	type AccountRotationMode,
	type AccountRotationState,
	isAccountRotationMode,
	parseAccountRotationPref,
} from "../shared/account-rotation";
import type { CliToolAction, CliToolKind, CliToolsState } from "../shared/cli-tools";
import { type CreditSpendState, creditSpendEnabled } from "../shared/credit-spend";
import { codedError, type IpcErrorCode, ipcErrorCode } from "../shared/ipc-error-codes";
import type {
	BridgeHealthReport,
	CustomProviderInput,
	CustomProvidersConfig,
	HostDesktopState,
	HostUpdateAction,
	IpcBenchmarkRunOptions,
	IpcBenchmarkRunResult,
	IpcModelSetupRunResult,
	ModelOverrideInput,
	UpdateStatus,
} from "../shared/ipc-types";
import { type LocalEngineDetectState, localEngineDetectEnabled } from "../shared/local-engines";
import {
	MODEL_SETUP_TIMEOUT_MS,
	type ModelSetupRequest,
	type ModelSetupResearchPick,
	ModelSetupResearchPickSchema,
	type ModelSetupStatus,
	parseResearchPick,
} from "../shared/model-setup";
import type { OmpUpdateState } from "../shared/omp-update";
import { modelNotStarted } from "../shared/rpc-types";
import type { ScheduleCreated, ScheduleDraft, SchedulesRequest, SchedulesState } from "../shared/schedules";
import type { SidebarProjectsRequest, SidebarProjectsState } from "../shared/sidebar-projects";
import { BENCHMARK_TIMEOUT_MS, BenchmarkRunner, benchmarkAlreadyRunning } from "./benchmark-runner";
import { ModelSetupRunner } from "./model-setup-runner";
import { deleteModelsProvider, modelsCatalog, setModelOverride, upsertModelsProvider } from "./models-config";
import type { OmpResolution } from "./omp-runtime";
import {
	AccountRotationStateSchema,
	BridgeHealthReportSchema,
	CliToolsStateSchema,
	CreditSpendStateSchema,
	HOST_STATS_TIMEOUT_MS,
	HostDesktopStateSchema,
	LINK_SLACK_MS,
	LocalEngineDetectStateSchema,
	ModelSetupStatusSchema,
	OmpUpdateStateSchema,
	SidebarProjectsStateSchema,
} from "./remote/app-protocol";
import type { ScheduleService } from "./schedules";
import type { SidebarProjects } from "./sidebar-projects";
import type { StatsRead } from "./stats-server";

export interface MachineServices {
	listProviders(): Promise<CustomProvidersConfig>;
	upsertProvider(input: CustomProviderInput): Promise<void>;
	deleteProvider(id: string): Promise<void>;
	/** Write (or with `null`, remove) one model's models.yml `modelOverrides` entry (B43). */
	setModelOverride(provider: string, modelId: string, override: ModelOverrideInput | null): Promise<void>;
	/** A stats API read; failures resolve as `{error, unavailable, stopped?}` (never reject). */
	fetchStats(path: string, params?: Record<string, string>): Promise<unknown>;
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
	/** prefs `modelSetupResearchPick` of this machine: the model its "Find more evidence" runs on; null = default role's. */
	modelSetupResearchPick(): Promise<ModelSetupResearchPick>;
	/** Store the pick (null forgets it), for every window, phone page and paired computer viewing this machine. */
	setModelSetupResearchPick(pick: string | null): Promise<ModelSetupResearchPick>;
	/** prefs `accountRotation` of this machine, and whether its omp can rotate evenly. */
	accountRotation(): Promise<AccountRotationState>;
	/** Store the mode; every session this machine runs follows from its next prompt. */
	setAccountRotation(mode: AccountRotationMode): Promise<AccountRotationState>;
	/** prefs `creditSpend` of this machine: whether a spent plan may run on credits and extra usage. */
	creditSpend(): Promise<CreditSpendState>;
	/** Store the switch; every omp this machine runs follows from its next request. */
	setCreditSpend(enabled: boolean): Promise<CreditSpendState>;
	/** Whether that machine looks for local inference engines (FreeToken, colibri) and lists their models by itself. */
	localEngineDetect(): Promise<LocalEngineDetectState>;
	setLocalEngineDetect(enabled: boolean): Promise<LocalEngineDetectState>;
	/** Momo on that machine: version, updater state, theme and UI language. */
	desktop(): Promise<HostDesktopState>;
	/** Drive that machine's updater; `install` restarts it into the downloaded update. */
	desktopUpdate(action: HostUpdateAction): Promise<HostDesktopState>;
	/** omp's automatic update on that machine: what its own OmpUpdater last reported. */
	ompUpdate(): Promise<OmpUpdateState>;
	/** Check and update that machine's omp now, whatever its pref says; answers at once, the run goes on in the background. */
	startOmpUpdate(): Promise<OmpUpdateState>;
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
	/** The bridge self-check's latest result per omp version that machine ran in its launch (bridge-health.ts). */
	bridgeHealth(): Promise<BridgeHealthReport>;
	/** That machine's provider CLIs (the core's `agent/cli_manager`). */
	cliTools(): Promise<CliToolsState>;
	setToolsAutoUpdate(enabled: boolean): Promise<void>;
	/** Install, check or update them there; answers at once, the work goes on in the background. */
	runCliTools(action: CliToolAction, cli?: CliToolKind): Promise<CliToolsState>;
}

/** The stats server's down-state texts, in this computer's UI language. */
export type StatsText = (key: "stats.notRunning" | "stats.notReady") => string;

/** A stats reply saying the server is not answering; `stopped` = no revive left. */
export interface StatsUnavailable {
	error: string;
	unavailable: boolean;
	stopped: boolean;
}

export function statsUnavailable(stopped: boolean, text: StatsText): StatsUnavailable {
	return {
		error: text(stopped ? "stats.notRunning" : "stats.notReady"),
		unavailable: !stopped,
		// Dead for good (no revive left): the renderer shows a calm page-level state, not this text.
		stopped,
	};
}

function isStatsUnavailable(value: unknown): value is { unavailable: boolean; stopped?: boolean } {
	if (typeof value !== "object" || value === null) return false;
	const reply = value as { unavailable?: unknown; stopped?: unknown };
	return reply.unavailable === true || reply.stopped === true;
}

function failure(error: unknown): { error: string; unavailable: false; code?: IpcErrorCode } {
	const code = ipcErrorCode(error);
	return {
		error: error instanceof Error ? error.message : String(error),
		unavailable: false,
		...(code ? { code } : {}),
	};
}

/** This computer's omp updater as a paired device drives it: its state, and Update now (a pass joins a running one). */
export interface OmpUpdateDriver {
	state(): OmpUpdateState;
	updateNow(): Promise<unknown>;
}

export interface LocalMachineDeps {
	stats: (path: string, params?: Record<string, string>) => Promise<StatsRead>;
	statsText: StatsText;
	/** The system omp `omp bench` and the model setup research run. */
	benchmarkOmp: () => Promise<OmpResolution>;
	/** The whole environment of `omp bench` (the core's `tools.ompRunEnv` over main's own variables and the proxy's). */
	benchmarkEnv: (bin: string) => Promise<Record<string, string>>;
	/** The model setup research run's own variables (main's since the core started, the proxy's): the core lays the
	 * whole environment out (`models.setupRun`). */
	modelSetupEnv: () => Promise<Record<string, string>>;
	accountRotation: AccountRotationDeps;
	creditSpend: {
		/** The stored pref `CREDIT_SPEND_PREF`, unparsed. */
		read(): unknown;
		/** Store the pref and push it to every live omp this machine runs (its own tabs and the ones it hosts). */
		write(enabled: boolean): void;
	};
	localEngines: {
		/** The stored pref `LOCAL_ENGINE_DETECT_PREF`, unparsed. */
		read(): unknown;
		/** Store the switch and let the core's detector follow it (`LocalEngines.setEnabled`). */
		set(enabled: boolean): Promise<void>;
	};
	modelSetupPick: {
		/** The stored pref `MODEL_SETUP_RESEARCH_PICK_PREF`, unparsed. */
		read(): unknown;
		/** Store the pick; null removes it. */
		write(pick: string | null): void;
	};
	desktop: DesktopDeps;
	/** This computer's omp updater (the core's `tools` instance); it exists once startup has built it. */
	ompUpdater: () => OmpUpdateDriver;
	/** This computer's ScheduleService; it exists once startup has built it. */
	schedules: () => Pick<ScheduleService, "command" | "create" | "readLog"> | null;
	/** This computer's sidebar project list; it exists once startup has built it. */
	sidebarProjects: () => Pick<SidebarProjects, "command"> | null;
	/** This computer's bridge self-check results (`BridgeHealth.report`). */
	bridgeHealth: () => BridgeHealthReport;
	/** This computer's provider CLIs (the core's `cliTools.state` and `cliTools.install|check|update`). */
	cliTools: {
		state(): Promise<CliToolsState>;
		setAutoUpdate(enabled: boolean): Promise<void>;
		run(action: CliToolAction, cli?: CliToolKind): Promise<CliToolsState>;
	};
}

export interface AccountRotationDeps {
	/** The stored prefs `accountRotation`, unparsed. */
	read(): unknown;
	/** Store the pref and push it to every live omp this machine runs (its own tabs and the ones it hosts). */
	write(mode: AccountRotationMode): void;
	/** The gui-bridge `accountRotation` probe for this machine's omp; null before one has answered. */
	evenSupported(): Promise<boolean | null>;
}

/** This computer's Momo, for paired devices (updater.ts, prefs). */
export interface DesktopDeps {
	version(): string;
	update: {
		status(): UpdateStatus;
		check(): Promise<UpdateStatus>;
		download(): Promise<UpdateStatus>;
		restartable(): boolean;
		restart(): void;
		/** The automatic install's "Later" (`AutoInstallScheduler.postpone`). */
		postpone(): void;
	};
	/** prefs `themeName` and `language`, unparsed. */
	appearance(): { themeName: unknown; language: unknown };
	/** Something would stop if Momo quit now: a turn on this computer's tabs or a device's. */
	busy(): boolean;
}

/** A host's check or download (the updater's own release lookup or transfer start). */
export const DESKTOP_UPDATE_TIMEOUT_MS = 90_000;
/** The reply to an install leaves before the host starts quitting. */
const INSTALL_DELAY_MS = 500;

export class LocalMachine implements MachineServices {
	readonly #deps: LocalMachineDeps;
	readonly #benchmarks = new Map<string, BenchmarkRunner>();
	readonly #modelSetups = new Map<string, ModelSetupRunner>();

	constructor(deps: LocalMachineDeps) {
		this.#deps = deps;
	}

	listProviders(): Promise<CustomProvidersConfig> {
		return modelsCatalog();
	}

	async upsertProvider(input: CustomProviderInput): Promise<void> {
		await upsertModelsProvider(input);
	}

	async setModelOverride(provider: string, modelId: string, override: ModelOverrideInput | null): Promise<void> {
		await setModelOverride(provider, modelId, override);
	}

	async deleteProvider(id: string): Promise<void> {
		await deleteModelsProvider(id);
	}

	async fetchStats(path: string, params?: Record<string, string>): Promise<unknown> {
		if (typeof path !== "string") throw codedError("invalid_stats_path", "Invalid stats path");
		try {
			const result = await this.#deps.stats(path, params);
			return result.ready ? result.data : statsUnavailable(result.exhausted, this.#deps.statsText);
		} catch (err) {
			// A request that reached the server and failed is a failure, not a
			// booting server: the dashboard must show it, not retry for a budget.
			return failure(err);
		}
	}

	async runBenchmark(
		caller: string,
		options: IpcBenchmarkRunOptions,
		cwd: string | null,
	): Promise<IpcBenchmarkRunResult> {
		if (!cwd) return modelNotStarted({ success: false, error: "No active workspace", code: "no_workspace" });
		if (this.#benchmarks.has(caller)) return benchmarkAlreadyRunning();
		const runner = new BenchmarkRunner();
		this.#benchmarks.set(caller, runner);
		try {
			const resolution = await this.#deps.benchmarkOmp();
			const launch = resolution.ok
				? { bin: resolution.runtime.bin, env: await this.#deps.benchmarkEnv(resolution.runtime.bin) }
				: resolution;
			// A disconnect can withdraw this reservation while either launch prerequisite is pending.
			if (this.#benchmarks.get(caller) !== runner)
				return modelNotStarted({ success: false, error: "Benchmark cancelled" });
			if ("error" in launch) return modelNotStarted({ success: false, error: launch.error });
			return await runner.run(launch.bin, cwd, options, launch.env);
		} finally {
			if (this.#benchmarks.get(caller) === runner) this.#benchmarks.delete(caller);
		}
	}

	async abortBenchmark(caller: string): Promise<boolean> {
		const runner = this.#benchmarks.get(caller);
		if (!runner) return false;
		if (runner.running) return runner.abort();
		this.#benchmarks.delete(caller);
		return true;
	}

	async runModelSetup(caller: string, request: ModelSetupRequest): Promise<IpcModelSetupRunResult> {
		const resolution = await this.#deps.benchmarkOmp();
		if (!resolution.ok) return modelNotStarted({ success: false, error: resolution.error });
		const runner = this.#modelSetups.get(caller) ?? new ModelSetupRunner();
		this.#modelSetups.set(caller, runner);
		try {
			return await runner.run(resolution.runtime.bin, request, await this.#deps.modelSetupEnv());
		} finally {
			if (!runner.running && this.#modelSetups.get(caller) === runner) this.#modelSetups.delete(caller);
		}
	}

	async modelSetupStatus(caller: string): Promise<ModelSetupStatus> {
		return this.#modelSetups.get(caller)?.status() ?? { running: false };
	}

	async abortModelSetup(caller: string): Promise<boolean> {
		const runner = this.#modelSetups.get(caller);
		if (!runner) return false;
		const aborted = runner.abort();
		if (!runner.running) this.#modelSetups.delete(caller);
		return aborted;
	}

	async modelSetupResearchPick(): Promise<ModelSetupResearchPick> {
		return { pick: parseResearchPick(this.#deps.modelSetupPick.read()) };
	}

	async setModelSetupResearchPick(pick: string | null): Promise<ModelSetupResearchPick> {
		if (pick !== null && parseResearchPick(pick) === null) {
			throw codedError("invalid_preference_key", "Invalid research model");
		}
		this.#deps.modelSetupPick.write(pick);
		return this.modelSetupResearchPick();
	}

	async accountRotation(): Promise<AccountRotationState> {
		const { read, evenSupported } = this.#deps.accountRotation;
		return { mode: parseAccountRotationPref(read()), evenSupported: await evenSupported() };
	}

	async setAccountRotation(mode: AccountRotationMode): Promise<AccountRotationState> {
		if (!isAccountRotationMode(mode)) throw codedError("invalid_preference_key", "Invalid account rotation");
		this.#deps.accountRotation.write(mode);
		return this.accountRotation();
	}

	async creditSpend(): Promise<CreditSpendState> {
		return { enabled: creditSpendEnabled(this.#deps.creditSpend.read()) };
	}

	async setCreditSpend(enabled: boolean): Promise<CreditSpendState> {
		if (typeof enabled !== "boolean") throw codedError("invalid_preference_key", "Invalid credit use preference");
		this.#deps.creditSpend.write(enabled);
		return this.creditSpend();
	}

	async localEngineDetect(): Promise<LocalEngineDetectState> {
		return { enabled: localEngineDetectEnabled(this.#deps.localEngines.read()) };
	}

	async setLocalEngineDetect(enabled: boolean): Promise<LocalEngineDetectState> {
		if (typeof enabled !== "boolean") {
			throw codedError("invalid_preference_key", "Invalid local engine detection preference");
		}
		await this.#deps.localEngines.set(enabled);
		return this.localEngineDetect();
	}

	async desktop(): Promise<HostDesktopState> {
		const { version, update, appearance } = this.#deps.desktop;
		const { themeName, language } = appearance();
		return {
			version: version(),
			update: update.status(),
			appearance: {
				themeName: typeof themeName === "string" ? themeName : null,
				language: typeof language === "string" ? language : null,
			},
		};
	}

	/**
	 * A paired device drives this computer's updater. Install restarts Momo
	 * here without a dialog nobody at the device could answer, so it refuses
	 * while anything runs (this computer's tabs or any device's) and when the
	 * update needs someone at this computer (the macOS manual DMG). The automatic
	 * install's countdown is the exception: its "Restart now" (`restart-now`) goes
	 * while work runs, as on this computer (the countdown restarts anyway, and
	 * the restart continues the work), and its "Later" (`postpone`) puts it off.
	 * Without a countdown `restart-now` is `install`.
	 */
	async desktopUpdate(action: HostUpdateAction): Promise<HostDesktopState> {
		const { update, busy } = this.#deps.desktop;
		if (action === "check") await update.check();
		else if (action === "download") await update.download();
		else if (action === "postpone") update.postpone();
		else if (action === "install" || action === "restart-now") {
			if (!update.restartable())
				throw codedError("update_not_ready", "No update is ready to install on this computer");
			const status = update.status();
			const notice = status.state === "downloaded" && status.restartAt !== undefined;
			if (!(action === "restart-now" && notice) && busy())
				throw codedError("host_busy", "Work is running on this computer");
			// Answer first: the restart closes the device's link.
			setTimeout(update.restart, INSTALL_DELAY_MS);
		} else throw codedError("invalid_preference_key", "Invalid update action");
		return this.desktop();
	}

	/** Work runs here (the core's `host-desktop:update` asks before a device's install restarts this computer). */
	desktopBusy(): boolean {
		return this.#deps.desktop.busy();
	}

	async ompUpdate(): Promise<OmpUpdateState> {
		return this.#deps.ompUpdater().state();
	}

	/**
	 * A paired device asks this computer to update its omp: the computer's own omp updater does it
	 * (helpers released and resumed, the setup supervisor, the tabs moved to the new omp, one run at a
	 * time with its scheduled one), in the background. The reply carries the state at that moment, which already
	 * shows the pass (the core runs the call before the state read); every change after it reaches the device as a
	 * pushed event (`LocalHostServices.ompUpdateChanged`).
	 */
	async startOmpUpdate(): Promise<OmpUpdateState> {
		const updater = this.#deps.ompUpdater();
		void updater.updateNow().catch(() => undefined);
		return updater.state();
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

	async bridgeHealth(): Promise<BridgeHealthReport> {
		return this.#deps.bridgeHealth();
	}

	cliTools(): Promise<CliToolsState> {
		return this.#deps.cliTools.state();
	}

	setToolsAutoUpdate(enabled: boolean): Promise<void> {
		return this.#deps.cliTools.setAutoUpdate(enabled);
	}

	runCliTools(action: CliToolAction, cli?: CliToolKind): Promise<CliToolsState> {
		return this.#deps.cliTools.run(action, cli);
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
	statsText: StatsText;
	/** The caller's tab on that host: its cwd roots a benchmark there. */
	tab?: { rtab: string; cwd: string };
}

/**
 * A paired host's machine services. The host validates every call and scopes
 * the benchmark to this device; a stats down-state is re-worded in this
 * computer's language.
 */
export class RemoteMachine implements MachineServices {
	readonly #options: RemoteMachineOptions;

	constructor(options: RemoteMachineOptions) {
		this.#options = options;
	}

	#request<T>(method: string, params: object, timeoutMs?: number): Promise<T> {
		return this.#options.request<T>(this.#options.device, method, params, timeoutMs);
	}

	listProviders(): Promise<CustomProvidersConfig> {
		return this.#request("host.models.list", {});
	}

	async upsertProvider(input: CustomProviderInput): Promise<void> {
		await this.#request("host.models.upsert", { input });
	}

	async deleteProvider(id: string): Promise<void> {
		await this.#request("host.models.delete", { id });
	}

	async setModelOverride(provider: string, modelId: string, override: ModelOverrideInput | null): Promise<void> {
		await this.#request("host.models.override", { provider, modelId, override });
	}

	async fetchStats(path: string, params?: Record<string, string>): Promise<unknown> {
		try {
			const reply = await this.#request<unknown>(
				"host.stats.fetch",
				params ? { path, params } : { path },
				HOST_STATS_TIMEOUT_MS,
			);
			return isStatsUnavailable(reply) ? statsUnavailable(reply.stopped === true, this.#options.statsText) : reply;
		} catch (err) {
			return failure(err);
		}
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

	async modelSetupResearchPick(): Promise<ModelSetupResearchPick> {
		return ModelSetupResearchPickSchema.parse(await this.#request<unknown>("host.modelSetup.pick.get", {}));
	}

	async setModelSetupResearchPick(pick: string | null): Promise<ModelSetupResearchPick> {
		return ModelSetupResearchPickSchema.parse(await this.#request<unknown>("host.modelSetup.pick.set", { pick }));
	}

	async accountRotation(): Promise<AccountRotationState> {
		return AccountRotationStateSchema.parse(await this.#request<unknown>("host.accountRotation.get", {}));
	}

	async setAccountRotation(mode: AccountRotationMode): Promise<AccountRotationState> {
		return AccountRotationStateSchema.parse(await this.#request<unknown>("host.accountRotation.set", { mode }));
	}

	async creditSpend(): Promise<CreditSpendState> {
		return CreditSpendStateSchema.parse(await this.#request<unknown>("host.creditSpend.get", {}));
	}

	async setCreditSpend(enabled: boolean): Promise<CreditSpendState> {
		return CreditSpendStateSchema.parse(await this.#request<unknown>("host.creditSpend.set", { enabled }));
	}

	async localEngineDetect(): Promise<LocalEngineDetectState> {
		return LocalEngineDetectStateSchema.parse(await this.#request<unknown>("host.localEngines.get", {}));
	}

	async setLocalEngineDetect(enabled: boolean): Promise<LocalEngineDetectState> {
		return LocalEngineDetectStateSchema.parse(await this.#request<unknown>("host.localEngines.set", { enabled }));
	}

	async desktop(): Promise<HostDesktopState> {
		return HostDesktopStateSchema.parse(await this.#request<unknown>("host.desktop.get", {}));
	}

	async desktopUpdate(action: HostUpdateAction): Promise<HostDesktopState> {
		// A check or download answers once the host's updater has; give it the link's slack on top.
		return HostDesktopStateSchema.parse(
			await this.#request<unknown>("host.desktop.update", { action }, DESKTOP_UPDATE_TIMEOUT_MS + LINK_SLACK_MS),
		);
	}

	async ompUpdate(): Promise<OmpUpdateState> {
		return OmpUpdateStateSchema.parse(await this.#request<unknown>("host.ompUpdate.get", {}));
	}

	async startOmpUpdate(): Promise<OmpUpdateState> {
		return OmpUpdateStateSchema.parse(await this.#request<unknown>("host.ompUpdate.now", {}));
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

	async bridgeHealth(): Promise<BridgeHealthReport> {
		return BridgeHealthReportSchema.parse(await this.#request<unknown>("host.bridgeHealth.get", {}));
	}

	async cliTools(): Promise<CliToolsState> {
		return CliToolsStateSchema.parse(await this.#request<unknown>("host.cliTools.get", {}));
	}

	async setToolsAutoUpdate(enabled: boolean): Promise<void> {
		await this.#request("host.cliTools.setAutoUpdate", { enabled });
	}

	async runCliTools(action: CliToolAction, cli?: CliToolKind): Promise<CliToolsState> {
		return CliToolsStateSchema.parse(
			await this.#request<unknown>("host.cliTools.run", cli === undefined ? { action } : { action, cli }),
		);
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
