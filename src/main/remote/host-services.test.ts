import { execFileSync } from "node:child_process";
import { EventEmitter } from "node:events";
import {
	existsSync,
	mkdirSync,
	mkdtempSync,
	readFileSync,
	realpathSync,
	rmSync,
	symlinkSync,
	writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { type AddressInfo, createServer as createNetServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve, sep } from "node:path";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { WebSocket, WebSocketServer } from "ws";
import { writeFixtureSettings } from "../../../e2e/fixture/account-seed";
import { fixtureOmp } from "../../../e2e/harness";
import { fixtureProviderOptions } from "../../../e2e/models-config-fixture";
import { BOT_HOME_OBSERVATION, BOT_HOME_PERSIST, BOT_METHOD } from "../../../resources/gui-bridge/modes/bots-contracts";
import type { PromptOriginEnv } from "../../../resources/gui-bridge/prompt-origin-contracts";
import {
	BOT_TEMPLATES,
	templateKickoff,
	templateSkills,
	templateSoul,
} from "../../renderer/components/bots/bot-templates";
import { sessionDisplayTitle, sessionHasContent } from "../../renderer/lib/session-title";
import type { AccountRotationMode, AccountRotationState } from "../../shared/account-rotation";
import {
	type AgentReviewItem,
	type AgentReviewResult,
	parseAgentMessage,
	wrapAgentMessage,
} from "../../shared/agent-control";
import type { BotHomeChat, SharedBots } from "../../shared/bots";
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import type {
	CustomProviderInput,
	CustomProvidersConfig,
	CustomProviderView,
	HostDesktopState,
	HostUpdateAction,
	IpcAgentBackendId,
	IpcBenchmarkRunOptions,
	IpcBenchmarkRunResult,
	IpcModelSetupRunResult,
	ModelOverrideInput,
	ResourceUsage,
	SessionInfo,
} from "../../shared/ipc-types";
import { HOST_DOWNLOAD_PART_BYTES, HOST_UPLOAD_PART_BYTES } from "../../shared/ipc-types";
import type { ModelSetupRequest, ModelSetupStatus } from "../../shared/model-setup";
import type { OmpUpdateState } from "../../shared/omp-update";
import { MAX_RPC_COMMAND_TIMEOUT_MS, timeoutForCommand } from "../../shared/rpc-client";
import {
	type AgentProgress,
	type AgentSessionEvent,
	MODEL_NOT_STARTED,
	modelNotStarted,
	type RpcCommand,
	type RpcResponse,
	type SidecarStatus,
	type SubagentFrame,
} from "../../shared/rpc-types";
import type { ScheduleCreated, ScheduleDraft, SchedulesRequest, SchedulesState } from "../../shared/schedules";
import { applySummaryChange, type SummaryDelta, type VersionedSummaries } from "../../shared/session-summary";
import { readSidebarPrefs } from "../../shared/sidebar-prefs";
import type { SidebarProjectsRequest, SidebarProjectsState } from "../../shared/sidebar-projects";
import { branchEvidence, branchFacts, landingFacts, type WorktreeRef } from "../agent-control/branches";
import type { MemoryPageCopy } from "../ai-memory/client";
import { serveMemoryStore } from "../ai-memory/memory-store-test-rig";
import { serveConclusionPull, serveConclusionPush, servePull, servePush } from "../ai-memory/sync";
import type { HostBots } from "../bots";
import { canonicalCwd } from "../canonical-cwd";
import { CorePort } from "../core/ports";
import { CoreError, core, stopCore } from "../core/process";
import { advanceCoreTimers, fakeCoreTimers, realCoreTimers } from "../core/test-clock";
import { deletedSessions, initDeletedSessions } from "../deleted-sessions";
import { SavedWorktreeStore, setSavedWorktreeStore } from "../disk/saved-worktrees";
import { gitSync, initRepo } from "../local/git/test-repos";
import type { MachineServices } from "../machine-services";
import { localDay } from "../omp-log-tail";
import { ompPackageRoot, resolveOmpAmong } from "../omp-runtime";
import { PrefsStore } from "../prefs-store";
import { RpcTimeoutError } from "../rpc-client";
import { ScheduleService } from "../schedules";
import { SessionSummaries, SUMMARY_DEBOUNCE_MS } from "../session-summaries";
import { SidebarProjects } from "../sidebar-projects";
import { SidecarManager } from "../sidecar";
import { type SidecarLike, VIEW_ENDED_EVENT } from "../sidecar-types";
import { StockHelper } from "../stock-helper";
import { testOmpAccount } from "../test-omp-account";
import { setTurnStopLog } from "../turn-stop-log";
import { UploadStore } from "../web/uploads";
import { FS_BINARY_REMOTE_MAX_BYTES } from "../workspace-fs";
import { withRemovalClaim } from "../worktree-removals";
import {
	AUTOPILOT_NOTICE_EVENT,
	decodeBinaryRead,
	type KeptTab,
	MAX_OPEN_TITLE_CHARS,
	MemoryConclusionPullReply,
	MemoryPullReply,
	MOBILE_WEB_LINK_EVENT,
	MODELS_CHANGED_EVENT,
	OMP_UPDATE_EVENT,
	PORT_TUNNEL_EVENT,
	PORT_TUNNEL_METHODS,
	PREVIEW_RELAY_EVENT,
	PREVIEW_RELAY_METHODS,
	PROJECTS_EVENT,
	SCHEDULES_EVENT,
	SESSIONS_DELETED_EVENT,
	SESSIONS_DELETED_METHOD,
	SIGN_IN_CALLBACK_METHOD,
	SUMMARIES_EVENT,
	type TabEventMessage,
	TabRunArg,
	TabStatusArg,
} from "./app-protocol";
import type { HostConnection } from "./host-server";
import {
	HOST_WAIT_NOTICE_MS,
	type HostNativeRestore,
	type HostServicesDeps,
	LocalHostServices,
	type SavedSessionTitle,
} from "./host-services";
import type { HostedTabView } from "./hosted-view";
import { ItemChallenge } from "./item-work";
import { KeptCalls } from "./kept-calls";
import { createLinkEventDecoder, createReadDecoder, type WireSubagentFrame } from "./link-events";
import { linkSlimFixture } from "./link-slim-fixture";
import { PeerQuota } from "./peer-quota";
import type { PeerInfo } from "./peers-store";
import { tabHolderOf } from "./protocol";
import { DevicesRig } from "./test-devices";
import { FrameTooLargeError } from "./wire";

/** A SidecarManager stand-in for the host side. */
class FakeHostSidecar extends EventEmitter {
	status: SidecarStatus = "asleep";
	pid?: number;
	processAlive = false;
	bridgeRequest?: SidecarLike["bridgeRequest"];
	disposed = false;
	started: Array<{ resume: string | undefined }> = [];
	reloads: Array<{ reload: boolean; reconnect: string[] }> = [];
	sideFrames: object[] = [];
	imageSyncs = 0;
	replyLanguageSyncs = 0;
	defaultBrowserSyncs = 0;
	userProfileSyncs = 0;
	nextPromptSyncs = 0;
	autoTitleSyncs = 0;
	judgeAssistSyncs = 0;
	accountRotationSyncs = 0;
	creditSpendSyncs = 0;
	/** A tab on another backend: its backend, resume handle and account, as SidecarManager reports them. */
	backend?: IpcAgentBackendId;
	resumeHandle?: unknown;
	accountId?: string;
	model?: string;
	subProvider?: string | null;
	/** Who shows the tab now (`setShown`), as SidecarManager counts them. */
	readonly shownBy = new Set<string>();
	setShown(viewer: string, shown: boolean): void {
		if (shown) this.shownBy.add(viewer);
		else this.shownBy.delete(viewer);
	}
	commands: RpcCommand[] = [];
	readonly rpcClient = {
		command: async (command: RpcCommand): Promise<RpcResponse> => {
			this.commands.push(command);
			return { type: "response", command: command.type, success: true };
		},
	};
	constructor(
		public cwd: string,
		readonly kind: "agent" | "chat",
	) {
		super();
	}
	held = false;
	get statusPayload() {
		return { status: this.status, cwd: this.cwd, ...(this.held ? { sessionHeld: true as const } : {}) };
	}
	start(): void {
		this.started.push({ resume: undefined });
		this.setStatus("starting");
	}
	restart(_cwd?: string, resume?: string): void {
		this.started.push({ resume });
		this.setStatus("starting");
	}
	async reloadExtensions(plan: { reload: boolean; reconnect: string[] }): Promise<void> {
		this.reloads.push(plan);
	}
	adoptCwd(cwd: string): boolean {
		this.cwd = cwd;
		return true;
	}
	sendSideChannel(frame: object): void {
		this.sideFrames.push(frame);
	}
	syncImageGeneration(): void {
		this.imageSyncs++;
	}
	syncReplyLanguage(): void {
		this.replyLanguageSyncs++;
	}
	syncDefaultBrowser(): void {
		this.defaultBrowserSyncs++;
	}
	syncUserProfile(): void {
		this.userProfileSyncs++;
	}
	syncNextPrompt(): void {
		this.nextPromptSyncs++;
	}
	syncAutoTitle(): void {
		this.autoTitleSyncs++;
	}
	syncJudgeAssist(): void {
		this.judgeAssistSyncs++;
	}
	syncAccountRotation(): void {
		this.accountRotationSyncs++;
	}
	syncCreditSpend(): void {
		this.creditSpendSyncs++;
	}
	dispose(): void {
		this.disposed = true;
	}
	readonly exited = Promise.withResolvers<void>();
	whenExited(): Promise<void> {
		return this.exited.promise;
	}
	setStatus(status: SidecarStatus): void {
		this.status = status;
		this.processAlive = status === "ready";
		this.emit("status", { status, cwd: this.cwd });
	}
}

class FakeConnection implements HostConnection {
	readonly events: Array<{ event: string; data: unknown }> = [];
	constructor(readonly peer: PeerInfo) {}
	emit(event: string, data: unknown): void {
		this.events.push({ event, data });
	}
	close(): void {}
	tabEvents(): TabEventMessage[] {
		return this.events.filter(entry => entry.event === "tab.event").map(entry => entry.data as TabEventMessage);
	}
}

function peer(deviceId: string): PeerInfo {
	return { deviceId, name: deviceId, staticPub: "pub", nodeId: `n-${deviceId}`, login: null, pairedAt: 0 };
}

/** The core's per-device limit over `peers` (a `remote-peers.json` of its own), and each device's usage today. */
function quotaOver(...peers: PeerInfo[]) {
	// Not under `workDir`: the core's writer may still be replacing the file when a case's folder goes.
	const userData = mkdtempSync(join(tmpdir(), "host-quota-"));
	const entries = peers.map(entry => ({ ...entry, staticPub: "A".repeat(43) }));
	writeFileSync(join(userData, "remote-peers.json"), JSON.stringify({ v: 1, peers: entries }));
	const quota = new PeerQuota("peers", userData, () => {});
	return { quota, stored: { get: (deviceId: string) => ({ usage: quota.view(deviceId)?.usage }) } };
}

let workDir: string;

beforeEach(() => {
	workDir = canonicalCwd(mkdtempSync(join(tmpdir(), "host-services-")));
});

afterEach(() => {
	vi.useRealTimers();
	rmSync(workDir, { recursive: true, force: true });
});

/** This machine's own pool, reduced to what the host consults: one local tab that may own session files. */
function fakeLocalTabs() {
	const tab = new FakeHostSidecar("/local", "agent");
	const owned = new Map<string, { tabId: string; winId: number }>();
	const closed: string[] = [];
	/** Session files a window tab here runs a turn in. */
	const running = new Set<string>();
	/** Session files whose window tab "Stop and delete" stopped. */
	const stopped: string[] = [];
	/** Views of a window's tab a device may get, by session file, and who asked. */
	const views = new Map<string, FakeHostSidecar>();
	const viewed: Array<{ origin: { deviceId: string; name: string }; hostName: string }> = [];
	/** Window tabs whose session or branch a device moved through a view. */
	const touched: string[] = [];
	/** Window tabs a device's own prompt reached through a view. */
	const prompted: string[] = [];
	/** The window tabs' moves in order: a device's command goes out (`begin`), is counted (`touched`), is answered (`end`). */
	const moveLog: string[] = [];
	/** Names a rename on disk gave a window tab's sleeping session (`noteSessionName`). */
	const named: Array<{ tabId: string; title: string }> = [];
	const localTabs: HostServicesDeps["localTabs"] = {
		sessionOwner: path => owned.get(path) ?? null,
		windowSessionFiles: () => new Set(owned.keys()),
		sessionOwnerIsLive: path => owned.has(path) && tab.processAlive,
		sessionRunning: path => running.has(path),
		commandForSession: (_path, command) => tab.rpcClient.command(command),
		closeSessionTab: async path => {
			if (running.has(path)) return false;
			const owner = owned.get(path);
			if (owner) closed.push(owner.tabId);
			owned.delete(path);
			return true;
		},
		noteSessionName: (tabId, title) => void named.push({ tabId, title }),
		allSidecars: () => [tab as unknown as SidecarLike],
		viewForDevice: (path, origin, hostName) => {
			const view = views.get(path);
			if (!view) return null;
			viewed.push({ origin, hostName });
			return view as unknown as HostedTabView;
		},
		// A window tab's turn on the file is stopped and ends at once.
		stopSession: async path => {
			if (running.delete(path)) stopped.push(path);
		},
		noteTouched: tabId => {
			touched.push(tabId);
			moveLog.push(`touched:${tabId}`);
		},
		notePrompted: tabId => void prompted.push(tabId),
		beginMove: tabId => {
			moveLog.push(`begin:${tabId}`);
			return () => void moveLog.push(`end:${tabId}`);
		},
	};
	return { tab, owned, closed, running, stopped, views, viewed, touched, prompted, moveLog, named, localTabs };
}

const DESKTOP: HostDesktopState = {
	version: "1.2.3",
	update: { state: "downloaded", version: "1.3.0", mode: "relaunch" },
	appearance: { themeName: "dark", language: "ko" },
};

const OMP_UPDATE_IDLE: OmpUpdateState = {
	enabled: true,
	scheduled: true,
	phase: "idle",
	installed: "18.8.7",
	latest: "18.9.0",
	checkedAt: 1,
	updatedTo: null,
	failure: null,
};

const SCHEDULES_EMPTY: SchedulesState = { paused: false, schedules: [], runs: [], nextRuns: {} };

/** This machine's models.yml, stats and bench, recording what the host asked of it. */
function fakeMachine() {
	return {
		listProviders: vi.fn(
			async (): Promise<CustomProvidersConfig> => ({ providers: [PROVIDER_VIEW], options: fixtureProviderOptions }),
		),
		upsertProvider: vi.fn(async (_input: CustomProviderInput) => {}),
		deleteProvider: vi.fn(async (_id: string) => {}),
		setModelOverride: vi.fn(async (_provider: string, _modelId: string, _override: ModelOverrideInput | null) => {}),
		fetchStats: vi.fn(async (path: string, params?: Record<string, string>): Promise<unknown> => ({ path, params })),
		runBenchmark: vi.fn(
			async (
				_caller: string,
				_options: IpcBenchmarkRunOptions,
				cwd: string | null,
			): Promise<IpcBenchmarkRunResult> => ({
				success: false,
				error: `ran in ${cwd}`,
			}),
		),
		abortBenchmark: vi.fn(async (_caller: string) => true),
		runModelSetup: vi.fn(
			async (_caller: string, _request: ModelSetupRequest): Promise<IpcModelSetupRunResult> =>
				modelNotStarted({ success: false, error: "not run" }),
		),
		modelSetupStatus: vi.fn(async (_caller: string): Promise<ModelSetupStatus> => ({ running: false })),
		abortModelSetup: vi.fn(async (_caller: string) => true),
		modelSetupResearchPick: vi.fn(async () => ({ pick: null as string | null })),
		setModelSetupResearchPick: vi.fn(async (pick: string | null) => ({ pick })),
		accountRotation: vi.fn(async (): Promise<AccountRotationState> => ({ mode: "quota", evenSupported: true })),
		setAccountRotation: vi.fn(
			async (mode: AccountRotationMode): Promise<AccountRotationState> => ({ mode, evenSupported: true }),
		),
		creditSpend: vi.fn(async () => ({ enabled: false })),
		setCreditSpend: vi.fn(async (enabled: boolean) => ({ enabled })),
		localEngineDetect: vi.fn(async () => ({ enabled: true })),
		setLocalEngineDetect: vi.fn(async (enabled: boolean) => ({ enabled })),
		desktop: vi.fn(async (): Promise<HostDesktopState> => DESKTOP),
		desktopUpdate: vi.fn(async (_action: HostUpdateAction): Promise<HostDesktopState> => DESKTOP),
		ompUpdate: vi.fn(async (): Promise<OmpUpdateState> => OMP_UPDATE_IDLE),
		startOmpUpdate: vi.fn(async (): Promise<OmpUpdateState> => ({ ...OMP_UPDATE_IDLE, phase: "checking" })),
		schedules: vi.fn(
			async (_request: SchedulesRequest, _origin?: string): Promise<SchedulesState> => SCHEDULES_EMPTY,
		),
		scheduleLog: vi.fn(async (runId: string) => `log of ${runId}`),
		createSchedule: vi.fn(
			async (_draft: ScheduleDraft, _origin?: string): Promise<ScheduleCreated> => ({
				id: "made-1",
				state: SCHEDULES_EMPTY,
			}),
		),
		sidebarProjects: vi.fn(
			async (_request: SidebarProjectsRequest): Promise<SidebarProjectsState> => ({
				projects: [],
				removed: [],
				worktrees: {},
			}),
		),
		bridgeHealth: vi.fn(async () => ({ results: [] })),
	} satisfies MachineServices;
}

const PROVIDER_VIEW: CustomProviderView = {
	id: "host-only",
	api: "openai-completions",
	baseUrl: "http://127.0.0.1:1234/v1",
	hasApiKey: false,
	models: [{ id: "m1" }],
	builtin: false,
};

it("routes Mac permission actions to this host and rejects unknown permissions", async () => {
	const macPermissions = { status: vi.fn(async () => null), request: vi.fn(async () => null) };
	const { services } = setup(60_000, { macPermissions });
	const conn = new FakeConnection(peer("device-x"));
	await services.call(conn.peer, "macPermissions.status", {}, conn);
	expect(macPermissions.status).toHaveBeenCalledOnce();
	await services.call(conn.peer, "macPermissions.request", { permission: "microphone", paneOnly: true }, conn);
	expect(macPermissions.request).toHaveBeenCalledWith("microphone", true);
	await expect(services.call(conn.peer, "macPermissions.request", { permission: "unknown" }, conn)).rejects.toThrow();
	expect(macPermissions.request).toHaveBeenCalledOnce();
});

it("closes a fresh hosted bot tab and tells only the device that holds it", async () => {
	const { services, sidecars } = setup();
	const conn = new FakeConnection(peer("peer"));
	await services.call(conn.peer, "tab.open", { rtab: "fresh", cwd: workDir, fresh: true }, conn);
	const [tab] = services.botDeletionTabs();
	if (!tab) throw new Error("The host did not register the fresh chat");
	expect(tab.slice(1)).toEqual([workDir, null]);
	const closing = services.closeUnwrittenBotTab(tab[0]);
	expect(sidecars[0]?.disposed).toBe(true);
	sidecars[0]?.exited.resolve();
	await closing;
	expect(services.botDeletionTabs()).toEqual([]);
	expect(
		conn.events.some(e => e.event === "tab.event" && (e.data as { name?: string }).name === "sessionDeleted"),
	).toBe(true);
});

function setup(graceMs = 60_000, extra: Partial<HostServicesDeps> = {}) {
	const sidecars: FakeHostSidecar[] = [];
	const origins: PromptOriginEnv[] = [];
	/** What each sidecar was made to continue (`createSidecar`'s `restore`), in order. */
	const restores: Array<HostNativeRestore | undefined> = [];
	/** The backend each tab was pinned to, when one was. */
	const backends: unknown[] = [];
	const machine = fakeMachine();
	const local = fakeLocalTabs();
	const deleteSession = vi.fn(async (_path: string) => {});
	const renameStoredSession = vi.fn(async (_path: string, _name: string) => {});
	const recordedCwd = vi.fn(async (_path: string): Promise<string | null> => null);
	const resumes: Array<Pick<HostNativeRestore, "backend" | "resumeHandle"> | undefined> = [];
	const titles: Array<SavedSessionTitle | undefined> = [];
	const services = new LocalHostServices({
		createSidecar: (cwd, kind, _fresh, origin, _tab, restore, sessionTitle, backend) => {
			const sidecar = new FakeHostSidecar(cwd, kind);
			if (restore) Object.assign(sidecar, { ...restore, cwd, kind });
			sidecars.push(sidecar);
			origins.push(origin);
			restores.push(restore);
			resumes.push(restore && { backend: restore.backend, resumeHandle: restore.resumeHandle });
			titles.push(sessionTitle);
			if (backend) backends.push(backend);
			return sidecar as unknown as SidecarLike;
		},
		hostName: () => "Host B",
		sessionIndex: {
			list: async () => [],
			relist: () => {},
			searchContent: async () => [],
			kindFor: async () => "chat",
			recordedCwd,
			deleteSession,
			moveSession: async (path: string) => path,
			sessionsDir: join(workDir, "sessions"),
			readMessages: async (path: string) => [{ role: "user", content: `read ${path}`, timestamp: 1 }] as never,
		},
		agentHidden: () => new Set(["/hidden/session.jsonl"]),
		renameStoredSession,
		defaultWorkspace: () => workDir,
		macPermissions: { status: async () => null, request: async () => null },
		launchProfiles: { launchProfile: () => ({}), updateLaunchProfile: () => ({}) },
		machine,
		localTabs: local.localTabs,
		trashItem: async () => {},
		graceMs,
		...extra,
	});
	return {
		services,
		sidecars,
		backends,
		origins,
		restores,
		resumes,
		titles,
		local,
		deleteSession,
		renameStoredSession,
		machine,
		recordedCwd,
	};
}

it("shares a started native host lane with a second peer and keeps its journal when stock is unavailable", async () => {
	const { SessionIndex } = await import("../session-index");
	const profile = join(workDir, "profile");
	mkdirSync(profile);
	const index = new SessionIndex(
		join(workDir, "stock"),
		workDir,
		null,
		undefined,
		undefined,
		{ root: join(profile, "bots"), file: join(profile, "bots.json") },
		profile,
	);
	vi.spyOn(index, "listKnown").mockResolvedValue(null);
	let deviceId = "B";
	const { services, sidecars } = setup(60_000, { ownerDevice: () => deviceId, sessionIndex: index });
	onTestFinished(() => services.disposeAll());
	const a = new FakeConnection(peer("A"));
	const c = new FakeConnection(peer("C"));
	const list = async () =>
		(await services.call(c.peer, "sessions.list", { scope: "global", versioned: true }, c)) as Awaited<
			ReturnType<typeof services.ownerSessions>
		>;
	const create = () => services.call(a.peer, "tab.open", { rtab: "stable-request", cwd: workDir, fresh: true }, a);
	await Promise.all([create(), create()]);
	expect(sidecars).toHaveLength(1);
	expect((await list()).sessions).toEqual([]);
	const backend = { kind: "direct_api", provider: "anthropic" } as const;
	const running = sidecars[0]!;
	Object.assign(running, { backend });
	running.emit("events", [{ type: "agent_start" }]);
	await vi.waitFor(async () => expect((await list()).sessions).toHaveLength(1), { timeout: 5000 });
	const live = (await list()).sessions[0]!;
	expect(live).toMatchObject({ ownerDeviceId: "B", heldOnHost: true, ownerStatus: "running" });
	expect((await list()).sources?.stock).toBe(false);
	services.disconnected(a.peer, a);
	expect((await services.ownerSessions()).sessions[0]?.sessionRef).toBe(live.sessionRef);
	const select = { rtab: "second", ownerDeviceId: "B", sessionRef: live.sessionRef };
	await expect(services.call(c.peer, "tab.open", select, c)).resolves.toMatchObject({ attached: true, viewing: true });
	expect(sidecars).toHaveLength(1);
	await expect(
		services.call(c.peer, "tab.open", { ...select, rtab: "wrong", ownerDeviceId: "C" }, c),
	).rejects.toThrow();
	const id = "0854b389-6c6a-461a-ba3c-0bd8dd7f58bc";
	const dir = join(profile, "agent-journals");
	mkdirSync(dir);
	const file = join(dir, `${id}.jsonl`);
	writeFileSync(
		file,
		`${[
			{ type: "header", version: 1, journalId: id, backend, cwd: workDir, createdAtMs: 1 },
			{
				type: "message",
				seq: 1,
				timestamp_ms: 1,
				message: { role: "user", content: "Synthetic headline\nPrivate fixture detail" },
			},
		]
			.map(v => JSON.stringify(v))
			.join("\n")}\n`,
	);
	running.emit("session", { sessionFile: `direct:${id}` });
	await vi.waitFor(
		async () => expect((await list()).sessions.map(row => row.path)).toEqual([`momo-journal:anthropic:${id}`]),
		{ timeout: 5000 },
	);
	expect((await list()).sessions[0]?.sessionRef).toBe(live.sessionRef);
	const transcript = await services.call(
		c.peer,
		"sessions.messages",
		{ sessionPath: `momo-journal:anthropic:${id}` },
		c,
	);
	expect(transcript).toMatchObject([{ role: "user" }]);
	expect(JSON.stringify(await list())).not.toContain("Private fixture detail");

	const { DevicesRig, until } = await import("./test-devices");
	const wire = new DevicesRig();
	try {
		const { a: viewer, b: owner } = await wire.pair({ services });
		deviceId = owner.devices.deviceId;
		services.sessionsChanged();
		await viewer.devices.connect("nSTUDIO");
		await until(viewer, s => s.hosts[0]?.state === "online");
		await vi.waitFor(async () => expect((await viewer.devices.hostSessions(deviceId)).sessions).toHaveLength(1), {
			timeout: 5000,
		});
		const visible = (await viewer.devices.hostSessions(deviceId)).sessions[0]!;
		expect(visible).toMatchObject({ ownerDeviceId: deviceId, heldOnHost: true });
		await expect(
			viewer.devices.request(deviceId, "tab.open", {
				rtab: "wire-view",
				ownerDeviceId: deviceId,
				sessionRef: visible.sessionRef,
			}),
		).resolves.toMatchObject({ attached: true, viewing: true });
		expect(sidecars).toHaveLength(1);
		await expect(
			viewer.devices.request(deviceId, "sessions.messages", { sessionPath: visible.path }),
		).resolves.toMatchObject([{ role: "user" }]);

		// Stock's first-message preview also names an untitled child and records its opener.
		const firstMessage = wrapAgentMessage("Synthetic stock headline", "Fixture", "parent");
		const stock: SessionInfo = {
			path: join(workDir, "stock.jsonl"),
			id: "stock",
			cwd: workDir,
			title: null,
			firstMessage,
			messageCount: 0,
			size: 1,
			created: "",
			modified: "",
			status: "complete",
		};
		vi.mocked(index.listKnown).mockResolvedValue([stock]);
		const stored = await viewer.devices.request(deviceId, "sessions.list", { scope: "global", forAgents: true });
		expect(stored).toMatchObject({
			ready: true,
			sessions: expect.arrayContaining([
				expect.objectContaining({ path: stock.path }),
				expect.objectContaining({ path: visible.path, title: "Synthetic headline" }),
			]),
		});
		expect(
			await viewer.devices.request(deviceId, "sessions.search", {
				scope: "local",
				cwd: workDir,
				query: "private detail",
				forAgents: true,
			}),
		).toEqual([{ path: visible.path, snippet: "Private fixture detail" }]);

		services.sessionsChanged();
		await vi.waitFor(
			async () => {
				for (const copy of [await services.ownerSessions(), await viewer.devices.hostSessions(deviceId)]) {
					const row = copy.sessions.find(entry => entry.id === stock.id);
					expect(row?.firstMessage).toBe(firstMessage);
					expect(sessionHasContent(row!)).toBe(true);
					expect(sessionDisplayTitle(row!, "Untitled")).toBe("Synthetic stock headline");
					expect(parseAgentMessage(row!.firstMessage)?.session).toBe("parent");
				}
			},
			{ timeout: 5000 },
		);
	} finally {
		await wire.dispose();
	}
}, 30_000);

function fakeBots() {
	return {
		peerItemReceipt: vi.fn<HostBots["peerItemReceipt"]>(),
		ownerGrantsPeerItem: vi.fn<HostBots["ownerGrantsPeerItem"]>(),
		created: vi.fn(),
		from: vi.fn(),
		share: vi.fn(),
		home: vi.fn(),
		remote: vi.fn(),
		roomPost: vi.fn(),
		candidate: vi.fn<HostBots["candidate"]>(),
		observe: vi.fn<HostBots["observe"]>(),
		receipt: vi.fn<HostBots["receipt"]>(),
		limited: vi.fn<HostBots["limited"]>(),
	};
}

describe("managed item receiver", () => {
	const effect = { item: "immutable-9", generation: 1, effectKey: "a".repeat(32) };
	const rtab = `item-${effect.effectKey}`;

	it("tells an allowed owner the backend a worker opened here would run on, and nothing to anyone else", async () => {
		const bots = fakeBots();
		bots.peerItemReceipt.mockImplementation(async () => true);
		const conn = new FakeConnection(peer("owner"));
		let allowed = false;
		let backend: { kind: "omp" } | { kind: "provider_cli"; provider: "claude_code" } | undefined = {
			kind: "provider_cli",
			provider: "claude_code",
		};
		const { services, sidecars } = setup(60_000, {
			bots: () => bots,
			allowsItemPeer: () => allowed,
			peerTabBackend: () => backend,
		});
		onTestFinished(() => services.disposeAll());
		const ask = () => services.call(conn.peer, "host.item.backend", {}, conn);
		await expect(ask()).rejects.toThrow();
		allowed = true;
		await expect(ask()).resolves.toEqual({ kind: "provider_cli", provider: "claude_code" });
		// No account enabled here: unknown, which the owner's check refuses.
		backend = undefined;
		await expect(ask()).resolves.toBeNull();
		expect(sidecars).toHaveLength(0);
	});

	it("accepts a managed worker only while it would start here on the backend the owner checked, and opens it on that one", async () => {
		const bots = fakeBots();
		bots.peerItemReceipt.mockImplementation(async (_peer, _tab, step) =>
			step.op === "read" ? { ...effect, session: null } : true,
		);
		const conn = new FakeConnection(peer("owner"));
		const omp = { kind: "omp" as const };
		const claude = { kind: "provider_cli" as const, provider: "claude_code" as const };
		let backend: typeof omp | typeof claude | undefined = claude;
		const { services, sidecars, backends } = setup(60_000, {
			bots: () => bots,
			allowsItemPeer: () => true,
			peerTabBackend: () => backend,
		});
		onTestFinished(() => services.disposeAll());
		const call = (method: string, input: unknown) => services.call(conn.peer, method, input, conn);
		const accepts = () => bots.peerItemReceipt.mock.calls.filter(([, , step]) => step.op === "accept").length;
		// Checked on omp; this computer's account moved to Claude Code: nothing accepted, no tab.
		await expect(call("host.item.accept", { effect, backend: omp })).resolves.toEqual({ backendChanged: true });
		expect(accepts()).toBe(0);
		// Unknown here (no account enabled) or unreadable: refused the same way.
		backend = undefined;
		await expect(call("host.item.accept", { effect, backend: omp })).resolves.toEqual({ backendChanged: true });
		backend = omp;
		await expect(call("host.item.accept", { effect, backend: { kind: "nonsense" } })).resolves.toEqual({
			backendChanged: true,
		});
		expect(accepts()).toBe(0);
		expect(sidecars).toHaveLength(0);
		// Back on omp: accepted. This computer's default moves to Claude Code before the open (the owner made its
		// reservation and worktree meanwhile): the worker opens once, on the omp it was checked and accepted on.
		await expect(call("host.item.accept", { effect, backend: omp })).resolves.toBe(true);
		expect(accepts()).toBe(1);
		backend = claude;
		await call("host.item.open", { rtab, cwd: workDir, backend: omp });
		expect(sidecars).toHaveLength(1);
		expect(backends).toEqual([omp]);
		// One that cannot be read is refused with no tab.
		await expect(
			call("host.item.open", { rtab: `item-${"b".repeat(32)}`, cwd: workDir, backend: { kind: "nonsense" } }),
		).rejects.toThrow("could not read the selected worker runtime");
		expect(sidecars).toHaveLength(1);
		// A re-open of the tab it already has is not refused when the account moves on later.
		backend = claude;
		await expect(call("host.item.open", { rtab, cwd: workDir, backend: omp })).resolves.toBeDefined();
		expect(sidecars).toHaveLength(1);
	});

	it("rejects unknown and revoked peers and never constructs a tab before a committed open", async () => {
		const bots = fakeBots();
		const conn = new FakeConnection(peer("owner"));
		let allowed = false;
		const { services, sidecars } = setup(60_000, { bots: () => bots, allowsItemPeer: () => allowed });
		onTestFinished(() => services.disposeAll());
		const call = (method: string, input: unknown) => services.call(conn.peer, method, input, conn);
		const open = () => call("host.item.open", { rtab, cwd: workDir });
		await expect(call("host.item.accept", { effect })).rejects.toThrow();
		expect(bots.peerItemReceipt).not.toHaveBeenCalled();
		allowed = true;
		bots.peerItemReceipt.mockImplementation(async (_peer, _tab, step) => {
			if (step.op === "read") return { ...effect, session: null };
			if (step.op === "open") throw new Error("disk full");
			return true;
		});
		await expect(call("host.item.accept", { effect })).resolves.toBe(true);
		await expect(call("tab.open", { rtab, cwd: workDir })).rejects.toThrow();
		await expect(open()).rejects.toThrow("disk full");
		expect(sidecars).toHaveLength(0);
		bots.peerItemReceipt.mockImplementation(async (_peer, _tab, step) => {
			if (step.op === "read") return { ...effect, session: null };
			allowed = false;
			return true;
		});
		await expect(open()).rejects.toThrow();
		expect(sidecars).toHaveLength(0);
	});

	it("reads a worker's artifact only for the item peer and passes the core's refusal code over the link", async () => {
		const bots = { ...fakeBots(), pairedArtifactExport: vi.fn<NonNullable<HostBots["pairedArtifactExport"]>>() };
		const conn = new FakeConnection(peer("owner"));
		const stranger = new FakeConnection(peer("stranger"));
		const { services } = setup(60_000, {
			bots: () => bots,
			allowsItemPeer: p => p.deviceId === conn.peer.deviceId,
		});
		onTestFinished(() => services.disposeAll());
		const read = (link: FakeConnection, params: unknown) =>
			services.call(link.peer, "host.item.artifact", params, link);
		const part = { ...effect, size: 4, sha256: "f".repeat(64), offset: 0, dataBase64: "ZG9uZQ==" };
		bots.pairedArtifactExport.mockResolvedValue(part);
		const params = { itemTab: rtab, path: "out/result.md", offset: 0, length: 1024 };
		await expect(read(conn, params)).resolves.toEqual(part);
		expect(bots.pairedArtifactExport).toHaveBeenCalledWith("owner", rtab, "out/result.md", 0, 1024);
		await expect(read(stranger, params)).rejects.toThrow();
		await expect(read(conn, { ...params, itemTab: "item-x" })).rejects.toThrow();
		await expect(read(conn, { ...params, length: 64 * 1024 * 1024 })).rejects.toThrow();
		expect(bots.pairedArtifactExport).toHaveBeenCalledTimes(1);
		bots.pairedArtifactExport.mockRejectedValue(new CoreError("artifact_denied", "access denied: a link on the way"));
		const refused = await read(conn, { ...params, path: "leak" }).catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("artifact_denied");
	});

	it("reads a shared artifact by the link's own device id and passes a revocation on", async () => {
		const bots = { ...fakeBots(), pairedArtifactRead: vi.fn<NonNullable<HostBots["pairedArtifactRead"]>>() };
		const conn = new FakeConnection(peer("reader"));
		const { services } = setup(60_000, { bots: () => bots });
		onTestFinished(() => services.disposeAll());
		const id = `art-${"b".repeat(32)}`;
		bots.pairedArtifactRead.mockResolvedValue({ artifact: { id }, dataBase64: "" });
		await services.call(conn.peer, "host.artifacts.read", { id, device: "someone-else" }, conn);
		expect(bots.pairedArtifactRead).toHaveBeenCalledWith("reader", id);
		await expect(services.call(conn.peer, "host.artifacts.read", { id: "../x" }, conn)).rejects.toThrow();
		bots.pairedArtifactRead.mockRejectedValue(new CoreError("artifact_revoked", "This artifact was revoked."));
		const refused = await services
			.call(conn.peer, "host.artifacts.read", { id }, conn)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("artifact_revoked");
	});

	it("requires the current connection, live receiver process and a mail-specific owner verdict", async () => {
		const bots = fakeBots();
		const conn = new FakeConnection(peer("owner"));
		const stranger = new FakeConnection(peer("stranger"));
		let allowed = true;
		const { services, sidecars } = setup(60_000, {
			bots: () => bots,
			allowsItemPeer: p => allowed && p.deviceId === conn.peer.deviceId,
		});
		onTestFinished(() => services.disposeAll());
		bots.peerItemReceipt.mockImplementation(async (_peer, _tab, step) =>
			step.op === "read" ? { ...effect, session: null } : true,
		);
		await services.call(conn.peer, "host.item.open", { rtab, cwd: workDir }, conn);
		await services.call(conn.peer, "host.item.start", { rtab }, conn);
		const worker = sidecars[0]!;
		worker.pid = 35;
		const session = join(workDir, "worker.jsonl");
		worker.emit("session", { sessionId: "worker", sessionFile: session });
		worker.setStatus("ready");
		const ask = {
			peer: "owner",
			tab: rtab,
			pid: worker.pid,
			check: { ...effect, session, mail: { key: "k", fingerprint: "a".repeat(64) } },
		};
		const request = () => ItemChallenge.parse(conn.events.findLast(e => e.event === "host.item.check")?.data).request;
		const verdict = (link: FakeConnection, mailKey: string | null) =>
			services.call(link.peer, "host.item.verdict", { request: request(), allowed: true, mailKey }, link);
		await expect(services.checkPeerItem({ ...ask, pid: 999 })).resolves.toBe(false);
		const wrong = services.checkPeerItem(ask);
		await expect(verdict(stranger, "k")).rejects.toThrow();
		await verdict(conn, null);
		await expect(wrong).resolves.toBe(false);
		const held = services.checkPeerItem(ask);
		await verdict(conn, "k");
		await expect(held).resolves.toBe(true);
		const cut = services.checkPeerItem(ask);
		services.disconnected(conn.peer, conn);
		await expect(cut).resolves.toBe(false);
		allowed = false;
		await expect(services.checkPeerItem(ask)).resolves.toBe(false);
		expect(
			worker.commands.filter(command => command.type === "prompt" || command.type === "agent_control_item_mail"),
		).toHaveLength(0);
	});

	it("hands the first prompt to the host process once, only after both durable boundaries", async () => {
		const bots = fakeBots();
		const conn = new FakeConnection(peer("owner"));
		const { services, sidecars } = setup(60_000, { bots: () => bots, allowsItemPeer: p => p === conn.peer });
		onTestFinished(() => services.disposeAll());
		const call = (method: string, params: unknown) => services.call(conn.peer, method, params, conn);
		const saved = join(workDir, "worker.jsonl");
		const order: string[] = [];
		let confirmed = false;
		bots.peerItemReceipt.mockImplementation(async (_peer, _tab, step) => {
			order.push(step.op);
			if (step.op === "read") return { ...effect, session: saved };
			if (step.op === "first") return !confirmed;
			if (step.op === "confirm") confirmed = true;
			return true;
		});
		await call("host.item.accept", { effect });
		await call("host.item.open", { rtab, cwd: workDir });
		await call("host.item.start", { rtab });
		const worker = sidecars[0]!;
		worker.pid = 71;
		worker.emit("session", { sessionId: "worker", sessionFile: saved });
		worker.setStatus("ready");
		const emit = conn.emit.bind(conn);
		vi.spyOn(conn, "emit").mockImplementation((name, data) => {
			emit(name, data);
			if (name === "host.item.check") {
				const { request } = ItemChallenge.parse(data);
				void call("host.item.verdict", { request, allowed: true, mailKey: null });
			}
		});
		await call("host.item.command", {
			rtab,
			command: { type: "agent_control_worker", from: "board", managed: true, itemTab: rtab },
		});
		const first = { rtab, command: { type: "prompt", message: "Synthetic item", itemFirst: rtab } };
		await call("host.item.command", first);
		await call("host.item.command", first);
		expect(order.filter(op => op !== "read")).toEqual(["accept", "open", "bind", "first", "confirm", "first"]);
		expect(worker.commands.filter(command => command.type === "prompt")).toHaveLength(1);
	});
});

describe("paired item reads", () => {
	const feed = { protocol: 2, action: "itemsFeed" };
	const method = "host.bots.itemsV2";
	const event = "host.bots.itemsV2Changed";
	const seed = { protocol: 2, kind: "seed", version: "epoch.1", counts: {}, bots: [], open: [] };

	it("notifies only connections with successful feeds; rejects nested routing and commands", async () => {
		const itemsV2 = vi.fn().mockResolvedValue(seed);
		const bots = { ...fakeBots(), itemsV2 };
		const { services } = setup(60_000, { bots: () => bots });
		const x = new FakeConnection(peer("x"));
		const old = new FakeConnection(peer("old"));
		await services.call(old.peer, "host.bots.list", {}, old);
		for (const invalid of [{ ...feed, device: "other" }, { ...feed, action: "create" }, { action: "itemsFeed" }])
			await expect(services.call(x.peer, method, invalid, x)).rejects.toThrow();
		expect(itemsV2).not.toHaveBeenCalled();
		itemsV2.mockResolvedValueOnce({ malformed: true });
		await expect(services.call(x.peer, method, feed, x)).rejects.toThrow();
		services.itemsV2Changed();
		expect(x.events.filter(e => e.event === event)).toHaveLength(0);
		expect(await services.call(x.peer, method, feed, x)).toEqual(seed);
		services.itemsV2Changed();
		services.disconnected(x.peer, x);
		services.itemsV2Changed();
		expect(x.events.filter(e => e.event === event)).toEqual([{ event, data: { protocol: 2 } }]);
		expect(old.events.filter(e => e.event === event)).toHaveLength(0);
	});

	it("keeps old delta bodies off v2-only links, but a link that asks for both gets both", async () => {
		const bots = { ...fakeBots(), itemsV2: async () => seed };
		const { services } = setup(60_000, { bots: () => bots });
		const modern = new FakeConnection(peer("modern"));
		const mixed = new FakeConnection(peer("mixed"));
		const old = new FakeConnection(peer("old"));
		const unnegotiated = new FakeConnection(peer("unnegotiated"));
		await services.call(unnegotiated.peer, "host.bots.home", { name: "Ada" }, unnegotiated);
		await services.call(mixed.peer, "host.bots.list", {}, mixed);
		await services.call(old.peer, "host.bots.list", {}, old);
		for (const conn of [modern, mixed]) await services.call(conn.peer, method, feed, conn);
		services.botsChanged({
			base: "e.1",
			version: "e.2",
			set: { bots: [], items: [] },
			remove: { bots: [], items: [] },
		});
		services.itemsV2Changed();
		for (const [conn, expected] of [
			[old, ["host.bots.changed"]],
			[modern, [event]],
			[mixed, ["host.bots.changed", event]],
			[unnegotiated, []],
		] as const)
			expect(conn.events.map(e => e.event).filter(name => name.startsWith("host.bots."))).toEqual(expected);
	});

	it("installs legacy demand before the first list, keeps mixed demand, and releases the last reader", async () => {
		const bots = { ...fakeBots(), itemsV2: async () => seed };
		const { services } = setup(60_000, { bots: () => bots });
		const installed = Promise.withResolvers<void>();
		const changes: boolean[] = [];
		services.onLegacyBotsAudience(active => {
			changes.push(active);
			if (active) return installed.promise;
		});
		const a = new FakeConnection(peer("a"));
		const b = new FakeConnection(peer("b"));
		const list = services.call(a.peer, "host.bots.list", {}, a);
		await vi.waitFor(() => expect(changes).toEqual([false, true]));
		expect(bots.share).not.toHaveBeenCalled();
		installed.resolve();
		await list;
		await services.call(a.peer, method, feed, a);
		await services.call(b.peer, "host.bots.list", {}, b);
		services.disconnected(b.peer, b);
		expect(changes).toEqual([false, true]);
		await services.call(a.peer, "host.bots.unlist", {}, a);
		expect(changes).toEqual([false, true, false]);
	});

	it("rejects nested routing; a compact answer and a v1 answer use the same peer quota", async () => {
		const itemsChange = vi.fn().mockResolvedValue({});
		const bots = { ...fakeBots(), itemsChange };
		const { services } = setup(60_000, { bots: () => bots });
		const x = new FakeConnection(peer("device-x"));
		const { quota } = quotaOver({ ...x.peer, limits: { requestsPerDay: 1 } });
		services.attachQuota(quota);
		const change = (request: object) => services.call(x.peer, "host.bots.itemsChange", request, x);
		const answer = { action: "item", id: "i", requestId: "r", answer: { text: "go", question: 1 } };
		await expect(change({ ...answer, device: "elsewhere" })).rejects.toThrow();
		await expect(change({ action: "update", id: "b", reach: ["all"] })).rejects.toThrow();
		expect(itemsChange).not.toHaveBeenCalled();
		expect(await change(answer)).toEqual({});
		const old = services.call(x.peer, "host.bots.command", { request: { ...answer, requestId: "r2" } }, x);
		expect(ipcErrorCode(await old.catch(error => error))).toBe("remote_limit_reached");
		expect(bots.from).not.toHaveBeenCalled();
		expect(await change({ action: "item", id: "i", comment: "note" })).toEqual({});
	});

	it("coalesces changes during the first feed without emitting before success", async () => {
		const pending = Promise.withResolvers<unknown>();
		const bots = { ...fakeBots(), itemsV2: () => pending.promise };
		const { services } = setup(60_000, { bots: () => bots });
		const x = new FakeConnection(peer("x"));
		const reply = services.call(x.peer, method, feed, x);
		services.itemsV2Changed();
		services.itemsV2Changed();
		expect(x.events.filter(e => e.event === event)).toHaveLength(0);
		pending.resolve(seed);
		await reply;
		expect(x.events.filter(e => e.event === event)).toEqual([{ event, data: { protocol: 2 } }]);
	});

	it("a feed finishing after disconnect cannot subscribe the old connection", async () => {
		const pending = Promise.withResolvers<unknown>();
		const bots = { ...fakeBots(), itemsV2: () => pending.promise };
		const { services } = setup(60_000, { bots: () => bots });
		const x = new FakeConnection(peer("x"));
		const reply = services.call(x.peer, method, feed, x);
		services.disconnected(x.peer, x);
		pending.resolve(seed);
		await reply;
		services.itemsV2Changed();
		expect(x.events.filter(e => e.event === event)).toHaveLength(0);
	});
});

describe("peer bot homes", () => {
	it("creates a template bot over loopback, journals its kickoff and reopens the same host Home", async () => {
		const rig = new DevicesRig();
		const registry = join(workDir, "bots.json");
		const accountId = await testOmpAccount();
		await writeFixtureSettings(workDir, { MOMO_TEST_SESSION_FILES: "1" });
		const bin = await fixtureOmp(workDir);
		const omp = await resolveOmpAmong([bin], process.env.PATH ?? "");
		const root = ompPackageRoot(bin);
		if (!omp?.ok || !root) throw new Error("Could not resolve the fixture omp");
		const bridgeDir = resolve("resources/gui-bridge");
		const stock = new StockHelper(bridgeDir, {
			launch: async worker => ({
				bin: "bun",
				args: [join(bridgeDir, "stock-helper", "host.ts"), worker],
				env: { ...process.env, OMP_PACKAGE_ROOT: root, PI_CODING_AGENT_DIR: workDir },
			}),
		});
		const schedules = new ScheduleService({
			file: join(workDir, "schedules.json"),
			logDir: join(workDir, "logs"),
			launch: vi.fn(),
			onState: vi.fn(),
		});
		const port = new CorePort({
			"bots.stockHomes": ({ cwd }) => stock.request("sessions.botHome", { cwd, list: true }),
			"bots.createHome": ({ cwd }) => stock.request("sessions.botHome", { cwd }),
		});
		const call = async <T>(method: string, args: object = {}) =>
			(await core().call<T>("agentControl.call", { port: port.id, method, args })).result;
		const bots: HostBots = {
			...fakeBots(),
			from: (request, device, deviceName, createKey) => call("botsFrom", { request, device, deviceName, createKey }),
			created: (device, createKey) => call("botPeerCreated", { device, createKey }),
			candidate: home => call("botPeerCandidate", home),
			observe: home => call("botPeerObserve", home),
			receipt: mail => call("botPeerReceipt", mail),
			share: () => call("botsShare"),
		};
		let lane: SidecarManager | undefined;
		const { services } = setup(60_000, {
			bots: () => bots,
			createSidecar: (cwd, kind, fresh) => {
				lane = new SidecarManager({
					cwd,
					kind,
					fresh,
					accountId,
					omp: async () => omp,
					bridgeDir,
					controlEnv: () => ({ MOMO_CONTROL_DIR: join(workDir, "control") }),
					shellEnv: async () => ({ PI_CODING_AGENT_DIR: workDir }),
				});
				return lane;
			},
		});
		try {
			await schedules.start();
			await core().call("agentControl.open", {
				port: port.id,
				state: {},
				files: { bots: registry, botsRoot: join(workDir, "bots") },
			});
			const { a, hostId } = await rig.connected({ services });
			const command = <T>(request: object) => a.devices.request<T>(hostId, "host.bots.command", { request });
			const template = BOT_TEMPLATES.find(t => t.id === "dependency-updates")!;
			const name = "Studio courier";
			const made = await command<SharedBots>({
				action: "create",
				name,
				soul: templateSoul(template, name, template.does),
				skills: templateSkills(template),
				routines: template.routines,
				kickoff: templateKickoff(template),
			});
			const [bot] = made.state.bots;
			expect(bot).toMatchObject({ name, home: null, peerPending: "home" });
			const openHome = () => command<BotHomeChat>({ action: "homeChat", id: bot.id });
			const { path, cwd } = await openHome();
			expect(JSON.parse(readFileSync(registry, "utf8"))).toMatchObject([{ id: bot.id, home: path }]);
			const tab = a.devices.createSidecar(hostId, "home", cwd, "agent", false);
			tab.restart(undefined, path);
			await expect
				.poll(async () => (await bots.share()).state.bots[0], { timeout: 10_000 })
				.toSatisfy(row => row?.home === path && row.peerPending === undefined);
			await expect(openHome()).resolves.toMatchObject({ cwd, path });
			expect(JSON.parse(readFileSync(registry, "utf8"))).toMatchObject([
				{ id: bot.id, home: path, sessions: [path] },
			]);
			const entries = readFileSync(path, "utf8")
				.trim()
				.split("\n")
				.map(line => JSON.parse(line));
			expect(
				entries.filter(
					e => e.message?.customType === "momo.mail" && e.message.details?.id?.startsWith("peer-kickoff-"),
				),
			).toHaveLength(1);
		} finally {
			services.disposeAll();
			await lane?.whenExited();
			await rig.dispose();
			await schedules.dispose();
			await stock.stop();
			await core().call("agentControl.close", { port: port.id });
			port.close();
		}
	}, 20_000);

	async function fixture() {
		const bots = fakeBots();
		const { services, sidecars } = setup(60_000, { bots: () => bots });
		onTestFinished(() => services.disposeAll());
		const conn = new FakeConnection(peer("creator"));
		const open = (link: FakeConnection) =>
			services.call(link.peer, "tab.open", { rtab: "home", cwd: workDir, fresh: true }, link);
		await open(conn);
		const sidecar = sidecars[0]!;
		const identity = {
			cwd: workDir,
			sessionId: "host-session",
			sessionPath: join(workDir, "sessions", "home.jsonl"),
		};
		const home = { device: conn.peer.deviceId, ...identity };
		const context = {
			bot: { id: "bot", name: "Bot", folder: workDir, paused: false, firstRun: true },
			items: [],
			needsYou: [],
			live: [],
		};
		const mail = { id: "peer-kickoff-bot", text: "Begin", content: "Canonical kickoff" };
		const journal: string[] = [];
		let queued = false;
		const bridge = vi.fn<NonNullable<SidecarLike["bridgeRequest"]>>(async (method, params) => {
			if (method === BOT_HOME_OBSERVATION)
				return params ? { ...identity, journaled: journal.includes(mail.id), queued } : identity;
			if (method === BOT_HOME_PERSIST || method === BOT_METHOD) return {};
			throw new Error(`Unexpected bridge call: ${method}`);
		});
		sidecar.bridgeRequest = bridge;
		bots.candidate.mockResolvedValue(true);
		bots.observe.mockResolvedValue({ context, mail });
		bots.receipt.mockImplementation(async () => {
			bots.observe.mockResolvedValue({ context, mail: null });
			return true;
		});
		return {
			services,
			conn,
			open,
			sidecar,
			sidecars,
			bridge,
			bots,
			home,
			identity,
			context,
			mail,
			journal,
			queue: (value: boolean) => {
				queued = value;
			},
		};
	}

	it("uses the live host manager, not a device's adopted folder or session claim, and persists a blank home without a turn", async () => {
		const f = await fixture();
		const claimed = join(workDir, "peer-claimed");
		await f.services.call(f.conn.peer, "tab.adoptCwd", { rtab: "home", cwd: claimed }, f.conn);
		f.sidecar.emit("session", { sessionId: "peer", sessionFile: join(claimed, "other.jsonl") });
		f.bots.candidate.mockResolvedValueOnce(false);
		f.bots.observe.mockResolvedValue({ context: f.context, mail: null });
		f.sidecar.setStatus("ready");
		await vi.waitFor(() => expect(f.bots.candidate).toHaveBeenCalledWith(f.home));
		expect(f.bridge.mock.calls.map(([method]) => method)).not.toContain(BOT_HOME_PERSIST);
		expect(f.bots.observe).not.toHaveBeenCalled();
		f.services.observeBotHomes();
		await vi.waitFor(() =>
			expect(f.bridge).toHaveBeenCalledWith(
				BOT_METHOD,
				{ ...f.context, expectedHome: f.identity },
				expect.any(Number),
			),
		);
		expect(f.bridge).toHaveBeenCalledWith(BOT_HOME_PERSIST, f.identity, expect.any(Number));
		expect(f.bots.observe).toHaveBeenCalledExactlyOnceWith(f.home);
		expect(f.sidecar.commands).toEqual([]);
	});

	it("lets the first eligible session finish persisting; a competing tab in its folder never gets bot context", async () => {
		const f = await fixture();
		const pin = Promise.withResolvers<boolean>();
		f.bots.candidate.mockReturnValueOnce(pin.promise).mockResolvedValue(false);
		f.bots.observe.mockResolvedValue({ context: f.context, mail: null });
		f.sidecar.setStatus("ready");
		await vi.waitFor(() => expect(f.bots.candidate).toHaveBeenCalledWith(f.home));
		await f.services.call(f.conn.peer, "tab.open", { rtab: "second", cwd: workDir, fresh: true }, f.conn);
		const other = f.sidecars[1]!;
		const second = { ...f.identity, sessionId: "second", sessionPath: join(workDir, "sessions", "second.jsonl") };
		const inspect = vi.fn<NonNullable<SidecarLike["bridgeRequest"]>>(async () => second);
		other.bridgeRequest = inspect;
		other.setStatus("ready");
		await vi.waitFor(() => expect(inspect).toHaveBeenCalled());
		pin.resolve(true);
		await vi.waitFor(() => expect(f.bots.observe).toHaveBeenCalledWith(f.home));
		await vi.waitFor(() => expect(f.bots.candidate).toHaveBeenCalledWith({ ...second, device: f.home.device }));
		expect(inspect.mock.calls.every(args => args[0] === BOT_HOME_OBSERVATION)).toBe(true);
		expect(f.bots.observe).toHaveBeenCalledOnce();
	});

	it("redelivers a lost kickoff queue under its original charge and acknowledges one journal entry", async () => {
		const f = await fixture();
		const { quota } = quotaOver({ ...f.conn.peer, limits: { requestsPerDay: 1 } });
		f.services.attachQuota(quota);
		const attempts: string[] = [];
		const reservations: number[] = [];
		vi.spyOn(f.sidecar.rpcClient, "command").mockImplementation(async command => {
			if (command.type !== "agent_control_mail") throw new Error(command.type);
			reservations.push(quota.view(f.home.device)!.usage.requests);
			attempts.push(String(command.details.id));
			if (attempts.length === 1) f.queue(true);
			else {
				f.journal.push(String(command.details.id));
				throw new Error("answer lost after journaling");
			}
			return { type: "response", command: command.type, success: true };
		});
		f.sidecar.setStatus("ready");
		await vi.waitFor(() => expect(attempts).toEqual([f.mail.id]));
		f.services.disconnected(f.conn.peer, f.conn);
		const back = new FakeConnection(f.conn.peer);
		f.bridge.mockClear();
		await f.open(back);
		await vi.waitFor(() =>
			expect(f.bridge).toHaveBeenCalledWith(BOT_HOME_OBSERVATION, { id: f.mail.id }, expect.any(Number)),
		);
		expect(f.bots.receipt).not.toHaveBeenCalled();
		expect(attempts).toEqual([f.mail.id]);
		f.queue(false); // stock lost its unjournaled queue when its process ended
		f.sidecar.setStatus("starting");
		f.sidecar.setStatus("ready");
		await vi.waitFor(() => expect(f.journal).toEqual([f.mail.id]));
		f.services.disconnected(back.peer, back);
		await f.open(new FakeConnection(f.conn.peer));
		await vi.waitFor(() =>
			expect(f.bots.receipt).toHaveBeenCalledExactlyOnceWith({ ...f.home, id: f.mail.id, journaled: true }),
		);
		expect(f.journal).toEqual([f.mail.id]);
		expect(attempts).toEqual([f.mail.id, f.mail.id]);
		expect(reservations).toEqual([1, 1]);
		expect(quota.view(f.home.device)?.usage.requests).toBe(1);
	});

	it("keeps a refused kickoff pending, then delivers through quota after the daily reset", async () => {
		await fakeCoreTimers(["Date", "setTimeout", "clearTimeout"]);
		try {
			const f = await fixture();
			const { quota } = quotaOver({ ...f.conn.peer, limits: { requestsPerDay: 1 } });
			f.services.attachQuota(quota);
			expect(quota.reserve(f.home.device, 1, "create").ok).toBe(true);
			vi.spyOn(f.sidecar.rpcClient, "command").mockImplementation(async command => {
				if (command.type !== "agent_control_mail") throw new Error(command.type);
				f.journal.push(String(command.details.id));
				return { type: "response", command: command.type, success: true };
			});
			f.sidecar.setStatus("ready");
			await advanceCoreTimers(1);
			expect(f.bots.limited).toHaveBeenCalledWith({ ...f.home, id: f.mail.id });
			expect(f.bots.receipt).not.toHaveBeenCalled();
			expect(f.journal).toEqual([]);
			const now = new Date();
			await advanceCoreTimers(
				new Date(now.getFullYear(), now.getMonth(), now.getDate() + 1).getTime() - now.getTime() + 300,
			);
			expect(f.journal).toEqual([f.mail.id]);
			expect(quota.view(f.home.device)?.usage.requests).toBe(1);
			expect(f.bots.receipt).toHaveBeenCalledExactlyOnceWith({ ...f.home, id: f.mail.id, journaled: true });
		} finally {
			await realCoreTimers();
		}
	});
});

describe("delete during a pending open", () => {
	it("refuses the tombstoned saved session after its workspace lookup resumes", async () => {
		const { services, sidecars, recordedCwd, deleteSession } = setup();
		const sessionPath = join(workDir, "pending-delete.jsonl");
		writeFileSync(sessionPath, "");
		deleteSession.mockImplementation(async path => {
			rmSync(path);
		});
		const lookup = Promise.withResolvers<string | null>();
		const entered = Promise.withResolvers<void>();
		recordedCwd.mockImplementation(async () => {
			entered.resolve();
			return lookup.promise;
		});
		const first = new FakeConnection(peer("device-pending"));
		const opening = services
			.call(first.peer, "tab.open", { rtab: "pending", cwd: workDir, kind: "agent", sessionPath }, first)
			.catch((error: unknown) => error);
		await entered.promise;
		await services.call(first.peer, "sessions.delete", { sessionPath }, first);
		expect(existsSync(sessionPath)).toBe(false);
		lookup.resolve(workDir);
		expect(ipcErrorCode(await opening)).toBe("session_deleted");
		expect(sidecars).toEqual([]);
		expect(services.viewSession(sessionPath)).toBeNull();
		expect(services.resumeFacts()).toEqual([]);
		services.disconnected(first.peer, first);
		const reconnected = new FakeConnection(first.peer);
		expect(await services.call(first.peer, SESSIONS_DELETED_METHOD, { paths: [sessionPath] }, reconnected)).toEqual({
			paths: [sessionPath],
		});
		const reopen = await services
			.call(first.peer, "tab.open", { rtab: "reopened", cwd: workDir, kind: "agent", sessionPath }, reconnected)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(reopen)).toBe("session_deleted");
		expect(sidecars).toEqual([]);
	});

	it("refuses an open during storage deletion without tombstoning a session whose delete fails", async () => {
		const { services, sidecars, deleteSession } = setup();
		const sessionPath = join(workDir, "pending-failed-delete.jsonl");
		const storage = Promise.withResolvers<void>();
		const entered = Promise.withResolvers<void>();
		deleteSession.mockImplementation(async () => {
			entered.resolve();
			return storage.promise;
		});
		const first = new FakeConnection(peer("device-delete-failed"));
		const deleting = services
			.call(first.peer, "sessions.delete", { sessionPath }, first)
			.catch((error: unknown) => error);
		await entered.promise;
		const reconnected = new FakeConnection(first.peer);
		const opening = await services
			.call(first.peer, "tab.open", { rtab: "held", cwd: workDir, kind: "agent", sessionPath }, reconnected)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(opening)).toBe("session_running");
		expect(sidecars).toEqual([]);
		expect(await services.call(first.peer, SESSIONS_DELETED_METHOD, { paths: [sessionPath] }, reconnected)).toEqual({
			paths: [],
		});
		storage.reject(new Error("fixture storage failure"));
		expect(await deleting).toMatchObject({ message: "fixture storage failure" });
		expect(
			await services.call(
				first.peer,
				"tab.open",
				{ rtab: "retry", cwd: workDir, kind: "agent", sessionPath },
				reconnected,
			),
		).toMatchObject({ attached: false });
		expect(sidecars).toHaveLength(1);
		expect(deletedSessions().has(sessionPath)).toBe(false);
	});
});

describe("LocalHostServices", () => {
	it("scopes rtabs per peer: one device can never reach another device's tab", async () => {
		const { services, sidecars, origins } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));

		const opened = await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		expect(opened).toEqual({ cwd: workDir, kind: "agent", attached: false });
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		// The tab's omp journals its prompts as X's (A85).
		expect(origins).toEqual([{ deviceId: "device-x", name: x.peer.name, hostName: "Host B" }]);

		// Y knows X's rtab but every lookup is scoped to the caller.
		for (const [method, params] of [
			["tab.start", { rtab: "t1" }],
			["tab.command", { rtab: "t1", command: { type: "get_state" } }],
			["tab.sideChannel", { rtab: "t1", frame: { type: "x" } }],
			["tab.close", { rtab: "t1" }],
		] as const) {
			const result = await services.call(y.peer, method, params, y).catch((error: unknown) => error);
			if (method === "tab.close") expect(result).toBeNull();
			else expect(ipcErrorCode(result)).toBe("unknown_tab");
		}
		expect(sidecars[0]?.disposed).toBe(false);
		expect(sidecars[0]?.commands).toEqual([]);

		// Y's own "t1" is a different tab with its own sidecar.
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		expect(sidecars).toHaveLength(2);
		sidecars[0]?.setStatus("ready");
		expect(x.tabEvents().map(event => event.arg)).toContainEqual(expect.objectContaining({ status: "ready" }));
		// Y hears only of its own tab.
		expect(y.tabEvents()).toEqual([
			{ rtab: "t1", name: "signIn", arg: { active: [] } },
			{ rtab: "t1", name: "awaitingConnection", arg: false },
			{ rtab: "t1", name: "scheduledRetry", arg: null },
		]);
	});

	it("refuses a paired computer's approval of this computer's plugin panels and editors", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const command = { type: "plugin_ui_consent", plugin: "demo", contribution: "csvx", decision: "approve" };
		const refused = await services
			.call(x.peer, "tab.command", { rtab: "t1", command }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("remote_blocked");
		expect(sidecars[0]?.commands).toEqual([]);
	});

	it("refuses a paired computer's prompt-suggestion switch and shown state, which follow this computer only", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		for (const command of [
			{ type: "next_prompt_set", suggestions: true, inline: true },
			{ type: "next_prompt_shown", shown: true },
		]) {
			const refused = await services
				.call(x.peer, "tab.command", { rtab: "t1", command }, x)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(refused)).toBe("remote_blocked");
		}
		expect(sidecars[0]?.commands).toEqual([]);
		// A device still says whether it shows the tab.
		await services.call(x.peer, "tab.shown", { rtab: "t1", shown: false }, x);
		expect(sidecars[0]?.shownBy.size).toBe(0);
	});

	it("takes only a device's answers through the side channel, never a command of this computer's own", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		// The side channel reaches the tab's omp or lane as is: a suggestion switch, a viewer or a prompt sent there
		// would set this computer's suggestions or start a model request past `tab.command`'s checks.
		for (const frame of [
			{ type: "next_prompt_set", suggestions: true, inline: true },
			{ type: "next_prompt_shown", shown: true },
			{ type: "refresh_next_prompt" },
			{ type: "prompt", message: "hi" },
			{ id: "no-type" },
		]) {
			const refused = await services
				.call(x.peer, "tab.sideChannel", { rtab: "t1", frame }, x)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(refused)).toBe("remote_blocked");
		}
		expect(sidecars[0]?.sideFrames).toEqual([]);
		expect(sidecars[0]?.commands).toEqual([]);
		// Its answers still go.
		for (const frame of [
			{ type: "extension_ui_response", id: "ask-1", cancelled: true },
			{ type: "host_tool_result", id: "ht-1" },
			{ type: "host_uri_result", id: "hu-1", isError: true },
		])
			await services.call(x.peer, "tab.sideChannel", { rtab: "t1", frame }, x);
		expect(sidecars[0]?.sideFrames.map(frame => (frame as { type: string }).type)).toEqual([
			"extension_ui_response",
			"host_tool_result",
			"host_uri_result",
		]);
	});

	it("never reopens a session deleted on this computer for a device whose layout still names it", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		initDeletedSessions(null);
		deletedSessions().add(join(workDir, "gone.jsonl"));
		const refused = await services
			.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: join(workDir, "gone.jsonl") }, x)
			.catch((error: unknown) => error);
		initDeletedSessions(null);
		expect(ipcErrorCode(refused)).toBe("session_deleted");
		expect(sidecars).toHaveLength(0);
	});

	it("opens a device's saved session in the folder its file records here, never in the folder the device guessed", async () => {
		const { services, sidecars, recordedCwd } = setup();
		const x = new FakeConnection(peer("device-x"));
		const home = mkdtempSync(join(tmpdir(), "omp-host-session-home-"));
		try {
			recordedCwd.mockResolvedValue(home);
			const opened = await services.call(
				x.peer,
				"tab.open",
				{ rtab: "t1", cwd: workDir, kind: "agent", sessionPath: join(workDir, "worktree-session.jsonl") },
				x,
			);
			expect(opened).toMatchObject({ cwd: realpathSync(home), attached: false });
			expect(sidecars[0]?.cwd).toBe(realpathSync(home));
		} finally {
			rmSync(home, { recursive: true, force: true });
		}
	});

	it("reopens a device's closed CLI or direct API conversation by its checked handle, with the name it kept", async () => {
		const { services, sidecars, resumes, recordedCwd } = setup();
		const x = new FakeConnection(peer("device-x"));
		const home = mkdtempSync(join(tmpdir(), "omp-host-native-home-"));
		const open = (rtab: string, params: Record<string, unknown>) =>
			services.call(x.peer, "tab.open", { rtab, cwd: workDir, ...params }, x);
		try {
			for (const [backend, nativeId] of [
				[{ kind: "provider_cli", provider: "codex" }, "thread_abc"],
				// A Direct API conversation's real id (`get_state.sessionFile`): `direct:` and a UUID.
				[{ kind: "direct_api", provider: "anthropic" }, "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13"],
			] as const) {
				const resumeHandle = {
					backend,
					nativeId,
					cwd: home,
					metadata: { sessionTitle: "CSV 내보내기 필터", sessionTitleSource: "user" },
				};
				const at = sidecars.length;
				const opened = await open(nativeId, { kind: "agent", sessionPath: nativeId, backend, resumeHandle });
				// Its handle's folder, never the device's guess; no stock file is read for its kind or folder.
				expect(opened).toMatchObject({ cwd: realpathSync(home), kind: "agent", attached: false });
				expect(sidecars[at]?.kind).toBe("agent");
				// The host's lane gets the backend and the handle, whose metadata carries the kept name.
				expect(resumes[at]).toEqual({ backend, resumeHandle });
				await services.call(x.peer, "tab.start", { rtab: nativeId }, x);
				expect(sidecars[at]?.started).toEqual([{ resume: nativeId }]);
			}
			expect(recordedCwd).not.toHaveBeenCalled();

			// An id without a handle is no tab this computer closed for this device: nothing to continue it from.
			const bare = await open("bare", { sessionPath: "thread_x" }).catch((error: unknown) => error);
			expect(ipcErrorCode(bare)).toBe("session_not_open");

			// Anything else that is no stock file is refused before a tab exists: a backend without a handle, another
			// backend's or another conversation's handle, OMP, or a path dressed as an id.
			const codex = { kind: "provider_cli", provider: "codex" } as const;
			const handle = (nativeId: string, backend: object = codex) => ({ backend, nativeId, cwd: home });
			const direct = { kind: "direct_api", provider: "anthropic" } as const;
			const directId = "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";
			for (const params of [
				{ sessionPath: "thread_x", backend: codex },
				{ sessionPath: "thread_x", backend: codex, resumeHandle: handle("thread_y") },
				{
					sessionPath: "thread_x",
					backend: codex,
					resumeHandle: handle("thread_x", { kind: "provider_cli", provider: "claude_code" }),
				},
				{ sessionPath: "thread_x", backend: { kind: "omp" }, resumeHandle: handle("thread_x", { kind: "omp" }) },
				{ sessionPath: "../secret", backend: codex, resumeHandle: handle("../secret") },
				{ sessionPath: "C:secret", backend: codex, resumeHandle: handle("C:secret") },
				// Only Direct API's own `direct:<UUID>` may carry a colon.
				{ sessionPath: "direct:../secret", backend: direct, resumeHandle: handle("direct:../secret", direct) },
				{ sessionPath: "direct:momo-7", backend: direct, resumeHandle: handle("direct:momo-7", direct) },
				{ sessionPath: directId, backend: codex, resumeHandle: handle(directId) },
				// A recorded folder that is relative or climbs out is never one to run in.
				{ sessionPath: "thread_x", backend: codex, resumeHandle: { ...handle("thread_x"), cwd: "project" } },
				{
					sessionPath: "thread_x",
					backend: codex,
					resumeHandle: { ...handle("thread_x"), cwd: `${home}${sep}..${sep}elsewhere` },
				},
			]) {
				await expect(open("refused", params)).rejects.toThrow("Invalid tab.open parameters");
			}
			expect(sidecars).toHaveLength(2);

			// A handle whose folder is gone is refused like a stored session's.
			rmSync(home, { recursive: true, force: true });
			const gone = await open("gone", {
				sessionPath: "thread_g",
				backend: codex,
				resumeHandle: handle("thread_g"),
			}).catch((error: unknown) => error);
			expect(ipcErrorCode(gone)).toBe("session_folder_missing");
			expect(sidecars).toHaveLength(2);
		} finally {
			rmSync(home, { recursive: true, force: true });
		}
	});

	it("starts a device's restored tab with the name typed before its first message, and checks who set it", async () => {
		const { services, sidecars, titles } = setup();
		const x = new FakeConnection(peer("device-x"));
		const open = (rtab: string, params: Record<string, unknown>) =>
			services.call(x.peer, "tab.open", { rtab, cwd: workDir, kind: "agent", ...params }, x);
		await open("named", { sessionTitle: "내 결제 작업", sessionTitleSource: "user" });
		expect(titles[0]).toEqual({ text: "내 결제 작업", source: "user" });
		await open("plain", {});
		expect(titles[1]).toBeUndefined();
		for (const params of [
			{ sessionTitle: "x", sessionTitleSource: "bogus" },
			{ sessionTitle: "x" },
			{ sessionTitleSource: "user" },
			{ sessionTitle: "   ", sessionTitleSource: "user" },
			{ sessionTitle: 7, sessionTitleSource: "auto" },
		]) {
			await expect(open("refused", params)).rejects.toThrow("Invalid tab.open parameters");
		}
		expect(sidecars).toHaveLength(2);
	});

	it("cuts a long title a device sends to what a tab keeps, and still refuses a runaway one", async () => {
		const { services, sidecars, titles } = setup();
		const x = new FakeConnection(peer("device-x"));
		const open = (rtab: string, sessionTitle: string) =>
			services.call(
				x.peer,
				"tab.open",
				{ rtab, cwd: workDir, kind: "agent", sessionTitle, sessionTitleSource: "auto" },
				x,
			);
		// An older device sends the name whole: 499 + 2 (an emoji) + more UTF-16 units.
		await open("long", `${"가".repeat(499)}😀 tail`);
		expect(titles[0]).toEqual({ text: "가".repeat(499), source: "auto" });
		await expect(open("runaway", "x".repeat(MAX_OPEN_TITLE_CHARS * 20 + 1))).rejects.toThrow(
			"Invalid tab.open parameters",
		);
		expect(sidecars).toHaveLength(1);
	});

	it("tells a device a tab held for an account here as such, an older device still seeing it stopped", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "held", cwd: workDir, kind: "agent" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.emit("status", { status: "waiting", cwd: sidecar.cwd, needsAccount: true });
		const status = x.tabEvents().findLast(event => event.name === "status");
		expect(status?.arg).toMatchObject({ status: "error", statusPayload: { needsAccount: true } });
		expect(TabStatusArg.parse(status?.arg).statusPayload.needsAccount).toBe(true);
	});

	it("tells the device each new resume handle of a CLI tab, also when it comes back, so its reopen sends the latest", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		const codex = { kind: "provider_cli", provider: "codex" } as const;
		const handle = (title: string) => ({
			backend: codex,
			nativeId: "thread_r",
			metadata: { sessionTitle: title, sessionTitleSource: "user" },
		});
		await services.call(x.peer, "tab.open", { rtab: "r", cwd: workDir, fresh: true }, x);
		const sidecar = sidecars[0]!;
		sidecar.backend = codex;
		sidecar.resumeHandle = handle("A");
		const sent = (conn: FakeConnection) =>
			conn
				.tabEvents()
				.filter(event => event.name === "resumeHandle")
				.map(event => event.arg);
		// A rename on this computer: the lane reports the renamed handle, and the device hears it.
		sidecar.resumeHandle = handle("B");
		sidecar.emit("resumeHandle", handle("B"));
		expect(sent(x)).toEqual([handle("B")]);
		// The device lost the link meanwhile: its re-open gets the handle the tab has now.
		services.disconnected(x.peer, x);
		const back = new FakeConnection(x.peer);
		await services.call(back.peer, "tab.open", { rtab: "r", cwd: workDir }, back);
		expect(sent(back)).toEqual([handle("B")]);
		// ⌘N: no handle until the new conversation's first id, live and on the next re-open.
		sidecar.resumeHandle = undefined;
		sidecar.emit("resumeHandle", null);
		expect(sent(back)).toEqual([handle("B"), null]);
		services.disconnected(back.peer, back);
		const again = new FakeConnection(x.peer);
		await services.call(again.peer, "tab.open", { rtab: "r", cwd: workDir }, again);
		expect(sent(again)).toEqual([null]);
	});

	it("calls a device's ✨ off on this computer when its link drops, and only a ✨", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: true }, x);
		const signals: Array<AbortSignal | undefined> = [];
		vi.spyOn(sidecars[0]!.rpcClient, "command").mockImplementation(
			(command: RpcCommand, _timeoutMs?: number, signal?: AbortSignal) => {
				signals.push(signal);
				if (command.type !== "regenerate_session_title")
					return Promise.resolve({ type: "response", command: command.type, success: true } as RpcResponse);
				// The lane answers a ✨ only when its title request ends; a caller that gave up calls it off.
				return new Promise<RpcResponse>((_resolve, reject) =>
					signal?.addEventListener("abort", () => reject(new Error("called off")), { once: true }),
				);
			},
		);
		const link = new AbortController();
		const sparkle = services.call(
			x.peer,
			"tab.command",
			{ rtab: "t", command: { type: "regenerate_session_title" } },
			x,
			link.signal,
		);
		await vi.waitFor(() => expect(signals).toHaveLength(1));
		expect(signals[0]?.aborted).toBe(false);
		// host-server aborts every open request of a link that dropped.
		link.abort();
		await expect(sparkle).rejects.toThrow("called off");
		expect(signals[0]?.aborted).toBe(true);
		// A turn's command keeps its disconnect grace: no signal reaches it.
		const prompt = new AbortController();
		await services.call(
			x.peer,
			"tab.command",
			{ rtab: "t", command: { type: "prompt", message: "hi" } },
			x,
			prompt.signal,
		);
		expect(signals[1]).toBeUndefined();
	});

	it("opens and restarts in a directory alias with the host's cwd spelling", async () => {
		const { services, sidecars } = setup();
		const conn = new FakeConnection(peer("device-x"));
		const folder = join(workDir, "project");
		const alias = join(workDir, "alias");
		mkdirSync(folder);
		symlinkSync(folder, alias, process.platform === "win32" ? "junction" : "dir");
		const expected = process.platform === "win32" ? alias : realpathSync(folder);
		expect(await services.call(conn.peer, "tab.open", { rtab: "t", cwd: alias }, conn)).toMatchObject({
			cwd: expected,
		});
		const restart = vi.spyOn(sidecars[0]!, "restart");
		await services.call(conn.peer, "tab.restart", { rtab: "t", cwd: alias }, conn);
		expect(restart).toHaveBeenCalledWith(expected, undefined);

		const file = join(folder, "file");
		const missing = join(folder, "missing");
		writeFileSync(file, "");
		for (const [cwd, message] of [
			[file, `[not_a_directory] Not a directory: ${file}`],
			[missing, `[file_not_found] Directory not found: ${missing}`],
		] as const) {
			await expect(services.call(conn.peer, "tab.restart", { rtab: "t", cwd }, conn)).rejects.toThrow(message);
		}
		expect(restart).toHaveBeenCalledTimes(1);
	});

	it.skipIf(process.platform === "win32")("keeps Node's cwd for links with a parent step", async () => {
		const { services } = setup();
		const conn = new FakeConnection(peer("device-x"));
		const deep = join(workDir, "nested", "project");
		mkdirSync(deep, { recursive: true });
		symlinkSync(deep, join(workDir, "alias"));
		const indirect = join(workDir, "indirect");
		symlinkSync("alias/..", indirect);
		for (const [rtab, cwd] of [
			["direct", `${workDir}/alias/..`],
			["indirect", indirect],
		] as const) {
			expect(await services.call(conn.peer, "tab.open", { rtab, cwd }, conn)).toMatchObject({ cwd: workDir });
		}
		const fallback = `${workDir}/alias/../only-in-nested`;
		mkdirSync(join(workDir, "nested", "only-in-nested"));
		expect(await services.call(conn.peer, "tab.open", { rtab: "raw", cwd: fallback }, conn)).toMatchObject({
			cwd: fallback,
		});
		mkdirSync(join(workDir, "nested", "pipe-link", "child"), { recursive: true });
		execFileSync("mkfifo", [join(workDir, "fifo")]);
		symlinkSync("fifo", join(workDir, "pipe-link"));
		const throughPipe = `${workDir}/alias/../pipe-link/child`;
		expect(await services.call(conn.peer, "tab.open", { rtab: "pipe", cwd: throughPipe }, conn)).toMatchObject({
			cwd: realpathSync(throughPipe),
		});
		const missing = `${workDir}/missing/..`;
		await expect(services.call(conn.peer, "tab.open", { rtab: "absent", cwd: missing }, conn)).rejects.toThrow(
			`[file_not_found] Directory not found: ${missing}`,
		);
	});

	it("refuses a device's saved session whose recorded folder is gone instead of opening it in another folder", async () => {
		const { services, sidecars, recordedCwd } = setup();
		const x = new FakeConnection(peer("device-x"));
		recordedCwd.mockResolvedValue(join(workDir, "removed-worktree"));
		const refused = await services
			.call(
				x.peer,
				"tab.open",
				{ rtab: "t1", cwd: workDir, kind: "agent", sessionPath: join(workDir, "orphan.jsonl") },
				x,
			)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_folder_missing");
		expect(sidecars).toHaveLength(0);

		// A failed read of the recorded folder opens nothing either: never the folder the device guessed.
		recordedCwd.mockRejectedValue(new Error("stock helper timed out"));
		const failed = await services
			.call(
				x.peer,
				"tab.open",
				{ rtab: "t2", cwd: workDir, kind: "agent", sessionPath: join(workDir, "unread.jsonl") },
				x,
			)
			.catch((error: unknown) => error);
		expect(String(failed)).toContain("stock helper timed out");
		expect(sidecars).toHaveLength(0);
	});

	it("tells a device where its saved session belongs and restores the worktree its own disk care saved", async () => {
		const { services, recordedCwd } = setup();
		const x = new FakeConnection(peer("device-x"));
		const repo = join(workDir, "repo");
		await initRepo(repo);
		const worktree = join(workDir, "wt-saved");
		gitSync(repo, "worktree", "add", "-q", "-b", "omp/agent/saved", worktree);
		const head = gitSync(worktree, "rev-parse", "HEAD").trim();
		gitSync(repo, "worktree", "remove", worktree);
		recordedCwd.mockResolvedValue(worktree);
		const ask = (restore: boolean) =>
			services.call(x.peer, "sessions.folder", { sessionPath: join(workDir, "s.jsonl"), restore }, x);

		// Disk care's store not read yet: still refused, only without an offer.
		setSavedWorktreeStore(null as unknown as SavedWorktreeStore);
		expect(await ask(false)).toEqual({ folder: worktree, missing: true, saved: null });

		const store = new SavedWorktreeStore(join(workDir, "disk-care"));
		setSavedWorktreeStore(store);
		// The record an earlier Momo's disk care wrote (nothing saves a worktree now).
		mkdirSync(store.dir, { recursive: true });
		writeFileSync(
			join(store.dir, "saved.json"),
			JSON.stringify([
				{
					id: "sv1",
					path: worktree,
					repo,
					branch: "omp/agent/saved",
					head,
					savedBranch: null,
					removedAt: 5,
					archivedFiles: 0,
					archivedBytes: 0,
				},
			]),
		);
		expect(await ask(false)).toEqual({
			folder: worktree,
			missing: true,
			saved: { id: "sv1", branch: "omp/agent/saved", removedAt: 5 },
		});
		expect(await ask(true)).toEqual({ folder: worktree, missing: false, saved: null });
		expect(gitSync(worktree, "rev-parse", "--abbrev-ref", "HEAD").trim()).toBe("omp/agent/saved");
	});

	it("opens no tab for a device in a worktree a removal holds until git is done with it", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		let release: () => void = () => undefined;
		const removal = withRemovalClaim(
			realpathSync.native(workDir),
			() => [],
			() => new Promise<void>(resolve => (release = resolve)),
		);
		const refused = await services
			.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("worktree_removing");
		expect(sidecars).toHaveLength(0);
		release();
		await removal;
	});

	it("forwards allowlisted sidecar events as tab.event and leaves host tool calls to the device", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: false }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");

		sidecar.setStatus("ready");
		sidecar.emit("events", [{ type: "agent_start" }]);
		sidecar.emit("hostToolCall", { id: "ht-1", toolName: "gui_open_url", arguments: { url: "https://x" } });
		sidecar.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		sidecar.emit("frame", { type: "raw" });
		sidecar.emit("stderr", "noise");
		sidecar.emit("bridge", { connected: false, ompVersion: "19.0.0", error: "no socket" });
		await Promise.resolve();

		expect(x.tabEvents()).toEqual([
			// Every open tells the device which sign-ins run (none on a new tab) and whether this computer
			// holds the tab's turn for its connection.
			{ rtab: "t1", name: "signIn", arg: { active: [] } },
			{ rtab: "t1", name: "awaitingConnection", arg: false },
			{ rtab: "t1", name: "scheduledRetry", arg: null },
			{
				rtab: "t1",
				name: "status",
				arg: {
					status: "ready",
					statusPayload: {},
					processAlive: true,
					cwd: workDir,
					kind: "agent",
					omp: expect.any(String),
					hostTurn: { omp: expect.any(String), turn: 0 },
				},
			},
			{ rtab: "t1", name: "events", arg: [{ type: "agent_start" }] },
			{
				rtab: "t1",
				name: "hostToolCall",
				arg: { id: "ht-1", toolName: "gui_open_url", arguments: { url: "https://x" } },
			},
			{ rtab: "t1", name: "session", arg: { sessionId: "s1", sessionFile: "/s/one.jsonl" } },
			{ rtab: "t1", name: "bridge", arg: { connected: false, ompVersion: "19.0.0", error: "no socket" } },
		]);
		// The device answers the tool through the side channel.
		await services.call(
			x.peer,
			"tab.sideChannel",
			{ rtab: "t1", frame: { type: "host_tool_result", id: "ht-1" } },
			x,
		);
		expect(sidecar.sideFrames).toEqual([{ type: "host_tool_result", id: "ht-1" }]);
	});

	it("names the same omp to a device that re-attaches, and a new one once the tab's omp restarted", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: false }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		const ompOf = () => {
			const status = x.tabEvents().findLast(event => event.name === "status");
			return TabStatusArg.parse(status?.arg).omp;
		};
		sidecar.setStatus("ready");
		const first = ompOf();
		expect(first).toEqual(expect.any(String));

		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: false }, x);
		expect(ompOf()).toBe(first);

		sidecar.setStatus("restarting");
		sidecar.setStatus("starting");
		sidecar.setStatus("ready");
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: false }, x);
		expect(ompOf()).not.toBe(first);
	});

	it("tells a re-attaching device how the tab's turn stands, and since when, before its status", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: false }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("events", [{ type: "agent_start" }]);
		const started = Date.now();
		const reattach = async () => {
			const from = x.tabEvents().length;
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: false }, x);
			return x.tabEvents().slice(from);
		};
		const events = await reattach();
		expect(events.map(event => event.name).slice(0, 2)).toEqual(["run", "status"]);
		const run = TabRunArg.parse(events[0]?.arg);
		expect(run).toMatchObject({ running: true, turn: true });
		expect(run.elapsedMs).toBeLessThanOrEqual(Date.now() - started + 50);

		// The turn ended while the device was away: the next re-attach says so.
		sidecar.emit("events", [{ type: "agent_end", messages: [] }]);
		const after = TabRunArg.parse((await reattach())[0]?.arg);
		expect(after).toEqual({
			running: false,
			turn: false,
			hostTurn: { omp: expect.any(String), turn: 1 },
			lastRun: { stopReason: "stop" },
		});
	});

	it("closes only the observed host outcome even across identical replies in a single batch", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("owner"));
		const open = () => services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir }, x);
		const close = (expectedTurn: unknown) => services.call(x.peer, "tab.close", { rtab: "t", expectedTurn }, x);
		await open();
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const fresh = TabStatusArg.parse(x.tabEvents().at(-1)?.arg).hostTurn;
		if (!fresh) throw new Error("expected the new omp's initial turn");
		const turn = [{ type: "agent_start" }, { type: "agent_end", messages: [] }];
		sidecar.emit("events", [...turn, ...turn]);
		const first = { ...fresh, turn: 1 };
		const second = { ...fresh, turn: 2 };
		expect(x.tabEvents().at(-1)?.arg).toEqual([
			turn[0],
			{ ...turn[1], hostTurn: first },
			turn[0],
			{ ...turn[1], hostTurn: second },
		]);
		await open();
		expect(TabRunArg.parse(x.tabEvents().findLast(event => event.name === "run")?.arg)).toMatchObject({
			hostTurn: second,
			lastRun: { stopReason: "stop" },
		});
		expect(await close(null)).toBe(false);
		expect(await close(first)).toBe(false);
		await expect(close({ ...second, typo: true })).rejects.toThrow();
		sidecar.setStatus("restarting");
		sidecar.setStatus("ready");
		sidecar.emit("events", [...turn, ...turn]);
		expect(await close(second)).toBe(false);
		await open();
		const latest = TabRunArg.parse(x.tabEvents().findLast(event => event.name === "run")?.arg).hostTurn;
		expect(sidecar.disposed).toBe(false);
		sidecar.emit("events", [{ type: "agent_start" }]);
		sidecar.setStatus("exited");
		const exit = TabStatusArg.parse(x.tabEvents().findLast(event => event.name === "status")?.arg).hostTurn;
		expect(await close(latest)).toBe(false);
		expect(await close(exit)).toBe(true);
		expect(sidecar.disposed).toBe(true);
		expect(await close(null)).toBe(true);
	});

	it("withholds the previous stamp while waiting for a start, on nonterminal ends, and through auto-retry", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("owner"));
		const open = () => services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir }, x);
		await open();
		const tab = sidecars[0];
		if (!tab) throw new Error("expected a sidecar");
		tab.setStatus("ready");
		const initial = TabStatusArg.parse(x.tabEvents().at(-1)?.arg).hostTurn;
		if (!initial) throw new Error("expected the new omp's initial turn");
		await services.call(x.peer, "tab.command", { rtab: "t", command: { type: "prompt", message: "next" } }, x);
		const close = (expectedTurn: unknown) => services.call(x.peer, "tab.close", { rtab: "t", expectedTurn }, x);
		const withheld = async () => {
			await open();
			expect(TabRunArg.parse(x.tabEvents().findLast(event => event.name === "run")?.arg).hostTurn).toBeUndefined();
			expect(await close(initial)).toBe(false);
		};
		tab.emit("events", [{ type: "agent_end", messages: [] }]);
		expect(x.tabEvents().at(-1)?.arg).toEqual([{ type: "agent_end", messages: [] }]);
		await withheld();
		tab.emit("events", [{ type: "agent_start" }, { type: "agent_end", messages: [], isTerminal: false }]);
		await withheld();
		const retry = { type: "auto_retry_start", attempt: 1, maxAttempts: 2, delayMs: 50, errorMessage: "retry" };
		tab.emit("events", [retry, { type: "agent_end", messages: [] }]);
		await withheld();
		const failure = { type: "auto_retry_end", success: false, finalError: "failed" };
		const hostTurn = { ...initial, turn: 1 };
		tab.emit("events", [failure]);
		expect(x.tabEvents().at(-1)?.arg).toEqual([{ ...failure, hostTurn }]);
		await open();
		expect(TabRunArg.parse(x.tabEvents().findLast(event => event.name === "run")?.arg)).toMatchObject({
			hostTurn,
			lastRun: { stopReason: "error", errorMessage: "failed" },
		});
		const id = services.resumeFacts()[0]?.tabId;
		if (!id) throw new Error("expected hosted tab's resume id");
		services.setResuming(id, true);
		expect(await close(hostTurn)).toBe(false);
		services.setResuming(id, false);
		expect(await close(hostTurn)).toBe(true);
	});

	it("closes the finished turn after coalesced prompts and steers with no separate start", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("owner"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir }, x);
		const tab = sidecars[0];
		if (!tab) throw new Error("expected a sidecar");
		tab.setStatus("ready");
		const fresh = TabStatusArg.parse(x.tabEvents().at(-1)?.arg).hostTurn;
		if (!fresh) throw new Error("expected the new omp's initial turn");
		const send = (command: RpcCommand) => services.call(x.peer, "tab.command", { rtab: "t", command }, x);
		await Promise.all(["first", "second"].map(message => send({ type: "prompt", message })));
		tab.emit("events", [{ type: "agent_start" }]);
		await send({ type: "steer", message: "correction" });
		await send({ type: "prompt", message: "another correction", streamingBehavior: "steer" });
		const end = { type: "agent_end", messages: [] };
		tab.emit("events", [end]);
		const expectedTurn = { ...fresh, turn: 1 };
		expect(x.tabEvents().at(-1)?.arg).toEqual([{ ...end, hostTurn: expectedTurn }]);
		expect(await services.call(x.peer, "tab.close", { rtab: "t", expectedTurn }, x)).toBe(true);
	});

	it("tab.closeIfIdle rejects during in-flight prompt submission, active turn, compaction, or busy viewed host tab, and closes once idle", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("owner"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir }, x);
		const tab = sidecars[0];
		if (!tab) throw new Error("expected a sidecar");
		tab.setStatus("ready");

		// In-flight prompt submission (before agent_start fires) must be rejected.
		const promptReply = Promise.withResolvers<RpcResponse>();
		const origCommand = tab.rpcClient.command.bind(tab.rpcClient);
		vi.spyOn(tab.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt" ? promptReply.promise : origCommand(cmd),
		);
		const submitting = services.call(
			x.peer,
			"tab.command",
			{ rtab: "t", command: { type: "prompt", message: "hi" } },
			x,
		);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "t" }, x)).toBe(false);
		expect(tab.disposed).toBe(false);
		promptReply.resolve({ type: "response", command: "prompt", success: true });
		await submitting;
		// Even after prompt RPC succeeds, close stays blocked until agent_start -> agent_end completes.
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "t" }, x)).toBe(false);

		// Active turn -> rejected by BOTH tab.closeIfIdle AND tab.close(rejectIfBusy: true).
		tab.emit("events", [{ type: "agent_start" }]);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "t" }, x)).toBe(false);
		expect(await services.call(x.peer, "tab.close", { rtab: "t", rejectIfBusy: true }, x)).toBe(false);
		expect(tab.disposed).toBe(false);

		// Active compaction -> rejected.
		tab.emit("events", [{ type: "agent_end", messages: [] }, { type: "auto_compaction_start" }]);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "t" }, x)).toBe(false);
		expect(await services.call(x.peer, "tab.close", { rtab: "t", rejectIfBusy: true }, x)).toBe(false);
		expect(tab.disposed).toBe(false);

		// A prompt that settles locally with agentInvoked: false must clear awaitingStarts immediately.
		tab.emit("events", [{ type: "auto_compaction_end" }]);
		vi.spyOn(tab.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt"
				? Promise.resolve({ type: "response", command: "prompt", success: true, data: { agentInvoked: false } })
				: origCommand(cmd),
		);
		await services.call(x.peer, "tab.command", { rtab: "t", command: { type: "prompt", message: "/help" } }, x);

		// Idle -> closes cleanly (not stuck busy after agentInvoked: false).
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "t" }, x)).toBe(true);
		expect(tab.disposed).toBe(true);

		// Viewed host-window tab (`viewing: true`): tracks in-flight prompt submission (awaitingStarts + local pendingStart),
		// rejects while busy or submitting, and detaches cleanly when idle.
		const viewedPath = join(workDir, "viewed-host.jsonl");
		const hostViewSidecar = new FakeHostSidecar(workDir, "agent");
		hostViewSidecar.setStatus("ready");
		vi.spyOn(local.localTabs, "viewForDevice").mockReturnValueOnce(hostViewSidecar as never);
		vi.spyOn(local.localTabs, "sessionOwner").mockImplementation(path =>
			path === viewedPath ? { tabId: "win-tab-1", winId: 1 } : null,
		);
		let pendingLocalStarts = 0;
		local.localTabs.beginPendingStart = () => {
			pendingLocalStarts++;
			let done = false;
			return {
				dispatch: () => {},
				cancel: () => {
					if (done) return;
					done = true;
					pendingLocalStarts = Math.max(0, pendingLocalStarts - 1);
				},
			};
		};
		let hostRunning = false;
		vi.spyOn(local.localTabs, "sessionRunning").mockImplementation(
			path => path === viewedPath && (hostRunning || pendingLocalStarts > 0),
		);
		const opened = await services.call(x.peer, "tab.open", { rtab: "v", cwd: workDir, sessionPath: viewedPath }, x);
		expect(opened).toMatchObject({ viewing: true });

		// In-flight prompt submitted via viewed host tab blocks close BEFORE agent_start fires.
		const viewedPrompt = Promise.withResolvers<RpcResponse>();
		const origViewCommand = hostViewSidecar.rpcClient.command.bind(hostViewSidecar.rpcClient);
		vi.spyOn(hostViewSidecar.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt" ? viewedPrompt.promise : origViewCommand(cmd),
		);
		const viewedSubmit = services.call(
			x.peer,
			"tab.command",
			{ rtab: "v", command: { type: "prompt", message: "hello host" } },
			x,
		);
		expect(pendingLocalStarts).toBe(1);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "v" }, x)).toBe(false);
		expect(await services.call(x.peer, "tab.close", { rtab: "v", rejectIfBusy: true }, x)).toBe(false);
		expect(hostViewSidecar.disposed).toBe(false);
		viewedPrompt.resolve({ type: "response", command: "prompt", success: false, error: "rejected" });
		await viewedSubmit;
		expect(pendingLocalStarts).toBe(0);

		// A local-only command (agentInvoked: false) on a viewed host tab must clear both awaitingStarts and pendingLocalStarts.
		vi.spyOn(hostViewSidecar.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt"
				? Promise.resolve({ type: "response", command: "prompt", success: true, data: { agentInvoked: false } })
				: origViewCommand(cmd),
		);
		await services.call(x.peer, "tab.command", { rtab: "v", command: { type: "prompt", message: "/model" } }, x);
		expect(pendingLocalStarts).toBe(0);

		// A successful prompt submission stays protected until agent_start + agent_end settle it.
		const acceptedPrompt = Promise.withResolvers<RpcResponse>();
		vi.spyOn(hostViewSidecar.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt" ? acceptedPrompt.promise : origViewCommand(cmd),
		);
		const acceptedSubmit = services.call(
			x.peer,
			"tab.command",
			{ rtab: "v", command: { type: "prompt", message: "run host" } },
			x,
		);
		acceptedPrompt.resolve({ type: "response", command: "prompt", success: true });
		await acceptedSubmit;
		expect(pendingLocalStarts).toBe(1);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "v" }, x)).toBe(false);
		expect(await services.call(x.peer, "tab.close", { rtab: "v", rejectIfBusy: true }, x)).toBe(false);

		// agent_start transitions pending start into active run; agent_end makes it idle again.
		pendingLocalStarts = 0;
		hostRunning = true;
		hostViewSidecar.emit("events", [{ type: "agent_start" }]);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "v" }, x)).toBe(false);
		expect(hostViewSidecar.disposed).toBe(false);
		hostRunning = false;
		hostViewSidecar.emit("events", [{ type: "agent_end", messages: [] }]);
		expect(await services.call(x.peer, "tab.close", { rtab: "v", rejectIfBusy: true }, x)).toBe(true);
		expect(hostViewSidecar.disposed).toBe(true);
	});

	it("preserves sibling preparing tokens across promptResult/agent_start and clears HostedTabView pending marker on agentInvoked:false", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("owner"));
		const sessionFile = join(workDir, "hosted-view-pending.jsonl");
		await services.call(x.peer, "tab.open", { rtab: "h", cwd: workDir, sessionPath: sessionFile }, x);
		const tab = sidecars[0];
		if (!tab) throw new Error("expected a sidecar");
		tab.setStatus("ready");
		tab.emit("session", { sessionId: "s-hv", sessionFile });

		// P2-1: HostedTabView reuses an outer gui-m-* request id from ipc.ts so delayed prompt_result(agentInvoked=false)
		// clears both outer and inner tokens, and clears immediately when the prompt RPC returns agentInvoked: false.
		const view = services.viewSession(sessionFile);
		if (!view?.rpcClient) throw new Error("expected a HostedTabView");
		const origCommand = tab.rpcClient.command.bind(tab.rpcClient);
		let forwardedId: string | undefined;
		vi.spyOn(tab.rpcClient, "command").mockImplementation(cmd => {
			if (cmd.type === "prompt") {
				forwardedId = cmd.id;
				return Promise.resolve({ id: cmd.id, type: "response", command: "prompt", success: true });
			}
			return origCommand(cmd);
		});
		await view.rpcClient.command({ type: "prompt", message: "deferred", id: "gui-m-outer-777" });
		expect(forwardedId).toBe("gui-m-outer-777");
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h" }, x)).toBe(false);
		tab.emit("promptResult", { type: "prompt_result", id: "gui-m-outer-777", agentInvoked: false });
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h" }, x)).toBe(true);
		expect(tab.disposed).toBe(true);

		// Also verify immediate agentInvoked: false on HostedTabView response clears its pending marker.
		const sessionFileImmediate = join(workDir, "hosted-view-immediate.jsonl");
		await services.call(x.peer, "tab.open", { rtab: "h-imm", cwd: workDir, sessionPath: sessionFileImmediate }, x);
		const tabImm = sidecars[1];
		if (!tabImm) throw new Error("expected immediate sidecar");
		tabImm.setStatus("ready");
		tabImm.emit("session", { sessionId: "s-hv-imm", sessionFile: sessionFileImmediate });
		const viewImm = services.viewSession(sessionFileImmediate);
		if (!viewImm?.rpcClient) throw new Error("expected immediate HostedTabView");
		const origImmCommand = tabImm.rpcClient.command.bind(tabImm.rpcClient);
		vi.spyOn(tabImm.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt"
				? Promise.resolve({ type: "response", command: "prompt", success: true, data: { agentInvoked: false } })
				: origImmCommand(cmd),
		);
		await viewImm.rpcClient.command({ type: "prompt", message: "/help" });
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h-imm" }, x)).toBe(true);
		expect(tabImm.disposed).toBe(true);

		// P1-1: A sibling prompt still in async preparation (noteTypedPrompt) survives another prompt's promptResult/agent_start.
		await services.call(x.peer, "tab.open", { rtab: "h2", cwd: workDir }, x);
		const tab2 = sidecars[2];
		if (!tab2) throw new Error("expected second sidecar");
		tab2.setStatus("ready");
		const origCommand2 = tab2.rpcClient.command.bind(tab2.rpcClient);
		const prepGate = Promise.withResolvers<RpcResponse>();
		let typedCalls = 0;
		vi.spyOn(tab2.rpcClient, "command").mockImplementation(cmd => {
			if (cmd.type === "typed_prompt") {
				typedCalls++;
				if (typedCalls === 2) return prepGate.promise;
			}
			return origCommand2(cmd);
		});
		// Prompt A dispatches and resolves normally.
		await services.call(x.peer, "tab.command", { rtab: "h2", command: { type: "prompt", message: "first" } }, x);
		// Prompt B enters async prep (blocked in noteTypedPrompt) without being dispatched yet.
		const submitB = services.call(
			x.peer,
			"tab.command",
			{ rtab: "h2", command: { type: "prompt", message: "second" } },
			x,
		);
		// Prompt A's deferred prompt_result(agentInvoked:false) AND agent_start+agent_end must NOT wipe Prompt B's preparing token.
		tab2.emit("promptResult", { type: "prompt_result", agentInvoked: false });
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h2" }, x)).toBe(false);
		tab2.emit("events", [{ type: "agent_start" }, { type: "agent_end", messages: [] }]);
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h2" }, x)).toBe(false);
		// Release Prompt B with agentInvoked: false -> now idle and closeable.
		vi.spyOn(tab2.rpcClient, "command").mockImplementation(cmd =>
			cmd.type === "prompt"
				? Promise.resolve({ type: "response", command: "prompt", success: true, data: { agentInvoked: false } })
				: origCommand2(cmd),
		);
		prepGate.resolve({ type: "response", command: "typed_prompt", success: true });
		await submitB;
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h2" }, x)).toBe(true);
		expect(tab2.disposed).toBe(true);

		// Two dispatched prompts on a hosted tab bound at send time: delivering B's early prompt_result(agentInvoked=false)
		// BEFORE either response settles plus an id-less and an unmatched prompt_result preserves A's token until A settles.
		await services.call(x.peer, "tab.open", { rtab: "h3", cwd: workDir }, x);
		const tab3 = sidecars[3];
		if (!tab3) throw new Error("expected third sidecar");
		tab3.setStatus("ready");
		const origCommand3 = tab3.rpcClient.command.bind(tab3.rpcClient);
		const sentPromptIds: string[] = [];
		const replyA = Promise.withResolvers<RpcResponse>();
		const replyB = Promise.withResolvers<RpcResponse>();
		vi.spyOn(tab3.rpcClient, "command").mockImplementation(cmd => {
			if (cmd.type === "prompt") {
				if (typeof cmd.id !== "string" || !cmd.id.startsWith("gui-m-")) {
					throw new Error(`expected wire gui-m-* id at send time, got ${String(cmd.id)}`);
				}
				sentPromptIds.push(cmd.id);
				return sentPromptIds.length === 1 ? replyA.promise : replyB.promise;
			}
			return origCommand3(cmd);
		});
		const submitEarlyA = services.call(
			x.peer,
			"tab.command",
			// Even if two paired devices send the same incoming `gui-m-1` id, the host allocates fresh distinct ids.
			{ rtab: "h3", command: { type: "prompt", message: "first", id: "gui-m-1" } },
			x,
		);
		const submitEarlyB = services.call(
			x.peer,
			"tab.command",
			{ rtab: "h3", command: { type: "prompt", message: "second", id: "gui-m-1" } },
			x,
		);
		await vi.waitFor(() => expect(sentPromptIds).toHaveLength(2));
		const [reqIdA, reqIdB] = sentPromptIds as [string, string];
		expect(reqIdA).not.toBe("gui-m-1");
		expect(reqIdB).not.toBe("gui-m-1");
		expect(reqIdA).not.toBe(reqIdB);

		// Deliver B's early prompt_result(agentInvoked=false) BEFORE A or B resolves, plus id-less & unmatched frames.
		tab3.emit("promptResult", { type: "prompt_result", id: reqIdB, agentInvoked: false });
		tab3.emit("promptResult", { type: "prompt_result", agentInvoked: false });
		tab3.emit("promptResult", { type: "prompt_result", id: "gui-m-unmatched", agentInvoked: false });
		replyB.resolve({ id: reqIdB, type: "response", command: "prompt", success: true });
		await submitEarlyB;
		// A is still in flight / waiting for agent_start -> close must STILL be rejected!
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h3" }, x)).toBe(false);
		expect(tab3.disposed).toBe(false);

		replyA.resolve({ id: reqIdA, type: "response", command: "prompt", success: true });
		await submitEarlyA;
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h3" }, x)).toBe(false);
		tab3.emit("promptResult", { type: "prompt_result", id: reqIdA, agentInvoked: false });
		expect(await services.call(x.peer, "tab.closeIfIdle", { rtab: "h3" }, x)).toBe(true);
		expect(tab3.disposed).toBe(true);
	});

	it("opening an already-viewed host window session via a symlink alias resolves cleanly without infinite recursion", async () => {
		const { services, local } = setup();
		const realDir = join(workDir, "real-view");
		const aliasDir = join(workDir, "alias-view");
		mkdirSync(realDir, { recursive: true });
		symlinkSync(realDir, aliasDir, "dir");
		const realFile = join(realDir, "shared.jsonl");
		writeFileSync(realFile, "{}\n");
		const canonicalFile = realpathSync.native(realFile);
		const aliasFile = join(aliasDir, "shared.jsonl");
		const shortAliasDir = join(workDir, "short-alias-view");
		symlinkSync(realDir, shortAliasDir, "dir");

		const viewA = new FakeHostSidecar(workDir, "agent");
		const viewB = new FakeHostSidecar(workDir, "agent");
		const viewC = new FakeHostSidecar(workDir, "agent");
		viewA.setStatus("ready");
		viewB.setStatus("ready");
		viewC.setStatus("ready");
		const viewSpy = vi.spyOn(local.localTabs, "viewForDevice").mockImplementation(path => {
			if (path === canonicalFile) return viewSpy.mock.calls.length === 1 ? (viewA as never) : (viewB as never);
			return null;
		});

		const a = new FakeConnection(peer("device-a"));
		const b = new FakeConnection(peer("device-b"));
		expect(
			await services.call(a.peer, "tab.open", { rtab: "va", cwd: workDir, sessionPath: canonicalFile }, a),
		).toMatchObject({
			viewing: true,
		});
		// Device B opens the same session via symlink alias: #holderView canonicalizes and attaches viewB cleanly.
		expect(
			await services.call(b.peer, "tab.open", { rtab: "vb", cwd: workDir, sessionPath: aliasFile }, b),
		).toMatchObject({
			viewing: true,
		});

		// Even when viewForDevice only recognizes a non-canonical alias (as with Windows 8.3 short paths like
		// RUNNER~1 vs runneradmin), an existing window view on that alias lets a second device attach cleanly.
		const viewD = new FakeHostSidecar(workDir, "agent");
		viewD.setStatus("ready");
		const shortFile = join(realDir, "short-only.jsonl");
		writeFileSync(shortFile, "{}\n");
		const aliasShortA = join(shortAliasDir, "short-only.jsonl");
		const aliasShortB = join(aliasDir, "short-only.jsonl");
		let shortCalls = 0;
		viewSpy.mockImplementation(path => {
			if (path === aliasShortA) return ++shortCalls === 1 ? (viewC as never) : (viewD as never);
			return null;
		});
		expect(
			await services.call(a.peer, "tab.open", { rtab: "vc", cwd: workDir, sessionPath: aliasShortA }, a),
		).toMatchObject({
			viewing: true,
		});
		expect(
			await services.call(b.peer, "tab.open", { rtab: "vd", cwd: workDir, sessionPath: aliasShortB }, b),
		).toMatchObject({
			viewing: true,
		});
	});

	it("closeSessionTabs matches device tabs across symlink alias paths before closing or deleting", async () => {
		const { services, sidecars } = setup();
		const realDir = join(workDir, "real-s");
		const aliasDir = join(workDir, "alias-s");
		mkdirSync(realDir, { recursive: true });
		symlinkSync(realDir, aliasDir, "dir");
		const realFile = join(realDir, "s.jsonl");
		writeFileSync(realFile, "{}\n");
		const canonicalFile = realpathSync.native(realFile);
		const aliasFile = join(aliasDir, "s.jsonl");

		const x = new FakeConnection(peer("owner"));
		await services.call(x.peer, "tab.open", { rtab: "t-alias", cwd: workDir, sessionPath: aliasFile }, x);
		const tab = sidecars[0];
		if (!tab) throw new Error("expected a sidecar");
		tab.setStatus("ready");
		tab.emit("session", { sessionId: "s-alias", sessionFile: aliasFile });
		tab.emit("events", [{ type: "agent_start" }]);

		// Deleting via canonical path sees the running device tab opened under the symlink alias.
		const refused = await services.closeSessionTabs(canonicalFile).catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(tab.disposed).toBe(false);

		// Once idle, closeSessionTabs via canonical path closes the alias-opened device tab cleanly.
		tab.emit("events", [{ type: "agent_end", messages: [] }]);
		const closing = services.closeSessionTabs(canonicalFile);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(tab.disposed).toBe(true);
		tab.exited.resolve();
		const tell = await closing;
		tell();
	});

	it("a rejected window prompt releases its own pending start, never a newer one", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("owner"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir }, x);
		const tab = sidecars[0];
		if (!tab) throw new Error("expected a sidecar");
		tab.setStatus("ready");
		const expectedTurn = TabStatusArg.parse(x.tabEvents().at(-1)?.arg).hostTurn;
		const close = () => services.call(x.peer, "tab.close", { rtab: "t", expectedTurn }, x);
		const sessionFile = join(workDir, "held.jsonl");
		tab.emit("session", { sessionId: "s", sessionFile });
		const view = services.viewSession(sessionFile);
		const client = view?.rpcClient;
		if (!view || !client) throw new Error("expected a window view");
		expect(await close()).toBe(false);
		const first = Promise.withResolvers<RpcResponse>();
		const second = Promise.withResolvers<RpcResponse>();
		vi.spyOn(tab.rpcClient, "command").mockImplementation(async command =>
			command.type === "prompt"
				? command.message === "first"
					? first.promise
					: second.promise
				: { type: "response", command: command.type, success: true },
		);
		const a = client.command({ type: "prompt", message: "first" });
		const b = client.command({ type: "prompt", message: "second" });
		view.dispose();
		expect(await close()).toBe(false);
		first.resolve({ type: "response", command: "prompt", success: false, error: "refused" });
		await a;
		expect(await close()).toBe(false);
		second.resolve({ type: "response", command: "prompt", success: false, error: "refused" });
		await b;
		expect(await close()).toBe(true);
	});

	it("runs commands on the tab and re-syncs every tab on this machine after a login", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "a", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "b", cwd: workDir, fresh: true }, y);

		const response = await services.call(
			x.peer,
			"tab.command",
			{ rtab: "a", command: { type: "login", providerId: "p" } },
			x,
		);
		expect(response).toMatchObject({ success: true, command: "login" });
		expect(sidecars[0]?.commands).toEqual([{ type: "login", providerId: "p" }]);
		// Both devices' tabs and this machine's own tab read the new credentials.
		expect(sidecars.map(sidecar => sidecar.imageSyncs)).toEqual([1, 1]);
		expect(local.tab.imageSyncs).toBe(1);
	});

	it("counts a device's model requests and reply tokens and refuses its next request past a daily limit", async () => {
		const { services, sidecars } = setup();
		const { quota, stored } = quotaOver({ ...peer("device-x"), limits: { requestsPerDay: 2 } });
		services.attachQuota(quota);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		const send = (type: string, message?: string) =>
			services.call(x.peer, "tab.command", { rtab: "t1", command: { type, ...(message ? { message } : {}) } }, x);

		await send("prompt", "start");
		// Reading state never counts.
		await send("get_state");
		sidecars[0]?.emit("events", [
			{ type: "message_end", message: { role: "assistant", usage: { totalTokens: 1_200 } } },
			{ type: "message_end", message: { role: "user" } },
		]);
		await send("follow_up", "then this");
		expect(stored.get("device-x")?.usage).toMatchObject({ requests: 2, tokens: 1_200 });

		const refused = await send("steer", "and this").catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("remote_limit_reached");
		await expect(send("get_state")).resolves.toMatchObject({ success: true });
		// Each prompt that went in was named typed first (memory recall in an Autopilot run's tab, answer-first for one
		// that joins the turn); a refused one was not.
		expect(sidecars[0]?.commands.map(command => command.type)).toEqual([
			"typed_prompt",
			"prompt",
			"get_state",
			"typed_prompt",
			"follow_up",
			"get_state",
		]);
		expect(sidecars[0]?.commands.filter(command => command.type === "typed_prompt")).toEqual([
			{ type: "typed_prompt", text: "start", steer: false },
			{ type: "typed_prompt", text: "then this", steer: false },
		]);
	});

	it("takes the named bot's sender flag from the request but the computer identity from its connection", async () => {
		const bots = fakeBots();
		const { services } = setup(60_000, { bots: () => bots });
		const x = new FakeConnection({ ...peer("device-x"), name: "Work laptop" });
		for (const params of [{}, { fromBot: false }, { fromBot: true }]) {
			await services.call(
				x.peer,
				"host.bots.home",
				{ name: "Ada", device: "other", deviceName: "other", ...params },
				x,
			);
			expect(bots.home).toHaveBeenLastCalledWith("Ada", "device-x", "Work laptop", params.fromBot);
		}
	});

	describe("daily limits beyond the first ten commands", () => {
		const MODEL_SETUP_REQUEST: ModelSetupRequest = {
			researchModel: "anthropic/claude-opus-4-1",
			models: [{ selector: "anthropic/claude-opus-4-1", provider: "anthropic" }],
			roles: [{ id: "default", name: "Default" }],
		};
		function limited(limits: { requestsPerDay?: number }, requests = 0) {
			const fixture = setup();
			const { quota, stored } = quotaOver({
				...peer("device-x"),
				limits,
				usage: { day: localDay(new Date()), requests, tokens: 0 },
			});
			fixture.services.attachQuota(quota);
			return { ...fixture, stored, x: new FakeConnection(peer("device-x")) };
		}
		const used = (stored: ReturnType<typeof quotaOver>["stored"]) => stored.get("device-x")?.usage?.requests;

		it("reserves one bot kickoff before create, refunds a refusal, and never charges a blank kickoff", async () => {
			const hold = Promise.withResolvers<unknown>();
			const from = vi.fn().mockReturnValueOnce(hold.promise).mockResolvedValue({});
			const created = vi.fn().mockResolvedValue(false);
			const bots = { ...fakeBots(), from, created };
			const { services } = setup(60_000, { bots: () => bots });
			const x = new FakeConnection(peer("device-x"));
			const { quota, stored } = quotaOver({ ...x.peer, limits: { requestsPerDay: 1 } });
			services.attachQuota(quota);
			const create = (fields: Record<string, unknown>) =>
				services.call(x.peer, "host.bots.command", { request: { action: "create", name: "Ada", ...fields } }, x);
			const reserved = create({ kickoff: "Start" });
			const refused = await create({ purpose: "review", kickoff: "Start" }).catch((error: unknown) => error);
			expect(ipcErrorCode(refused)).toBe("remote_limit_reached");
			expect(from).toHaveBeenCalledTimes(1);
			hold.resolve({ refused: "stale" });
			await reserved;
			expect(used(stored)).toBe(0);
			from.mockRejectedValueOnce(new Error("invalid folder"));
			await expect(create({ kickoff: "Start", folder: "/not-allowed" })).rejects.toThrow(
				/^\[bot_create_refused\] invalid folder$/,
			);
			from.mockRejectedValueOnce(new Error("blank create refused"));
			await expect(create({})).rejects.toThrow(/^\[bot_create_refused\] blank create refused$/);
			expect(used(stored)).toBe(0);
			expect(created.mock.calls).toEqual(from.mock.calls.map(call => [x.peer.deviceId, call[3]]));
			await create({ kickoff: "\uFEFF" });
			expect(used(stored)).toBe(1);
			await create({ purpose: "review", kickoff: "\u0085 " });
			await create({});
			expect(used(stored)).toBe(1);
		});

		it("passes a resent item answer (same request id) to the core again, charged once, on either route", async () => {
			const from = vi.fn().mockResolvedValue({});
			const itemsChange = vi.fn().mockResolvedValue({});
			const bots = { ...fakeBots(), from, itemsChange };
			const { services } = setup(60_000, { bots: () => bots });
			const x = new FakeConnection(peer("device-x"));
			const { quota, stored } = quotaOver({ ...x.peer, limits: { requestsPerDay: 2 } });
			services.attachQuota(quota);
			const answer = { action: "item", id: "i", requestId: "b-answer-1", answer: { choice: 1, question: 1 } };
			const command = (request: object) => services.call(x.peer, "host.bots.command", { request }, x);
			const compact = (request: object) => services.call(x.peer, "host.bots.itemsChange", request, x);
			for (let attempt = 0; attempt < 2; attempt++) await command(answer);
			expect(from).toHaveBeenCalledTimes(2);
			expect(used(stored)).toBe(1);
			for (let attempt = 0; attempt < 2; attempt++) await compact({ ...answer, requestId: "b-answer-2" });
			expect(itemsChange).toHaveBeenCalledTimes(2);
			expect(used(stored)).toBe(2);
			// A new request id is a new answer: it still counts, and past the limit it is refused before the core.
			const refused = await command({ ...answer, requestId: "b-answer-3" }).catch((error: unknown) => error);
			expect(ipcErrorCode(refused)).toBe("remote_limit_reached");
			expect(from).toHaveBeenCalledTimes(2);
		});

		it("never passes an item answer uncharged under a blank request id, which the core does not dedupe", async () => {
			const from = vi.fn().mockResolvedValue({});
			const bots = { ...fakeBots(), from };
			const { services } = setup(60_000, { bots: () => bots });
			const x = new FakeConnection(peer("device-x"));
			const { quota, stored } = quotaOver({ ...x.peer, limits: { requestsPerDay: 1 } });
			services.attachQuota(quota);
			// Rust's trim takes Unicode White_Space (U+3000 too): the core reads none of these as a request id.
			const answer = (requestId: string) => ({
				action: "item",
				id: "i",
				requestId,
				answer: { choice: 1, question: 1 },
			});
			await services.call(x.peer, "host.bots.command", { request: answer(" ") }, x);
			for (const blank of [" ", "　\t"]) {
				const refused = await services
					.call(x.peer, "host.bots.command", { request: answer(blank) }, x)
					.catch((error: unknown) => error);
				expect(ipcErrorCode(refused)).toBe("remote_limit_reached");
			}
			expect(from).toHaveBeenCalledTimes(1);
			expect(used(stored)).toBe(1);
		});

		it("keys an item answer's request id as the core does: trimmed, its first 200 characters", async () => {
			const from = vi.fn().mockResolvedValue({});
			const bots = { ...fakeBots(), from };
			const { services } = setup(60_000, { bots: () => bots });
			const x = new FakeConnection(peer("device-x"));
			const { quota, stored } = quotaOver({ ...x.peer, limits: { requestsPerDay: 2 } });
			services.attachQuota(quota);
			const answer = (requestId: string) => ({
				action: "item",
				id: "i",
				requestId,
				answer: { choice: 1, question: 1 },
			});
			const long = "r".repeat(199);
			for (const requestId of [" b-5　", "b-5", `${long}🍑a`, `${long}🍑b`])
				await services.call(x.peer, "host.bots.command", { request: answer(requestId) }, x);
			expect(from).toHaveBeenCalledTimes(4);
			expect(used(stored)).toBe(2);
		});

		it("still refuses a resent group question whose mail id was already counted", async () => {
			const from = vi.fn().mockResolvedValue({ asked: true });
			const bots = { ...fakeBots(), from };
			const { services } = setup(60_000, { bots: () => bots });
			const x = new FakeConnection(peer("device-x"));
			const { quota } = quotaOver({ ...x.peer, limits: { requestsPerDay: 5 } });
			services.attachQuota(quota);
			const ask = { action: "roomAsk", id: "Ada", room: "r", mailId: "m-1", text: "hi" };
			await services.call(x.peer, "host.bots.command", { request: ask }, x);
			const again = await services
				.call(x.peer, "host.bots.command", { request: ask }, x)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(again)).toBe("quota_duplicate");
			expect(from).toHaveBeenCalledTimes(1);
		});

		it.each(["written", "unreadable"])("retains a lost create's request when its host record is %s", async state => {
			const from = vi.fn().mockRejectedValue(new Error("answer lost"));
			const created = vi.fn();
			if (state === "written") created.mockResolvedValue(true);
			else created.mockRejectedValue(new Error("disk"));
			const bots = { ...fakeBots(), from, created };
			const { services } = setup(60_000, { bots: () => bots });
			const x = new FakeConnection(peer("device-x"));
			const { quota, stored } = quotaOver(x.peer);
			services.attachQuota(quota);
			const request = { action: "create", name: "Ada", kickoff: "Go" };
			await expect(services.call(x.peer, "host.bots.command", { request }, x)).rejects.toThrow(/^answer lost$/);
			const key = from.mock.calls[0]?.[3];
			expect(key).toEqual(expect.any(String));
			expect(from).toHaveBeenCalledTimes(1);
			expect(created).toHaveBeenCalledExactlyOnceWith(x.peer.deviceId, key);
			expect(used(stored)).toBe(1);
		});

		it("refuses omfg, tan and a summarizing leaf switch once the limit is used up, and still serves reads", async () => {
			const { services, sidecars, stored, x } = limited({ requestsPerDay: 1 }, 1);
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			const send = (command: Record<string, unknown>) =>
				services.call(x.peer, "tab.command", { rtab: "t1", command }, x).catch((error: unknown) => error);

			for (const command of [
				{ type: "omfg", complaint: "no" },
				{ type: "tan", work: "x" },
				{ type: "switch_leaf", entryId: "e", summarize: true },
				{ type: "restore_interrupted" },
			]) {
				expect(ipcErrorCode(await send(command)), String(command.type)).toBe("remote_limit_reached");
			}
			expect(await send({ type: "switch_leaf", entryId: "e" })).toMatchObject({ success: true });
			expect(await send({ type: "get_state" })).toMatchObject({ success: true });
			expect(sidecars[0]?.commands.map(command => command.type)).toEqual(["switch_leaf", "get_state"]);
			expect(used(stored)).toBe(1);
		});

		it("counts omfg and a summarizing leaf switch as requests", async () => {
			const { services, stored, x } = limited({ requestsPerDay: 10 });
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			for (const command of [
				{ type: "omfg", complaint: "no" },
				{ type: "switch_leaf", entryId: "e", summarize: true },
			])
				await services.call(x.peer, "tab.command", { rtab: "t1", command }, x);
			expect(used(stored)).toBe(2);
		});

		it("lets exactly one of several parallel prompts through at the limit minus one", async () => {
			const { services, sidecars, stored, x } = limited({ requestsPerDay: 3 }, 2);
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			const sidecar = sidecars[0];
			if (!sidecar) throw new Error("expected a sidecar");
			// A slow omp: every command is in flight before the first one settles.
			let release = () => {};
			const gate = new Promise<void>(resolve => {
				release = resolve;
			});
			sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => {
				sidecar.commands.push(command);
				await gate;
				return { type: "response", command: command.type, success: true };
			};

			const settled = Array.from({ length: 5 }, () =>
				services
					.call(x.peer, "tab.command", { rtab: "t1", command: { type: "prompt", message: "hi" } }, x)
					.then(() => "ran")
					.catch((error: unknown) => ipcErrorCode(error)),
			);
			await Promise.resolve();
			release();
			const outcomes = await Promise.all(settled);
			expect(outcomes.filter(outcome => outcome === "ran")).toHaveLength(1);
			expect(outcomes.filter(outcome => outcome === "remote_limit_reached")).toHaveLength(4);
			expect(sidecar.commands.filter(command => command.type !== "typed_prompt")).toHaveLength(1);
			expect(used(stored)).toBe(3);
		});

		it("refunds a proven refusal, but retains a lost reply and refuses its replay after core restart", async () => {
			const { services, sidecars, stored, x } = limited({ requestsPerDay: 1 });
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			const sidecar = sidecars[0];
			if (!sidecar) throw new Error("expected a sidecar");
			sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
				type: "response",
				command: command.type,
				success: false,
				[MODEL_NOT_STARTED]: true,
				error: "busy",
			});
			await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "prompt" } }, x);
			expect(used(stored)).toBe(0);
			const run = vi.fn(async () => {
				throw new Error("sidecar exited");
			});
			sidecar.rpcClient.command = run;
			const send = () =>
				services.call(
					x.peer,
					"tab.command",
					{ rtab: "t1", command: { type: "compact" } },
					x,
					undefined,
					"same-call",
				);
			await expect(send()).rejects.toThrow("sidecar exited");
			await stopCore();
			await expect(send()).rejects.toThrow("[quota_duplicate]");
			expect(run).toHaveBeenCalledTimes(1);
			expect(used(stored)).toBe(1);
		});

		it("refuses host.bench.run and host.modelSetup.run past the limit without starting them", async () => {
			const { services, machine, stored, x } = limited({ requestsPerDay: 1 }, 1);
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			const bench = await services
				.call(
					x.peer,
					"host.bench.run",
					{ rtab: "t1", options: { models: ["a/b"], profile: "chat", runs: 1, parallel: 1 } },
					x,
				)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(bench)).toBe("remote_limit_reached");
			const setup = await services
				.call(x.peer, "host.modelSetup.run", { request: MODEL_SETUP_REQUEST }, x)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(setup)).toBe("remote_limit_reached");
			expect(machine.runBenchmark).not.toHaveBeenCalled();
			expect(machine.runModelSetup).not.toHaveBeenCalled();
			expect(used(stored)).toBe(1);
		});

		it("counts a benchmark by its model runs and a model setup as one request, refunding a failed start", async () => {
			const { services, machine, stored, x } = limited({ requestsPerDay: 100 });
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			machine.runBenchmark.mockResolvedValueOnce({
				success: true,
				summary: { runs: 3, models: [], failures: 0 },
				exitCode: 0,
			});
			await services.call(
				x.peer,
				"host.bench.run",
				{ rtab: "t1", options: { models: ["a/b", "c/d"], profile: "chat", runs: 3, parallel: 1 } },
				x,
			);
			expect(used(stored)).toBe(6);
			// A refusal before model setup started returns its reservation.
			await services.call(x.peer, "host.modelSetup.run", { request: MODEL_SETUP_REQUEST }, x);
			expect(used(stored)).toBe(6);
			machine.runModelSetup.mockResolvedValueOnce({
				success: true,
				plan: { assignments: [], advisor: { enable: false, reason: "" }, sources: [] },
				dropped: [],
			});
			await services.call(x.peer, "host.modelSetup.run", { request: MODEL_SETUP_REQUEST }, x);
			expect(used(stored)).toBe(7);
		});
	});

	it("pushes this machine's reply-language setting to every tab it hosts, leaving the local pool to ipc", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncReplyLanguage();
		expect(sidecars.map(sidecar => sidecar.replyLanguageSyncs)).toEqual([1, 1]);
		expect(local.tab.replyLanguageSyncs).toBe(0);
	});

	it("pushes this machine's default browser to every tab it hosts, leaving the local pool to ipc", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		services.syncDefaultBrowser();
		expect(sidecars.map(sidecar => sidecar.defaultBrowserSyncs)).toEqual([1]);
		expect(local.tab.defaultBrowserSyncs).toBe(0);
	});

	it("pushes this machine's profile setting to every tab it hosts, leaving the local pool to ipc", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncUserProfile();
		expect(sidecars.map(sidecar => sidecar.userProfileSyncs)).toEqual([1, 1]);
		expect(local.tab.userProfileSyncs).toBe(0);
	});

	it("pushes this machine's prompt-suggestion switches to every tab it hosts, leaving the local pool to ipc", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncNextPrompt();
		expect(sidecars.map(sidecar => sidecar.nextPromptSyncs)).toEqual([1, 1]);
		expect(local.tab.nextPromptSyncs).toBe(0);
	});

	it("pushes this machine's automatic-title switches to every tab it hosts, leaving the local pool to ipc", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncAutoTitle();
		expect(sidecars.map(sidecar => sidecar.autoTitleSyncs)).toEqual([1, 1]);
		expect(local.tab.autoTitleSyncs).toBe(0);
	});

	it("pushes this machine's judge-assist switch to every tab it hosts, leaving the local pool to ipc", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncJudgeAssist();
		expect(sidecars.map(sidecar => sidecar.judgeAssistSyncs)).toEqual([1, 1]);
		expect(local.tab.judgeAssistSyncs).toBe(0);
	});

	it("pushes this machine's account-rotation setting to every tab it hosts, leaving the local pool to its own fan-out", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncAccountRotation();
		expect(sidecars.map(sidecar => sidecar.accountRotationSyncs)).toEqual([1, 1]);
		expect(local.tab.accountRotationSyncs).toBe(0);
	});

	it("pushes this machine's credit-use switch to every tab it hosts, leaving the local pool to its own fan-out", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		services.syncCreditSpend();
		expect(sidecars.map(sidecar => sidecar.creditSpendSyncs)).toEqual([1, 1]);
		expect(local.tab.creditSpendSyncs).toBe(0);
	});

	it("checks the host's own bot registry before stopping or deleting a paired worker", async () => {
		const folder = join(workDir, "bot");
		const bot = {
			id: "b",
			name: "Bot",
			folder,
			home: null,
			sessions: [],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: null,
			lookAround: null,
			tidy: null,
			quiet: [],
			createdAt: "",
		};
		const { services, recordedCwd, local, deleteSession } = setup(60_000, {
			bots: () => ({
				...fakeBots(),
				share: async () => ({ version: "1", state: { bots: [bot], items: [] } }),
			}),
		});
		const conn = new FakeConnection(peer("asking-device"));
		const sessionPath = join(workDir, "sessions", "guarded.jsonl");
		local.running.add(sessionPath);
		recordedCwd.mockResolvedValue(folder);
		for (const method of ["sessions.stopBotWorker", "sessions.deleteBotWorker"]) {
			await expect(services.call(conn.peer, method, { sessionPath }, conn)).rejects.toThrow("belongs to a bot");
		}
		expect(local.stopped).toEqual([]);
		expect(deleteSession).not.toHaveBeenCalled();
		recordedCwd.mockResolvedValue(join(workDir, "worker"));
		await services.call(conn.peer, "sessions.stopBotWorker", { sessionPath }, conn);
		await services.call(conn.peer, "sessions.deleteBotWorker", { sessionPath }, conn);
		expect(local.stopped).toEqual([sessionPath]);
		expect(deleteSession).toHaveBeenCalledWith(sessionPath);
	});

	it("skips a missing paired worker file but refuses a held or unreadable identity", async () => {
		const { services, local, deleteSession } = setup();
		const conn = new FakeConnection(peer("asking-device"));
		const sessionPath = join(workDir, "sessions", "project", "stale.jsonl");
		const call = (method: string) => services.call(conn.peer, method, { sessionPath }, conn);
		for (const method of ["sessions.stopBotWorker", "sessions.deleteBotWorker"]) {
			expect(await call(method)).toBeNull();
			local.owned.set(sessionPath, { tabId: "live", winId: 1 });
			await expect(call(method)).rejects.toThrow("Cannot verify the worker folder");
			local.owned.delete(sessionPath);
		}
		mkdirSync(join(workDir, "sessions", "project"), { recursive: true });
		writeFileSync(sessionPath, "invalid header");
		await expect(call("sessions.deleteBotWorker")).rejects.toThrow("Cannot verify the worker folder");
		expect(local.stopped).toEqual([]);
		expect(deleteSession).not.toHaveBeenCalled();
	});

	it("renames a session through this machine's own live tab; a delete closes that tab when idle and refuses only while it runs a turn", async () => {
		// 21 Oct 2026: a device's delete of a session a host window had open, idle, was refused for good ("Session is
		// open on the host"), while this computer's own delete closes another window's idle tab, and a device's idle one.
		const { services, local, deleteSession, renameStoredSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		const window = "/s/window.jsonl";
		local.owned.set(window, { tabId: "local-1", winId: 1 });
		local.tab.setStatus("ready");

		await services.call(x.peer, "sessions.rename", { sessionPath: window, name: " New " }, x);
		expect(local.tab.commands).toEqual([{ type: "set_session_name", name: "New", sessionPath: window }]);
		expect(renameStoredSession).not.toHaveBeenCalled();

		local.running.add(window);
		const refused = await services
			.call(x.peer, "sessions.delete", { sessionPath: window }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(local.closed).toEqual([]);
		expect(deleteSession).not.toHaveBeenCalled();

		local.running.delete(window);
		await services.call(x.peer, "sessions.delete", { sessionPath: window }, x);
		expect(local.closed).toEqual(["local-1"]);
		expect(deleteSession).toHaveBeenCalledWith(window);
	});

	it("falls back to the stored file when no live tab holds the session, closing a sleeping tab", async () => {
		const { services, local, deleteSession, renameStoredSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		local.owned.set("/s/asleep.jsonl", { tabId: "local-1", winId: 1 });

		await services.call(x.peer, "sessions.rename", { sessionPath: "/s/asleep.jsonl", name: "Kept" }, x);
		// The sleeping tab shows the new name now, not when its omp starts again.
		expect(local.named).toEqual([{ tabId: "local-1", title: "Kept" }]);
		await services.call(x.peer, "sessions.delete", { sessionPath: "/s/asleep.jsonl" }, x);
		expect(renameStoredSession).toHaveBeenCalledWith("/s/asleep.jsonl", "Kept");
		expect(deleteSession).toHaveBeenCalledWith("/s/asleep.jsonl");
		expect(local.tab.commands).toEqual([]);
		expect(local.closed).toEqual(["local-1"]);
	});

	// The owner's v0.7.4 report: every rename, move and hand-off of a Claude Code, Codex, Antigravity or Direct API row
	// failed as `[invalid_session_path]`, because the link took only `.jsonl` files.
	it("renames another backend's session through the tab that holds it and refuses only what such a session cannot do", async () => {
		const { services, local, renameStoredSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		const call = (method: string, params: object) =>
			services.call(x.peer, method, params, x).catch((error: unknown) => error);
		local.owned.set("thread_9", { tabId: "local-cx", winId: 1 });
		local.tab.setStatus("ready");
		await services.call(x.peer, "sessions.rename", { sessionPath: "thread_9", name: " Codex fix " }, x);
		expect(local.tab.commands).toEqual([{ type: "set_session_name", name: "Codex fix", sessionPath: "thread_9" }]);

		// Asleep (no live process): the tab keeps the typed name with its layout; nothing is written as a file.
		local.tab.processAlive = false;
		local.owned.set("direct:abc", { tabId: "local-api", winId: 1 });
		await services.call(x.peer, "sessions.rename", { sessionPath: "direct:abc", name: "API chat" }, x);
		expect(local.named).toEqual([{ tabId: "local-api", title: "API chat" }]);
		expect(renameStoredSession).not.toHaveBeenCalled();
		expect(ipcErrorCode(await call("sessions.rename", { sessionPath: "0f3c2a90-unheld", name: "x" }))).toBe(
			"session_not_open",
		);

		// Only an omp file moves; another agent's session says so instead of "invalid path".
		expect(ipcErrorCode(await call("sessions.move", { sessionPath: "thread_9", cwd: workDir }))).toBe(
			"native_session_unsupported",
		);
		expect(ipcErrorCode(await call("sessions.messages", { sessionPath: "thread_9" }))).toBe(
			"native_session_unsupported",
		);
		expect(await services.call(x.peer, "sessions.pace", { sessionPath: "thread_9" }, x)).toBeNull();
		expect(await services.call(x.peer, "sessions.folder", { sessionPath: "thread_9" }, x)).toEqual({
			folder: null,
			missing: false,
			saved: null,
		});
		// A path that is neither a file nor a conversation id is still refused at the link.
		expect(String(await call("sessions.rename", { sessionPath: "../../etc/passwd", name: "x" }))).toContain(
			"Invalid sessions.rename parameters",
		);
	});

	it("renames this computer's own session through the device's tab that holds it, never the file under its omp", async () => {
		// 1 Nov 2026: the host's sidebar renamed a session a paired computer's tab held on the host straight on disk;
		// that omp kept the old name in memory and the device's title above the chat never changed.
		const { services, sidecars, renameStoredSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, x);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s", sessionFile: "/s/x.jsonl" });

		await services.renameSession("/s/x.jsonl", " Named here ");
		expect(sidecars[0]?.commands).toEqual([
			{ type: "set_session_name", name: "Named here", sessionPath: "/s/x.jsonl" },
		]);
		expect(renameStoredSession).not.toHaveBeenCalled();
	});

	it("deletes a session the device's own tab held once that tab's omp has exited", async () => {
		const { services, sidecars, deleteSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, x);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s", sessionFile: "/s/x.jsonl" });

		// The device closes its tab first (its sidebar's delete), then deletes the session.
		await services.call(x.peer, "tab.close", { rtab: "t" }, x);
		expect(sidecars[0]?.disposed).toBe(true);
		const deleting = services.call(x.peer, "sessions.delete", { sessionPath: "/s/x.jsonl" }, x);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(deleteSession).not.toHaveBeenCalled();
		sidecars[0]?.exited.resolve();
		await deleting;
		expect(deleteSession).toHaveBeenCalledWith("/s/x.jsonl");
	});

	it("does not cancel an open that a conditional close reaches before it finishes", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("owner"));
		const opening = services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir }, x);
		expect(await services.call(x.peer, "tab.close", { rtab: "t", expectedTurn: null }, x)).toBe(false);
		await opening;
		expect(sidecars[0]?.disposed).toBe(false);
		expect(await services.call(x.peer, "tab.close", { rtab: "t" }, x)).toBeNull();
		expect(sidecars[0]?.disposed).toBe(true);
	});

	it("a device's close that arrives while its tab is still opening leaves no tab holding the session", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		// The device closed the tab before the host had finished opening it (tab.open awaits the folder and
		// the session's kind): the close found no tab, and the open then made one nothing ever closed.
		const opening = services
			.call(
				x.peer,
				"tab.open",
				{ rtab: "t", cwd: workDir, fresh: false, sessionPath: "/s/closed-while-opening.jsonl" },
				x,
			)
			.catch((error: unknown) => error);
		expect(services.holdsOrOpensSession("/s/closed-while-opening.jsonl")).toBe(true);
		await services.call(x.peer, "tab.close", { rtab: "t" }, x);
		expect(ipcErrorCode(await opening)).toBe("unknown_tab");
		expect(services.holdsOrOpensSession("/s/closed-while-opening.jsonl")).toBe(false);
		expect(sidecars.every(sidecar => sidecar.disposed)).toBe(true);
		expect(services.summarySources()).toEqual([]);
		// The same rtab opens again afterwards.
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, x);
		expect(sidecars.at(-1)?.disposed).toBe(false);
	});

	it("deletes a session the device's own tabs still hold from an earlier connection or as a duplicate, never one running a turn", async () => {
		const { services, sidecars, deleteSession } = setup();
		const before = new FakeConnection(peer("device-x"));
		await services.call(before.peer, "tab.open", { rtab: "old", cwd: workDir, fresh: false }, before);
		await services.call(before.peer, "tab.start", { rtab: "old" }, before);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s", sessionFile: "/s/x.jsonl" });
		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		services.disconnected(before.peer, before);

		// The relaunched device never showed that tab, so it closes nothing first: a running turn refuses.
		const after = new FakeConnection(peer("device-x"));
		const refused = await services
			.call(after.peer, "sessions.delete", { sessionPath: "/s/x.jsonl" }, after)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(sidecars[0]?.disposed).toBe(false);

		// Idle, the device's own leftover tab is released and the file goes.
		sidecars[0]?.emit("events", [{ type: "agent_end" }]);
		const deleting = services.call(after.peer, "sessions.delete", { sessionPath: "/s/x.jsonl" }, after);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(sidecars[0]?.disposed).toBe(true);
		sidecars[0]?.exited.resolve();
		await deleting;
		expect(deleteSession).toHaveBeenCalledWith("/s/x.jsonl");
	});

	it("revives two of a device's markers on one file as one omp, and deletes only after it has exited", async () => {
		const { services, sidecars, deleteSession } = setup();
		const x = peer("device-x");
		// Two markers of one file (an older release left a turn of each of two device tabs): the second views the first.
		services.reviveTab(x, { tab: "peer:device-x:a", cwd: workDir, kind: "agent", sessionPath: "/s/d.jsonl" });
		services.reviveTab(x, { tab: "peer:device-x:b", cwd: workDir, kind: "agent", sessionPath: "/s/d.jsonl" });
		expect(sidecars).toHaveLength(1);
		const conn = new FakeConnection(x);
		const deleting = services.call(x, "sessions.delete", { sessionPath: "/s/d.jsonl" }, conn);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(sidecars[0]?.disposed).toBe(true);
		expect(deleteSession).not.toHaveBeenCalled();
		sidecars[0]?.exited.resolve();
		await deleting;
		expect(deleteSession).toHaveBeenCalledWith("/s/d.jsonl");
	});

	it("Stop and delete: a device's sessions.stop stops the turn a device's tab or a window here runs, answering once it ended", async () => {
		const { services, sidecars, local, deleteSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(y.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, y);
		await services.call(y.peer, "tab.start", { rtab: "t" }, y);
		const sidecar = sidecars[0];
		sidecar?.setStatus("ready");
		sidecar?.emit("session", { sessionId: "s", sessionFile: "/s/y.jsonl" });
		sidecar?.emit("events", [{ type: "agent_start" }]);

		let ended = false;
		const stopping = services.call(x.peer, "sessions.stop", { sessionPath: "/s/y.jsonl" }, x).then(() => {
			ended = true;
		});
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(sidecar?.commands).toContainEqual({ type: "abort_and_restore_queue" });
		expect(ended).toBe(false);
		sidecar?.emit("events", [{ type: "agent_end" }]);
		await stopping;
		// The delete the user already confirmed now goes through.
		await expect(services.call(x.peer, "sessions.deleteIfClosed", { sessionPath: "/s/y.jsonl" }, x)).rejects.toThrow(
			"[session_open_in_tab]",
		);
		expect(sidecars[0]?.disposed).toBe(false);
		expect(deleteSession).not.toHaveBeenCalled();
		const deleting = services.call(x.peer, "sessions.delete", { sessionPath: "/s/y.jsonl" }, x);
		await new Promise<void>(resolve => setImmediate(resolve));
		sidecar?.exited.resolve();
		await deleting;
		expect(deleteSession).toHaveBeenCalledWith("/s/y.jsonl");

		// A window here runs it: its pool stops that tab.
		local.running.add("/s/w.jsonl");
		await services.call(x.peer, "sessions.stop", { sessionPath: "/s/w.jsonl" }, x);
		expect(local.stopped).toEqual(["/s/w.jsonl"]);
	});

	it("accepts verified Provider CLI native session ids for remote sessions.delete and sessions.stop while rejecting unverified or invalid paths", async () => {
		const { services, local, deleteSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		const nativeId = "277bc529-d93a-421b-8f06-a35b3235d9c0";
		const agyBackend = { kind: "provider_cli", provider: "antigravity" } as const;
		const resumeHandle = { backend: agyBackend, nativeId };

		local.running.add(nativeId);
		await services.call(x.peer, "sessions.stop", { sessionPath: nativeId }, x);
		expect(local.stopped).toEqual([nativeId]);

		// Missing backend/resumeHandle is refused before deleting anything (B1):
		await expect(services.call(x.peer, "sessions.delete", { sessionPath: nativeId }, x)).rejects.toThrow(
			/\[invalid_session_path\]/,
		);
		expect(deleteSession).not.toHaveBeenCalled();

		// Verified (backend, resumeHandle) succeeds and forwards the exact verified owner:
		await services.call(x.peer, "sessions.delete", { sessionPath: nativeId, backend: agyBackend, resumeHandle }, x);
		expect(deleteSession).toHaveBeenCalledWith(nativeId, { backend: agyBackend, resumeHandle });

		for (const bad of ["/etc/passwd", "../secret", "tab:01JXYZ", "momo-wsl:Ubuntu:abc"]) {
			await expect(services.call(x.peer, "sessions.delete", { sessionPath: bad }, x)).rejects.toThrow(
				/Invalid sessions\.delete parameters/,
			);
			await expect(services.call(x.peer, "sessions.stop", { sessionPath: bad }, x)).rejects.toThrow(
				/Invalid sessions\.stop parameters/,
			);
		}
	});

	it("a device's delete closes another device's idle host tab on the session and tells it, and refuses while that tab runs a turn", async () => {
		const { services, sidecars, deleteSession } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(y.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, y);
		await services.call(y.peer, "tab.start", { rtab: "t" }, y);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s", sessionFile: "/s/y.jsonl" });

		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		const refused = await services
			.call(x.peer, "sessions.delete", { sessionPath: "/s/y.jsonl" }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(sidecars[0]?.disposed).toBe(false);
		expect(deleteSession).not.toHaveBeenCalled();

		sidecars[0]?.emit("events", [{ type: "agent_end" }]);
		const deleting = services.call(x.peer, "sessions.delete", { sessionPath: "/s/y.jsonl" }, x);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(sidecars[0]?.disposed).toBe(true);
		sidecars[0]?.exited.resolve();
		await deleting;
		expect(deleteSession).toHaveBeenCalledWith("/s/y.jsonl");
		// The other device drops its tab and saved layout entry once the file is gone.
		expect(y.tabEvents()).toContainEqual({ rtab: "t", name: "sessionDeleted", arg: "/s/y.jsonl" });
	});

	it("this computer's own delete closes an idle device tab on the session, tells the device, and waits for its omp", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, x);
		await services.call(x.peer, "tab.start", { rtab: "t" }, x);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s", sessionFile: "/s/x.jsonl" });

		// A turn runs: the person here must wait, as for another window's running tab.
		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		const refused = await services.closeSessionTabs("/s/x.jsonl").catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_running");
		expect(sidecars[0]?.disposed).toBe(false);

		sidecars[0]?.emit("events", [{ type: "agent_end" }]);
		let notify: (() => void) | undefined;
		const closing = services.closeSessionTabs("/s/x.jsonl").then(told => {
			notify = told;
		});
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(sidecars[0]?.disposed).toBe(true);
		expect(services.summarySources()).toEqual([]);
		expect(notify).toBeUndefined();
		// Closed, not yet deleted: the device's tab ends, but no tombstone until the file is gone.
		expect(x.tabEvents().map(event => event.name)).not.toContain("sessionDeleted");
		expect(x.tabEvents().at(-1)).toMatchObject({ rtab: "t", name: "status", arg: { status: "exited" } });
		sidecars[0]?.exited.resolve();
		await closing;
		// The stored file went: the device drops its tab and saved layout entry, and records the delete.
		notify?.();
		expect(x.tabEvents()).toContainEqual({ rtab: "t", name: "sessionDeleted", arg: "/s/x.jsonl" });
	});

	it("announces a session deleted here to every connected device, one with no tab on it too, and answers the link-up read", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		initDeletedSessions(null);
		await services.call(x.peer, "tab.open", { rtab: "t", cwd: workDir, fresh: false }, x);
		await services.call(x.peer, "tab.start", { rtab: "t" }, x);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s", sessionFile: "/s/x.jsonl" });
		// y holds no tab here (an asleep one its layout restored is the device's own, unknown to this computer).
		await services.call(y.peer, "sessions.summaries", {}, y);

		const pushed = (conn: FakeConnection) =>
			conn.events.filter(entry => entry.event === SESSIONS_DELETED_EVENT).map(entry => entry.data);
		const closing = services.closeSessionTabs("/s/x.jsonl");
		await new Promise<void>(resolve => setImmediate(resolve));
		sidecars[0]?.exited.resolve();
		const told = await closing;
		// Nothing is announced before the stored file is gone.
		expect(pushed(x)).toEqual([]);
		expect(pushed(y)).toEqual([]);
		deletedSessions().add("/s/x.jsonl");
		told();
		expect(pushed(x)).toEqual([{ paths: ["/s/x.jsonl"] }]);
		expect(pushed(y)).toEqual([{ paths: ["/s/x.jsonl"] }]);
		// A native session's notice names the backend whose session id it was.
		const codex = { kind: "provider_cli", provider: "codex" } as const;
		(await services.closeSessionTabs("native-id", codex))();
		expect(pushed(y).at(-1)).toEqual({ paths: ["native-id"], backend: codex });

		// A device that was off the link at the delete asks as its link comes up: only deleted ones come back.
		expect(await services.call(y.peer, "sessions.deleted", { paths: ["/s/x.jsonl", "/s/kept.jsonl"] }, y)).toEqual({
			paths: ["/s/x.jsonl"],
		});
		await expect(services.call(y.peer, "sessions.deleted", { paths: [7] }, y)).rejects.toThrow();
		initDeletedSessions(null);
	});

	it("resumes the requested session on start and works out its kind on the host", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		const opened = await services.call(
			x.peer,
			"tab.open",
			{ rtab: "t1", cwd: workDir, fresh: false, sessionPath: "/s/chat.jsonl" },
			x,
		);
		expect(opened).toMatchObject({ kind: "chat", attached: false });
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		expect(sidecars[0]?.started).toEqual([{ resume: "/s/chat.jsonl" }]);
		// tab.start is idempotent once the sidecar left "asleep".
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		expect(sidecars[0]?.started).toHaveLength(1);

		const missing = await services
			.call(x.peer, "tab.open", { rtab: "t2", cwd: join(workDir, "nope"), fresh: true }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(missing)).toBe("file_not_found");
	});

	it("keeps a disconnected device's tabs for the grace period, re-attaches them, then disposes", async () => {
		vi.useFakeTimers();
		const { services, sidecars } = setup(1_000);
		const first = new FakeConnection(peer("device-x"));
		await services.call(first.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, first);
		await services.call(first.peer, "tab.start", { rtab: "t1" }, first);
		sidecars[0]?.setStatus("ready");

		services.disconnected(first.peer, first);
		const eventsWhileAway = first.events.length;
		sidecars[0]?.emit("events", [{ type: "agent_end" }]);
		expect(first.events).toHaveLength(eventsWhileAway);
		vi.advanceTimersByTime(900);

		const second = new FakeConnection(peer("device-x"));
		const reopened = await services.call(second.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, second);
		expect(reopened).toEqual({ cwd: workDir, kind: "agent", attached: true });
		expect(sidecars).toHaveLength(1);
		// The turn and the status are re-sent on attach, the asks its omp holds (none), and whether this computer holds
		// the turn for its connection.
		expect(second.tabEvents()).toEqual([
			{
				rtab: "t1",
				name: "run",
				arg: {
					running: false,
					turn: false,
					hostTurn: { omp: expect.any(String), turn: 1 },
					lastRun: { stopReason: "stop" },
				},
			},
			expect.objectContaining({ name: "status", arg: expect.objectContaining({ status: "ready" }) }),
			{ rtab: "t1", name: "signIn", arg: { active: [] } },
			{ rtab: "t1", name: "openAsks", arg: [] },
			{ rtab: "t1", name: "awaitingConnection", arg: false },
			{ rtab: "t1", name: "scheduledRetry", arg: null },
		]);
		vi.advanceTimersByTime(5_000);
		expect(sidecars[0]?.disposed).toBe(false);

		services.disconnected(second.peer, second);
		vi.advanceTimersByTime(1_000);
		expect(sidecars[0]?.disposed).toBe(true);
		const gone = await services
			.call(second.peer, "tab.command", { rtab: "t1", command: { type: "get_state" } }, second)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(gone)).toBe("unknown_tab");
	});

	it("a relaunched device takes back its tab on another backend by the native session id its layout keeps", async () => {
		const { services, sidecars } = setup();
		const before = new FakeConnection(peer("device-x"));
		await services.call(before.peer, "tab.open", { rtab: "old", cwd: workDir, fresh: true }, before);
		await services.call(before.peer, "tab.start", { rtab: "old" }, before);
		sidecars[0]?.setStatus("ready");
		// A Direct API tab's session is its native id, never a `.jsonl` file (the device's tab sends it as `sessionPath`).
		sidecars[0]?.emit("session", { sessionId: "direct:abc", sessionFile: "direct:abc" });
		services.disconnected(before.peer, before);

		const after = new FakeConnection(peer("device-x"));
		const reopened = await services.call(
			after.peer,
			"tab.open",
			{ rtab: "new", cwd: workDir, sessionPath: "direct:abc" },
			after,
		);
		expect(reopened).toEqual({ cwd: workDir, kind: "agent", attached: true });
		expect(sidecars).toHaveLength(1);

		// No tab here holds that id: nothing to open it from, and a fresh session would lose the conversation.
		const gone = await services
			.call(after.peer, "tab.open", { rtab: "other", cwd: workDir, sessionPath: "direct:gone" }, after)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(gone)).toBe("session_not_open");
		// A path is still never a native id.
		const bad = await services
			.call(after.peer, "tab.open", { rtab: "bad", cwd: workDir, sessionPath: "../x" }, after)
			.catch((error: unknown) => error);
		expect(bad).toBeInstanceOf(Error);
		expect(ipcErrorCode(bad)).not.toBe("session_not_open");
		expect(sidecars).toHaveLength(1);
	});

	it("answers a device's kind lookup of a conversation id a window here runs on another backend, then shows that tab", async () => {
		const { services, sidecars, local } = setup();
		const x = new FakeConnection(peer("device-x"));
		// A Claude Code chat one of this computer's windows runs: the device's sidebar row names it by its session id.
		const claudeId = "6f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";
		const window = new FakeHostSidecar(workDir, "chat");
		window.setStatus("ready");
		local.owned.set(claudeId, { tabId: "win-claude", winId: 1 });
		local.localTabs.sidecarOf = tabId => (tabId === "win-claude" ? (window as unknown as SidecarLike) : null);
		local.views.set(claudeId, window);

		// v0.7.4 refused it: Invalid sessions.kindFor parameters: Invalid string: must end with ".jsonl".
		expect(await services.call(x.peer, "sessions.kindFor", { sessionPath: claudeId }, x)).toBe("chat");
		const opened = await services.call(
			x.peer,
			"tab.open",
			{ rtab: "v", cwd: workDir, kind: "chat", sessionPath: claudeId },
			x,
		);
		expect(opened).toMatchObject({ kind: "chat", viewing: true });
		expect(sidecars).toHaveLength(0);
		// The device's own tab here on it now answers.
		expect(await services.call(x.peer, "sessions.kindFor", { sessionPath: claudeId }, x)).toBe("chat");

		// Another backend's id no tab here holds has no file for the index (whose answer here is "chat") to read.
		for (const id of ["thread_abc", "direct:3f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13", "momo-pending-0a1b"])
			expect(await services.call(x.peer, "sessions.kindFor", { sessionPath: id }, x)).toBe("agent");
		// A stock file still goes to the index.
		expect(await services.call(x.peer, "sessions.kindFor", { sessionPath: "/s/a.jsonl" }, x)).toBe("chat");
		// Nothing else is a session reference: no path, `tab:` row or WSL key passes as a conversation id.
		for (const sessionPath of ["../x", "/etc/passwd", "C:\\Users\\x", "tab:1", "momo-wsl:abc", " thread_x", ""]) {
			const refused = await services
				.call(x.peer, "sessions.kindFor", { sessionPath }, x)
				.catch((error: unknown) => error);
			expect(refused).toBeInstanceOf(Error);
			expect((refused as Error).message).toContain("Invalid sessions.kindFor parameters");
		}
	});

	it("a relaunched device's reopen under a new rtab takes over the tab its last connection left on that session", async () => {
		const { services, sidecars } = setup();
		const before = new FakeConnection(peer("device-x"));
		await services.call(before.peer, "tab.open", { rtab: "old", cwd: workDir, fresh: true }, before);
		await services.call(before.peer, "tab.start", { rtab: "old" }, before);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		services.disconnected(before.peer, before);

		const after = new FakeConnection(peer("device-x"));
		const reopened = await services.call(
			after.peer,
			"tab.open",
			{ rtab: "new", cwd: workDir, sessionPath: "/s/one.jsonl" },
			after,
		);
		// The running omp, not a second one on the same session file.
		expect(reopened).toEqual({ cwd: workDir, kind: "agent", attached: true });
		expect(sidecars).toHaveLength(1);
		expect(services.runningPeers()).toEqual(["device-x"]);
		sidecars[0]?.emit("events", [{ type: "agent_end" }]);
		expect(after.tabEvents().map(event => [event.rtab, event.name])).toEqual([
			["new", "run"],
			["new", "status"],
			["new", "signIn"],
			["new", "openAsks"],
			["new", "awaitingConnection"],
			["new", "scheduledRetry"],
			["new", "events"],
		]);
		const old = await services
			.call(after.peer, "tab.command", { rtab: "old", command: { type: "get_state" } }, after)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(old)).toBe("unknown_tab");

		// Another device's open of that path views this tab (one omp); this connection's own under a second rtab is
		// refused, naming the tab that holds it, for the device to show that tab.
		const holder = { device: "device-x", rtab: "new", name: "device-x" };
		const other = new FakeConnection(peer("device-y"));
		expect(
			await services.call(other.peer, "tab.open", { rtab: "y1", cwd: workDir, sessionPath: "/s/one.jsonl" }, other),
		).toMatchObject({ attached: true, viewing: true });
		const refusedSame = await services
			.call(after.peer, "tab.open", { rtab: "again", cwd: workDir, sessionPath: "/s/one.jsonl" }, after)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refusedSame)).toBe("session_open_in_tab");
		expect(tabHolderOf(refusedSame)).toEqual(holder);
		expect(sidecars).toHaveLength(1);
	});

	it("lists the working tabs a device's last connection left, and only those, with the rtabs they had", async () => {
		const { services, sidecars } = setup();
		const open = async (conn: FakeConnection, rtab: string, session?: string) => {
			await services.call(
				conn.peer,
				"tab.open",
				{ rtab, cwd: workDir, fresh: !session, sessionPath: session },
				conn,
			);
			await services.call(conn.peer, "tab.start", { rtab }, conn);
			const sidecar = sidecars[sidecars.length - 1];
			sidecar?.setStatus("ready");
			if (session) sidecar?.emit("session", { sessionId: rtab, sessionFile: session });
			return sidecar;
		};
		const x = new FakeConnection(peer("device-x"));
		const running = await open(x, "running", "/s/running.jsonl");
		running?.emit("events", [{ type: "agent_start" }]);
		const idle = await open(x, "idle", "/s/idle.jsonl");
		const asking = await open(x, "asking", "/s/asking.jsonl");
		asking?.emit("extensionUi", { type: "extension_ui_request", id: "ask-1", method: "confirm", title: "?" });
		const unwritten = await open(x, "unwritten");
		unwritten?.emit("events", [{ type: "agent_start" }]);
		const y = new FakeConnection(peer("device-y"));
		const other = await open(y, "other", "/s/other.jsonl");
		other?.emit("events", [{ type: "agent_start" }]);
		// The relaunched device re-attaches one of its running tabs before it asks.
		services.disconnected(x.peer, x);
		services.disconnected(y.peer, y);
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "held", cwd: workDir, sessionPath: "/s/running.jsonl" }, back);

		const kept = (conn: FakeConnection) => services.call(conn.peer, "tabs.kept", {}, conn);
		expect(await kept(back)).toEqual({
			tabs: [
				{
					rtab: "asking",
					formerRtabs: [],
					sessionPath: "/s/asking.jsonl",
					cwd: workDir,
					kind: "chat",
					state: "asking",
				},
			],
		});

		// The one it took over names the id it had before: an id an agent was given still resolves.
		services.disconnected(back.peer, back);
		const later = new FakeConnection(peer("device-x"));
		expect(await kept(later)).toMatchObject({
			tabs: [
				{ rtab: "asking", state: "asking" },
				{ rtab: "held", formerRtabs: ["running"], sessionPath: "/s/running.jsonl", state: "running" },
			],
		});
		expect(idle?.disposed).toBe(false);
		expect(await kept(new FakeConnection(peer("device-z")))).toEqual({ tabs: [] });
	});

	it("starts one omp for concurrent opens of one session under two rtabs, on one connection or a reconnect", async () => {
		const { services, sidecars } = setup();
		const conn = new FakeConnection(peer("device-x"));
		const opens = await Promise.allSettled([
			services.call(conn.peer, "tab.open", { rtab: "a", cwd: workDir, sessionPath: "/s/one.jsonl" }, conn),
			services.call(conn.peer, "tab.open", { rtab: "b", cwd: workDir, sessionPath: "/s/one.jsonl" }, conn),
		]);
		// Whichever open's folder check finishes first takes the session; the other is refused.
		expect(opens.map(open => open.status).sort()).toEqual(["fulfilled", "rejected"]);
		expect(sidecars).toHaveLength(1);

		// The link drops while the device reopens: the new connection's open takes the tab, never a second.
		const later = new FakeConnection(peer("device-x"));
		const raced = await Promise.allSettled([
			services.call(later.peer, "tab.open", { rtab: "c", cwd: workDir, sessionPath: "/s/two.jsonl" }, later),
			services.call(conn.peer, "tab.open", { rtab: "d", cwd: workDir, sessionPath: "/s/two.jsonl" }, conn),
		]);
		expect(raced.filter(open => open.status === "fulfilled").length).toBeGreaterThanOrEqual(1);
		expect(sidecars).toHaveLength(2);
	});

	it("stops the second omp when a host tab moves onto a session another tab holds, keeping the one running a turn", async () => {
		const { services, sidecars } = setup();
		const conn = new FakeConnection(peer("device-x"));
		for (const rtab of ["a", "b"]) {
			await services.call(conn.peer, "tab.open", { rtab, cwd: workDir, fresh: true }, conn);
			await services.call(conn.peer, "tab.start", { rtab }, conn);
		}
		sidecars[0]?.setStatus("ready");
		sidecars[1]?.setStatus("ready");
		sidecars[0]?.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		sidecars[1]?.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		expect(sidecars[1]?.disposed).toBe(true);
		expect(sidecars[0]?.disposed).toBe(false);
		const gone = await services
			.call(conn.peer, "tab.command", { rtab: "b", command: { type: "get_state" } }, conn)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(gone)).toBe("unknown_tab");
		expect(
			conn
				.tabEvents()
				.filter(event => event.rtab === "b")
				.at(-1),
		).toMatchObject({
			name: "status",
			arg: { status: "exited", processAlive: false },
		});
	});

	it("re-sends the asks its omp holds on every re-attach: none after that omp restarted, else the open ones", async () => {
		const { services, sidecars } = setup();
		const first = new FakeConnection(peer("device-x"));
		await services.call(first.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, first);
		await services.call(first.peer, "tab.start", { rtab: "t1" }, first);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const ask = { type: "extension_ui_request", id: "ask-1", method: "confirm", title: "Deploy?", message: "" };
		sidecar.emit("extensionUi", ask);
		const openAsks = (conn: FakeConnection) => conn.tabEvents().find(event => event.name === "openAsks")?.arg;

		// The link drops and comes back: the ask is still open, whole.
		services.disconnected(first.peer, first);
		const second = new FakeConnection(peer("device-x"));
		await services.call(second.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, second);
		expect(openAsks(second)).toEqual([ask]);

		// While away: one answered, one withdrawn, one raised; a select and fire-and-forget UI around them.
		const approval = {
			type: "extension_ui_request",
			id: "ask-2",
			method: "select",
			title: "Allow tool: bash",
			options: ["Approve", "Deny"],
		};
		sidecar.emit("extensionUi", approval);
		await services.call(
			second.peer,
			"tab.sideChannel",
			{ rtab: "t1", frame: { type: "extension_ui_response", id: "ask-1", confirmed: true } },
			second,
		);
		services.disconnected(second.peer, second);
		sidecar.emit("extensionUi", { type: "extension_ui_request", id: "c", method: "cancel", targetId: "ask-2" });
		const later = { type: "extension_ui_request", id: "ask-3", method: "input", title: "Name?" };
		sidecar.emit("extensionUi", later);
		sidecar.emit("extensionUi", { type: "extension_ui_request", id: "s", method: "setStatus", statusKey: "k" });
		const third = new FakeConnection(peer("device-x"));
		await services.call(third.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, third);
		expect(openAsks(third)).toEqual([later]);

		// The omp restarts while the device is away: the asks went with it, and the device learns so.
		services.disconnected(third.peer, third);
		sidecar.setStatus("restarting");
		sidecar.setStatus("ready");
		const fourth = new FakeConnection(peer("device-x"));
		const reopened = await services.call(fourth.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, fourth);
		expect(reopened).toMatchObject({ attached: true });
		expect(fourth.tabEvents().map(event => event.name)).toEqual([
			"run",
			"status",
			"signIn",
			"openAsks",
			"awaitingConnection",
			"scheduledRetry",
		]);
		expect(openAsks(fourth)).toEqual([]);
	});

	it("re-sends the host tool calls its omp still waits on: every open one on a re-attach, marked when a connection had it before", async () => {
		// The 21 Oct 2026 update restart: a hosted child called `momo_report` 7 s after its device quit, the call
		// reached no connection, nobody ever answered it, and the turn waited on it for good (stock has no timeout).
		const { services, sidecars } = setup();
		const first = new FakeConnection(peer("device-x"));
		await services.call(first.peer, "tab.open", { rtab: "old", cwd: workDir, fresh: true }, first);
		await services.call(first.peer, "tab.start", { rtab: "old" }, first);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		sidecar.emit("events", [{ type: "agent_start" }]);
		const call = (id: string) => ({ type: "host_tool_call", id, toolCallId: `c-${id}`, toolName: "momo_report" });
		const resent = (conn: FakeConnection) =>
			conn
				.tabEvents()
				.filter(event => event.name === "hostToolCall" || event.name === "hostUriRequest")
				.map(({ arg }) => (typeof arg === "object" && arg !== null && "id" in arg ? arg.id : undefined));

		// The device has this one, or never got it: a sleeping computer's link stays up here until it is seen dead.
		sidecar.emit("hostToolCall", call("seen"));
		services.disconnected(first.peer, first);
		// The omp asks while nobody is connected, and withdraws one it gave up on.
		sidecar.emit("hostToolCall", call("away"));
		sidecar.emit("hostUriRequest", { type: "host_uri_request", id: "uri", operation: "read", url: "x://y" });
		sidecar.emit("hostToolCall", call("withdrawn"));
		sidecar.emit("frame", { type: "host_tool_cancel", id: "cancel-1", targetId: "withdrawn" });

		// The same device comes back (a lost link): it gets every call still open. The one the dead connection was handed
		// may never have reached it (19 Nov 2026: the MacBook slept, its sessions here stood in calls nobody re-sent), so
		// it goes again, marked: the device answers from its record if it did run it (agent-control/call-journal.ts).
		const second = new FakeConnection(peer("device-x"));
		await services.call(second.peer, "tab.open", { rtab: "old", cwd: workDir, fresh: true }, second);
		expect(resent(second)).toEqual(["seen", "away", "uri"]);
		// Never handed to a connection before: provably new to the device, so not marked re-sent.
		const sentCalls = second.tabEvents().filter(event => event.name === "hostToolCall");
		expect(sentCalls.map(event => event.arg)).toEqual([{ ...call("seen"), resent: true }, call("away")]);
		await services.call(
			second.peer,
			"tab.sideChannel",
			{ rtab: "old", frame: { type: "host_tool_result", id: "away", result: { content: [] } } },
			second,
		);
		services.disconnected(second.peer, second);

		// The device relaunched: its old process took the calls it held with it, so every open one goes again.
		const third = new FakeConnection(peer("device-x"));
		await services.call(third.peer, "tab.open", { rtab: "new", cwd: workDir, sessionPath: "/s/one.jsonl" }, third);
		expect(resent(third)).toEqual(["seen", "uri"]);
		// Handed to the connection that went: the device may have run it, and is told so (agent-control/call-journal.ts).
		expect(third.tabEvents().find(event => event.name === "hostToolCall")).toEqual({
			rtab: "new",
			name: "hostToolCall",
			arg: { ...call("seen"), resent: true },
		});

		// An omp that restarts took its calls with it.
		services.disconnected(third.peer, third);
		sidecar.setStatus("restarting");
		sidecar.setStatus("ready");
		const fourth = new FakeConnection(peer("device-x"));
		await services.call(fourth.peer, "tab.open", { rtab: "new", cwd: workDir, fresh: true }, fourth);
		expect(resent(fourth)).toEqual([]);
	});

	it("reads legacy kept calls at the three-day boundary and keeps the newest 200 in submission order", async () => {
		await fakeCoreTimers(["Date"]);
		onTestFinished(realCoreTimers);
		const file = join(workDir, "kept-calls.json");
		const store = new KeptCalls(file);
		const row = (id: string) => ({
			device: "device-x",
			sessionPath: "/s/one.jsonl",
			id: `kept:${id}`,
			toolName: "momo_report",
			arguments: { text: id },
		});
		const oldest = Date.now() - 3 * 24 * 60 * 60_000;
		const legacy = Array.from({ length: 200 }, (_, i) => ({ ...row(String(i)), at: oldest }));
		writeFileSync(file, JSON.stringify([null, { ...row("expired"), at: oldest - 1 }, ...legacy]));
		expect(await store.for("device-x", "/s/one.jsonl")).toEqual(legacy);
		const sameId = row("199");
		await Promise.all([
			store.keep({ ...sameId, device: "device-y" }),
			store.keep({ ...sameId, sessionPath: "/s/two.jsonl" }),
			store.settle("device-x", "/s/one.jsonl", sameId.id),
		]);
		const current = await store.for("device-x", "/s/one.jsonl");
		expect(current).toEqual(legacy.slice(2, -1));
		expect(await store.for("device-y", "/s/one.jsonl")).toEqual([expect.objectContaining({ id: sameId.id })]);
		expect(await store.for("device-x", "/s/two.jsonl")).toEqual([expect.objectContaining({ id: sameId.id })]);
	});

	it("does not hand over a rejected keep when a later write succeeds", async () => {
		const parent = join(workDir, "not-a-folder");
		writeFileSync(parent, "blocked");
		const store = new KeptCalls(join(parent, "kept.json"));
		const call = {
			device: "device-x",
			sessionPath: "/s/one.jsonl",
			id: "kept:rejected",
			toolName: "momo_notify",
			arguments: { text: "synthetic notice" },
		};
		await expect(store.keep(call)).rejects.toThrow();
		rmSync(parent);
		await store.keep({ ...call, id: "kept:accepted" });
		expect((await store.for(call.device, call.sessionPath)).map(row => row.id)).toEqual(["kept:accepted"]);
	});

	it("carries out here the calls its device never got once the device has been away past the notice, keeps its reports for it, and hands those over once when it is back", async () => {
		// 19 Nov 2026: the MacBook slept 12:55-16:58 and the sessions its hub had opened on the Mac mini stood still,
		// each in a control call only the sleeping MacBook would run.
		vi.useFakeTimers();
		const keptFile = join(workDir, "kept-calls.json");
		const shown: string[] = [];
		const carried: Array<{ id: string; toolName: string }> = [];
		const waits: Array<{ device: string }> = [];
		let window: HostedTabView | null = null;
		const { services, sidecars } = setup(10 * 60_000, {
			keptCallsFile: keptFile,
			hostWaiting: wait => waits.push(wait),
		});
		// A window here opens a view of the session, as its pool would, and runs what the view hands it.
		services.showAway = sessionPath => {
			shown.push(sessionPath);
			window = services.viewSession(sessionPath);
			window?.on("hostToolCall", (request: { id: string; toolName: string }) => carried.push(request));
		};
		const first = new FakeConnection(peer("device-x"));
		await services.call(first.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, first);
		await services.call(first.peer, "tab.start", { rtab: "t1" }, first);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		sidecar.emit("events", [{ type: "agent_start" }]);
		const call = (id: string, toolName: string) => ({
			type: "host_tool_call",
			id,
			toolCallId: `c-${id}`,
			toolName,
			arguments: { text: id },
		});
		const results = () =>
			(sidecar.sideFrames as Array<{ type?: string; id?: string; result?: { content?: Array<{ text?: string }> } }>)
				.filter(frame => frame.type === "host_tool_result")
				.map(frame => ({ id: frame.id, text: frame.result?.content?.[0]?.text ?? "" }));

		// Handed to the connection before it was seen dead: the device may run it, so this computer never does.
		sidecar.emit("hostToolCall", call("handed", "momo_sessions"));
		services.disconnected(first.peer, first);
		sidecar.emit("hostToolCall", call("open", "momo_session_open"));
		sidecar.emit("hostToolCall", call("report", "momo_report"));

		// A routine drop and reconnect does nothing here.
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS - 1);
		await Promise.resolve();
		expect(shown).toEqual([]);
		expect(results()).toEqual([]);

		// Away past the notice: a window here takes the session's calls the device never got.
		vi.advanceTimersByTime(1);
		await vi.waitFor(() => expect(carried.map(request => request.id)).toEqual(["open"]));
		expect(shown).toEqual(["/s/one.jsonl"]);
		// The report waits for the device's opener, kept on disk, and the session is told so at once.
		await vi.waitFor(() => expect(results().map(result => result.id)).toEqual(["report"]));
		expect(results()[0]?.text).toContain("device-x");
		expect(results()[0]?.text).toMatch(/kept/i);
		// The window's answer reaches the omp, saying where it ran.
		(window as HostedTabView | null)?.sendSideChannel({
			type: "host_tool_result",
			id: "open",
			result: { content: [{ type: "text", text: "Opened 1 session" }] },
		});
		expect(results().map(result => result.id)).toEqual(["report", "open"]);
		expect(results()[1]?.text).toContain("Opened 1 session");
		expect(results()[1]?.text).toContain("Host B");
		// The call the dead connection was handed still waits on the device, and the person here hears it once.
		expect(waits).toEqual([{ device: "device-x", title: undefined }]);
		// A call made later while the device is still away goes to the window at once.
		sidecar.emit("hostToolCall", call("later", "momo_session_send"));
		await vi.waitFor(() => expect(carried.map(request => request.id)).toEqual(["open", "later"]));

		// The device is back: it gets the call it may never have had, and the kept report to deliver, never the calls
		// this computer carried out.
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, back);
		const toDevice = () =>
			back
				.tabEvents()
				.filter(event => event.name === "hostToolCall")
				.map(event => event.arg as { id: string; toolName: string; arguments?: unknown; resent?: boolean });
		await vi.waitFor(() => expect(toDevice().map(request => request.id)).toEqual(["handed", "kept:report"]));
		expect(toDevice()[1]).toMatchObject({ toolName: "momo_report", arguments: { text: "report" } });
		// Kept across this computer's restart until the device has answered it.
		expect(readFileSync(keptFile, "utf8")).toContain("kept:report");

		// The device's answer to the handed-over report settles it; the omp, answered long ago, hears nothing.
		await services.call(
			back.peer,
			"tab.sideChannel",
			{ rtab: "t1", frame: { type: "host_tool_result", id: "kept:report", result: { content: [] } } },
			back,
		);
		expect(results().map(result => result.id)).toEqual(["report", "open"]);
		await vi.waitFor(() => expect(readFileSync(keptFile, "utf8")).not.toContain("kept:report"));
		services.disconnected(back.peer, back);
		const again = new FakeConnection(peer("device-x"));
		await services.call(again.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, again);
		expect(again.tabEvents().filter(event => event.name === "hostToolCall")).toEqual([
			{ rtab: "t1", name: "hostToolCall", arg: { ...call("handed", "momo_sessions"), resent: true } },
		]);
	});

	it("hands a kept report to its device once it is back, after this computer restarted meanwhile", async () => {
		vi.useFakeTimers();
		const keptFile = join(workDir, "kept-calls.json");
		const before = setup(10 * 60_000, { keptCallsFile: keptFile });
		const first = new FakeConnection(peer("device-x"));
		await before.services.call(first.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, first);
		await before.services.call(first.peer, "tab.start", { rtab: "t1" }, first);
		const sidecar = before.sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		sidecar.emit("events", [{ type: "agent_start" }]);
		before.services.disconnected(first.peer, first);
		sidecar.emit("hostToolCall", {
			type: "host_tool_call",
			id: "report",
			toolCallId: "c-report",
			toolName: "momo_report",
			arguments: { kind: "done", text: "finished" },
		});
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS);
		await vi.waitFor(() => expect(readFileSync(keptFile, "utf8")).toContain("kept:report"));

		// This computer quits and starts again; the device opens the session under the tab it kept.
		const after = setup(10 * 60_000, { keptCallsFile: keptFile });
		const back = new FakeConnection(peer("device-x"));
		await after.services.call(back.peer, "tab.open", { rtab: "t2", cwd: workDir, sessionPath: "/s/one.jsonl" }, back);
		await after.services.call(back.peer, "tab.start", { rtab: "t2" }, back);
		const restarted = after.sidecars[0];
		if (!restarted) throw new Error("expected a sidecar");
		const lookups = vi.spyOn(KeptCalls.prototype, "for");
		onTestFinished(() => lookups.mockRestore());
		restarted.setStatus("ready");
		restarted.emit("session", { sessionId: "s1", sessionFile: "/s/one.jsonl" });
		// The lookups triggered by ready/session are still in flight when this link goes away.
		after.services.disconnected(back.peer, back);
		const next = new FakeConnection(back.peer);
		for (let n = 0; n < 2; n++) await after.services.call(next.peer, "tab.open", { rtab: "t2", cwd: workDir }, next);
		await Promise.all(lookups.mock.results.map(lookup => lookup.value));
		const expected = {
			rtab: "t2",
			name: "hostToolCall",
			arg: expect.objectContaining({ id: "kept:report", toolName: "momo_report" }),
		};
		expect(back.tabEvents().filter(event => event.name === "hostToolCall")).toEqual([]);
		expect(next.tabEvents().filter(event => event.name === "hostToolCall")).toEqual([expected]);
	});

	it("tells the device which sign-ins its tab runs: as they start and end, and on every re-attach, link or no link", async () => {
		const { services, sidecars } = setup();
		const first = new FakeConnection(peer("device-x"));
		await services.call(first.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, first);
		await services.call(first.peer, "tab.start", { rtab: "t1" }, first);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const signIns = (conn: FakeConnection) =>
			conn
				.tabEvents()
				.filter(event => event.name === "signIn")
				.map(event => event.arg);
		const finish = Promise.withResolvers<RpcResponse>();
		sidecar.rpcClient.command = async () => finish.promise;
		const login = services.call(
			first.peer,
			"tab.command",
			{ rtab: "t1", command: { type: "login", providerId: "anthropic" } },
			first,
		);
		// A new tab tells the device no sign-in runs on it: the device's state may date from a tab that is gone.
		await vi.waitFor(() => expect(signIns(first)).toEqual([{ active: [] }, { active: ["anthropic"] }]));
		sidecar.emit("extensionUi", {
			type: "extension_ui_request",
			id: "auth",
			method: "input",
			title: "Paste private key",
		});
		expect(services.summarySources()[0]?.facts()?.ask).toBeUndefined();

		// The link drops mid-login; the sign-in runs on, and the device is told so when it is back.
		services.disconnected(first.peer, first);
		const second = new FakeConnection(peer("device-x"));
		await services.call(second.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, second);
		expect(signIns(second)).toEqual([{ active: ["anthropic"] }]);
		// `signIn` precedes `openAsks`, which the device reads against it.
		expect(second.tabEvents().map(event => event.name)).toEqual([
			"run",
			"status",
			"signIn",
			"openAsks",
			"awaitingConnection",
			"scheduledRetry",
		]);

		finish.resolve({ type: "response", command: "login", success: false, error: "denied" });
		await login;
		expect(services.summarySources()[0]?.facts()?.requests).toBeUndefined();
		expect(signIns(second)).toEqual([
			{ active: ["anthropic"] },
			{ active: [], ended: { providerId: "anthropic", error: "denied" } },
		]);

		// A sign-in that connected ends with a null error; a later re-attach finds none running.
		sidecar.rpcClient.command = async () => ({ type: "response", command: "login", success: true });
		await services.call(
			second.peer,
			"tab.command",
			{ rtab: "t1", command: { type: "login", providerId: "p" } },
			second,
		);
		expect(signIns(second).at(-1)).toEqual({ active: [], ended: { providerId: "p", error: null } });
		services.disconnected(second.peer, second);
		const third = new FakeConnection(peer("device-x"));
		await services.call(third.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, third);
		expect(signIns(third)).toEqual([{ active: [] }]);
	});

	it("replays a device's browser callback only to its tab's own running sign-in, with the flow's state, once", async () => {
		// Stock's callback server stand-in on this computer's loopback: what reached it, and the page it answers.
		const reached: string[] = [];
		const stock = createServer((request, response) => {
			reached.push(request.url ?? "");
			response.writeHead(200, { "content-type": "text/html; charset=utf-8" }).end("<p>Signed in</p>");
		});
		const listening = Promise.withResolvers<void>();
		stock.listen({ host: "127.0.0.1", port: 0 }, () => listening.resolve());
		await listening.promise;
		const port = (stock.address() as AddressInfo).port;
		try {
			const { services, sidecars } = setup();
			const x = new FakeConnection(peer("device-x"));
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
			await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
			const sidecar = sidecars[0];
			if (!sidecar) throw new Error("expected a sidecar");
			sidecar.setStatus("ready");
			const callback = (params: unknown) =>
				services.call(x.peer, SIGN_IN_CALLBACK_METHOD, params, x).catch((error: unknown) => ipcErrorCode(error));
			const redirect = `http://127.0.0.1:${port}/callback`;
			const openUrl = {
				type: "extension_ui_request",
				id: "url-1",
				method: "open_url",
				url: `https://claude.ai/oauth/authorize?code=true&redirect_uri=${encodeURIComponent(redirect)}&state=xyz`,
				launchUrl: `http://127.0.0.1:${port}/launch`,
			};

			// No sign-in runs: a page stock raised outside one is not a callback to replay.
			sidecar.emit("extensionUi", openUrl);
			expect(await callback({ rtab: "t1", path: "/callback", query: "code=abc&state=xyz" })).toBe(
				"sign_in_unavailable",
			);

			const finish = Promise.withResolvers<RpcResponse>();
			sidecar.rpcClient.command = async () => finish.promise;
			const login = services.call(
				x.peer,
				"tab.command",
				{ rtab: "t1", command: { type: "login", providerId: "anthropic" } },
				x,
			);
			await vi.waitFor(() => expect(x.tabEvents().some(event => event.name === "signIn")).toBe(true));
			sidecar.emit("extensionUi", openUrl);

			// Another path, another flow's state or none, an address the device names: refused, nothing dialed.
			expect(await callback({ rtab: "t1", path: "/launch", query: "code=abc&state=xyz" })).toBe(
				"sign_in_unavailable",
			);
			expect(await callback({ rtab: "t1", path: "/callback", query: "code=abc&state=other" })).toBe(
				"sign_in_unavailable",
			);
			expect(await callback({ rtab: "t1", path: "/callback", query: "code=abc" })).toBe("sign_in_unavailable");
			await expect(
				services.call(
					x.peer,
					SIGN_IN_CALLBACK_METHOD,
					{ rtab: "t1", path: "/callback", query: "code=abc&state=xyz", url: "http://127.0.0.1:1/x" },
					x,
				),
			).rejects.toThrow(/Invalid host.signIn.callback/);
			// Another device's tab is not reachable.
			const y = new FakeConnection(peer("device-y"));
			expect(
				ipcErrorCode(
					await services
						.call(y.peer, SIGN_IN_CALLBACK_METHOD, { rtab: "t1", path: "/callback", query: "state=xyz" }, y)
						.catch((error: unknown) => error),
				),
			).toBe("unknown_tab");
			expect(reached).toEqual([]);

			// The browser's callback reaches stock's own server here, and its page goes back to the device; once.
			expect(await callback({ rtab: "t1", path: "/callback", query: "code=abc&state=xyz" })).toEqual({
				status: 200,
				contentType: "text/html; charset=utf-8",
				body: "<p>Signed in</p>",
			});
			expect(reached).toEqual(["/callback?code=abc&state=xyz"]);
			expect(await callback({ rtab: "t1", path: "/callback", query: "code=abc&state=xyz" })).toBe(
				"sign_in_unavailable",
			);

			// A sign-in that ended takes its callback with it: a new page of the next one is needed.
			sidecar.emit("extensionUi", openUrl);
			finish.resolve({ type: "response", command: "login", success: true });
			await login;
			expect(await callback({ rtab: "t1", path: "/callback", query: "code=abc&state=xyz" })).toBe(
				"sign_in_unavailable",
			);
			expect(reached).toHaveLength(1);
		} finally {
			const closed = Promise.withResolvers<void>();
			stock.close(() => closed.resolve());
			await closed.promise;
		}
	});

	it("keeps a hosted turn running when Windows ended the session under its omp", async () => {
		const { services, sidecars } = setup();
		services.attachResume({ sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() });
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("events", [{ type: "agent_start" }]);

		// The next launch continues this turn: its marker's input stays while main lives out its last seconds.
		sidecar.emit("status", { status: "exited", cwd: workDir, sessionEnded: true });
		expect(services.resumeFacts()[0]).toMatchObject({ running: true });

		sidecar.emit("status", { status: "restarting", cwd: workDir });
		expect(services.resumeFacts()[0]).toMatchObject({ running: false });
	});

	it("logs a paired device's Stop on this host with the device and its control, and omp never sees the origin", async () => {
		const lines: Array<Record<string, string | number>> = [];
		setTurnStopLog({ write: details => lines.push(details), sessionOf: () => undefined });
		try {
			const { services, sidecars } = setup();
			const x = new FakeConnection(peer("device-x"));
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
			await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
			sidecars[0]?.setStatus("ready");
			await services.call(
				x.peer,
				"tab.command",
				{ rtab: "t1", command: { type: "abort_and_restore_queue", origin: { surface: "esc" } } },
				x,
			);
			expect(sidecars[0]?.commands).toEqual([{ type: "abort_and_restore_queue" }]);
			expect(lines).toEqual([
				{
					command: "abort_and_restore_queue",
					tab: "peer:device-x:t1",
					by: "desktop-device",
					surface: "esc",
					device: "device-x",
					session: "one.jsonl",
				},
			]);
		} finally {
			setTurnStopLog(null);
		}
	});

	it("gives this computer's resume coordinator the hosted turns: facts, Stop, asks, the wait and its Cancel", async () => {
		const { services, sidecars } = setup();
		const resume = { sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() };
		services.attachResume(resume);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const fact = () => services.resumeFacts()[0];
		expect(fact()).toMatchObject({ tabId: "peer:device-x:t1", peer: "device-x", sessionFile: "/s/one.jsonl" });
		expect(services.tabForSession("/s/one.jsonl", "device-x")).toBe("peer:device-x:t1");
		expect(services.tabForSession("/s/one.jsonl", "device-y")).toBeNull();

		resume.sync.mockClear();
		sidecar.emit("events", [{ type: "agent_start" }]);
		expect(fact()).toMatchObject({ running: true, stopped: false, awaitingUi: false });
		expect(resume.sync).toHaveBeenCalled();

		// An ask the device answers, and one omp withdraws.
		sidecar.emit("extensionUi", { type: "extension_ui_request", id: "ask-1", method: "confirm", title: "?" });
		expect(fact()?.awaitingUi).toBe(true);
		await services.call(
			x.peer,
			"tab.sideChannel",
			{ rtab: "t1", frame: { type: "extension_ui_response", id: "ask-1" } },
			x,
		);
		expect(fact()?.awaitingUi).toBe(false);
		sidecar.emit("extensionUi", {
			type: "extension_ui_request",
			id: "ask-2",
			method: "select",
			title: "?",
			options: [],
		});
		sidecar.emit("extensionUi", { type: "extension_ui_request", id: "c", method: "cancel", targetId: "ask-2" });
		expect(fact()?.awaitingUi).toBe(false);

		// A network failure: the outcome reaches the rules before the device sees the events.
		resume.sync.mockImplementation(() => {
			if (fact()?.lastRun) services.setAwaitingConnection("peer:device-x:t1", true);
		});
		sidecar.emit("events", [
			{
				type: "agent_end",
				messages: [{ role: "assistant", content: [], stopReason: "error", errorMessage: "fetch failed" }],
			},
		]);
		expect(fact()).toMatchObject({ running: false, awaitingConnection: true, lastRun: { stopReason: "error" } });
		expect(
			x
				.tabEvents()
				.slice(-2)
				.map(event => event.name),
		).toEqual(["awaitingConnection", "events"]);
		resume.sync.mockImplementation(() => {});

		// The device lost this computer and came back: it is told the wait still holds.
		services.disconnected(x.peer, x);
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir }, back);
		expect(back.tabEvents()).toContainEqual({ rtab: "t1", name: "awaitingConnection", arg: true });
		await services.call(back.peer, "tab.cancelWait", { rtab: "t1" }, back);
		expect(resume.cancelWait).toHaveBeenCalledWith("peer:device-x:t1");
		services.setAwaitingConnection("peer:device-x:t1", false);
		expect(back.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "awaitingConnection", arg: false });

		// The device's Stop: nothing continues the turn after a crash.
		sidecar.emit("events", [{ type: "agent_start" }]);
		await services.call(back.peer, "tab.command", { rtab: "t1", command: { type: "abort" } }, back);
		expect(fact()?.stopped).toBe(true);
	});

	// Review M1 and minor 5: a device's own hosted tab has no window to count its moves, and an idle held tab's new file
	// ran no rules, so a wait held there outlived a switch (and a first turn's wait never saw one at all).
	it("counts a device's session or branch move on its own hosted tab for the resume rules, and wakes them when a held tab's file moves", async () => {
		const { services, sidecars } = setup();
		const resume = { sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() };
		services.attachResume(resume);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const fact = () => services.resumeFacts()[0];
		expect(fact()?.touched).toBeUndefined();

		resume.sync.mockClear();
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "switch_leaf", entryId: "e1" } }, x);
		expect(fact()?.touched).toBe(1);
		expect(resume.sync).toHaveBeenCalled();
		// A cancelled move, and Branch from here (another window's new session), move nothing.
		sidecar.rpcClient.command = async command => ({
			type: "response",
			command: command.type,
			success: true,
			data: { cancelled: true },
		});
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "new_session" } }, x);
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "fork_from", entryId: "e1" } }, x);
		expect(fact()?.touched).toBe(1);

		// The wait holds on the idle tab; its omp reports another session file: the rules look at once.
		services.setAwaitingConnection("peer:device-x:t1", true);
		resume.sync.mockClear();
		sidecar.emit("session", { sessionId: "s2", sessionFile: "/s/two.jsonl" });
		expect(fact()?.sessionFile).toBe("/s/two.jsonl");
		expect(resume.sync).toHaveBeenCalled();
	});

	// A11: a prompt the person types on the device while this computer's continuation of the tab is on its way.
	it("counts a device's own prompt on its hosted tab for the resume rules, never an agent's wrapped message or another command", async () => {
		const { services, sidecars } = setup();
		const resume = { sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() };
		services.attachResume(resume);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		sidecars[0]?.setStatus("ready");
		const fact = () => services.resumeFacts()[0];
		expect(fact()?.prompted).toBeUndefined();

		resume.sync.mockClear();
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "prompt", message: "hello" } }, x);
		expect(fact()?.prompted).toBe(1);
		expect(resume.sync).toHaveBeenCalled();
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "follow_up", message: "more" } }, x);
		expect(fact()?.prompted).toBe(2);

		const wrapped = wrapAgentMessage("do it", "an agent");
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "prompt", message: wrapped } }, x);
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "get_state" } }, x);
		expect(fact()?.prompted).toBe(2);
	});

	// Finding 3: `touched` counts a move after its answer, so the resume rules must not judge a tab while one is on its way,
	// and a move that timed out (omp may have run it: `switch_leaf` with a summary outlives the renderer's 8 s) counts too.
	it("holds the resume rules while a device's move is on its way, and counts one whose command timed out", async () => {
		const { services, sidecars } = setup();
		const resume = { sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() };
		services.attachResume(resume);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const id = "peer:device-x:t1";
		const ticks = async () => {
			for (let i = 0; i < 30; i++) await Promise.resolve();
		};

		const answer = Promise.withResolvers<RpcResponse>();
		sidecar.rpcClient.command = () => answer.promise;
		const call = services.call(
			x.peer,
			"tab.command",
			{ rtab: "t1", command: { type: "switch_leaf", entryId: "e1" } },
			x,
		);
		const outcome = call.then(
			() => "answered",
			(error: unknown) => (error instanceof RpcTimeoutError ? "timeout" : "failed"),
		);
		let quiet = false;
		void services.movesSettled(id).then(() => {
			quiet = true;
		});
		await ticks();
		expect(quiet).toBe(false);
		expect(services.resumeFacts()[0]?.touched).toBeUndefined();

		answer.reject(new RpcTimeoutError(8_000, "switch_leaf"));
		expect(await outcome).toBe("timeout");
		await ticks();
		expect(services.resumeFacts()[0]?.touched).toBe(1);
		expect(resume.sync).toHaveBeenCalled();
		expect(quiet).toBe(true);

		// A move that answered cancelled counts nothing, and nothing is left in flight.
		sidecar.rpcClient.command = async command => ({
			type: "response",
			command: command.type,
			success: true,
			data: { cancelled: true },
		});
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "new_session" } }, x);
		expect(services.resumeFacts()[0]?.touched).toBe(1);
		await services.movesSettled(id);
	});

	it("revives a marked hosted tab after a relaunch: asleep until resumed, then the device's reopen attaches it", async () => {
		vi.useFakeTimers();
		const { services, sidecars } = setup(1_000);
		const x = peer("device-x");
		const marker = { tab: "peer:device-x:t1", cwd: workDir, kind: "agent" as const, sessionPath: "/s/one.jsonl" };
		expect(services.reviveTab(x, { ...marker, tab: "peer:device-y:t1" })).toBeNull();
		expect(services.reviveTab(x, marker)).toBe("peer:device-x:t1");
		expect(services.reviveTab(x, marker)).toBe("peer:device-x:t1");
		expect(sidecars).toHaveLength(1);
		expect(sidecars[0]?.started).toEqual([]);

		expect(services.startTab("peer:device-x:t1")).toBe(sidecars[0]);
		expect(sidecars[0]?.started).toEqual([{ resume: "/s/one.jsonl" }]);
		sidecars[0]?.setStatus("ready");

		const conn = new FakeConnection(x);
		const reopened = await services.call(x, "tab.open", { rtab: "t1", cwd: workDir }, conn);
		expect(reopened).toEqual({ cwd: workDir, kind: "agent", attached: true });
		vi.advanceTimersByTime(5_000);
		expect(sidecars[0]?.disposed).toBe(false);

		// A device that never comes back: the revived tab closes like a dropped connection's.
		services.reviveTab(x, { ...marker, tab: "peer:device-x:t2", sessionPath: "/s/two.jsonl" });
		vi.advanceTimersByTime(1_000);
		expect(sidecars[1]?.disposed).toBe(true);
	});

	it("revives a device's turn on a session a window here holds in that window's omp, never a second omp on the file", async () => {
		// The Mac mini, 17 Nov 2026: the relaunch restored a window's tab on the seuoffice session and then revived the
		// desktop's turn on it with an omp of its own; the window's tab then waited for that omp's lease for good.
		const context = setup();
		const window = new FakeHostSidecar(workDir, "agent");
		context.local.views.set("/s/shared.jsonl", window);
		context.local.owned.set("/s/shared.jsonl", { tabId: "w1", winId: 1 });
		const x = peer("device-x");
		const marker = { tab: "peer:device-x:t1", cwd: workDir, kind: "agent" as const, sessionPath: "/s/shared.jsonl" };
		// The relaunch's continuation runs in the window's tab: the resume reads that tab's facts, and the device's tab,
		// a view, has none (a continuation keyed to it was dropped by the next sync: the Mac mini, 17 Nov 2026, 10:46Z).
		expect(context.services.reviveTab(x, marker)).toBe("w1");
		expect(context.services.resumeFacts()).toEqual([]);
		expect(context.sidecars).toEqual([]);
		expect(context.local.viewed).toEqual([
			{ origin: { deviceId: "device-x", name: "device-x" }, hostName: "Host B" },
		]);
		window.setStatus("ready");

		// The device comes back to the tab it had: it views that same omp.
		const conn = new FakeConnection(x);
		expect(await context.services.call(x, "tab.open", { rtab: "t1", cwd: workDir }, conn)).toEqual({
			cwd: workDir,
			kind: "agent",
			attached: true,
		});
		expect(context.sidecars).toEqual([]);

		// The device relaunched and its old tab is gone: it opens the session in a new tab (the desktop's 15d15e7d…), which
		// takes over the revived one, still on the window's omp.
		const fresh = await context.services.call(
			x,
			"tab.open",
			{ rtab: "t2", cwd: workDir, sessionPath: "/s/shared.jsonl" },
			new FakeConnection(x),
		);
		expect(fresh).toMatchObject({ attached: true });
		expect(context.services.startTab("peer:device-x:t1")).toBe(window);
		expect(context.sidecars).toEqual([]);
	});

	it("continues a device's revived turn on a session another device's tab here runs in that tab, whose facts the resume reads", async () => {
		const context = setup();
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const holder = context.sidecars[0];
		if (!holder) throw new Error("expected a sidecar");
		holder.setStatus("ready");
		holder.emit("session", { sessionId: "s1", sessionFile: "/s/held.jsonl" });
		const marker = { tab: "peer:device-y:u1", cwd: workDir, kind: "agent" as const, sessionPath: "/s/held.jsonl" };
		expect(context.services.reviveTab(peer("device-y"), marker)).toBe("peer:device-x:t1");
		expect(context.services.resumeFacts().map(fact => fact.tabId)).toEqual(["peer:device-x:t1"]);
		expect(context.sidecars).toHaveLength(1);
	});

	it("joins a device's new tab, and a window, to the omp its revived turn runs when no window held the session", async () => {
		const context = setup();
		const x = peer("device-x");
		const marker = { tab: "peer:device-x:t1", cwd: workDir, kind: "agent" as const, sessionPath: "/s/kept.jsonl" };
		const revived = context.services.reviveTab(x, marker);
		if (!revived) throw new Error("expected a revived tab");
		context.services.startTab(revived);
		const omp = context.sidecars[0];
		omp?.setStatus("ready");
		expect(context.sidecars).toHaveLength(1);

		// The device relaunched and its tab that ran the turn is gone; it opens the session again in another tab.
		const opened = await context.services.call(
			x,
			"tab.open",
			{ rtab: "t2", cwd: workDir, sessionPath: "/s/kept.jsonl" },
			new FakeConnection(x),
		);
		expect(opened).toMatchObject({ attached: true });
		// A window of this computer opening it views the same omp.
		expect(context.services.viewSession("/s/kept.jsonl")?.statusPayload.status).toBe("ready");
		expect(context.sidecars).toHaveLength(1);
	});

	it("lets a revived turn with no device run to its end: the grace closes only an idle tab, and its fact stays meanwhile", async () => {
		vi.useFakeTimers();
		const { services, sidecars } = setup(1_000);
		services.attachResume({ sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() });
		const x = peer("device-x");
		const fact = (id: string) => services.resumeFacts().find(entry => entry.tabId === id);

		// Continued after a relaunch; the device never comes back.
		const busy = services.reviveTab(x, {
			tab: "peer:device-x:t1",
			cwd: workDir,
			kind: "agent",
			sessionPath: "/s/1.jsonl",
		});
		if (!busy) throw new Error("expected a revived tab");
		services.startTab(busy);
		sidecars[0]?.setStatus("ready");
		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		vi.advanceTimersByTime(5_000);
		expect(sidecars[0]?.disposed).toBe(false);
		expect(fact(busy)).toMatchObject({ running: true });
		sidecars[0]?.emit("events", [{ type: "agent_end" }]);
		expect(fact(busy)).toMatchObject({ running: false });
		// Idle now: the next grace period closes it.
		vi.advanceTimersByTime(1_000);
		expect(sidecars[0]?.disposed).toBe(true);
		expect(fact(busy)).toBeUndefined();

		// Held for this computer's connection: the turn has not run yet, so the tab waits too.
		const held = services.reviveTab(x, {
			tab: "peer:device-x:t2",
			cwd: workDir,
			kind: "agent",
			sessionPath: "/s/2.jsonl",
		});
		if (!held) throw new Error("expected a revived tab");
		services.setAwaitingConnection(held, true);
		vi.advanceTimersByTime(5_000);
		expect(sidecars[1]?.disposed).toBe(false);
		services.setAwaitingConnection(held, false);
		services.startTab(held);
		sidecars[1]?.setStatus("ready");
		sidecars[1]?.emit("events", [{ type: "agent_start" }]);
		expect(sidecars[1]?.disposed).toBe(false);
		// The device came back after all: its tab stays when the turn ends.
		const conn = new FakeConnection(x);
		await services.call(x, "tab.open", { rtab: "t2", cwd: workDir }, conn);
		sidecars[1]?.emit("events", [{ type: "agent_end" }]);
		vi.advanceTimersByTime(5_000);
		expect(sidecars[1]?.disposed).toBe(false);
	});

	// 12 Nov 2026: a tab hosted for the paired desktop ended its turns at the model's weekly limit and sat there. Its
	// wait is this computer's (turn-resume.ts), and the device is where a person sees and cancels it.
	it("shows a hosted tab's wait for a provider's limit on its device, takes the device's Cancel, and keeps the tab while the device is away", async () => {
		vi.useFakeTimers();
		vi.setSystemTime(100_000);
		const { services, sidecars } = setup(1_000);
		const cancelWait = vi.fn();
		services.attachResume({ sync: vi.fn(), cancelWait, relaunchContinuation: vi.fn() });
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		sidecars[0]?.setStatus("ready");
		const id = services.resumeFacts()[0]?.tabId ?? "";

		// The resume rules armed the wait: what is left of it, never this computer's clock.
		services.setScheduledRetry(id, { at: 100_000 + 3_600_000, attempt: 1, limit: true });
		expect(x.tabEvents().at(-1)).toEqual({
			rtab: "t1",
			name: "scheduledRetry",
			arg: { remainingMs: 3_600_000, attempt: 1, limit: true },
		});
		await services.call(x.peer, "tab.cancelWait", { rtab: "t1" }, x);
		expect(cancelWait).toHaveBeenCalledWith(id);

		// The device is gone for five grace periods: the waiting tab and its omp stay, and the device reads the wait
		// again when it is back.
		services.disconnected(x.peer, x);
		vi.advanceTimersByTime(5_000);
		expect(sidecars[0]?.disposed).toBe(false);
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, back);
		expect(back.tabEvents().at(-1)).toEqual({
			rtab: "t1",
			name: "scheduledRetry",
			arg: { remainingMs: 3_595_000, attempt: 1, limit: true },
		});

		// The wait is over (the retry went out, or it was called off): an idle tab is the grace's again.
		services.setScheduledRetry(id, undefined);
		expect(back.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "scheduledRetry", arg: null });
		services.disconnected(back.peer, back);
		vi.advanceTimersByTime(1_000);
		expect(sidecars[0]?.disposed).toBe(true);
	});

	it("tells the resume rules when a device tab's omp dies under its background work, so this computer continues it", async () => {
		const { services, sidecars } = setup();
		const resume = { sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() };
		services.attachResume(resume);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const omp = sidecars[0];
		omp?.setStatus("ready");
		omp?.emit("events", [{ type: "agent_start" }]);
		omp?.emit("events", [{ type: "agent_end" }]);
		omp?.emit("promptResult", { type: "prompt_result", sessionSettled: false });
		expect(services.resumeFacts()[0]).toMatchObject({ running: true, settling: true, peer: "device-x" });
		expect(services.resumeFacts()[0]).not.toHaveProperty("exits");

		resume.sync.mockClear();
		omp?.setStatus("restarting");
		expect(services.resumeFacts()[0]).toMatchObject({ running: false, exits: 1 });
		expect(resume.sync).toHaveBeenCalled();
	});

	it("lists a revived tab whose relaunch continuation has not started its turn yet as kept for its relaunched device", async () => {
		// 2 Nov 2026: this computer relaunched for an update and continued two of a Mac's tabs; the Mac relaunched seconds
		// later and asked `tabs.kept` while one continuation's restore had answered but stock had not started the turn yet.
		// That tab was left out, so the Mac's restored tab stayed "not started" while its turn ran on here unseen.
		const { services, sidecars } = setup();
		const continuing = new Set<string>();
		services.attachResume({
			sync: vi.fn(),
			cancelWait: vi.fn(),
			relaunchContinuation: tabId => (continuing.has(tabId) ? "after_restore" : "now"),
		});
		const x = peer("device-x");
		const revive = (rtab: string) => {
			const id = services.reviveTab(x, {
				tab: `peer:device-x:${rtab}`,
				cwd: workDir,
				kind: "agent",
				sessionPath: `/s/${rtab}.jsonl`,
			});
			if (!id) throw new Error("expected a revived tab");
			continuing.add(id);
			services.startTab(id);
			return id;
		};
		const started = revive("started");
		const owed = revive("owed");
		for (const sidecar of sidecars) sidecar.setStatus("ready");
		// One continuation's turn is on; the other's restore answered and stock schedules its turn for later.
		sidecars[0]?.emit("events", [{ type: "agent_start" }]);
		continuing.delete(started);

		const kept = async () => {
			const reply = (await services.call(x, "tabs.kept", {}, new FakeConnection(x))) as { tabs: KeptTab[] };
			return reply.tabs.map(tab => [tab.rtab, tab.state]);
		};
		expect(await kept()).toEqual([
			["started", "running"],
			["owed", "running"],
		]);

		// The continuation found nothing to continue: the idle tab is left to its grace.
		continuing.delete(owed);
		expect(await kept()).toEqual([["started", "running"]]);
	});

	it("pushes one sessions.changed per burst that changed the list to every connected device, and drops a revoked peer's tabs", async () => {
		vi.useFakeTimers();
		const row = (path: string, size: number) => ({
			path,
			id: path,
			title: path,
			cwd: workDir,
			firstMessage: "",
			size,
		});
		let rows = [row("/s/a.jsonl", 1)];
		const { services, sidecars } = setup(60_000, {
			sessionIndex: {
				list: async () => rows,
				kindFor: async () => "agent",
				recordedCwd: async () => workDir,
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "sessions.list", { scope: "global" }, y);
		const heard = (conn: FakeConnection) => conn.events.filter(entry => entry.event === "sessions.changed");

		rows = [row("/s/a.jsonl", 2)];
		services.sessionsChanged();
		services.sessionsChanged();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(heard(x)).toHaveLength(1);
		expect(heard(y)).toHaveLength(1);
		// A change that left every row as it was (a subagent's journal grew) says nothing.
		services.sessionsChanged();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(heard(y)).toHaveLength(1);

		services.dropPeer("device-x");
		expect(sidecars[0]?.disposed).toBe(true);
	});

	it("answers an agent's list with hidden rows emptied, and says so while its index has read nothing", async () => {
		const row = (path: string, title: string) => ({ path, id: path, title, cwd: workDir, firstMessage: title });
		let known: ReturnType<typeof row>[] | null = null;
		const { services } = setup(60_000, {
			sessionIndex: {
				list: async () => known ?? [],
				listStored: async () => known,
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const device = new FakeConnection(peer("device-agent"));
		const ask = () => services.call(device.peer, "sessions.list", { scope: "global", forAgents: true }, device);
		expect(await ask()).toEqual({ forAgents: true, ready: false, sessions: [] });
		known = [row("/hidden/session.jsonl", "SECRET-TITLE"), row("/s/shown.jsonl", "Shown")];
		const answer = (await ask()) as { ready: boolean; sessions: (SessionInfo & { agentHidden?: true })[] };
		expect(answer.ready).toBe(true);
		expect(JSON.stringify(answer)).not.toContain("SECRET-TITLE");
		expect(answer.sessions.map(entry => [entry.path, entry.agentHidden ?? false])).toEqual([
			["/hidden/session.jsonl", true],
			["/s/shown.jsonl", false],
		]);
	});

	it("sends a device that keeps a numbered copy what changed, and the version with its read", async () => {
		vi.useFakeTimers();
		const row = (path: string, size: number) => ({
			path,
			id: path,
			title: path,
			cwd: workDir,
			firstMessage: "",
			size,
		});
		let rows = [row("/s/a.jsonl", 1), row("/s/b.jsonl", 1)];
		const { services } = setup(60_000, {
			sessionIndex: { list: async () => rows } as unknown as HostServicesDeps["sessionIndex"],
		});
		const numbered = Object.assign(new FakeConnection(peer("device-new")), {
			slim: { ...linkSlimFixture(false), sessionLists: true },
		});
		const older = new FakeConnection(peer("device-old"));
		const first = (await services.call(
			numbered.peer,
			"sessions.list",
			{ scope: "global", versioned: true },
			numbered,
		)) as {
			version: string;
			sessions: SessionInfo[];
		};
		expect(first.sessions.map(entry => entry.path)).toEqual(["/s/a.jsonl", "/s/b.jsonl"]);
		// An older device's read gets the rows alone.
		expect(await services.call(older.peer, "sessions.list", { scope: "global" }, older)).toEqual(first.sessions);

		rows = [row("/s/a.jsonl", 9)];
		services.sessionsChanged();
		await vi.advanceTimersByTimeAsync(1_000);
		const delta = numbered.events.find(entry => entry.event === "sessions.changed")?.data as {
			base: string;
			set: SessionInfo[];
			remove: string[];
		};
		expect(delta).toMatchObject({ base: first.version, remove: ["/s/b.jsonl"] });
		expect(delta.set.map(entry => [entry.path, entry.size])).toEqual([["/s/a.jsonl", 9]]);
		expect(older.events.filter(entry => entry.event === "sessions.changed").map(entry => entry.data)).toEqual([null]);
	});

	it("serves a saved session's transcript to a device's agent, never one this computer's user hid", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		expect(await services.call(x.peer, "sessions.messages", { sessionPath: "/s/a.jsonl" }, x)).toEqual([
			{ role: "user", content: "read /s/a.jsonl", timestamp: 1 },
		]);
		await expect(
			services.call(x.peer, "sessions.messages", { sessionPath: "/hidden/session.jsonl" }, x),
		).rejects.toThrow("hid that session");
	});

	it("answers sessions.pace with the index's pace, null when there is none, and refuses a hidden session", async () => {
		const pace = {
			wallS: 60,
			toolS: 0,
			modelS: 60,
			idleS: 0,
			modelCalls: 3,
			outputTokens: 0,
			tools: {},
			thinkGaps: [1],
			polls: 0,
		};
		const { services } = setup(60_000, {
			sessionIndex: {
				list: async () => [],
				relist: () => {},
				searchContent: async () => [],
				kindFor: async () => "chat",
				recordedCwd: async () => null,
				deleteSession: async () => {},
				moveSession: async (path: string) => path,
				sessionsDir: join(workDir, "sessions"),
				readMessages: async () => [],
				pace: async (path: string) => (path === "/s/a.jsonl" ? pace : undefined),
			},
		});
		const x = new FakeConnection(peer("device-x"));
		expect(await services.call(x.peer, "sessions.pace", { sessionPath: "/s/a.jsonl" }, x)).toEqual(pace);
		expect(await services.call(x.peer, "sessions.pace", { sessionPath: "/s/none.jsonl" }, x)).toBeNull();
		await expect(services.call(x.peer, "sessions.pace", { sessionPath: "/hidden/session.jsonl" }, x)).rejects.toThrow(
			"hid that session",
		);
	});

	it("names who opened each session it lists to a device, and says null where it knows none", async () => {
		const row = (path: string) => ({ path, id: path, title: path, cwd: workDir, firstMessage: "" });
		const { services } = setup(60_000, {
			sessionIndex: {
				list: async () => [row("/s/boss.jsonl"), row("/s/kid.jsonl")],
			} as unknown as HostServicesDeps["sessionIndex"],
			sessionOpeners: () => new Map([["/s/kid.jsonl", "/s/boss.jsonl"]]),
		});
		const x = new FakeConnection(peer("device-x"));
		const rows = (await services.call(x.peer, "sessions.list", { scope: "global" }, x)) as SessionInfo[];
		// `null`, not absent: a device tells this host's rows from an older host's, which name nobody.
		expect(rows.map(entry => [entry.path, entry.openedBySession])).toEqual([
			["/s/boss.jsonl", null],
			["/s/kid.jsonl", "/s/boss.jsonl"],
		]);
	});

	it("publishes a person-close from the index but never lets it override a reopened host tab", async () => {
		const child = "/s/kid.jsonl";
		const openers = new Map<string, string>();
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [{ path: child, openedBySession: "/s/original.jsonl", personClosedChild: true }],
			} as unknown as HostServicesDeps["sessionIndex"],
			sessionOpeners: () => openers,
		});
		const x = new FakeConnection(peer("device-x"));
		const list = () => services.call(x.peer, "sessions.list", { scope: "global" }, x);
		expect(await list()).toEqual([{ path: child, openedBySession: "/s/original.jsonl", personClosedChild: true }]);
		local.owned.set(child, { tabId: "new-tab", winId: 1 });
		openers.set(child, "/s/new-opener.jsonl");
		services.listingChanged();
		expect(await list()).toEqual([{ path: child, openedBySession: "/s/new-opener.jsonl", heldOnHost: true }]);
	});

	it("decorates non-OMP journal and unsaved live rows with their opener via viewPath or liveRef (#90)", async () => {
		const openers = new Map<string, string>([["agy-worker-1", "agy-momo-home"]]);
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [
					{
						path: "momo-journal:antigravity:j1",
						viewPath: "agy-worker-1",
						liveRef: "momo-live:w1",
						ownerTabId: "tab-w1",
						heldOnHost: true,
					},
					{
						path: "momo-live:w2",
						liveRef: "momo-live:w2",
						ownerTabId: "tab-w2",
						heldOnHost: true,
						openedBySession: "agy-momo-home",
					},
				],
			} as unknown as HostServicesDeps["sessionIndex"],
			sessionOpeners: () => openers,
		});
		local.owned.set("agy-worker-1", { tabId: "tab-w1", winId: 1 });
		const x = new FakeConnection(peer("device-x"));
		const rows = (await services.call(x.peer, "sessions.list", { scope: "global" }, x)) as SessionInfo[];
		expect(rows.map(r => [r.path, r.openedBySession, r.heldOnHost])).toEqual([
			["momo-journal:antigravity:j1", "agy-momo-home", true],
			["momo-live:w2", "agy-momo-home", true],
		]);
	});

	it("tells a device which listed sessions a tab here holds, so it keeps their rows as this computer's sidebar does", async () => {
		const row = (path: string) => ({ path, id: path, title: path, cwd: workDir, firstMessage: "" });
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [row("/s/open.jsonl"), row("/s/hosted.jsonl"), row("/s/stored.jsonl")],
				kindFor: async () => "agent",
				recordedCwd: async () => workDir,
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		// A window here holds one; another device runs one here.
		local.owned.set("/s/open.jsonl", { tabId: "w1", winId: 1 });
		const y = new FakeConnection(peer("device-y"));
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/hosted.jsonl" }, y);
		const x = new FakeConnection(peer("device-x"));
		const rows = (await services.call(x.peer, "sessions.list", { scope: "global" }, x)) as SessionInfo[];
		expect(rows.map(entry => [entry.path, entry.heldOnHost === true])).toEqual([
			["/s/open.jsonl", true],
			["/s/hosted.jsonl", true],
			["/s/stored.jsonl", false],
		]);
	});

	it("tells devices to read the list again when a tab here takes or lets go of a session, and only then", async () => {
		vi.useFakeTimers();
		const row = (path: string) => ({ path, id: path, title: path, cwd: workDir, firstMessage: "" });
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [row("/s/a.jsonl"), row("/s/b.jsonl")],
				kindFor: async () => "agent",
				recordedCwd: async () => workDir,
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const x = new FakeConnection(peer("device-x"));
		const heard = () => x.events.filter(entry => entry.event === "sessions.changed").length;
		const settle = () => vi.advanceTimersByTimeAsync(1_000);
		// Nobody read the list yet: nothing to correct.
		local.owned.set("/s/early.jsonl", { tabId: "w0", winId: 1 });
		services.listingChanged();
		await settle();
		expect(heard()).toBe(0);
		await services.call(x.peer, "sessions.list", { scope: "global" }, x);

		// A window here opens a stored session, closes it again; a nudge that changed nothing says nothing.
		local.owned.set("/s/a.jsonl", { tabId: "w1", winId: 1 });
		services.listingChanged();
		await settle();
		expect(heard()).toBe(1);
		services.listingChanged();
		await settle();
		expect(heard()).toBe(1);
		local.owned.delete("/s/a.jsonl");
		services.listingChanged();
		await settle();
		expect(heard()).toBe(2);

		// A device's tab here on a stored session, and its close.
		const y = new FakeConnection(peer("device-y"));
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/b.jsonl" }, y);
		await settle();
		expect(heard()).toBe(3);
		services.dropPeer("device-y");
		await settle();
		expect(heard()).toBe(4);
	});

	it("tells this computer's windows which sessions any window's tab holds, idle ones too, and only when that changed", () => {
		const { services, local } = setup();
		const heard: string[][] = [];
		services.onWindowHeldSessionsChange(() => heard.push([...services.windowHeldSessions()]));

		// Nothing held, nothing to say; an idle tab of a window takes a session; a nudge that changed nothing says nothing.
		services.listingChanged();
		expect(heard).toEqual([]);
		local.owned.set("/s/idle.jsonl", { tabId: "w1", winId: 2 });
		services.listingChanged();
		services.listingChanged();
		expect(heard).toEqual([["/s/idle.jsonl"]]);
		local.owned.delete("/s/idle.jsonl");
		services.listingChanged();
		expect(heard).toEqual([["/s/idle.jsonl"], []]);
	});

	// formal/session-listing F3 (HeldConverges): the host compares with the snapshot the latest read of ANY device
	// recorded, so every change of what a tab holds has to be announced when it happens. The pool's let-go on a
	// session-id change calls listingChanged too (`SidecarPool.onSessionFilesChanged`, sidecar-pool.test.ts).
	it("a device that listed a session as held hears of it when a window's tab lets go of it, even when another device reads the list before the tab closes", async () => {
		vi.useFakeTimers();
		const row = (path: string) => ({ path, id: path, title: path, cwd: workDir, firstMessage: "" });
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [row("/s/w.jsonl")],
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const a = new FakeConnection(peer("device-a"));
		const b = new FakeConnection(peer("device-b"));
		// A window here holds the session; device A lists it as held.
		local.owned.set("/s/w.jsonl", { tabId: "w1", winId: 1 });
		const rowsA = (await services.call(a.peer, "sessions.list", { scope: "global" }, a)) as SessionInfo[];
		expect(rowsA[0]?.heldOnHost).toBe(true);
		// The window's omp reports another sessionId: the pool lets the file go and says so.
		local.owned.delete("/s/w.jsonl");
		services.listingChanged();
		// Device B reads the list before the tab closes: the host's snapshot is now B's listing.
		const rowsB = (await services.call(b.peer, "sessions.list", { scope: "global" }, b)) as SessionInfo[];
		expect(rowsB[0]?.heldOnHost).toBeUndefined();
		// The tab closes: the listing equals B's snapshot, so nothing more is said, and A heard already.
		services.listingChanged();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(a.events.filter(entry => entry.event === "sessions.changed").length).toBe(1);
	});

	// Control for the case above: the same steps without device B's read in the gap tell device A.
	it("control for F3: without another device's read in the gap, the close is announced to the device that listed the session as held", async () => {
		vi.useFakeTimers();
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [{ path: "/s/w.jsonl", id: "w", title: "w", cwd: workDir, firstMessage: "" }],
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const a = new FakeConnection(peer("device-a"));
		local.owned.set("/s/w.jsonl", { tabId: "w1", winId: 1 });
		await services.call(a.peer, "sessions.list", { scope: "global" }, a);
		local.owned.delete("/s/w.jsonl");
		services.listingChanged();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(a.events.filter(entry => entry.event === "sessions.changed").length).toBeGreaterThan(0);
	});

	it("a device's folder read (scope local) in the gap does not swallow the close the shared list owes the others", async () => {
		vi.useFakeTimers();
		const { services, local } = setup(60_000, {
			sessionIndex: {
				list: async () => [{ path: "/s/w.jsonl", id: "w", title: "w", cwd: workDir, firstMessage: "" }],
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const a = new FakeConnection(peer("device-a"));
		const b = new FakeConnection(peer("device-b"));
		local.owned.set("/s/w.jsonl", { tabId: "w1", winId: 1 });
		await services.call(a.peer, "sessions.list", { scope: "global" }, a);
		// The window's tab lets go; before it is announced, device B reads one folder's sessions.
		local.owned.delete("/s/w.jsonl");
		await services.call(b.peer, "sessions.list", { scope: "local", cwd: workDir }, b);
		services.listingChanged();
		await vi.advanceTimersByTimeAsync(1_000);
		expect(a.events.filter(entry => entry.event === "sessions.changed").length).toBeGreaterThan(0);
	});

	it("tells a device which listed children its review list holds failed or unlanded, and forgets what landed", async () => {
		const paths = ["/s/failed.jsonl", "/s/unmerged.jsonl", "/s/clean.jsonl", "/s/elsewhere.jsonl"];
		const { services } = setup(60_000, {
			sessionIndex: {
				list: async () => paths.map(path => ({ path, id: path, title: path, cwd: workDir, firstMessage: "" })),
			} as unknown as HostServicesDeps["sessionIndex"],
		});
		const item = (sessionPath: string, extra: Partial<AgentReviewItem>): AgentReviewItem => ({
			tabId: sessionPath,
			sessionPath,
			title: sessionPath,
			state: "needs-review",
			commitsAhead: 0,
			files: 0,
			added: 0,
			removed: 0,
			uncommitted: 0,
			answer: "",
			...extra,
		});
		const x = new FakeConnection(peer("device-x"));
		const problems = async () =>
			((await services.call(x.peer, "sessions.list", { scope: "global" }, x)) as SessionInfo[]).map(
				entry => entry.childProblem,
			);
		services.agentReviewChanged("/s/boss.jsonl", {
			items: [
				item("/s/failed.jsonl", { failed: true }),
				item("/s/unmerged.jsonl", { branch: "omp/agent/x", commitsAhead: 2 }),
				item("/s/clean.jsonl", { branch: "omp/agent/y" }),
				// One the opener runs on another device is that device's row.
				item("/s/elsewhere.jsonl", { failed: true, device: "dev-3" }),
			],
			usage: {},
		});
		expect(await problems()).toEqual(["failed", "unmerged", undefined, undefined]);
		services.agentReviewChanged("/s/boss.jsonl", { items: [], usage: {} });
		expect(await problems()).toEqual([undefined, undefined, undefined, undefined]);
	});

	it("reports which devices have a host tab running a turn, through settle, restart and close", async () => {
		const { services, sidecars } = setup();
		const changes = vi.fn();
		services.onRunningChange(changes);
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		const [xTab, yTab] = sidecars;
		if (!xTab || !yTab) throw new Error("expected two sidecars");
		xTab.setStatus("ready");
		yTab.setStatus("ready");
		expect(services.runningPeers()).toEqual([]);

		xTab.emit("events", [{ type: "agent_start" }]);
		expect(services.runningPeers()).toEqual(["device-x"]);
		expect(changes).toHaveBeenCalledTimes(1);

		// The prompt yielded but background work can still wake it: agent_end is not the end.
		xTab.emit("promptResult", { type: "prompt_result", agentInvoked: true, sessionSettled: false });
		xTab.emit("events", [{ type: "agent_end" }]);
		services.disconnected(x.peer, x);
		expect(services.runningPeers()).toEqual(["device-x"]);
		xTab.emit("sessionSettled", { type: "session_settled" });
		expect(services.runningPeers()).toEqual([]);
		expect(changes).toHaveBeenCalledTimes(2);

		// A restart ends the run; closing a running tab does too.
		yTab.emit("events", [{ type: "agent_start" }]);
		yTab.setStatus("restarting");
		expect(services.runningPeers()).toEqual([]);
		yTab.setStatus("ready");
		yTab.emit("events", [{ type: "agent_start" }]);
		expect(services.runningPeers()).toEqual(["device-y"]);
		await services.call(y.peer, "tab.close", { rtab: "t1" }, y);
		expect(services.runningPeers()).toEqual([]);
		expect(changes).toHaveBeenCalledTimes(6);
	});

	it("moves hosted tabs to a newly updated omp: idle ones now on their session, a busy one when its turn ends", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		const [xTab, yTab] = sidecars;
		if (!xTab || !yTab) throw new Error("expected two sidecars");
		xTab.setStatus("ready");
		yTab.setStatus("ready");
		xTab.emit("session", { sessionId: "sx", sessionFile: "/sessions/x.jsonl" });
		yTab.emit("session", { sessionId: "sy", sessionFile: "/sessions/y.jsonl" });
		yTab.emit("events", [{ type: "agent_start" }]);
		xTab.started.length = 0;
		yTab.started.length = 0;

		services.restartOnNewOmp();
		expect(xTab.started).toEqual([{ resume: "/sessions/x.jsonl" }]);
		expect(yTab.started).toEqual([]);
		yTab.emit("events", [{ type: "agent_end" }]);
		expect(yTab.started).toEqual([]);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(yTab.started).toEqual([{ resume: "/sessions/y.jsonl" }]);
	});

	it("applies an extension update to hosted tabs: idle now, a busy one when its turn ends, restart over reload", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, y);
		const [xTab, yTab] = sidecars;
		if (!xTab || !yTab) throw new Error("expected two sidecars");
		xTab.setStatus("ready");
		yTab.setStatus("ready");
		yTab.emit("session", { sessionId: "sy", sessionFile: "/sessions/y.jsonl" });
		yTab.emit("events", [{ type: "agent_start" }]);
		xTab.started.length = 0;
		yTab.started.length = 0;
		const tick = () => new Promise<void>(resolve => setImmediate(resolve));

		expect(services.workspaceDirs()).toEqual([workDir]);
		expect(services.applyExtensionUpdate({ reload: true, restart: false, reconnect: ["a"] })).toBe(1);
		expect(xTab.reloads).toEqual([{ reload: true, restart: false, reconnect: ["a"] }]);
		expect(yTab.reloads).toEqual([]);
		expect(services.applyExtensionUpdate({ reload: false, restart: true, reconnect: ["b"] })).toBe(1);
		expect(xTab.started).toEqual([{ resume: undefined }]);
		yTab.emit("events", [{ type: "agent_end" }]);
		expect(yTab.started).toEqual([]);
		await tick();
		expect(yTab.started).toEqual([{ resume: "/sessions/y.jsonl" }]);
		expect(yTab.reloads).toEqual([]);
	});

	it("rejects malformed parameters and unknown methods", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(services.call(x.peer, "tab.open", { rtab: "", fresh: true }, x)).rejects.toThrow(/Invalid tab.open/);
		await expect(services.call(x.peer, "tab.open", { rtab: "t", cwd: "relative", fresh: true }, x)).rejects.toThrow();
		const unknown = await services.call(x.peer, "shell.exec", {}, x).catch((error: unknown) => error);
		expect(ipcErrorCode(unknown)).toBe("unsupported");
	});

	it("keeps a file a device attaches in its own upload folder and answers the path, refusing as the store does", async () => {
		const root = mkdtempSync(join(tmpdir(), "host-uploads-"));
		try {
			const { services } = setup(60_000, { uploads: new UploadStore({ userData: root }) });
			const x = new FakeConnection(peer("device-x"));
			const bytes = Buffer.from([80, 75, 3, 4, 0, 1, 2]);
			const { path } = (await services.call(
				x.peer,
				"host.files.upload",
				{ name: "계약서 수정.docx", dataBase64: bytes.toString("base64"), rtab: "t", cwd: workDir },
				x,
			)) as { path: string };
			expect(path.startsWith(join(root, "web-uploads", "device-x"))).toBe(true);
			expect(path.endsWith("계약서 수정.docx")).toBe(true);
			expect(readFileSync(path)).toEqual(bytes);

			const full = setup(60_000, { uploads: new UploadStore({ userData: root, fileMaxBytes: 0 }) });
			const tooLarge = await full.services
				.call(x.peer, "host.files.upload", { name: "a.pdf", dataBase64: "AA==" }, x)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(tooLarge)).toBe("file_too_large");

			const older = await setup()
				.services.call(x.peer, "host.files.upload", { name: "a.pdf", dataBase64: "AA==" }, x)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(older)).toBe("unsupported");
		} finally {
			rmSync(root, { recursive: true, force: true });
		}
	});

	it("builds a file past one link frame from its parts, in order, and drops parts out of order or past the limit", async () => {
		const root = mkdtempSync(join(tmpdir(), "host-uploads-"));
		try {
			const { services } = setup(60_000, { uploads: new UploadStore({ userData: root }) });
			const x = new FakeConnection(peer("device-x"));
			const part = (upload: string, index: number, last: boolean, bytes: Buffer) =>
				services.call(
					x.peer,
					"host.files.uploadPart",
					{ upload, index, last, name: "scan.pdf", dataBase64: bytes.toString("base64") },
					x,
				);
			const first = Buffer.alloc(1000, 1);
			const second = Buffer.alloc(10, 2);
			expect(await part("upload-aaaa", 0, false, first)).toEqual({ received: 1000 });
			const { path } = (await part("upload-aaaa", 1, true, second)) as { path: string };
			expect(path.startsWith(join(root, "web-uploads", "device-x"))).toBe(true);
			expect(readFileSync(path)).toEqual(Buffer.concat([first, second]));

			// A new connection may finish its device's upload; another device cannot append to or discard it.
			await part("upload-shared", 0, false, first);
			const finish = (conn: FakeConnection) =>
				services.call(
					conn.peer,
					"host.files.uploadPart",
					{
						upload: "upload-shared",
						index: 1,
						last: true,
						name: "final.bin",
						dataBase64: second.toString("base64"),
					},
					conn,
				);
			const other = new FakeConnection(peer("device-y"));
			expect(ipcErrorCode(await finish(other).catch((error: unknown) => error))).toBe("invalid_path");
			const reconnected = new FakeConnection(peer("device-x"));
			const finished = (await finish(reconnected)) as { path: string };
			expect(finished.path.endsWith("final.bin")).toBe(true);
			expect(readFileSync(finished.path)).toEqual(Buffer.concat([first, second]));
			expect(ipcErrorCode(await finish(reconnected).catch((error: unknown) => error))).toBe("invalid_path");

			// A part that skips one drops what was held: the file is never stored with a hole in it.
			await part("upload-bbbb", 0, false, first);
			const skipped = await part("upload-bbbb", 2, true, second).catch((error: unknown) => error);
			expect(ipcErrorCode(skipped)).toBe("invalid_path");
			const again = await part("upload-bbbb", 1, true, second).catch((error: unknown) => error);
			expect(ipcErrorCode(again)).toBe("invalid_path");

			// A device builds a bounded number of files at once; one that ends, fails or expires gives its room back.
			await part("upload-dddd", 0, false, first);
			await part("upload-eeee", 0, false, first);
			const crowded = await part("upload-ffff", 0, false, first).catch((error: unknown) => error);
			expect(ipcErrorCode(crowded)).toBe("upload_refused");
			await part("upload-dddd", 1, true, second);
			expect(await part("upload-ffff", 0, false, first)).toEqual({ received: 1000 });
			await part("upload-eeee", 5, true, second).catch(() => {});
			await part("upload-ffff", 5, true, second).catch(() => {});

			// Past the attached-file limit, whatever the parts say.
			const big = Buffer.alloc(HOST_UPLOAD_PART_BYTES, 3);
			let tooLarge: unknown;
			for (let index = 0; index < 4 && tooLarge === undefined; index++)
				tooLarge = await part("upload-cccc", index, false, big).then(
					() => undefined,
					(error: unknown) => error,
				);
			expect(ipcErrorCode(tooLarge)).toBe("file_too_large");
		} finally {
			rmSync(root, { recursive: true, force: true });
		}
	});

	it("rejects the tail of a lost upload after a core restart and stores a fresh attachment", async () => {
		const root = mkdtempSync(join(tmpdir(), "host-uploads-"));
		onTestFinished(() => rmSync(root, { recursive: true, force: true }));
		const { services } = setup(60_000, { uploads: new UploadStore({ userData: root }) });
		const x = new FakeConnection(peer("device-x"));
		const part = (upload: string, index: number, last: boolean, bytes: Buffer) =>
			services.call(
				x.peer,
				"host.files.uploadPart",
				{ upload, index, last, name: "fresh.bin", dataBase64: bytes.toString("base64") },
				x,
			);
		await part("lost-file", 0, false, Buffer.from("discarded"));
		expect(existsSync(join(root, "web-uploads"))).toBe(false);
		await stopCore();
		const head = Buffer.alloc(6000, 0x41);
		const tail = Buffer.from("tail");
		await part("fresh-file", 0, false, head);
		expect(ipcErrorCode(await part("lost-file", 1, true, tail).catch((e: unknown) => e))).toBe("invalid_path");
		const { path } = (await part("fresh-file", 1, true, tail)) as { path: string };
		expect(readFileSync(path)).toEqual(Buffer.concat([head, tail]));
	});

	it("drops parts left waiting and gives their room back", async () => {
		const root = mkdtempSync(join(tmpdir(), "host-uploads-"));
		await fakeCoreTimers();
		try {
			const { services } = setup(60_000, { uploads: new UploadStore({ userData: root }) });
			const x = new FakeConnection(peer("device-x"));
			const part = (upload: string, index: number, last: boolean) =>
				services.call(
					x.peer,
					"host.files.uploadPart",
					{ upload, index, last, name: "a.bin", dataBase64: Buffer.alloc(10).toString("base64") },
					x,
				);
			for (let n = 0; n < 2; n++) await part(`upload-idle-${n}`, 0, false);
			await advanceCoreTimers(120_000);
			// The held parts are gone: their next part has nothing to join, and a new file has room again.
			expect(ipcErrorCode(await part("upload-idle-0", 1, true).catch((error: unknown) => error))).toBe(
				"invalid_path",
			);
			expect(await part("upload-new0", 0, false)).toEqual({ received: 10 });
			await part("upload-new0", 1, true);
		} finally {
			await realCoreTimers();
			rmSync(root, { recursive: true, force: true });
		}
	});

	it("preserves tail direction, page size and backward cursor for remote transcript commands", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "tail", cwd: workDir, fresh: true }, x);
		const commands: RpcCommand[] = [
			{ type: "get_transcript_page", fromEnd: true, limit: 200 },
			{ type: "get_transcript_page", cursor: "snapshot-bound-cursor", limit: 200 },
		];
		for (const command of commands) {
			await services.call(x.peer, "tab.command", { rtab: "tail", command }, x);
		}
		expect(sidecars[0]?.commands).toEqual(commands);
	});

	it("accepts every command timeout the GUI itself uses (a sign-in waits 11 minutes)", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		const login = { type: "login", providerId: "anthropic" };
		const timeoutMs = timeoutForCommand(login as RpcCommand);
		expect(timeoutMs).toBe(660_000);
		await expect(
			services.call(x.peer, "tab.command", { rtab: "t1", command: login, timeoutMs }, x),
		).resolves.toMatchObject({ success: true, command: "login" });
		expect(sidecars[0]?.commands).toEqual([login]);
		await expect(
			services.call(
				x.peer,
				"tab.command",
				{ rtab: "t1", command: login, timeoutMs: MAX_RPC_COMMAND_TIMEOUT_MS + 1 },
				x,
			),
		).rejects.toThrow(/Invalid tab.command/);
	});

	it("serves terminals only for the calling device's own tab and refuses a malformed operation", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		const foreign = await services
			.call(y.peer, "terminal.request", { rtab: "t1", operation: { action: "list" } }, y)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(foreign)).toBe("unknown_tab");
		const read = { pick: "1", lines: 2 };
		const denied = await services.call(y.peer, "terminal.read", { rtab: "t1", read }, y).catch(error => error);
		expect(ipcErrorCode(denied)).toBe("unknown_tab");
		await expect(
			services.call(x.peer, "terminal.read", { rtab: "t1", read: { ...read, lines: 0 } }, x),
		).rejects.toThrow(/Invalid terminal.read/);
		await expect(
			services.call(x.peer, "terminal.request", { rtab: "t1", operation: { action: "write", id: 1 } }, x),
		).rejects.toThrow(/Invalid terminal operation/);
		await expect(services.call(x.peer, "terminal.request", { rtab: "t1" }, x)).rejects.toThrow(
			/Invalid terminal.request/,
		);
	});
});

describe("LocalHostServices for this computer's own windows", () => {
	const SESSION = "/s/x.jsonl";
	const ask = (id: string) => ({ type: "extension_ui_request", id, method: "confirm", title: "Deploy?", message: "" });
	/** Throws synchronously or rejects: the pool awaits either. */
	async function sideChannelError(send: () => Promise<void> | void): Promise<unknown> {
		try {
			await send();
		} catch (error) {
			return error;
		}
		return undefined;
	}

	/** A device's agent opened a session here (`momo_session_open {device}`) and its omp reported the file. */
	async function hosted(graceMs?: number) {
		const context = setup(graceMs);
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: SESSION, sessionName: "Fix login" });
		return { ...context, x, sidecar };
	}

	function viewOf(services: LocalHostServices, sessionPath = SESSION): SidecarLike {
		const view = services.viewSession(sessionPath);
		if (!view) throw new Error("expected a view");
		return view;
	}

	/** The one builder of this computer's summaries wired to these services as `index.ts` wires it. */
	function withSummaries(graceMs?: number, extra: Partial<HostServicesDeps> = {}) {
		let builder: SessionSummaries | undefined;
		const live = (): SessionSummaries => {
			if (!builder) throw new Error("summaries not built yet");
			return builder;
		};
		const context = setup(graceMs, {
			...extra,
			summaries: {
				track: sidecar => live().track(sidecar),
				changed: () => live().changed(),
				current: () => live().current(),
			},
		});
		builder = new SessionSummaries(() => context.services.summarySources());
		builder.onChange(delta => context.services.summariesChanged(delta));
		return { ...context, builder };
	}

	/** A device's agent opened a session here, with this computer's summaries built from it. */
	async function hostedWithSummaries(graceMs?: number, extra: Partial<HostServicesDeps> = {}) {
		const context = withSummaries(graceMs, extra);
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: SESSION, sessionName: "Fix login" });
		return { ...context, x, sidecar };
	}

	it("counts a device's tab as shown while the device or a window here shows it", async () => {
		const { services, x, sidecar } = await hosted();
		// An older device never says: it counts as showing its tab.
		expect([...sidecar.shownBy]).toEqual(["device"]);
		await services.call(x.peer, "tab.shown", { rtab: "t1", shown: false }, x);
		expect(sidecar.shownBy.size).toBe(0);
		// A window here shows it through its view, and no longer once the view goes.
		const view = viewOf(services);
		view.setShown?.("windows", true);
		expect(sidecar.shownBy.size).toBe(1);
		await services.call(x.peer, "tab.shown", { rtab: "t1", shown: true }, x);
		expect(sidecar.shownBy.size).toBe(2);
		view.dispose();
		expect([...sidecar.shownBy]).toEqual(["device"]);
		await expect(services.call(x.peer, "tab.shown", { rtab: "t1", shown: "yes" }, x)).rejects.toThrow();
	});

	it("summarizes the sessions its hosted tabs run for the device, with their live state", async () => {
		const { builder, sidecar, x, services } = await hostedWithSummaries();
		expect(builder.current().sessions).toMatchObject([
			{
				sessionPath: SESSION,
				sessionId: "s1",
				title: "Fix login",
				cwd: workDir,
				kind: "agent",
				status: "ready",
				openFor: "device-x",
				agents: [],
			},
		]);

		sidecar.emit("events", [{ type: "agent_start" }]);
		expect(builder.current().sessions[0]).toMatchObject({ status: "running" });
		sidecar.emit("extensionUi", ask("ask-1"));
		expect(builder.current().sessions[0]).toMatchObject({ ask: "input" });

		// Another omp still holds the session: a wait this computer's sidebar shows as one, never as a failure.
		sidecar.held = true;
		sidecar.setStatus("error");
		expect(builder.current().sessions[0]).toMatchObject({ status: "error", sessionHeld: true });
		sidecar.held = false;
		sidecar.setStatus("error");
		expect(builder.current().sessions[0]).not.toHaveProperty("sessionHeld");

		await services.call(x.peer, "tab.close", { rtab: "t1" }, x);
		expect(builder.current().sessions).toEqual([]);
	});

	it("shows the connection wait this computer holds a hosted tab's turn for in the tab's summary, and says when it starts and ends", async () => {
		const { services, builder } = await hostedWithSummaries();
		services.setAwaitingConnection("peer:device-x:t1", true);
		expect(builder.current().sessions[0]).toMatchObject({ status: "ready", awaitingConnection: true });
		services.setAwaitingConnection("peer:device-x:t1", false);
		expect(builder.current().sessions[0]).not.toHaveProperty("awaitingConnection");
	});

	it("says when a hosted tab's turn waits on a call its device runs while that device is away: after the grace, once a wait, until the device is back or the call ends", async () => {
		// 18 Nov 2026: a device's session here stood 6 h in an `momo_session_open` its offline device never ran, and
		// nothing on this computer said so.
		vi.useFakeTimers();
		const waits: Array<{ device: string; title: string | undefined }> = [];
		const { services, builder, sidecar, x } = await hostedWithSummaries(undefined, {
			hostWaiting: wait => waits.push(wait),
		});
		const waitsFor = () => builder.current().sessions[0]?.waitsForDevice;
		sidecar.emit("events", [{ type: "agent_start" }]);
		const call = (id: string) => ({
			type: "host_tool_call",
			id,
			toolCallId: `c-${id}`,
			toolName: "momo_session_open",
		});

		// The device runs it while connected: nothing to say however long it takes.
		sidecar.emit("hostToolCall", call("open"));
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS * 3);
		expect(waitsFor()).toBeUndefined();

		// The link drops under it: a routine reconnect within the grace says nothing.
		services.disconnected(x.peer, x);
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS - 1);
		expect(waitsFor()).toBeUndefined();
		expect(waits).toEqual([]);
		vi.advanceTimersByTime(1);
		expect(waitsFor()).toBe("device-x");
		expect(waits).toEqual([{ device: "device-x", title: "Fix login" }]);
		// Hours more, another call meanwhile: still the one notice.
		sidecar.emit("hostToolCall", call("report"));
		vi.advanceTimersByTime(6 * 60 * 60_000);
		expect(waits).toHaveLength(1);

		// The device is back: the wait is its again.
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, back);
		expect(waitsFor()).toBeUndefined();

		// Away again: a new wait, a new notice; the omp withdrawing its calls ends it.
		services.disconnected(back.peer, back);
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS);
		expect(waitsFor()).toBe("device-x");
		expect(waits).toHaveLength(2);
		sidecar.emit("frame", { type: "host_tool_cancel", id: "cancel-1", targetId: "open" });
		expect(waitsFor()).toBe("device-x");
		sidecar.emit("frame", { type: "host_tool_cancel", id: "cancel-2", targetId: "report" });
		expect(waitsFor()).toBeUndefined();

		// A call made while away that ends within the grace never says anything.
		sidecar.emit("hostToolCall", call("brief"));
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS - 1);
		sidecar.emit("frame", { type: "host_tool_cancel", id: "cancel-3", targetId: "brief" });
		vi.advanceTimersByTime(HOST_WAIT_NOTICE_MS);
		expect(waitsFor()).toBeUndefined();
		expect(waits).toHaveLength(2);
	});

	it("sends every connected device one `host.summaries` delta per burst of a device tab's turn and ask, and answers `sessions.summaries` with the whole set", async () => {
		vi.useFakeTimers();
		const { services, sidecars } = withSummaries();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: SESSION, sessionName: "Fix login" });
		// Another device, which runs nothing here, reads the set as its link comes up.
		const whole = (await services.call(y.peer, "sessions.summaries", {}, y)) as VersionedSummaries;
		expect(whole.sessions).toMatchObject([{ sessionPath: SESSION, status: "ready", openFor: "device-x" }]);
		const pushed = (conn: FakeConnection) =>
			conn.events.filter(entry => entry.event === SUMMARIES_EVENT).map(entry => entry.data as SummaryDelta);
		const heard = { x: pushed(x).length, y: pushed(y).length };

		// x's tab starts a turn, then an ask opens in it: one delta per burst, to both devices.
		sidecar.emit("events", [{ type: "agent_start" }]);
		sidecar.emit("extensionUi", ask("ask-1"));
		vi.advanceTimersByTime(SUMMARY_DEBOUNCE_MS);
		const delta = {
			base: whole.version,
			version: expect.any(String),
			set: [expect.objectContaining({ sessionPath: SESSION, status: "running", ask: "input" })],
			remove: [],
		};
		expect(pushed(x).slice(heard.x)).toEqual([delta]);
		expect(pushed(y).slice(heard.y)).toEqual([delta]);
		// A device that applies it holds what the host answers whole.
		const next = applySummaryChange(whole, pushed(y).at(-1) as SummaryDelta);
		expect(next).toEqual(await services.call(y.peer, "sessions.summaries", {}, y));

		// Nothing changed: nothing is sent again.
		services.workChanged();
		vi.advanceTimersByTime(SUMMARY_DEBOUNCE_MS);
		expect(pushed(y).slice(heard.y)).toHaveLength(1);

		// The device closes its tab: the session leaves the set.
		await services.call(x.peer, "tab.close", { rtab: "t1" }, x);
		vi.advanceTimersByTime(SUMMARY_DEBOUNCE_MS);
		expect(pushed(y).at(-1)).toMatchObject({ set: [], remove: [SESSION] });
		expect(await services.call(y.peer, "sessions.summaries", {}, y)).toMatchObject({ sessions: [] });
	});

	it("answers an older device's `sessions.live` as an unknown method, and `sessions.summaries` with null while no builder runs", async () => {
		const { services } = setup();
		const y = new FakeConnection(peer("device-y"));
		expect(ipcErrorCode(await services.call(y.peer, "sessions.live", {}, y).catch((error: unknown) => error))).toBe(
			"unsupported",
		);
		expect(await services.call(y.peer, "sessions.summaries", {}, y)).toBeNull();
	});

	it("answers an older device's desk methods as ordinary unknown methods", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		for (const action of ["get", "answer", "edit", "activity", "teach", "takeover"]) {
			const refused = await services.call(x.peer, `host.botDesk.${action}`, {}, x).catch((error: unknown) => error);
			expect(ipcErrorCode(refused)).toBe("unsupported");
			expect(String(refused)).toContain("Unknown method");
		}
	});

	it("tells devices its own Mobile web address, and every connected device when it changes", async () => {
		let url: string | null = "https://studio.tail1234.ts.net:8443";
		const { services } = setup(60_000, { mobileWebUrl: () => url });
		const x = new FakeConnection(peer("device-x"));
		expect(await services.call(x.peer, "host.mobileWeb.link", {}, x)).toEqual({ url });
		url = null;
		services.mobileWebLinkChanged(url);
		expect(x.events.filter(entry => entry.event === MOBILE_WEB_LINK_EVENT).map(entry => entry.data)).toEqual([
			{ url: null },
		]);
	});

	it("shows a hosted tab in a window here: its stream and commands, never its host tool calls, and leaving stops nothing", async () => {
		const { services, sidecar, x } = await hosted();
		expect(services.viewSession("/s/other.jsonl")).toBeNull();
		const view = viewOf(services);
		expect(view).toMatchObject({ status: "ready", cwd: workDir, kind: "agent", processAlive: true });
		expect(view.device).toBeUndefined();
		const seen: string[] = [];
		for (const name of ["status", "events", "hostToolCall", "hostUriRequest"]) view.on(name, () => seen.push(name));
		sidecar.emit("events", [{ type: "agent_start" }]);
		// The device answers the omp's tool calls and URI reads: a second answer from this computer would race it.
		sidecar.emit("hostToolCall", { id: "ht-1", toolName: "gui_open_url", arguments: { url: "https://x" } });
		sidecar.emit("hostUriRequest", { type: "host_uri_request", id: "u-1", operation: "read", url: "x://y" });
		expect(seen).toEqual(["events"]);

		// One omp: a prompt typed here reaches it, journaled as this computer's own.
		await view.rpcClient?.command({ type: "prompt", message: "hi" });
		expect(sidecar.commands).toEqual([
			{ type: "prompt_origin_set", origin: { deviceId: "host", name: "Host B" }, text: "hi" },
			{ type: "prompt", message: "hi", id: expect.stringMatching(/^gui-m-/) },
		]);
		// A paired web page viewing this window's tab named its own device first: that origin stands.
		sidecar.commands.length = 0;
		const phone = { deviceId: "phone", name: "Phone" };
		await view.rpcClient?.command({ type: "prompt_origin_set", origin: phone, text: "yo" } as RpcCommand);
		await view.rpcClient?.command({ type: "steer", message: "yo" });
		expect(sidecar.commands).toEqual([
			{ type: "prompt_origin_set", origin: phone, text: "yo" },
			{ type: "steer", message: "yo", id: expect.stringMatching(/^gui-m-/) },
		]);

		// Leaving takes only the window's listeners: the device's tab and its stream go on.
		const before = x.tabEvents().length;
		view.removeAllListeners();
		view.dispose();
		sidecar.emit("events", [{ type: "agent_end" }]);
		expect(seen).toEqual(["events"]);
		expect(sidecar.disposed).toBe(false);
		expect(x.tabEvents().length).toBe(before + 1);
		expect(services.summarySources()).toHaveLength(1);
	});

	it("labels a transcript page for this computer: its own prompts plain, the device's named", async () => {
		const { services, sidecar } = await hosted();
		const view = viewOf(services);
		// The omp labels for the device it serves: the host's prompts carry the host's name, the device's none.
		vi.spyOn(sidecar.rpcClient, "command").mockResolvedValueOnce({
			type: "response",
			command: "get_transcript_page",
			success: true,
			data: {
				messages: [
					{ role: "user", content: "from the device", timestamp: 1 },
					{ role: "user", content: "typed here", timestamp: 2, promptFrom: "Host B" },
					{ role: "assistant", content: [], timestamp: 3 },
				],
			},
		});
		const page = await view.rpcClient?.command({ type: "get_transcript_page" } as RpcCommand);
		expect(page?.data).toEqual({
			messages: [
				{ role: "user", content: "from the device", timestamp: 1, promptFrom: "device-x" },
				{ role: "user", content: "typed here", timestamp: 2 },
				{ role: "assistant", content: [], timestamp: 3 },
			],
		});
	});

	it("hands a window that joins the asks already open", async () => {
		const { services, sidecar } = await hosted();
		sidecar.emit("extensionUi", ask("ask-1"));
		const view = viewOf(services);
		const replayed = vi.fn();
		view.on("openAsks", replayed);
		await Promise.resolve();
		expect(replayed).toHaveBeenCalledWith([ask("ask-1")]);
	});

	it("summarizes all hosted owner requests without forwarding a form or prefill, dropping only the withdrawn one", async () => {
		const { services, sidecar } = await hosted();
		sidecar.emit("extensionUi", {
			type: "extension_ui_request",
			id: "edit",
			method: "editor",
			title: "Message?",
			prefill: "private",
		});
		sidecar.emit("extensionUi", {
			type: "extension_ui_request",
			id: "form",
			method: "form",
			html: "<input value='private'>",
		});
		const requests = () => services.summarySources()[0]?.facts()?.requests;
		expect(requests()).toEqual([
			{ id: "edit", kind: "input", label: "Message?", askedAt: expect.any(Number) },
			{ id: "form", kind: "input", label: "", askedAt: expect.any(Number) },
		]);
		sidecar.emit("extensionUi", { type: "extension_ui_request", id: "cancel", method: "cancel", targetId: "edit" });
		expect(requests()?.map(request => request.id)).toEqual(["form"]);
	});

	it("tells a window that joins mid-turn how the device's turn stands", async () => {
		const { services, sidecar } = await hosted();
		sidecar.emit("events", [{ type: "agent_start" }]);
		const view = services.viewSession(SESSION);
		expect(view?.runReading()).toMatchObject({ running: true, turn: true, elapsedMs: expect.any(Number) });
	});

	it("takes the first answer to an ask from the device or a window here, and refuses the other's", async () => {
		const { services, sidecar, x } = await hosted();
		const view = viewOf(services);
		const ui: unknown[] = [];
		view.on("extensionUi", request => ui.push(request));

		// The window answers first: the device's card closes as answered elsewhere, its late answer is refused.
		sidecar.emit("extensionUi", ask("ask-1"));
		const yes = { type: "extension_ui_response", id: "ask-1", confirmed: true };
		await view.sendSideChannel(yes);
		expect(sidecar.sideFrames).toEqual([yes]);
		expect(x.tabEvents().at(-1)).toEqual({
			rtab: "t1",
			name: "extensionUi",
			arg: { type: "extension_ui_request", id: "answered:ask-1", method: "cancel", targetId: "ask-1" },
		});
		const late = await services
			.call(x.peer, "tab.sideChannel", { rtab: "t1", frame: { ...yes, confirmed: false } }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(late)).toBe("already_answered");
		expect(sidecar.sideFrames).toEqual([yes]);

		// The device answers first: the window's card closes the same way and its answer is refused.
		sidecar.emit("extensionUi", ask("ask-2"));
		const no = { type: "extension_ui_response", id: "ask-2", confirmed: false };
		await services.call(x.peer, "tab.sideChannel", { rtab: "t1", frame: no }, x);
		expect(ui.at(-1)).toEqual({
			type: "extension_ui_request",
			id: "answered:ask-2",
			method: "cancel",
			targetId: "ask-2",
		});
		const refused = await sideChannelError(() => view.sendSideChannel({ ...no, confirmed: true }));
		expect(ipcErrorCode(refused)).toBe("already_answered");
		expect(sidecar.sideFrames).toEqual([yes, no]);
		expect(services.summarySources()[0]?.facts()?.ask).toBeUndefined();
	});

	it("ends a window's view when the device closes its tab, before that omp goes", async () => {
		const { services, sidecar, x } = await hosted();
		const view = viewOf(services);
		const ended = vi.fn(() => expect(sidecar.disposed).toBe(false));
		view.on(VIEW_ENDED_EVENT, ended);
		await services.call(x.peer, "tab.close", { rtab: "t1" }, x);
		expect(ended).toHaveBeenCalledTimes(1);
		expect(sidecar.disposed).toBe(true);
		expect(services.viewSession(SESSION)).toBeNull();
	});

	it("ends a window's view when the device deletes the session, then deletes the file", async () => {
		const { services, sidecar, x, deleteSession } = await hosted();
		const view = viewOf(services);
		const ended = vi.fn();
		view.on(VIEW_ENDED_EVENT, ended);
		const deleting = services.call(x.peer, "sessions.delete", { sessionPath: SESSION }, x);
		await new Promise<void>(resolve => setImmediate(resolve));
		expect(ended).toHaveBeenCalledTimes(1);
		sidecar.exited.resolve();
		await deleting;
		expect(deleteSession).toHaveBeenCalledWith(SESSION);
	});

	it("keeps a tab a window here shows past the device's grace period, and lets it go once the window leaves", async () => {
		vi.useFakeTimers();
		const { services, sidecar, x } = await hosted(1_000);
		const view = viewOf(services);
		services.disconnected(x.peer, x);
		vi.advanceTimersByTime(5_000);
		expect(sidecar.disposed).toBe(false);
		view.removeAllListeners();
		view.dispose();
		vi.advanceTimersByTime(1_000);
		expect(sidecar.disposed).toBe(true);
	});
});

describe("LocalHostServices: a device opening a session a window of this computer runs", () => {
	const SESSION = "/s/local.jsonl";

	async function viewing() {
		const context = setup();
		const view = new FakeHostSidecar(workDir, "agent");
		view.setStatus("ready");
		context.local.views.set(SESSION, view);
		const x = new FakeConnection(peer("device-x"));
		const opened = await context.services.call(
			x.peer,
			"tab.open",
			{ rtab: "t1", cwd: workDir, sessionPath: SESSION },
			x,
		);
		return { ...context, view, x, opened };
	}

	it("attaches the device to that window's omp: no second omp, prompts named after the device", async () => {
		const { services, sidecars, local, view, x, opened } = await viewing();
		expect(opened).toEqual({ cwd: workDir, kind: "agent", attached: true, viewing: true });
		expect(sidecars).toHaveLength(0);
		expect(local.viewed).toEqual([{ origin: { deviceId: "device-x", name: "device-x" }, hostName: "Host B" }]);
		// Attached: the device starts nothing and gets the live status at once.
		expect(x.tabEvents().find(event => event.name === "status")?.arg).toMatchObject({ status: "ready" });
		view.emit("events", [{ type: "agent_start" }]);
		expect(x.tabEvents().at(-1)).toMatchObject({ name: "events" });
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "get_state" } }, x);
		expect(view.commands).toEqual([{ type: "get_state" }]);
		// The window's tab is the computer's own: never listed as a device's, never resumed or restarted as one.
		expect(services.summarySources()).toEqual([]);
		expect(services.resumeFacts()).toEqual([]);
		services.restartOnNewOmp();
		expect(view.started).toEqual([]);
	});

	it("a second device views the same window's session too, never refused as open in another tab", async () => {
		const { services, local, x } = await viewing();
		const y = new FakeConnection(peer("device-y"));
		const opened = await services.call(y.peer, "tab.open", { rtab: "u1", cwd: workDir, sessionPath: SESSION }, y);
		expect(opened).toEqual({ cwd: workDir, kind: "agent", attached: true, viewing: true });
		expect(local.viewed.map(entry => entry.origin.deviceId)).toEqual(["device-x", "device-y"]);
		// The same connection asking again under another rtab is still refused: one tab a session per device.
		for (const [conn, rtab] of [
			[x, "t2"],
			[y, "u2"],
		] as const) {
			const refused = await services
				.call(conn.peer, "tab.open", { rtab, cwd: workDir, sessionPath: SESSION }, conn)
				.catch(error => error);
			expect(ipcErrorCode(refused)).toBe("session_open_in_tab");
		}
		// y relaunches (a new connection, a new rtab): its own view is taken over, no third view made.
		const y2 = new FakeConnection(peer("device-y"));
		const again = await services.call(y2.peer, "tab.open", { rtab: "u3", cwd: workDir, sessionPath: SESSION }, y2);
		expect(again).toMatchObject({ attached: true });
		expect(local.viewed).toHaveLength(2);
	});

	it("the device's close only leaves; the window's close ends the device's tab quietly", async () => {
		const first = await viewing();
		await first.services.call(first.x.peer, "tab.close", { rtab: "t1" }, first.x);
		expect(first.view.disposed).toBe(true);

		const { services, view, x } = await viewing();
		view.emit(VIEW_ENDED_EVENT);
		expect(x.tabEvents().at(-1)).toMatchObject({ rtab: "t1", name: "viewEnded" });
		expect(view.disposed).toBe(true);
		const gone = await services
			.call(x.peer, "tab.command", { rtab: "t1", command: { type: "get_state" } }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(gone)).toBe("unknown_tab");
	});

	it("a window's close the device missed while away is not undone when it comes back: no omp of its own", async () => {
		const { services, sidecars, local, view, x } = await viewing();
		services.disconnected(x.peer, x);
		// The window here closes its tab while the device is away: it never hears `viewEnded`.
		local.views.delete(SESSION);
		view.emit(VIEW_ENDED_EVENT);
		const back = new FakeConnection(peer("device-x"));
		const again = await services
			.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: SESSION }, back)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(again)).toBe("view_ended");
		expect(sidecars).toHaveLength(0);
		// Told once: a later open of that rtab (the person reopening the session there) is an open like any other.
		const later = await services.call(
			back.peer,
			"tab.open",
			{ rtab: "t1", cwd: workDir, sessionPath: SESSION },
			back,
		);
		expect(later).toMatchObject({ attached: false });
	});

	it("hands the device the asks the window's omp has open when it attaches", async () => {
		const { view, x } = await viewing();
		const ask = { type: "extension_ui_request", id: "ask-1", method: "confirm", title: "?", message: "" };
		view.emit("openAsks", [ask]);
		expect(x.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "openAsks", arg: [ask] });
	});

	it("this computer's delete of the window's session tells the viewing device it is deleted", async () => {
		const { services, view, x } = await viewing();
		// A real view (HostedTabView) has no omp of its own to wait for; the fake's exit stands in for that.
		view.exited.resolve();
		const told = await services.closeSessionTabs(SESSION);
		expect(x.tabEvents().map(event => event.name)).not.toContain("sessionDeleted");
		told();
		expect(x.tabEvents()).toContainEqual({ rtab: "t1", name: "sessionDeleted", arg: SESSION });
		expect(view.disposed).toBe(true);
	});

	// 27 Oct 2026, a DNS outage on this computer: the device viewing a window's tab showed only the red error card while
	// this computer held the turn for its connection or had a retry scheduled, and its Cancel did nothing.
	it("tells the viewing device the window's connection wait and scheduled retry, live and on every re-open", async () => {
		vi.useFakeTimers({ now: 100_000 });
		const { services, view, x } = await viewing();
		expect(x.tabEvents()).toContainEqual({ rtab: "t1", name: "scheduledRetry", arg: null });
		view.emit("awaitingConnection", true);
		expect(x.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "awaitingConnection", arg: true });
		view.emit("awaitingConnection", false);
		expect(x.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "awaitingConnection", arg: false });
		// What is left, never this computer's clock: the device's may differ.
		view.emit("scheduledRetry", { at: 130_000, attempt: 1 });
		expect(x.tabEvents().at(-1)).toEqual({
			rtab: "t1",
			name: "scheduledRetry",
			arg: { remainingMs: 30_000, attempt: 1 },
		});
		view.emit("awaitingConnection", true);

		// The device lost this computer and came back: it is told both still hold, by what is left now.
		vi.advanceTimersByTime(10_000);
		services.disconnected(x.peer, x);
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: SESSION }, back);
		expect(back.tabEvents()).toContainEqual({ rtab: "t1", name: "awaitingConnection", arg: true });
		expect(back.tabEvents()).toContainEqual({
			rtab: "t1",
			name: "scheduledRetry",
			arg: { remainingMs: 20_000, attempt: 1 },
		});
		view.emit("scheduledRetry", undefined);
		expect(back.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "scheduledRetry", arg: null });
	});

	it("sends the device's Cancel to the window's tab, never to a device tab's resume id", async () => {
		const { services, view, x } = await viewing();
		const resume = { sync: vi.fn(), cancelWait: vi.fn(), relaunchContinuation: vi.fn() };
		services.attachResume(resume);
		const cancelHostWait = vi.fn(async () => {});
		Object.assign(view, { cancelHostWait });
		await services.call(x.peer, "tab.cancelWait", { rtab: "t1" }, x);
		expect(cancelHostWait).toHaveBeenCalledTimes(1);
		expect(resume.cancelWait).not.toHaveBeenCalled();
	});

	it("tells the viewing device the window tab's cut-off turn, on every re-open, and takes its Continue and Dismiss there", async () => {
		const { services, view, x } = await viewing();
		expect(x.tabEvents()).toContainEqual({ rtab: "t1", name: "cutOff", arg: null });
		view.emit("cutOff", "crash-loop");
		expect(x.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "cutOff", arg: "crash-loop" });

		services.disconnected(x.peer, x);
		const back = new FakeConnection(peer("device-x"));
		await services.call(back.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: SESSION }, back);
		expect(back.tabEvents()).toContainEqual({ rtab: "t1", name: "cutOff", arg: "crash-loop" });

		const continueHostCut = vi.fn(async () => {});
		const dismissHostCut = vi.fn(async () => {});
		Object.assign(view, { continueHostCut, dismissHostCut });
		await services.call(back.peer, "tab.continueCut", { rtab: "t1" }, back);
		await services.call(back.peer, "tab.dismissCut", { rtab: "t1" }, back);
		expect(continueHostCut).toHaveBeenCalledTimes(1);
		expect(dismissHostCut).toHaveBeenCalledTimes(1);
		view.emit("cutOff", undefined);
		expect(back.tabEvents().at(-1)).toEqual({ rtab: "t1", name: "cutOff", arg: null });
	});

	// Review M1: a device's switch through a view moves the window's tab, whose pool entry counts it (ipc.ts does the same
	// for a window's own command), so a connection wait held there ends.
	it("counts a device's session or branch move through a view on the window's tab, not a cancelled one", async () => {
		const { services, local, view, x } = await viewing();
		local.owned.set(SESSION, { tabId: "w1", winId: 1 });
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "branch", entryId: "e1" } }, x);
		expect(local.touched).toEqual(["w1"]);
		view.rpcClient.command = async command => ({
			type: "response",
			command: command.type,
			success: true,
			data: { cancelled: true },
		});
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "new_session" } }, x);
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "fork_from", entryId: "e1" } }, x);
		expect(local.touched).toEqual(["w1"]);
	});

	it("counts a device's own prompt through a view on the window's tab", async () => {
		const { services, local, x } = await viewing();
		local.owned.set(SESSION, { tabId: "w1", winId: 1 });
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "prompt", message: "hi" } }, x);
		expect(local.prompted).toEqual(["w1"]);
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "get_state" } }, x);
		expect(local.prompted).toEqual(["w1"]);
	});

	// Finding 3: the window tab's pool marks the device's move in flight until its answer was counted, a timeout included.
	it("marks a device's move through a view in flight on the window's tab until counted, and counts a timed-out one", async () => {
		const { services, local, view, x } = await viewing();
		local.owned.set(SESSION, { tabId: "w1", winId: 1 });
		await services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "switch_leaf", entryId: "e1" } }, x);
		expect(local.moveLog).toEqual(["begin:w1", "touched:w1", "end:w1"]);

		local.moveLog.length = 0;
		view.rpcClient.command = async command => {
			throw new RpcTimeoutError(8_000, command.type);
		};
		await expect(
			services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "switch_leaf", entryId: "e2" } }, x),
		).rejects.toThrow("RPC timeout");
		expect(local.moveLog).toEqual(["begin:w1", "touched:w1", "end:w1"]);

		// Any other failure moved nothing; a command that cannot move the tab is not tracked.
		local.moveLog.length = 0;
		view.rpcClient.command = async () => {
			throw new Error("sidecar exited");
		};
		await expect(
			services.call(x.peer, "tab.command", { rtab: "t1", command: { type: "branch", entryId: "e1" } }, x),
		).rejects.toThrow("sidecar exited");
		expect(local.moveLog).toEqual(["begin:w1", "end:w1"]);
	});
});

// The owner's report (7 Nov 2026): a session the Mac mini ran in SeuPut's tab could not be opened from the Windows
// desktop ("Session is already open in another tab on the host"). Every device views it, as every device views a
// window's session: one omp on the file, the holder device's.
describe("LocalHostServices: a device opening a session another device's tab runs here", () => {
	const SESSION = "/s/held.jsonl";
	const ask = { type: "extension_ui_request", id: "ask-1", method: "confirm", title: "Deploy?", message: "" };

	async function held() {
		const context = setup();
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("session", { sessionId: "s1", sessionFile: SESSION, sessionName: "RNGAN" });
		const y = new FakeConnection(peer("device-y"));
		const opened = await context.services.call(
			y.peer,
			"tab.open",
			{ rtab: "u1", cwd: workDir, sessionPath: SESSION },
			y,
		);
		return { ...context, x, y, sidecar, opened };
	}

	it("attaches the second device to the holder's omp: its stream, its prompts named after that device", async () => {
		const { services, sidecars, sidecar, y, opened } = await held();
		expect(opened).toEqual({ cwd: workDir, kind: "agent", attached: true, viewing: true });
		expect(sidecars).toHaveLength(1);
		expect(y.tabEvents().find(event => event.name === "status")?.arg).toMatchObject({ status: "ready" });
		sidecar.emit("events", [{ type: "agent_start" }]);
		expect(y.tabEvents().at(-1)).toMatchObject({ rtab: "u1", name: "events" });
		await services.call(y.peer, "tab.command", { rtab: "u1", command: { type: "prompt", message: "from y" } }, y);
		expect(
			sidecar.commands.filter(command => command.type === "prompt_origin_set" || command.type === "prompt"),
		).toEqual([
			{ type: "prompt_origin_set", origin: { deviceId: "device-y", name: "device-y" }, text: "from y" },
			{ type: "prompt", message: "from y", id: expect.stringMatching(/^gui-m-/) },
		]);
		// The holder's tab is the one this computer lists, resumes and restarts; the view is none of those.
		expect(services.summarySources().map(source => source.facts()?.openFor)).toEqual(["device-x"]);
		expect(services.resumeFacts().map(fact => fact.tabId)).toEqual(["peer:device-x:t1"]);
		// The holder's omp moving to another file moves the view with it: neither tab is closed as a duplicate.
		sidecar.emit("session", { sessionId: "s2", sessionFile: "/s/next.jsonl" });
		expect(sidecar.disposed).toBe(false);
		expect(y.tabEvents().map(event => event.name)).not.toContain("viewEnded");
	});

	it("the first answer to an ask wins, whichever device gives it", async () => {
		const { services, sidecar, x, y } = await held();
		sidecar.emit("extensionUi", ask);
		const answer = { type: "extension_ui_response", id: "ask-1", confirmed: true };
		await services.call(y.peer, "tab.sideChannel", { rtab: "u1", frame: answer }, y);
		expect(sidecar.sideFrames).toEqual([answer]);
		expect(x.tabEvents().at(-1)).toMatchObject({ name: "extensionUi", arg: { id: "answered:ask-1" } });
		const late = await services
			.call(x.peer, "tab.sideChannel", { rtab: "t1", frame: answer }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(late)).toBe("already_answered");
		expect(sidecar.sideFrames).toHaveLength(1);
	});

	it("the viewer's close only leaves; the holder's close ends the view quietly", async () => {
		const first = await held();
		await first.services.call(first.y.peer, "tab.close", { rtab: "u1" }, first.y);
		expect(first.sidecar.disposed).toBe(false);
		await first.services.call(first.x.peer, "tab.command", { rtab: "t1", command: { type: "get_state" } }, first.x);
		expect(first.sidecar.commands.at(-1)).toEqual({ type: "get_state" });

		const { services, sidecar, x, y } = await held();
		await services.call(x.peer, "tab.close", { rtab: "t1" }, x);
		expect(sidecar.disposed).toBe(true);
		expect(y.tabEvents().at(-1)).toMatchObject({ rtab: "u1", name: "viewEnded" });
		const gone = await services
			.call(y.peer, "tab.command", { rtab: "u1", command: { type: "get_state" } }, y)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(gone)).toBe("unknown_tab");
	});

	it("the same connection asking again under another rtab is refused, naming its own tab", async () => {
		const { services, y } = await held();
		const refused = await services
			.call(y.peer, "tab.open", { rtab: "u2", cwd: workDir, sessionPath: SESSION }, y)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(refused)).toBe("session_open_in_tab");
		expect(tabHolderOf(refused)).toEqual({ device: "device-y", rtab: "u1", name: "device-y" });
		// y relaunches (a new connection, a new rtab): it takes its own view over.
		const y2 = new FakeConnection(peer("device-y"));
		expect(
			await services.call(y2.peer, "tab.open", { rtab: "u3", cwd: workDir, sessionPath: SESSION }, y2),
		).toMatchObject({ attached: true });
	});
});

describe("LocalHostServices: Autopilot of a device's tab", () => {
	it("answers get/set_autopilot through this computer's coordinator, counting a start against the device", async () => {
		const { services, sidecars } = setup();
		const { quota, stored } = quotaOver({ ...peer("device-x"), limits: { requestsPerDay: 1 } });
		services.attachQuota(quota);
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		const send = (command: Record<string, unknown>) =>
			services.call(x.peer, "tab.command", { rtab: "t1", command }, x) as Promise<RpcResponse>;

		// Before a coordinator is attached the command goes to the omp, as any other.
		await send({ type: "get_autopilot" });
		expect(sidecars[0]?.commands.map(command => command.type)).toEqual(["get_autopilot"]);

		const seen: { tabId: string; sidecar: unknown; viewsWindow: boolean; command: unknown }[] = [];
		services.attachAutopilot(async (target, command) => {
			seen.push({ tabId: target.tabId, sidecar: target.sidecar, viewsWindow: target.viewsWindow, command });
			return { type: "response", command: command.type, success: true, data: { active: true, tabId: "run1" } };
		});
		await expect(send({ type: "set_autopilot", action: "start", preset: "push" })).resolves.toMatchObject({
			success: true,
			data: { tabId: "run1" },
		});
		expect(seen).toEqual([
			{
				tabId: "peer:device-x:t1",
				sidecar: sidecars[0],
				viewsWindow: false,
				command: { type: "set_autopilot", action: "start", preset: "push" },
			},
		]);
		expect(sidecars[0]?.commands).toHaveLength(1);
		expect(stored.get("device-x")?.usage).toMatchObject({ requests: 1 });
		// A read never counts; a second start is past the device's daily limit.
		await expect(send({ type: "get_autopilot" })).resolves.toMatchObject({ success: true });
		expect(ipcErrorCode(await send({ type: "set_autopilot", action: "start" }).catch(error => error))).toBe(
			"remote_limit_reached",
		);
		expect(seen).toHaveLength(2);
	});

	it("names the window's session when the device's tab views a window's tab", async () => {
		const context = setup();
		const view = new FakeHostSidecar(workDir, "agent");
		view.setStatus("ready");
		context.local.views.set("/s/run.jsonl", view);
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/run.jsonl" }, x);
		const targets: { sessionPath?: string; viewsWindow: boolean }[] = [];
		context.services.attachAutopilot(async (target, command) => {
			targets.push({ sessionPath: target.sessionPath, viewsWindow: target.viewsWindow });
			return { type: "response", command: command.type, success: true, data: { active: true, state: "stopping" } };
		});
		await context.services.call(
			x.peer,
			"tab.command",
			{ rtab: "t1", command: { type: "set_autopilot", action: "stop" } },
			x,
		);
		expect(targets).toEqual([{ sessionPath: "/s/run.jsonl", viewsWindow: true }]);
		expect(view.commands).toEqual([]);
	});

	it("answers a device viewing a window's session with this computer's list of the sessions it opened, and pushes it", async () => {
		const context = setup();
		const view = new FakeHostSidecar(workDir, "agent");
		view.setStatus("ready");
		context.local.views.set("/s/run.jsonl", view);
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/run.jsonl" }, x);
		const asked: { sessionPath?: string; command: unknown }[] = [];
		const review: AgentReviewResult = {
			items: [
				{
					tabId: "child-1",
					title: "Child",
					state: "running",
					commitsAhead: 0,
					files: 0,
					added: 0,
					removed: 0,
					uncommitted: 0,
					answer: "",
				},
			],
			usage: {},
		};
		context.services.attachAgentReview(async (target, command) => {
			asked.push({ sessionPath: target.sessionPath, command });
			return { type: "response", command: command.type, success: true, data: review } as RpcResponse;
		});
		const send = (command: Record<string, unknown>) =>
			context.services.call(x.peer, "tab.command", { rtab: "t1", command }, x);
		await expect(send({ type: "agent_control_review" })).resolves.toMatchObject({ success: true, data: review });
		await expect(send({ type: "agent_control_family_edits", since: 5 })).resolves.toMatchObject({ success: true });
		expect(asked).toEqual([
			{ sessionPath: "/s/run.jsonl", command: { type: "agent_control_review" } },
			{ sessionPath: "/s/run.jsonl", command: { type: "agent_control_family_edits", since: 5 } },
		]);
		// The window's omp never hears them: they are not its commands.
		expect(view.commands).toEqual([]);
		// A change of the list reaches the device viewing that session, and no other.
		context.services.agentReviewChanged("/s/other.jsonl", review);
		context.services.agentReviewChanged("/s/run.jsonl", review);
		expect(x.tabEvents().filter(event => event.name === "agentReview")).toEqual([
			{ rtab: "t1", name: "agentReview", arg: review },
		]);
	});

	it("charges an Autopilot run a device started here for its reply tokens until it ends, across a relaunch", async () => {
		const file = join(workDir, "autopilot-device-runs.json");
		const { quota, stored } = quotaOver(peer("device-x"));
		const reply = (tokens: number) => [
			{ type: "message_end", message: { role: "assistant", usage: { totalTokens: tokens } } },
			{ type: "message_end", message: { role: "user" } },
		];
		const first = setup(60_000, { runChargesFile: file }).services;
		first.attachQuota(quota);
		first.chargeRun("/wt/run", "device-x");
		first.runEvents("/wt/run", reply(500) as never);
		first.runEvents("/wt/other", reply(9_000) as never);
		expect(stored.get("device-x")?.usage).toMatchObject({ tokens: 500 });

		// This computer restarted: the run resumes from its layout and is still the device's.
		const second = setup(60_000, { runChargesFile: file }).services;
		second.attachQuota(quota);
		second.runEvents("/wt/run", reply(300) as never);
		expect(stored.get("device-x")?.usage).toMatchObject({ tokens: 800 });
		second.endRun("/wt/run");
		second.runEvents("/wt/run", reply(300) as never);
		expect(stored.get("device-x")?.usage).toMatchObject({ tokens: 800 });
		const third = setup(60_000, { runChargesFile: file }).services;
		third.attachQuota(quota);
		third.runEvents("/wt/run", reply(300) as never);
		expect(stored.get("device-x")?.usage).toMatchObject({ tokens: 800 });
	});

	it("counts a run's reply once while the device views it: through the run, not the device's view", async () => {
		const context = setup();
		const { quota, stored } = quotaOver(peer("device-x"));
		context.services.attachQuota(quota);
		const view = new FakeHostSidecar(workDir, "agent");
		view.setStatus("ready");
		context.local.views.set("/s/run.jsonl", view);
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/run.jsonl" }, x);
		context.services.chargeRun("/wt/run", "device-x", "/s/run.jsonl");
		const reply = [{ type: "message_end", message: { role: "assistant", usage: { totalTokens: 700 } } }];
		// The window's omp streams one reply: the device's view hears it, and so does the run's own listener.
		view.emit("events", reply);
		context.services.runEvents("/wt/run", reply as never);
		expect(stored.get("device-x")?.usage).toMatchObject({ tokens: 700 });
	});

	it("an Autopilot notice reaches the device that started the run with no view of it, and each viewing device once", async () => {
		const context = setup();
		const view = new FakeHostSidecar(workDir, "agent");
		view.setStatus("ready");
		context.local.views.set("/s/run.jsonl", view);
		// The starter left the run's view: its only tab here is another session.
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "x1", cwd: workDir }, x);
		const y = new FakeConnection(peer("device-y"));
		await context.services.call(y.peer, "tab.open", { rtab: "y1", cwd: workDir, sessionPath: "/s/run.jsonl" }, y);
		const z = new FakeConnection(peer("device-z"));
		await context.services.call(z.peer, "tab.open", { rtab: "z1", cwd: workDir }, z);
		context.services.chargeRun("/wt/run", "device-x", "/s/run.jsonl");
		const notice = { kind: "error" as const, title: "Autopilot paused", body: "The repository folder is gone." };
		context.services.autopilotNotice({ root: "/wt/run", sessionPath: "/s/run.jsonl" }, notice);
		const notices = (conn: FakeConnection) =>
			conn.events.filter(entry => entry.event === AUTOPILOT_NOTICE_EVENT).map(entry => entry.data);
		expect(notices(x)).toEqual([{ ...notice, sessionPath: "/s/run.jsonl" }]);
		expect(notices(y)).toEqual([{ ...notice, sessionPath: "/s/run.jsonl" }]);
		expect(notices(z)).toEqual([]);
	});

	it("counts a run's child's reply once while the device views the child: through the run, not the view", async () => {
		const context = setup();
		const { quota, stored } = quotaOver(peer("device-x"));
		context.services.attachQuota(quota);
		const child = new FakeHostSidecar(workDir, "agent");
		child.setStatus("ready");
		context.local.views.set("/s/child.jsonl", child);
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/child.jsonl" }, x);
		context.services.chargeRun("/wt/run", "device-x", "/s/run.jsonl");
		// The window tab holding the child's session belongs to the run at /wt/run (Autopilot.runRootOf).
		context.services.attachRunLookup(path => (path === "/s/child.jsonl" ? "/wt/run" : undefined));
		const reply = [{ type: "message_end", message: { role: "assistant", usage: { totalTokens: 400 } } }];
		child.emit("events", reply);
		context.services.runEvents("/wt/run", reply as never);
		expect(stored.get("device-x")?.usage).toMatchObject({ tokens: 400 });
	});
});

describe("LocalHostServices host.* calls", () => {
	it("serves this machine's models.yml providers, validating what a device writes", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(services.call(x.peer, "host.models.list", {}, x)).resolves.toEqual({
			providers: [PROVIDER_VIEW],
			options: fixtureProviderOptions,
		});

		const input: CustomProviderInput = {
			id: "lan",
			api: "openai-completions",
			baseUrl: "http://10.0.0.2:8080/v1",
			apiKey: "sk-test",
			models: [{ id: "m1", contextWindow: 8192, thinking: { mode: "effort", efforts: ["low", "high"] } }],
		};
		await services.call(x.peer, "host.models.upsert", { input: { ...input, extra: "dropped" } }, x);
		expect(machine.upsertProvider).toHaveBeenCalledWith(input);
		for (const bad of [
			{},
			{ input: { ...input, api: 42 } },
			{ input: { ...input, id: "" } },
			{ input: { ...input, models: [{ id: "m1", contextWindow: "big" }] } },
		]) {
			await expect(services.call(x.peer, "host.models.upsert", bad, x)).rejects.toThrow(
				/Invalid host.models.upsert/,
			);
		}
		expect(machine.upsertProvider).toHaveBeenCalledTimes(1);

		await services.call(x.peer, "host.models.delete", { id: "lan" }, x);
		expect(machine.deleteProvider).toHaveBeenCalledWith("lan");
		await expect(services.call(x.peer, "host.models.delete", { id: "" }, x)).rejects.toThrow(
			/Invalid host.models.delete/,
		);
		expect(machine.deleteProvider).toHaveBeenCalledTimes(1);

		// B43: one model's overrides on the host's models.yml; a reset sends null.
		const override = { contextWindow: 64_000, replayReasoning: true };
		await services.call(x.peer, "host.models.override", { provider: "anthropic", modelId: "m", override }, x);
		expect(machine.setModelOverride).toHaveBeenCalledWith("anthropic", "m", override);
		await services.call(x.peer, "host.models.override", { provider: "anthropic", modelId: "m", override: null }, x);
		expect(machine.setModelOverride).toHaveBeenLastCalledWith("anthropic", "m", null);
		const emptyLadder = { thinking: { mode: "effort", efforts: [] } };
		await expect(
			services.call(
				x.peer,
				"host.models.override",
				{ provider: "anthropic", modelId: "m", override: emptyLadder },
				x,
			),
		).rejects.toThrow(/Invalid host.models.override/);
		expect(machine.setModelOverride).toHaveBeenCalledTimes(2);
	});

	it("reads and writes this machine's account-rotation pref, refusing an unknown mode", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(services.call(x.peer, "host.accountRotation.get", {}, x)).resolves.toEqual({
			mode: "quota",
			evenSupported: true,
		});
		await expect(services.call(x.peer, "host.accountRotation.set", { mode: "drain" }, x)).resolves.toEqual({
			mode: "drain",
			evenSupported: true,
		});
		expect(machine.setAccountRotation).toHaveBeenCalledWith("drain");
		for (const bad of [{}, { mode: "round-robin" }, { mode: 1 }]) {
			await expect(services.call(x.peer, "host.accountRotation.set", bad, x)).rejects.toThrow(
				/Invalid host.accountRotation.set/,
			);
		}
		expect(machine.setAccountRotation).toHaveBeenCalledTimes(1);
	});

	it("serves this computer's resources at a glance, its whole reading only when asked, and nothing it cannot read", async () => {
		const reading = {
			sampledAtMs: 5,
			systemBytes: 64,
			availableBytes: 40,
			totalBytes: 9,
			workspaces: [{ cpuPercent: 2, sessions: [{}, {}] }],
			app: { cpuPercent: 1 },
			closed: { cpuPercent: null },
		} as unknown as ResourceUsage;
		const resources = vi.fn(async (): Promise<ResourceUsage | null> => reading);
		const { services } = setup(60_000, { resources });
		const x = new FakeConnection(peer("device-x"));
		const glance = {
			sampledAtMs: 5,
			cpuPercent: 3,
			momoBytes: 9,
			systemBytes: 64,
			availableBytes: 40,
			sessions: 2,
		};
		await expect(services.call(x.peer, "host.resources.get", {}, x)).resolves.toEqual(glance);
		await expect(services.call(x.peer, "host.resources.get", { detail: true }, x)).resolves.toEqual({
			...glance,
			usage: reading,
		});
		await expect(services.call(x.peer, "host.resources.get", { detail: "yes" }, x)).rejects.toThrow(
			/Invalid host.resources.get/,
		);
		resources.mockResolvedValueOnce(null);
		await expect(services.call(x.peer, "host.resources.get", {}, x)).resolves.toBeNull();
	});

	it("serves the host's Momo state and passes only known update actions to its updater", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(services.call(x.peer, "host.desktop.get", {}, x)).resolves.toEqual(DESKTOP);
		await services.call(x.peer, "host.desktop.update", { action: "install" }, x);
		expect(machine.desktopUpdate).toHaveBeenCalledWith("install");
		for (const bad of [{}, { action: "quit" }]) {
			await expect(services.call(x.peer, "host.desktop.update", bad, x)).rejects.toThrow(
				/Invalid host.desktop.update/,
			);
		}
	});

	it("reads the host's local engine detection and validates writes", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(services.call(x.peer, "host.localEngines.get", {}, x)).resolves.toEqual({ enabled: true });
		await expect(services.call(x.peer, "host.localEngines.set", { enabled: false }, x)).resolves.toEqual({
			enabled: false,
		});
		expect(machine.setLocalEngineDetect).toHaveBeenCalledWith(false);
		for (const bad of [{}, { enabled: "false" }, { enabled: 1 }]) {
			await expect(services.call(x.peer, "host.localEngines.set", bad, x)).rejects.toThrow(
				/Invalid host.localEngines.set/,
			);
		}
		expect(machine.setLocalEngineDetect).toHaveBeenCalledTimes(1);
	});

	it("reads the host's research pick and validates writes", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(services.call(x.peer, "host.modelSetup.pick.get", {}, x)).resolves.toEqual({ pick: null });
		await expect(
			services.call(x.peer, "host.modelSetup.pick.set", { pick: "anthropic/claude-opus-4-1" }, x),
		).resolves.toEqual({ pick: "anthropic/claude-opus-4-1" });
		await services.call(x.peer, "host.modelSetup.pick.set", { pick: null }, x);
		expect(machine.setModelSetupResearchPick.mock.calls).toEqual([["anthropic/claude-opus-4-1"], [null]]);
		for (const bad of [{}, { pick: "--help" }, { pick: 1 }]) {
			await expect(services.call(x.peer, "host.modelSetup.pick.set", bad, x)).rejects.toThrow(
				/Invalid host.modelSetup.pick.set/,
			);
		}
		expect(machine.setModelSetupResearchPick).toHaveBeenCalledTimes(2);
	});

	it("reads this machine's stats server", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		await expect(
			services.call(x.peer, "host.stats.fetch", { path: "/api/stats/overview", params: { range: "24h" } }, x),
		).resolves.toEqual({ path: "/api/stats/overview", params: { range: "24h" } });
		await expect(
			services.call(x.peer, "host.stats.fetch", { path: "/api/stats/overview", params: { range: 24 } }, x),
		).rejects.toThrow(/Invalid host.stats.fetch/);
		await expect(services.call(x.peer, "host.stats.fetch", {}, x)).rejects.toThrow(/Invalid host.stats.fetch/);
		expect(machine.fetchStats).toHaveBeenCalledTimes(1);
	});

	it("runs one benchmark per device, in the caller's own tab folder, and stops it when the device drops", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		const project = join(workDir, "project");
		mkdirSync(project);
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: project, fresh: true }, x);
		const options: IpcBenchmarkRunOptions = { models: ["anthropic/x"], profile: "chat", runs: 1, parallel: 1 };

		await services.call(x.peer, "host.bench.run", { rtab: "t1", options }, x);
		expect(machine.runBenchmark).toHaveBeenLastCalledWith("peer:device-x", options, canonicalCwd(project));
		// Y names X's rtab: it is not Y's tab, so Y's run starts in the default workspace.
		await services.call(y.peer, "host.bench.run", { rtab: "t1", options }, y);
		expect(machine.runBenchmark).toHaveBeenLastCalledWith("peer:device-y", options, workDir);
		await expect(
			services.call(x.peer, "host.bench.run", { options: { ...options, profile: "everything" } }, x),
		).rejects.toThrow(/Invalid host.bench.run/);
		expect(machine.runBenchmark).toHaveBeenCalledTimes(2);

		await expect(services.call(x.peer, "host.bench.abort", {}, x)).resolves.toBe(true);
		expect(machine.abortBenchmark).toHaveBeenLastCalledWith("peer:device-x");
		services.disconnected(y.peer, y);
		expect(machine.abortBenchmark).toHaveBeenLastCalledWith("peer:device-y");
		services.dropPeer("device-x");
		expect(machine.abortBenchmark).toHaveBeenLastCalledWith("peer:device-x");
	});

	it("runs one model setup research per device, validates its request, and stops it when the device drops", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		const request: ModelSetupRequest = {
			researchModel: "anthropic/claude-opus-4-1",
			models: [{ selector: "anthropic/claude-opus-4-1", provider: "anthropic" }],
			roles: [{ id: "default", name: "Default" }],
		};
		await services.call(x.peer, "host.modelSetup.run", { request }, x);
		expect(machine.runModelSetup).toHaveBeenLastCalledWith("peer:device-x", request);
		await expect(
			services.call(x.peer, "host.modelSetup.run", { request: { ...request, researchModel: "--help" } }, x),
		).rejects.toThrow(/Invalid host.modelSetup.run/);
		expect(machine.runModelSetup).toHaveBeenCalledTimes(1);
		await services.call(y.peer, "host.modelSetup.status", {}, y);
		expect(machine.modelSetupStatus).toHaveBeenLastCalledWith("peer:device-y");
		await expect(services.call(x.peer, "host.modelSetup.abort", {}, x)).resolves.toBe(true);
		expect(machine.abortModelSetup).toHaveBeenLastCalledWith("peer:device-x");
		services.disconnected(y.peer, y);
		expect(machine.abortModelSetup).toHaveBeenLastCalledWith("peer:device-y");
		services.dropPeer("device-x");
		expect(machine.abortModelSetup).toHaveBeenLastCalledWith("peer:device-x");
	});

	it("updates the host's omp through the machine's updater and pushes its state to every connected device", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		await expect(services.call(x.peer, "host.ompUpdate.get", {}, x)).resolves.toMatchObject({ phase: "idle" });
		await expect(services.call(y.peer, "host.ompUpdate.get", {}, y)).resolves.toMatchObject({ phase: "idle" });

		// The device only starts it: the host's own OmpUpdater runs it (no `omp update` of the device's making).
		await expect(services.call(x.peer, "host.ompUpdate.now", {}, x)).resolves.toMatchObject({ phase: "checking" });
		expect(machine.startOmpUpdate).toHaveBeenCalledTimes(1);

		services.ompUpdateChanged({ ...OMP_UPDATE_IDLE, phase: "updating" });
		for (const conn of [x, y]) {
			expect(conn.events.filter(entry => entry.event === OMP_UPDATE_EVENT).map(entry => entry.data)).toEqual([
				{ ...OMP_UPDATE_IDLE, phase: "updating" },
			]);
		}
		// A device that left gets nothing more.
		services.disconnected(y.peer, y);
		services.ompUpdateChanged(OMP_UPDATE_IDLE);
		expect(y.events.filter(entry => entry.event === OMP_UPDATE_EVENT)).toHaveLength(1);
		expect(x.events.filter(entry => entry.event === OMP_UPDATE_EVENT)).toHaveLength(2);
	});

	it("runs a device's schedule requests on this machine's own service and pushes its changes", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		const draft: ScheduleDraft = {
			name: "[agent] nightly",
			prompt: "audit",
			cwd: "/srv/app",
			frequency: { kind: "interval", minutes: 60 },
			model: null,
			autoApprove: false,
			enabled: true,
		};
		await expect(services.call(x.peer, "host.schedules.command", { request: { action: "get" } }, x)).resolves.toEqual(
			SCHEDULES_EMPTY,
		);
		await services.call(x.peer, "host.schedules.command", { request: { action: "save", draft } }, x);
		await services.call(x.peer, "host.schedules.command", { request: { action: "delete", id: "s1" } }, x);
		// Each request names the device it serves: a schedule it saves is its, charged at every run (schedules.test.ts).
		expect(machine.schedules.mock.calls).toEqual([
			[{ action: "get" }, "device-x"],
			[{ action: "save", draft }, "device-x"],
			[{ action: "delete", id: "s1" }, "device-x"],
		]);
		await expect(services.call(y.peer, "host.schedules.log", { runId: "r1" }, y)).resolves.toBe("log of r1");
		// A create answers the id its own save made.
		await expect(services.call(x.peer, "host.schedules.create", { draft }, x)).resolves.toEqual({
			id: "made-1",
			state: SCHEDULES_EMPTY,
		});
		// Made for the device: its runs count against that device's daily model limit here.
		expect(machine.createSchedule).toHaveBeenCalledWith(draft, "device-x");
		await expect(
			services.call(x.peer, "host.schedules.create", { draft: { ...draft, enabled: "yes" } }, x),
		).rejects.toThrow(/Invalid host.schedules.create/);
		expect(machine.createSchedule).toHaveBeenCalledTimes(1);

		// Only Settings › Schedules' own actions with a whole draft reach the service.
		for (const bad of [
			{},
			{ request: { action: "wipe" } },
			{ request: { action: "save", draft: { ...draft, autoApprove: "yes" } } },
			{ request: { action: "save", draft: { ...draft, frequency: { kind: "cron", spec: "* * * * *" } } } },
			{ request: { action: "delete" } },
		]) {
			await expect(services.call(x.peer, "host.schedules.command", bad, x)).rejects.toThrow(
				/Invalid host.schedules.command/,
			);
		}
		await expect(services.call(x.peer, "host.schedules.log", { runId: 3 }, x)).rejects.toThrow(
			/Invalid host.schedules.log/,
		);
		expect(machine.schedules).toHaveBeenCalledTimes(3);

		const changed = { ...SCHEDULES_EMPTY, paused: true };
		services.schedulesChanged(changed);
		for (const conn of [x, y])
			expect(conn.events.filter(entry => entry.event === SCHEDULES_EVENT).map(entry => entry.data)).toEqual([
				changed,
			]);
	});
	it("tells every connected device once when this computer's models.yml changed by itself, and none that left", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		// A connection is known to the host once it has called it.
		await services.call(x.peer, "host.localEngines.get", {}, x);
		await services.call(y.peer, "host.localEngines.get", {}, y);
		services.modelsChanged();
		for (const conn of [x, y])
			expect(conn.events.filter(entry => entry.event === MODELS_CHANGED_EVENT)).toHaveLength(1);
		services.disconnected(y.peer, y);
		services.modelsChanged();
		expect(y.events.filter(entry => entry.event === MODELS_CHANGED_EVENT)).toHaveLength(1);
		expect(x.events.filter(entry => entry.event === MODELS_CHANGED_EVENT)).toHaveLength(2);
	});
	it("serves this computer's own project list to a device and pushes its changes to every device", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		// This computer's real list: what a device adds or removes is the one its own sidebar shows.
		const list = new SidebarProjects({
			read: () => ({ projects: [{ path: "/srv/app", addedAt: 1 }], removed: [] }),
			write: () => {},
			sessions: async () => [],
			defaultWorkspace: () => "/srv/work",
			projectOf: async cwd => cwd,
			exists: async () => true,
			onState: state => services.sidebarProjectsChanged(state),
			now: () => 7,
		});
		machine.sidebarProjects.mockImplementation(request => list.command(request));
		await expect(services.call(x.peer, "host.projects.command", { request: { action: "get" } }, x)).resolves.toEqual({
			projects: [{ path: "/srv/app", addedAt: 1 }],
			removed: [],
			worktrees: {},
		});
		const registered = { action: "get", registeredOnly: true };
		await services.call(y.peer, "host.projects.command", { request: registered }, y);
		expect(machine.sidebarProjects).toHaveBeenLastCalledWith(registered);
		await services.call(x.peer, "host.projects.command", { request: { action: "add", path: "/srv/new" } }, x);
		await services.call(y.peer, "host.projects.command", { request: { action: "remove", path: "/srv/app" } }, y);
		const latest = { projects: [{ path: "/srv/new", addedAt: 7 }], removed: ["/srv/app"], worktrees: {} };
		expect(list.state()).toEqual(latest);
		for (const conn of [x, y])
			expect(conn.events.filter(entry => entry.event === PROJECTS_EVENT).map(entry => entry.data)).toEqual([
				{
					projects: [
						{ path: "/srv/app", addedAt: 1 },
						{ path: "/srv/new", addedAt: 7 },
					],
					removed: [],
					worktrees: {},
				},
				latest,
			]);
		for (const bad of [{}, { request: { action: "wipe" } }, { request: { action: "remove", path: "" } }])
			await expect(services.call(x.peer, "host.projects.command", bad, x)).rejects.toThrow(
				/Invalid host.projects.command/,
			);
	});

	it("shares host pins, order and archive changes without exposing or changing private rows", async () => {
		const { services, machine } = setup();
		const x = new FakeConnection(peer("x"));
		const y = new FakeConnection(peer("y"));
		const cwd = String.raw`C:\src\app`;
		const rows = Array.from({ length: 21 }, (_, i) => ({
			id: `id-${i}`,
			path: `C:\\sessions\\${i}.jsonl`,
			cwd,
			created: "",
			messageCount: 1,
			title: "Session",
			firstMessage: "",
		}));
		const [first, second] = rows;
		if (!first || !second) throw new Error("missing fixture rows");
		const privateRow = { ...first, path: "/hidden.jsonl", id: "hidden-id" };
		const a = first.path;
		const b = second.path;
		// The host's prefs file in the real core, which applies each layout change as the app's does. Not under
		// `workDir`: the core's prefs writer saves on its own thread after the change returned, and a save still under
		// way when `afterEach` removes the case's folder adds a temp file to it (ENOTEMPTY, release run 45631785852).
		const prefs = new PrefsStore<Record<string, unknown>>(
			join(mkdtempSync(join(tmpdir(), "host-prefs-")), "prefs.json"),
		);
		prefs.set("sidebar", {
			pinnedGroups: ["other-device\nelsewhere"],
			pinnedSessions: [privateRow.path],
			archivedSessions: [privateRow.id, "stale-id"],
			agentHidden: [privateRow.path],
			sessionOrder: { [cwd]: [a, privateRow.path, b], elsewhere: [privateRow.path] },
		});
		const list = new SidebarProjects({
			read: () => undefined,
			write: () => {},
			sessions: async () => [...rows, privateRow],
			defaultWorkspace: () => "/work",
			projectOf: async path => path,
			exists: async () => true,
			layout: {
				read: () => readSidebarPrefs(prefs.get("sidebar")),
				write: change => {
					prefs.updateSidebar(change, "host");
				},
			},
			onState: state => services.sidebarProjectsChanged(state),
		});
		machine.sidebarProjects.mockImplementation(request => list.command(request));
		const command = (conn: FakeConnection, request: SidebarProjectsRequest) =>
			services.call(conn.peer, "host.projects.command", { request }, conn);
		await command(y, { action: "get" });
		await command(x, { action: "layout", change: { op: "set-group-pinned", cwd, pinned: true } });
		await command(x, { action: "layout", change: { op: "set-group-order", order: [cwd] } });
		const order = [b, a, privateRow.path, "/since-deleted.jsonl"];
		const change = { op: "set-session-order", list: cwd, order } as const;
		for (const move of [
			{ path: privateRow.path, over: a },
			{ path: b, over: "/since-deleted.jsonl" },
		])
			await expect(command(x, { action: "layout", change: { ...change, move } })).rejects.toThrow(
				"The sidebar row is not available on this host",
			);
		await command(x, { action: "layout", change: { ...change, move: { path: b, over: a } } });
		const ids = rows.map(row => row.id);
		await command(x, { action: "layout", change: { op: "set-sessions-archived", ids, archived: true } });
		const localPin = { op: "set-session-pinned", path: a, pinned: true } as const;
		prefs.updateSidebar(localPin, "window");
		list.layoutChanged();
		const expected = {
			pinnedGroups: [cwd],
			groupOrder: [cwd],
			pinnedSessions: [a],
			archivedSessions: ids,
			sessionOrder: { [cwd]: [b, a] },
		};
		await expect(command(y, { action: "get" })).resolves.toMatchObject({ layout: expected });
		for (const conn of [x, y]) {
			const events = conn.events.filter(e => e.event === PROJECTS_EVENT);
			expect(events.at(-1)?.data).toMatchObject({ layout: expected });
			expect(JSON.stringify(events)).not.toMatch(
				/hidden-id|hidden\.jsonl|other-device|elsewhere|stale-id|agentHidden/,
			);
		}
		await expect(
			command(y, {
				action: "layout",
				change: { op: "set-sessions-archived", ids: [privateRow.id], archived: false },
			}),
		).rejects.toThrow();
		await expect(
			command(y, { action: "layout", change: { op: "set-session-pinned", path: privateRow.path, pinned: false } }),
		).rejects.toThrow();
		await expect(
			services.call(
				y.peer,
				"host.projects.command",
				{ request: { action: "layout", change: { op: "set-agent-hidden", path: a, hidden: true } } },
				y,
			),
		).rejects.toThrow();
		await command(y, { action: "layout", change: { op: "set-sessions-archived", ids, archived: false } });
		expect(prefs.get("sidebar")).toMatchObject({
			pinnedGroups: ["other-device\nelsewhere", cwd],
			pinnedSessions: [privateRow.path, a],
			archivedSessions: [privateRow.id, "stale-id"],
			agentHidden: [privateRow.path],
			sessionOrder: { [cwd]: [b, privateRow.path, a], elsewhere: [privateRow.path] },
		});
	});

	it("serves a tab's file bytes to its own device only, as base64 that decodes to the same bytes", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const y = new FakeConnection(peer("device-y"));
		const project = join(workDir, "project");
		mkdirSync(project);
		const bytes = new Uint8Array(70_000);
		for (let index = 0; index < bytes.length; index++) bytes[index] = (index * 31 + 7) % 256;
		bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
		writeFileSync(join(project, "pic.png"), bytes);
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: project, fresh: true }, x);

		const reply = await services.call(x.peer, "host.fs.readBinary", { rtab: "t1", path: "pic.png" }, x);
		// The link carries JSON; decode what actually crosses it.
		const decoded = decodeBinaryRead(JSON.parse(JSON.stringify(reply)));
		expect(decoded).toMatchObject({ ok: true, mime: "image/png", size: bytes.length, truncated: false });
		expect(decoded.data).toBeInstanceOf(Uint8Array);
		expect(decoded.data).toEqual(bytes);
		expect(decoded.data.buffer.byteLength).toBe(bytes.length);

		// Y names X's rtab: not Y's tab, so there is no workspace to read from.
		const foreign = decodeBinaryRead(
			await services.call(y.peer, "host.fs.readBinary", { rtab: "t1", path: "pic.png" }, y),
		);
		expect(foreign).toMatchObject({ ok: false, code: "no_workspace" });
		expect(foreign.data).toHaveLength(0);
		// Confinement still applies on the host.
		await expect(
			services.call(x.peer, "host.fs.readBinary", { rtab: "t1", path: "../outside.bin" }, x),
		).resolves.toMatchObject({ ok: false, code: "path_escapes_workspace" });
		await expect(services.call(x.peer, "host.fs.readBinary", { rtab: "t1" }, x)).rejects.toThrow(
			/Invalid host.fs.readBinary/,
		);
	});

	it("serves one slice of a tab's file for a download in parts, confined like readBinary", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const project = join(workDir, "project");
		mkdirSync(project);
		const bytes = new Uint8Array(5000);
		for (let index = 0; index < bytes.length; index++) bytes[index] = (index * 13 + 5) % 256;
		writeFileSync(join(project, "data.bin"), bytes);
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: project, fresh: true }, x);

		const slice = async (offset: number, length: number) =>
			decodeBinaryRead(
				JSON.parse(
					JSON.stringify(
						await services.call(x.peer, "host.fs.readRange", { rtab: "t1", path: "data.bin", offset, length }, x),
					),
				),
				"host.fs.readRange",
			);
		const middle = await slice(1000, 2000);
		expect(middle).toMatchObject({ ok: true, size: 5000, truncated: true });
		expect(middle.data).toEqual(bytes.slice(1000, 3000));
		const tail = await slice(4000, 2000);
		expect(tail).toMatchObject({ ok: true, size: 5000, truncated: false });
		expect(tail.data).toEqual(bytes.slice(4000));
		expect((await slice(5000, 10)).data).toHaveLength(0);

		await expect(
			services.call(x.peer, "host.fs.readRange", { rtab: "t1", path: "../outside.bin", offset: 0, length: 10 }, x),
		).resolves.toMatchObject({ ok: false, code: "path_escapes_workspace" });
		await expect(
			services.call(x.peer, "host.fs.readRange", { rtab: "t1", path: "missing.bin", offset: 0, length: 10 }, x),
		).resolves.toMatchObject({ ok: false, code: "file_not_found" });
		for (const bad of [
			{ rtab: "t1", path: "data.bin", offset: -1, length: 10 },
			{ rtab: "t1", path: "data.bin", offset: 0, length: HOST_DOWNLOAD_PART_BYTES + 1 },
			{ rtab: "t1", path: "data.bin", offset: 0 },
		])
			await expect(services.call(x.peer, "host.fs.readRange", bad, x)).rejects.toThrow(/Invalid host.fs.readRange/);
	});

	it("caps a remote binary read to fit one link frame", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const size = FS_BINARY_REMOTE_MAX_BYTES + 1;
		writeFileSync(join(workDir, "movie.mp4"), new Uint8Array(size));

		const params = { cwd: workDir, path: "movie.mp4" };
		const tooLarge = decodeBinaryRead(await services.call(x.peer, "host.fs.readBinary", params, x));
		expect(tooLarge).toMatchObject({ ok: false, code: "file_too_large", size, mime: "video/mp4" });
		expect(tooLarge.data).toHaveLength(0);
		// A bigger maxBytes cannot lift the host's cap.
		const asked = { ...params, maxBytes: 100 * 1024 * 1024 };
		await expect(services.call(x.peer, "host.fs.readBinary", asked, x)).resolves.toMatchObject({
			ok: false,
			code: "file_too_large",
		});
		// The hex view's prefix still works.
		const prefix = decodeBinaryRead(
			await services.call(x.peer, "host.fs.readBinary", { ...params, maxBytes: 4096 }, x),
		);
		expect(prefix).toMatchObject({ ok: true, truncated: true, size });
		expect(prefix.data).toEqual(new Uint8Array(4096));
	});

	it("refuses a malformed readBinary reply on the device side", () => {
		const good = { ok: true, data: "AAEC", mime: "application/octet-stream", size: 3, truncated: false };
		expect(decodeBinaryRead(good).data).toEqual(new Uint8Array([0, 1, 2]));
		expect(decodeBinaryRead({ ...good, ok: false, data: "", code: "from_a_newer_host" })).not.toHaveProperty("code");
		for (const bad of [{ ...good, data: "AA=C" }, { ...good, data: "AAE" }, { ...good, size: -1 }, null]) {
			expect(() => decodeBinaryRead(bad)).toThrow(/\[remote_protocol\]/);
		}
	});
});

describe("LocalHostServices host.git.*: a device's agent working on a session this computer runs", () => {
	/** What `worktree_create` leaves: `repo` with one commit and a child branch checked out beside it. */
	async function repoWithChild(): Promise<WorktreeRef> {
		const repo = join(workDir, "repo");
		await initRepo(repo);
		const worktree = { path: join(workDir, "wt-a"), branch: "omp/agent/a", baseCwd: repo };
		gitSync(repo, "worktree", "add", "-q", "-b", worktree.branch, worktree.path);
		gitSync(worktree.path, "config", "user.email", "agent@example.com");
		gitSync(worktree.path, "config", "user.name", "Agent");
		writeFileSync(join(worktree.path, "child.txt"), "from the child\n");
		gitSync(worktree.path, "add", "child.txt");
		gitSync(worktree.path, "commit", "-q", "-m", "child work");
		return worktree;
	}

	it("answers branch facts and landing exactly as this computer's own git does, then merges and removes", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const worktree = await repoWithChild();
		expect(await services.call(x.peer, "host.git.facts", { worktree }, x)).toEqual(await branchFacts(worktree));
		const evidence = await services.call(x.peer, "host.git.evidence", { worktree, diffChars: 5000 }, x);
		expect(evidence).toEqual(await branchEvidence(worktree, 5000));
		expect(evidence).toMatchObject({
			diff: expect.stringContaining("+from the child"),
			diffOmitted: 0,
			merge: { kind: "clean" },
		});
		expect(await services.call(x.peer, "host.git.landing", { worktree }, x)).toEqual(await landingFacts(worktree));
		const merged = await services.call(x.peer, "host.git.merge", { worktree, label: "Child" }, x);
		expect(merged).toMatchObject({ merged: true });
		expect(gitSync(worktree.baseCwd, "log", "-1", "--format=%s")).toBe("Merge omp/agent/a into main (Child)");
		expect(existsSync(join(worktree.baseCwd, "child.txt"))).toBe(true);
		expect(await services.call(x.peer, "host.git.removeWorktree", { worktree }, x)).toBe("removed");
		expect(existsSync(worktree.path)).toBe(false);
	});

	it("tells a desktop that asks with withRemote what became of the branch's copy on origin", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const worktree = await repoWithChild();
		const remote = join(workDir, "remote.git");
		gitSync(workDir, "init", "-q", "--bare", "-b", "main", remote);
		gitSync(worktree.baseCwd, "remote", "add", "origin", remote);
		gitSync(worktree.baseCwd, "push", "-q", "-u", "origin", "main");
		gitSync(worktree.path, "push", "-q", "origin", worktree.branch, "HEAD:main");
		expect(await services.call(x.peer, "host.git.removeWorktree", { worktree, withRemote: true }, x)).toEqual({
			removal: "removed",
			remote: { outcome: "deleted", message: expect.stringContaining(worktree.branch) },
		});
		expect(gitSync(remote, "for-each-ref", `refs/heads/${worktree.branch}`)).toBe("");
	});

	it("refuses relative paths, and sends a merge's refusal back with git's reason", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const worktree = await repoWithChild();
		await expect(
			services.call(x.peer, "host.git.facts", { worktree: { ...worktree, path: "wt-a" } }, x),
		).rejects.toThrow(/Invalid host.git.facts/);
		for (const diffChars of [-1, 200_001, 1.5, "5"])
			await expect(services.call(x.peer, "host.git.evidence", { worktree, diffChars }, x)).rejects.toThrow(
				/Invalid host.git.evidence/,
			);
		await expect(
			services.call(x.peer, "host.git.evidence", { worktree: { ...worktree, path: "wt-a" }, diffChars: 10 }, x),
		).rejects.toThrow(/Invalid host.git.evidence/);
		gitSync(worktree.baseCwd, "checkout", "-q", "--detach");
		await expect(services.call(x.peer, "host.git.merge", { worktree, label: "" }, x)).rejects.toThrow(
			/detached HEAD/,
		);
	});

	it("makes a worktree with no session running here, in Momo's own worktrees folder as worktree_create's is", async () => {
		const savedMomoHome = process.env.MOMO_TEST_MOMO_HOME;
		process.env.MOMO_TEST_MOMO_HOME = workDir;
		onTestFinished(() => {
			if (savedMomoHome === undefined) delete process.env.MOMO_TEST_MOMO_HOME;
			else process.env.MOMO_TEST_MOMO_HOME = savedMomoHome;
		});
		const { services, local } = setup();
		// No omp runs on this computer: nothing asks a session where the worktree goes.
		expect(local.tab.status).toBe("asleep");
		const x = new FakeConnection(peer("device-x"));
		const repo = join(workDir, "repo");
		await initRepo(repo);
		const params = { baseCwd: repo, name: "part-a", branchPrefix: "momo/agent/", baseRef: "HEAD" };
		const made = await services.call(x.peer, "host.git.worktreeCreate", params, x);
		const folder = join(workDir, "momo", "workspaces", "repo", "part-a");
		expect(made).toMatchObject({ path: folder, branch: "momo/agent/part-a", baseCwd: repo });
		expect(gitSync(folder, "branch", "--show-current")).toBe("momo/agent/part-a");
		await expect(
			services.call(x.peer, "host.git.worktreeCreate", { ...params, name: "Bad Name!" }, x),
		).rejects.toThrow(/Invalid worktree name/);
	});
});

describe("LocalHostServices host.memory.*: memory shared with the person's other computers", () => {
	it("shares memory pages only with a device still allowed here, and none while memory is off", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const blocked = new FakeConnection(peer("device-blocked"));
		const decision: MemoryPageCopy = {
			workspace: "default",
			project: "app",
			path: "decisions/sharing.md",
			title: "Sharing",
			kind: "decision",
			tier: "semantic",
			body: "Tailscale identity only.",
			tags: [],
			pinned: false,
			metadata: {},
			updatedAt: "2026-10-19T10:00:00Z",
		};
		let ready = true;
		const store = {
			projects: vi.fn(async () => [{ workspace: "default", project: "app" }]),
			allPages: vi.fn(async () => [
				decision,
				{ workspace: "default", project: "app", path: "sessions/s1.md", updatedAt: "2026-10-19T10:01:00Z" },
			]),
			pageCopy: vi.fn(async () => decision),
			writePageCopy: vi.fn(async () => true),
			conclusions: vi.fn(async () => ({ rows: [], next: 0, more: false, store: "db-1", last: 0 })),
			writeConclusions: vi.fn(async () => []),
		};
		const served = await serveMemoryStore(() => store);
		onTestFinished(() => served.close());
		const deps = { server: () => (ready ? served.server : null), selfId: () => "this-host" };
		const pull = { since: null };
		await expect(services.call(x.peer, "host.memory.pull", pull, x)).rejects.toThrow(/\[unsupported\]/);
		services.attachMemory({
			pull: (id, params) => servePull(deps, id, params),
			push: (id, params) => servePush(deps, id, params),
			conclusionsPull: (id, params) => serveConclusionPull(deps, id, params),
			conclusionsPush: (id, params) => serveConclusionPush(deps, id, params),
			allows: id => id !== "device-blocked",
		});

		const reply = MemoryPullReply.parse(await services.call(x.peer, "host.memory.pull", pull, x));
		expect(reply).toMatchObject({ memory: true, more: false });
		// Durable pages only: the session page stays here.
		expect(reply.pages).toEqual([expect.objectContaining({ path: "decisions/sharing.md", origin: "this-host" })]);
		const sent = reply.pages[0];
		if (!sent) throw new Error("no page");

		store.pageCopy.mockClear();
		const push = { pages: [{ page: { ...sent, body: "changed" }, expect: null }] };
		await expect(services.call(blocked.peer, "host.memory.pull", pull, blocked)).rejects.toThrow(
			/\[remote_blocked\]/,
		);
		await expect(services.call(blocked.peer, "host.memory.push", push, blocked)).rejects.toThrow(
			/\[remote_blocked\]/,
		);
		expect(store.pageCopy).not.toHaveBeenCalled();

		ready = false;
		await expect(services.call(x.peer, "host.memory.pull", pull, x)).resolves.toEqual({
			memory: false,
			pages: [],
			next: null,
			more: false,
		});
		await expect(services.call(x.peer, "host.memory.push", push, x)).resolves.toEqual({ memory: false, results: [] });
		expect(store.pageCopy).not.toHaveBeenCalled();
		expect(store.writePageCopy).not.toHaveBeenCalled();

		// A page a device may not send (a session page) never reaches the store.
		ready = true;
		const session = { pages: [{ page: { ...sent, path: "sessions/s1.md" }, expect: null }] };
		await expect(services.call(x.peer, "host.memory.push", session, x)).rejects.toThrow(/Invalid host.memory.push/);
		expect(store.writePageCopy).not.toHaveBeenCalled();
	});
});

describe("LocalHostServices host.memory.conclusions.*: session conclusions shared with the other computers", () => {
	const wire = {
		workspace: "default",
		project: "app",
		id: "obs-1",
		sessionId: "s-1",
		title: "Sharing plan",
		body: "Done: Tailscale identity only.",
		at: "2026-10-19T10:00:00Z",
		origin: "device-x",
	};

	async function attach(services: LocalHostServices, ready: () => boolean) {
		const store = {
			projects: vi.fn(async () => []),
			allPages: vi.fn(async () => []),
			pageCopy: vi.fn(),
			writePageCopy: vi.fn(async () => true),
			conclusions: vi.fn(async (source: "native" | "synced") => ({
				rows:
					source === "native"
						? [
								{
									seq: 4,
									workspace: "default",
									project: "app",
									id: "obs-9",
									sessionId: "s-9",
									title: "T",
									body: "Host answer.",
									at: "2026-10-19T09:00:00Z",
								},
							]
						: [],
				next: source === "native" ? 4 : 0,
				more: false,
				store: "db-1",
				last: source === "native" ? 4 : 0,
			})),
			writeConclusions: vi.fn(async (_project: unknown, _origin: string, items: unknown[]) =>
				items.map(() => "written" as const),
			),
		};
		const served = await serveMemoryStore(() => store);
		onTestFinished(() => served.close());
		const deps = { server: () => (ready() ? served.server : null), selfId: () => "this-host" };
		services.attachMemory({
			pull: (id, params) => servePull(deps, id, params),
			push: (id, params) => servePush(deps, id, params),
			conclusionsPull: (id, params) => serveConclusionPull(deps, id, params),
			conclusionsPush: (id, params) => serveConclusionPush(deps, id, params),
			allows: id => id !== "device-blocked",
		});
		return store;
	}

	it("serves a device still allowed here, refuses a blocked one, and answers memory:false while off", async () => {
		const { services } = setup();
		const x = new FakeConnection(peer("device-x"));
		const blocked = new FakeConnection(peer("device-blocked"));
		const pull = { since: { native: 0, synced: 0 } };
		const push = { conclusions: [{ ...wire, origin: "device-blocked" }] };
		await expect(services.call(x.peer, "host.memory.conclusions.pull", pull, x)).rejects.toThrow(/\[unsupported\]/);
		let ready = true;
		const store = await attach(services, () => ready);

		const reply = await services.call(x.peer, "host.memory.conclusions.pull", pull, x);
		expect(MemoryConclusionPullReply.parse(reply)).toEqual({
			memory: true,
			conclusions: [expect.objectContaining({ id: "obs-9", origin: "this-host", body: "Host answer." })],
			next: { native: 4, synced: 0, store: "db-1" },
			more: false,
		});
		await expect(services.call(x.peer, "host.memory.conclusions.push", { conclusions: [wire] }, x)).resolves.toEqual({
			memory: true,
			results: [{ status: "written" }],
		});
		expect(store.writeConclusions).toHaveBeenCalledWith(
			{ workspace: "default", project: "app" },
			"device-x",
			[expect.objectContaining({ id: "obs-1" })],
			undefined,
		);

		store.conclusions.mockClear();
		store.writeConclusions.mockClear();
		await expect(services.call(blocked.peer, "host.memory.conclusions.pull", pull, blocked)).rejects.toThrow(
			/\[remote_blocked\]/,
		);
		await expect(services.call(blocked.peer, "host.memory.conclusions.push", push, blocked)).rejects.toThrow(
			/\[remote_blocked\]/,
		);
		expect(store.conclusions).not.toHaveBeenCalled();
		expect(store.writeConclusions).not.toHaveBeenCalled();

		ready = false;
		await expect(services.call(x.peer, "host.memory.conclusions.pull", pull, x)).resolves.toEqual({
			memory: false,
			conclusions: [],
			next: { native: 0, synced: 0 },
			more: false,
		});
		await expect(services.call(x.peer, "host.memory.conclusions.push", { conclusions: [wire] }, x)).resolves.toEqual({
			memory: false,
			results: [],
		});
		expect(store.conclusions).not.toHaveBeenCalled();
		expect(store.writeConclusions).not.toHaveBeenCalled();

		// A conclusion past the wire's bounds never reaches the store.
		ready = true;
		const long = { conclusions: [{ ...wire, body: "x".repeat(2001) }] };
		await expect(services.call(x.peer, "host.memory.conclusions.push", long, x)).rejects.toThrow(
			/Invalid host.memory.conclusions.push/,
		);
		expect(store.writeConclusions).not.toHaveBeenCalled();
	});
});

describe("LocalHostServices tab events past the link's frame cap", () => {
	const CAP = 20_000;

	/** A device's connection that asked for slim events and progress, and whose link refuses a frame over `CAP`. */
	class CappedConnection extends FakeConnection {
		readonly slim = {
			events: true,
			progress: true,
			autopilot: false,
			ends: false,
			readGroups: false,
			toolResults: false,
			endFields: false,
			autopilotReads: false,
			listReads: false,
			shiftedReads: false,
			settingsReads: false,
			rosterReads: false,
			jobsReads: false,
			toolOutputs: false,
			toolArgs: false,
			deflate: false,
			deflateContext: false,
			sessionLists: false,
		};
		override emit(event: string, data: unknown): void {
			if (JSON.stringify(data).length > CAP) throw new FrameTooLargeError(JSON.stringify(data).length);
			super.emit(event, data);
		}
	}

	const progressFrame = (id: string, step: number, bytes: number): SubagentFrame => {
		const progress = {
			index: 0,
			id,
			agent: "explore",
			agentSource: "bundled",
			status: "running",
			task: "task",
			recentTools: [],
			recentOutput: [`${step}`.repeat(bytes)],
			toolCount: step,
			requests: step,
			tokens: step,
			cost: 0,
			durationMs: step,
		} satisfies AgentProgress;
		return {
			type: "subagent_progress",
			payload: { index: 0, agent: "explore", agentSource: "bundled", task: "task", progress },
		};
	};

	async function connected() {
		const context = setup();
		const x = new CappedConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		sidecar.setStatus("ready");
		return { ...context, x, sidecar };
	}

	/** What the device's sidecar delivers for the host's `subagentFrame` tab events, in order. */
	function delivered(x: FakeConnection): SubagentFrame[] {
		const decoder = createLinkEventDecoder();
		const out: SubagentFrame[] = [];
		for (const event of x.tabEvents()) {
			if (event.name !== "subagentFrame") continue;
			const wire = JSON.parse(JSON.stringify(event.arg)) as WireSubagentFrame[];
			for (const frame of wire) {
				const decoded = decoder.subagentFrame(frame);
				if (decoded) out.push(decoded);
			}
		}
		return out;
	}

	it("sends a flush of subagent frames that passes the cap as several tab events, in order, and the device rebuilds them", async () => {
		const { x, sidecar } = await connected();
		const raw = Array.from({ length: 40 }, (_, step) => progressFrame("sa-1", step + 1, 1_000));
		for (const frame of raw) sidecar.emit("subagentFrame", frame);
		sidecar.emit("beforeResponse");

		const sent = x.tabEvents().filter(event => event.name === "subagentFrame");
		expect(sent.length).toBeGreaterThan(1);
		expect(delivered(x)).toEqual(JSON.parse(JSON.stringify(raw)));
	});

	it("starts the next snapshot of a subagent over whole after one frame was too large to send", async () => {
		const { x, sidecar } = await connected();
		const huge = progressFrame("sa-1", 1, CAP * 2);
		const next = progressFrame("sa-1", 2, 1_000);
		sidecar.emit("subagentFrame", huge);
		sidecar.emit("beforeResponse");
		sidecar.emit("subagentFrame", next);
		sidecar.emit("beforeResponse");

		expect(delivered(x)).toEqual(JSON.parse(JSON.stringify([next])));
	});
});

describe("LocalHostServices an Autopilot status on the link", () => {
	const status = (cycles: number) => ({
		active: true,
		state: "running",
		cycles: Array.from({ length: cycles }, (_, n) => ({ n, summary: "요약 ".repeat(100) })),
	});
	const update = (cycles: number) => ({ type: "autopilot_update", status: status(cycles) }) as AgentSessionEvent;

	async function connected(slimAutopilot: boolean) {
		const context = setup();
		const x = Object.assign(new FakeConnection(peer("device-x")), {
			slim: {
				events: true,
				progress: true,
				autopilot: slimAutopilot,
				ends: false,
				readGroups: false,
				toolResults: false,
				endFields: false,
				autopilotReads: false,
				listReads: false,
				shiftedReads: false,
				settingsReads: false,
				rosterReads: false,
				jobsReads: false,
				toolOutputs: false,
				toolArgs: false,
				deflate: false,
				deflateContext: false,
				sessionLists: false,
			},
		});
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		sidecar.setStatus("ready");
		for (const cycles of [30, 31]) sidecar.emit("events", [update(cycles)]);
		const sent = x.tabEvents().filter(event => event.name === "events");
		return sent.map(event => JSON.parse(JSON.stringify(event.arg)) as AgentSessionEvent[]);
	}

	it("goes as a delta after the first to a device that asked, which rebuilds both", async () => {
		const sent = await connected(true);
		expect(JSON.stringify(sent[1]).length).toBeLessThan(JSON.stringify(sent[0]).length / 10);
		const decoder = createLinkEventDecoder();
		expect(sent.map(batch => decoder.events(batch))).toEqual(
			JSON.parse(JSON.stringify([[update(30)], [update(31)]])),
		);
	});

	it("goes whole to a device that did not ask", async () => {
		const sent = await connected(false);
		expect(sent).toEqual(JSON.parse(JSON.stringify([[update(30)], [update(31)]])));
	});
});

describe("LocalHostServices a get_autopilot answer on the link", () => {
	const status = (cycles: number) => ({
		active: true,
		state: "running",
		cycles: Array.from({ length: cycles }, (_, n) => ({ n, summary: "요약 ".repeat(100) })),
	});

	/** Three reads, the run one cycle longer before each; the second asked `fresh`, as a device that lacked its copy. */
	async function reads(autopilotReads: boolean) {
		const { services } = setup();
		const x = Object.assign(new FakeConnection(peer("device-x")), {
			slim: {
				events: true,
				progress: true,
				autopilot: true,
				ends: false,
				readGroups: false,
				toolResults: false,
				endFields: false,
				autopilotReads,
				listReads: false,
				shiftedReads: false,
				settingsReads: false,
				rosterReads: false,
				jobsReads: false,
				toolOutputs: false,
				toolArgs: false,
				deflate: false,
				deflateContext: false,
				sessionLists: false,
			},
		});
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		let cycles = 30;
		services.attachAutopilot(async (_target, command) => ({
			type: "response",
			command: command.type,
			success: true,
			data: status(cycles++),
		}));
		const answers: RpcResponse[] = [];
		for (const fresh of [false, true, false])
			answers.push(
				JSON.parse(
					JSON.stringify(
						await services.call(
							x.peer,
							"tab.command",
							{ rtab: "t1", command: { type: "get_autopilot" }, ...(fresh ? { fresh } : {}) },
							x,
						),
					),
				) as RpcResponse,
			);
		return answers;
	}

	it("goes as a delta of the last answer to a device that reads them, whole when it asks fresh", async () => {
		const answers = await reads(true);
		const size = (answer: RpcResponse | undefined) => JSON.stringify(answer).length;
		expect(size(answers[1])).toBeGreaterThan(size(answers[0]) - 100);
		expect(size(answers[2]) * 10).toBeLessThan(size(answers[0]));
		const decode = createReadDecoder();
		expect(answers.map(answer => decode(answer.success ? answer.data : null))).toEqual([
			status(30),
			status(31),
			status(32),
		]);
	});

	it("goes whole to a device that did not ask", async () => {
		const answers = await reads(false);
		expect(answers.map(answer => (answer.success ? answer.data : null))).toEqual([
			status(30),
			status(31),
			status(32),
		]);
	});

	it("goes as a delta of the copy the device kept when it comes back on a new connection, whole when it reads another way", async () => {
		const { services } = setup();
		const slim = {
			events: true,
			progress: true,
			autopilot: true,
			ends: false,
			readGroups: false,
			toolResults: false,
			endFields: false,
			autopilotReads: true,
			listReads: false,
			shiftedReads: false,
			settingsReads: false,
			rosterReads: false,
			jobsReads: false,
			toolOutputs: false,
			toolArgs: false,
			deflate: false,
			deflateContext: false,
			sessionLists: false,
		};
		let cycles = 30;
		services.attachAutopilot(async (_target, command) => ({
			type: "response",
			command: command.type,
			success: true,
			data: status(cycles++),
		}));
		const ask = async (conn: FakeConnection) => {
			await services.call(conn.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, conn);
			const answer = (await services.call(
				conn.peer,
				"tab.command",
				{ rtab: "t1", command: { type: "get_autopilot" } },
				conn,
			)) as RpcResponse;
			return JSON.parse(JSON.stringify(answer)) as RpcResponse;
		};
		const decode = createReadDecoder();
		const first = await ask(Object.assign(new FakeConnection(peer("device-x")), { slim }));
		const again = await ask(Object.assign(new FakeConnection(peer("device-x")), { slim }));
		expect(JSON.stringify(again).length * 10).toBeLessThan(JSON.stringify(first).length);
		expect([first, again].map(answer => decode(answer.success ? answer.data : null))).toEqual([
			status(30),
			status(31),
		]);
		const other = await ask(
			Object.assign(new FakeConnection(peer("device-x")), { slim: { ...slim, rosterReads: true } }),
		);
		expect(decode(other.success ? other.data : null)).toEqual(status(32));
		expect(JSON.stringify(other).length).toBeGreaterThan(JSON.stringify(first).length - 100);
	});
});

describe("LocalHostServices an agent's read of an open tab's page", () => {
	it("reads only while the tab still holds the session the agent was let read and agents may still see it", async () => {
		let hidden = new Set<string>();
		const { services, sidecars } = setup(60_000, { agentHidden: () => hidden });
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		const seen: RpcCommand[] = [];
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => {
			seen.push(command);
			return { type: "response", command: command.type, success: true, data: { messages: [] } };
		};
		const read = (forAgentsSession: unknown) =>
			services.call(
				x.peer,
				"tab.command",
				{ rtab: "t1", command: { type: "get_transcript_page", fromEnd: true, limit: 200, forAgentsSession } },
				x,
			);

		// The host says it checked, naming the session: the asking computer hands on no page without it.
		await expect(read("/s/one.jsonl")).resolves.toMatchObject({ success: true, forAgentsVerified: "/s/one.jsonl" });
		// What the agent was let read is the host's to check, never omp's to see.
		expect(seen).toEqual([{ type: "get_transcript_page", fromEnd: true, limit: 200 }]);

		// Hidden since the lookup, or nothing to tell: nothing is read.
		hidden = new Set(["/s/one.jsonl"]);
		await expect(read("/s/one.jsonl")).rejects.toThrow(/\[remote_blocked\]/);
		hidden = new Set();

		// The tab went on to another session since the lookup: nothing is read.
		sidecar.emit("session", { sessionId: "s2", sessionFile: "/s/two.jsonl" });
		await expect(read("/s/one.jsonl")).rejects.toThrow(/\[remote_blocked\]/);
		await expect(read("")).rejects.toThrow(/\[remote_blocked\]/);
		expect(seen).toHaveLength(1);
		await expect(read("/s/two.jsonl")).resolves.toMatchObject({ success: true, forAgentsVerified: "/s/two.jsonl" });
	});

	it("reads nothing where it cannot tell which sessions agents may see", async () => {
		const { services, sidecars } = setup(60_000, { agentHidden: undefined });
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, sessionPath: "/s/one.jsonl" }, x);
		await services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		const command = vi.fn(async (): Promise<RpcResponse> => ({ type: "response", command: "x", success: true }));
		sidecar.rpcClient.command = command;
		const page = { type: "get_transcript_page", fromEnd: true, limit: 200 };
		await expect(
			services.call(
				x.peer,
				"tab.command",
				{ rtab: "t1", command: { ...page, forAgentsSession: "/s/one.jsonl" } },
				x,
			),
		).rejects.toThrow(/\[remote_blocked\]/);
		expect(command).not.toHaveBeenCalled();
		// The device's own read names no session, goes as ever and vouches for nothing.
		const own = (await services.call(x.peer, "tab.command", { rtab: "t1", command: page }, x)) as RpcResponse;
		expect(own.success).toBe(true);
		expect(own).not.toHaveProperty("forAgentsVerified");
	});
});

describe("LocalHostServices the reads a device repeats on every hydration", () => {
	const commands = (n: number) => ({
		commands: Array.from({ length: n }, (_, i) => ({
			name: `skill:${i}`,
			source: "skill",
			description: "설명 ".repeat(60),
		})),
	});
	const page = (n: number) => ({
		messages: Array.from({ length: n }, (_, i) => ({
			role: "assistant",
			content: [{ type: "text", text: "답 ".repeat(200) }],
			i,
		})),
		totalMessages: n,
		startIndex: 0,
	});

	async function connected(listReads: boolean, shiftedReads = false) {
		const context = setup();
		const x = Object.assign(new FakeConnection(peer("device-x")), {
			slim: {
				events: true,
				progress: true,
				autopilot: true,
				ends: false,
				readGroups: false,
				toolResults: false,
				endFields: false,
				autopilotReads: true,
				listReads,
				shiftedReads,
				settingsReads: listReads,
				rosterReads: listReads,
				jobsReads: listReads,
				toolOutputs: false,
				toolArgs: false,
				deflate: false,
				deflateContext: false,
				sessionLists: false,
			},
		});
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		let n = 40;
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
			type: "response",
			command: command.type,
			success: true,
			data: command.type === "get_available_commands" ? commands(n) : page(n),
		});
		const ask = async (command: Record<string, unknown>) =>
			JSON.parse(
				JSON.stringify(await context.services.call(x.peer, "tab.command", { rtab: "t1", command }, x)),
			) as RpcResponse;
		return { ...context, x, sidecar, ask, grow: () => n++ };
	}

	const size = (answer: RpcResponse) => JSON.stringify(answer).length;
	const data = (answer: RpcResponse) => (answer.success ? answer.data : null);

	it("sends the command list and the tail page as deltas of the last of their own kind; a page by cursor goes whole", async () => {
		const { ask, grow } = await connected(true);
		const tail = { type: "get_transcript_page", fromEnd: true, limit: 200 };
		const answers = [await ask({ type: "get_available_commands" }), await ask(tail)];
		grow();
		answers.push(await ask({ type: "get_available_commands" }), await ask(tail));
		expect(size(answers[2] as RpcResponse) * 10).toBeLessThan(size(answers[0] as RpcResponse));
		expect(size(answers[3] as RpcResponse) * 10).toBeLessThan(size(answers[1] as RpcResponse));
		const lists = createReadDecoder();
		const pages = createReadDecoder();
		expect([lists(data(answers[0] as RpcResponse)), lists(data(answers[2] as RpcResponse))]).toEqual([
			commands(40),
			commands(41),
		]);
		expect([pages(data(answers[1] as RpcResponse)), pages(data(answers[3] as RpcResponse))]).toEqual([
			page(40),
			page(41),
		]);
		// A page read by cursor is the device's to hold, nothing to compare it with.
		expect(data(await ask({ type: "get_transcript_page", cursor: "c1", limit: 200 }))).toEqual(page(41));
	});

	it("compares a running session's tail page at the offset its window moved by only for a device that reads shifts", async () => {
		// The window keeps 40 messages: each read starts one message later.
		const tail = { type: "get_transcript_page", fromEnd: true, limit: 40 };
		const moving = (from: number) => ({
			messages: Array.from({ length: 40 }, (_, i) => ({ role: "assistant", text: `답 ${from + i} `.repeat(60) })),
			totalMessages: from + 40,
			startIndex: from,
		});
		const second = async (shiftedReads: boolean) => {
			const { sidecar, ask } = await connected(true, shiftedReads);
			let from = 0;
			sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
				type: "response",
				command: command.type,
				success: true,
				data: moving(from++),
			});
			const decode = createReadDecoder();
			const answers = [await ask(tail), await ask(tail)];
			expect(answers.map(answer => decode(data(answer)))).toEqual([moving(0), moving(1)]);
			return size(answers[1] as RpcResponse);
		};
		const shifted = await second(true);
		const indexed = await second(false);
		expect(shifted * 10).toBeLessThan(indexed);
	});

	it("sends Settings' reads as deltas of the last one of the same command and arguments", async () => {
		const { sidecar, ask } = await connected(true);
		let generation = 1;
		const catalog = () => ({
			providers: Array.from({ length: 30 }, (_, i) => ({ id: `p${i}`, name: `Provider ${i} `.repeat(20) })),
			models: Array.from({ length: 200 }, (_, i) => ({ id: `m${i}`, name: `Model ${i} `.repeat(10) })),
			generation,
		});
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
			type: "response",
			command: command.type,
			success: true,
			data: command.type === "get_providers" ? catalog() : { roles: [command.type], paths: command },
		});
		const decode = createReadDecoder();
		const first = await ask({ type: "get_providers" });
		generation = 2;
		const second = await ask({ type: "get_providers" });
		expect(size(second) * 10).toBeLessThan(size(first));
		expect([decode(data(first)), decode(data(second))]).toEqual([{ ...catalog(), generation: 1 }, catalog()]);
		// A forced refresh is its own chain: its first answer goes whole.
		expect(data(await ask({ type: "get_providers", forceRefresh: true }))).toMatchObject({
			"~read": expect.any(String),
			status: catalog(),
		});
	});

	it("sends the subagent roster a running turn polls as deltas of the last one", async () => {
		const { sidecar, ask, x } = await connected(true);
		let tick = 0;
		const roster = () => ({
			subagents: Array.from({ length: 6 }, (_, i) => ({
				id: `a${i}`,
				agent: "task",
				status: "running",
				task: `Title: 일 ${i}\n${"자세한 지시 ".repeat(200)}`,
				progress: { toolCount: tick + i, lastUpdate: 1000 + tick },
			})),
		});
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
			type: "response",
			command: command.type,
			success: true,
			data: roster(),
		});
		const decode = createReadDecoder();
		const first = await ask({ type: "get_subagents" });
		tick++;
		const second = await ask({ type: "get_subagents" });
		expect(size(second) * 10).toBeLessThan(size(first));
		decode(data(first));
		expect(decode(data(second))).toEqual(roster());
		x.slim.rosterReads = false;
		expect(data(await ask({ type: "get_subagents" }))).toEqual(roster());
	});

	it("sends the background jobs list the jobs poll asks as deltas of the last one, whole to a device that did not ask", async () => {
		const { sidecar, ask, x } = await connected(true);
		let tick = 0;
		const jobs = () => ({
			rows: Array.from({ length: 6 }, (_, i) => ({
				depth: 0,
				cancellable: true,
				job: {
					id: `bg_${i}`,
					type: "bash",
					status: "running",
					label: `bun test shard ${i}`,
					startTime: 1000 + i,
					command: `bun test --shard=${i}/6`,
					// The poll's usual change: one job's output moved, the others stand.
					resultPreview: `${"✓ passed a test\n".repeat(200)}${i === 0 ? tick : ""}`,
				},
			})),
		});
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
			type: "response",
			command: command.type,
			success: true,
			data: jobs(),
		});
		const decode = createReadDecoder();
		const first = await ask({ type: "get_jobs" });
		tick++;
		const second = await ask({ type: "get_jobs" });
		expect(size(second) * 4).toBeLessThan(size(first));
		decode(data(first));
		expect(decode(data(second))).toEqual(jobs());
		x.slim.jobsReads = false;
		expect(data(await ask({ type: "get_jobs" }))).toEqual(jobs());
	});

	it("sends Settings' reads whole to a device that reads lists but not settings", async () => {
		const { x, ask } = await connected(true);
		x.slim.settingsReads = false;
		expect(data(await ask({ type: "get_settings_schema" }))).toEqual(page(40));
		expect(data(await ask({ type: "get_settings_schema" }))).toEqual(page(40));
	});

	it("sends both whole to a device that did not ask", async () => {
		const { ask } = await connected(false);
		expect(data(await ask({ type: "get_available_commands" }))).toEqual(commands(40));
		expect(data(await ask({ type: "get_available_commands" }))).toEqual(commands(40));
		expect(data(await ask({ type: "get_transcript_page", fromEnd: true, limit: 200 }))).toEqual(page(40));
	});

	it("sends a commandsUpdate that repeats the list the connection last got no further", async () => {
		const { services, x, sidecar } = await connected(false);
		const updates = () => x.tabEvents().filter(event => event.name === "commandsUpdate");
		sidecar.emit("commandsUpdate", commands(3).commands);
		sidecar.emit("commandsUpdate", commands(3).commands);
		expect(updates()).toHaveLength(1);
		sidecar.emit("commandsUpdate", commands(4).commands);
		expect(updates()).toHaveLength(2);
		// The device comes back on another connection: the list goes again.
		const y = Object.assign(new FakeConnection(peer("device-x")), { slim: x.slim });
		await services.call(y.peer, "tab.open", { rtab: "t1", cwd: workDir }, y);
		sidecar.emit("commandsUpdate", commands(4).commands);
		expect(y.tabEvents().filter(event => event.name === "commandsUpdate")).toHaveLength(1);
	});
});

describe("LocalHostServices agent browsing tunnel (host.previewRelay.*)", () => {
	const TOKEN = "relay-token-0123456789abcdef";
	const servers: WebSocketServer[] = [];

	afterEach(async () => {
		for (const server of servers.splice(0)) {
			for (const client of server.clients) client.terminate();
			const closing = Promise.withResolvers<void>();
			server.close(() => closing.resolve());
			await closing.promise;
		}
	});

	/** Stock's relay server stand-in: a real WebSocket server on loopback that records who dialed it and what it heard. */
	async function relayServer() {
		const wss = new WebSocketServer({ host: "127.0.0.1", port: 0 });
		servers.push(wss);
		const listening = Promise.withResolvers<void>();
		wss.once("listening", () => listening.resolve());
		await listening.promise;
		const dialed: string[] = [];
		const received: string[] = [];
		const sockets: WebSocket[] = [];
		wss.on("connection", (socket, request) => {
			dialed.push(request.url ?? "");
			sockets.push(socket);
			socket.on("message", data => received.push(data.toString()));
		});
		return { port: (wss.address() as AddressInfo).port, dialed, received, sockets };
	}

	/** A device's tab whose omp answers `browser_relay_start` with `relay` (nothing when omitted). */
	async function tabWith(relay?: { port: number; extensionPort?: number }) {
		const context = setup();
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => {
			sidecar.commands.push(command);
			const data =
				command.type === "browser_relay_start" && relay
					? {
							url: `http://127.0.0.1:${relay.port}`,
							...(relay.extensionPort ? { extensionUrl: `http://127.0.0.1:${relay.extensionPort}` } : {}),
							token: TOKEN,
						}
					: {};
			return { type: "response", command: command.type, success: true, data };
		};
		const command = (type: "browser_relay_start" | "browser_relay_stop") =>
			context.services.call(x.peer, "tab.command", { rtab: "t1", command: { type } }, x);
		const relayEvents = () => x.events.filter(entry => entry.event === PREVIEW_RELAY_EVENT).map(entry => entry.data);
		return { ...context, x, sidecar, command, relayEvents };
	}

	it("refuses to open without a relay its tab's omp started, and never dials an address the device names", async () => {
		const named = await relayServer();
		const { services, x, command } = await tabWith();
		const open = (params: unknown) => services.call(x.peer, PREVIEW_RELAY_METHODS.open, params, x);

		// Nothing was started: no relay is remembered, and the omp's answer without an endpoint remembers none.
		expect(ipcErrorCode(await open({ rtab: "t1" }).catch((error: unknown) => error))).toBe("relay_unavailable");
		await command("browser_relay_start");
		expect(ipcErrorCode(await open({ rtab: "t1" }).catch((error: unknown) => error))).toBe("relay_unavailable");

		// The address and token a device supplies are never read, even with a relay at it.
		await expect(open({ rtab: "t1", url: `ws://127.0.0.1:${named.port}/ext?token=${TOKEN}` })).rejects.toThrow(
			/Invalid host.previewRelay.open/,
		);
		await expect(open({ rtab: "t1", url: `http://127.0.0.1:${named.port}`, token: TOKEN })).rejects.toThrow();
		expect(named.dialed).toEqual([]);
		// Another device's rtab is not reachable either.
		const y = new FakeConnection(peer("device-y"));
		const foreign = await services
			.call(y.peer, PREVIEW_RELAY_METHODS.open, { rtab: "t1" }, y)
			.catch((e: unknown) => e);
		expect(ipcErrorCode(foreign)).toBe("unknown_tab");
	});

	it("dials the relay its bridge answered, and carries frames both ways", async () => {
		const server = await relayServer();
		const cdp = await relayServer();
		const { services, x, command, relayEvents } = await tabWith({ port: cdp.port, extensionPort: server.port });
		await command("browser_relay_start");

		await expect(services.call(x.peer, PREVIEW_RELAY_METHODS.open, { rtab: "t1" }, x)).resolves.toBeNull();
		expect(server.dialed).toEqual([`/ext?token=${TOKEN}`]);
		expect(cdp.dialed).toEqual([]);

		await services.call(x.peer, PREVIEW_RELAY_METHODS.send, { rtab: "t1", data: '{"t":"hello"}' }, x);
		await vi.waitFor(() => expect(server.received).toEqual(['{"t":"hello"}']));

		server.sockets[0]?.send('{"t":"rpc","id":1}');
		await vi.waitFor(() =>
			expect(relayEvents()).toEqual([{ kind: "message", rtab: "t1", data: '{"t":"rpc","id":1}' }]),
		);

		// The relay going away reaches the device, and a send after that is refused.
		server.sockets[0]?.close();
		await vi.waitFor(() => expect(relayEvents().at(-1)).toEqual({ kind: "close", rtab: "t1" }));
		await expect(services.call(x.peer, PREVIEW_RELAY_METHODS.send, { rtab: "t1", data: "x" }, x)).rejects.toThrow(
			/not open/,
		);
	});

	it("closes the relay socket when the device closes it, takes its browser back, or releases the tab", async () => {
		const server = await relayServer();
		const { services, x, command, sidecar } = await tabWith(server);
		const open = async () => {
			await command("browser_relay_start");
			await services.call(x.peer, PREVIEW_RELAY_METHODS.open, { rtab: "t1" }, x);
		};
		const closed = (n: number) => vi.waitFor(() => expect(server.sockets[n]?.readyState).toBe(WebSocket.CLOSED));

		await open();
		await services.call(x.peer, PREVIEW_RELAY_METHODS.close, { rtab: "t1" }, x);
		await closed(0);

		await open();
		await command("browser_relay_stop");
		await closed(1);
		// Stopped: the endpoint is forgotten, so it cannot be opened again.
		await expect(services.call(x.peer, PREVIEW_RELAY_METHODS.open, { rtab: "t1" }, x)).rejects.toThrow(
			/no browser relay/,
		);

		await open();
		await services.call(x.peer, "tab.close", { rtab: "t1" }, x);
		await closed(2);
		expect(sidecar.disposed).toBe(true);
	});

	it("stops the tab's relay when the link that carried it drops", async () => {
		const server = await relayServer();
		const { services, x, command, sidecar } = await tabWith(server);
		await command("browser_relay_start");
		await services.call(x.peer, PREVIEW_RELAY_METHODS.open, { rtab: "t1" }, x);
		sidecar.commands.length = 0;

		services.disconnected(x.peer, x);
		await vi.waitFor(() => expect(server.sockets[0]?.readyState).toBe(WebSocket.CLOSED));
		expect(sidecar.commands.map(entry => entry.type)).toEqual(["browser_relay_stop"]);
	});

	it("ends the tunnel when a frame from the relay does not fit the link", async () => {
		const server = await relayServer();
		const { services, x, command } = await tabWith(server);
		x.emit = () => {
			throw new FrameTooLargeError(1);
		};
		await command("browser_relay_start");
		await services.call(x.peer, PREVIEW_RELAY_METHODS.open, { rtab: "t1" }, x);
		server.sockets[0]?.send("a screenshot that does not fit");
		await vi.waitFor(() => expect(server.sockets[0]?.readyState).toBe(WebSocket.CLOSED));
	});
});

describe("LocalHostServices dev-server tunnel (host.portTunnel.*)", () => {
	const servers: Server[] = [];
	afterEach(async () => {
		for (const server of servers.splice(0)) await new Promise<void>(done => server.close(() => done()));
	});

	/** A tab's dev server stand-in: a TCP server on loopback that records what it hears and keeps its sockets. */
	async function devServer() {
		const sockets: Socket[] = [];
		const heard: string[] = [];
		const server = createNetServer(socket => {
			sockets.push(socket);
			socket.on("data", data => heard.push(data.toString()));
		});
		servers.push(server);
		await new Promise<void>(done => server.listen(0, "127.0.0.1", done));
		return { port: (server.address() as AddressInfo).port, sockets, heard, server };
	}

	/** A device's tab whose processes listen on `ports` (its `get_session_ports`). */
	async function tabListening(ports: number[]) {
		const context = setup();
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		await context.services.call(x.peer, "tab.start", { rtab: "t1" }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("no sidecar");
		sidecar.rpcClient.command = async (command: RpcCommand): Promise<RpcResponse> => ({
			type: "response",
			command: command.type,
			success: true,
			data: command.type === "get_session_ports" ? [{ pid: 4242, name: "node", ports }] : {},
		});
		const events = () => x.events.filter(entry => entry.event === PORT_TUNNEL_EVENT).map(entry => entry.data);
		return { ...context, x, events };
	}

	it("connects only to a port the tab's own processes listen on, and carries the bytes both ways", async () => {
		const server = await devServer();
		const other = await devServer();
		const { services, x, events } = await tabListening([server.port]);
		const call = (method: string, params: unknown) => services.call(x.peer, method, params, x);

		// A port nothing of the tab listens on is never dialed, though something there would answer.
		const refused = await call(PORT_TUNNEL_METHODS.connect, { rtab: "t1", port: other.port, conn: 1 }).catch(
			(error: unknown) => error,
		);
		expect(ipcErrorCode(refused)).toBe("port_unavailable");
		expect(other.sockets).toEqual([]);
		// A device never names an address, and another device's tab is not its to reach.
		await expect(
			call(PORT_TUNNEL_METHODS.connect, { rtab: "t1", port: server.port, conn: 2, host: "10.0.0.1" }),
		).rejects.toThrow(/Invalid host.portTunnel.connect/);
		const y = new FakeConnection(peer("device-y"));
		const foreign = await services
			.call(y.peer, PORT_TUNNEL_METHODS.connect, { rtab: "t1", port: server.port, conn: 3 }, y)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(foreign)).toBe("unknown_tab");

		// Bytes the device sends while the port is checked wait for the connection, in order.
		const connecting = call(PORT_TUNNEL_METHODS.connect, { rtab: "t1", port: server.port, conn: 7 });
		await call(PORT_TUNNEL_METHODS.send, { rtab: "t1", conn: 7, data: Buffer.from("GET / ").toString("base64") });
		await connecting;
		await call(PORT_TUNNEL_METHODS.send, { rtab: "t1", conn: 7, data: Buffer.from("HTTP/1.1").toString("base64") });
		await vi.waitFor(() => expect(server.heard.join("")).toBe("GET / HTTP/1.1"));
		server.sockets[0]?.write("HTTP/1.1 204 No Content\r\n\r\n");
		await vi.waitFor(() =>
			expect(events()).toContainEqual({
				kind: "data",
				conn: 7,
				data: Buffer.from("HTTP/1.1 204 No Content\r\n\r\n").toString("base64"),
			}),
		);

		// The server ends the connection: the device hears it.
		server.sockets[0]?.end();
		await vi.waitFor(() => expect(events()).toContainEqual({ kind: "close", conn: 7 }));
	});

	it("ends the tab's connections when the device closes one or the link drops", async () => {
		const server = await devServer();
		const { services, x } = await tabListening([server.port]);
		const connect = (conn: number) =>
			services.call(x.peer, PORT_TUNNEL_METHODS.connect, { rtab: "t1", port: server.port, conn }, x);
		const ended = (index: number) => vi.waitFor(() => expect(server.sockets[index]?.readableEnded).toBe(true));
		const reading = (index: number) => server.sockets[index]?.resume();

		await connect(1);
		await vi.waitFor(() => expect(server.sockets).toHaveLength(1));
		reading(0);
		await services.call(x.peer, PORT_TUNNEL_METHODS.close, { rtab: "t1", conn: 1 }, x);
		await ended(0);

		await connect(2);
		await vi.waitFor(() => expect(server.sockets).toHaveLength(2));
		reading(1);
		services.disconnected(x.peer, x);
		await ended(1);
	});
});

describe("an answer with attachments for a tab a device runs here", () => {
	const companion = {
		content: "What goes with my answer (the answer follows):",
		details: { id: "answer-1" },
		delivery: { triggerTurn: false },
	};
	const step = (extra: Record<string, unknown>) => ({
		type: "agent_control_answer",
		requestId: "answer-1|ask-1",
		companion,
		...extra,
	});
	const response = { type: "extension_ui_response", id: "ask-1", value: "Blue" };

	async function hosted() {
		const context = setup();
		const x = new FakeConnection(peer("device-x"));
		await context.services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		const sidecar = context.sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		sidecar.emit("extensionUi", {
			type: "extension_ui_request",
			id: "ask-1",
			method: "select",
			title: "Pick",
			options: ["Red", "Blue"],
		});
		const call = (command: Record<string, unknown>) =>
			context.services.call(x.peer, "tab.command", { rtab: "t1", command }, x);
		return { ...context, x, sidecar, call };
	}

	it("appends the note and then answers, in the host's one step", async () => {
		const { sidecar, call } = await hosted();
		const journal = vi.fn<NonNullable<SidecarLike["bridgeRequest"]>>(async () => ({}));
		sidecar.bridgeRequest = journal;
		await call(step({ askId: "ask-1", response: { ...response, actor: "person" }, answerBot: "forged" }));
		expect(sidecar.commands.map(command => command.type)).toEqual(["agent_control_mail"]);
		expect(sidecar.sideFrames).toMatchObject([response]);
		expect(journal.mock.calls).toEqual([
			[
				"agent_control.workAnswer",
				{
					target: "peer:device-x:t1",
					requestId: "ask-1",
					actor: "unknown",
					at: expect.any(Number),
				},
			],
		]);
	});

	it("refuses every other answer while the note goes in, then lands the agent's once", async () => {
		const { services, sidecar, call, x } = await hosted();
		const note = Promise.withResolvers<void>();
		const held = sidecar.rpcClient.command;
		sidecar.rpcClient.command = async command => {
			await note.promise;
			return held(command);
		};
		const answering = call(step({ askId: "ask-1", response }));
		await new Promise(resolve => setTimeout(resolve, 20));
		const person = await services
			.call(x.peer, "tab.sideChannel", { rtab: "t1", frame: { ...response, value: "Red" } }, x)
			.catch((error: unknown) => error);
		expect(ipcErrorCode(person)).toBe("being_answered");
		note.resolve();
		await answering;
		expect(sidecar.sideFrames).toEqual([response]);
	});

	it("refuses an ask that closed meanwhile and appends nothing", async () => {
		const { sidecar, call } = await hosted();
		sidecar.emit("extensionUi", { type: "extension_ui_request", id: "c", method: "cancel", targetId: "ask-1" });
		await expect(call(step({ askId: "ask-1", response }))).rejects.toThrow(/not open any more/);
		expect(sidecar.commands).toEqual([]);
		expect(sidecar.sideFrames).toEqual([]);
	});
});

describe("a removed mode a device asks for", () => {
	it("refuses plan and auto mode on before the tab's omp hears it, and lets plan mode off through", async () => {
		const { services, sidecars } = setup();
		const x = new FakeConnection(peer("device-x"));
		await services.call(x.peer, "tab.open", { rtab: "t1", cwd: workDir, fresh: true }, x);
		const sidecar = sidecars[0];
		if (!sidecar) throw new Error("expected a sidecar");
		sidecar.setStatus("ready");
		const send = (command: Record<string, unknown>) =>
			services.call(x.peer, "tab.command", { rtab: "t1", command }, x);
		await expect(send({ type: "set_plan_mode", enabled: true })).resolves.toMatchObject({
			success: false,
			code: "mode_removed",
			error: expect.stringMatching(/Plan mode was removed/),
		});
		await expect(send({ type: "auto_mode_decide", text: "hi" })).resolves.toMatchObject({
			success: false,
			code: "mode_removed",
		});
		expect(sidecar.commands).toEqual([]);
		// A chat's turn scope is main's own host's alone: a device can neither start nor release one.
		const token = "0123456789abcdef0123456789abcdef";
		for (const command of [
			{ type: "agent_turn_scope", action: "clear", token },
			{ type: "agent_turn_scope", action: "start", scope: "read_only_look_around", bot: "b", token },
		])
			expect(ipcErrorCode(await send(command).catch((error: unknown) => error)), command.action).toBe(
				"remote_not_allowed",
			);
		expect(sidecar.commands).toEqual([]);
		// Off goes on to the tab, where the local handler answers it without stock (local/modes.ts).
		await send({ type: "set_plan_mode", enabled: false });
		expect(sidecar.commands).toMatchObject([{ type: "set_plan_mode", enabled: false }]);
	});
});
