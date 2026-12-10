/**
 * How this machine spawns a local omp sidecar. The pool's local tabs and the
 * remote host's tabs for paired devices (src/main/remote/host-services.ts)
 * both come from here, so a session runs the same way whoever opened it.
 */
import { randomBytes } from "node:crypto";
import { dirname, join } from "node:path";
import { app } from "electron";
import type { AutoTitleSettings } from "../../resources/gui-bridge/modes/auto-title-contracts";
import { AUTOPILOT_FRAME_TYPES } from "../../resources/gui-bridge/modes/autopilot-contracts";
import { CHECKOUT_FILES_EVENT } from "../../resources/gui-bridge/modes/checkout-peers-contracts";
import { isDelegationMode } from "../../resources/gui-bridge/modes/delegation-contracts";
import { MEMORY_ENV } from "../../resources/gui-bridge/modes/memory-recall-contracts";
import type { NextPromptSettings } from "../../resources/gui-bridge/modes/next-prompt-contracts";
import { normalizeUserProfile } from "../../resources/gui-bridge/modes/user-profile-contracts";
import type { PromptOriginEnv } from "../../resources/gui-bridge/prompt-origin-contracts";
import { ipcBackendsEqual } from "../shared/account-channels";
import { parseAccountRotationPref } from "../shared/account-rotation";
import { agentControlEnabled } from "../shared/agent-control";
import { creditSpendEnabled } from "../shared/credit-spend";
import { parseDefaultBrowser, resolveAgentBrowser } from "../shared/default-browser";
import { eccEnabled } from "../shared/ecc";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { resumeOwnerOf } from "../shared/native-session";
import type { OrchestrationRoleKey, WorkerRoute } from "../shared/orchestration";
import { pstackEnabled } from "../shared/pstack";
import { deviceLanguageTag, replyLanguageName, resolveReplyLanguage } from "../shared/reply-language";
import type { SetupPlatform } from "../shared/setup";
import { agentBrowserStatus, resolveEgoBrowser } from "./agent-browsers";
import { computerUseSpawn } from "./agent-desktop";
import { bootModelSelector } from "./boot-model";
import type { BridgeConnectResult, BridgeHealth } from "./bridge-health";
import { resolveBuiltinPackDir } from "./builtin-packs";
import { controlEnv } from "./control-socket/env";
import { mainT, ompFailureText } from "./i18n";
import { detectedDefaultAgentBackend, ompAvailability } from "./omp-availability";
import { systemOmp } from "./omp-runtime";
import { writeRuntimeLog } from "./runtime-log";
import type { SessionKindStore } from "./session-kinds";
import type { SessionProcesses } from "./session-processes";
import { type RecoveryStuck, SidecarManager, type SidecarOptions } from "./sidecar";
import type { BotChatSpawn, BotLaunch } from "./sidecar-types";
import { shellSpawnEnv } from "./spawn-env";
import { markStartup } from "./startup-timing";
import type { ResolvedAccountSelection } from "./tab-account-selection";
import { turnStagesReport } from "./turn-stages-log";

type LaunchSelection = Omit<ResolvedAccountSelection, "modelId" | "provider">;

export interface LocalSidecarDeps {
	/** Waits until no other live omp owns a stored session a start opens (session-free.ts). */
	sessionFree?: (sessionPath: string) => Promise<"free" | "owned">;
	/** Trusted reopens require a positive free lease probe; a failed probe is occupied. */
	botSessionFree?: (sessionPath: string) => Promise<"free" | "owned">;
	/** The gui-bridge extension directory. */
	bridgeDir: string;
	wslProfile?: string;
	wslProjectRoot?: (cwd: string) => string | undefined;
	/** Momo's own extension root (`resources/momo-builtin`). */
	builtinDir: string;
	/** User data directory (`<userData>/builtin-skill-packs/` for auto-updated built-in skill packs). */
	userDataDir?: string;
	/** Address and credentials for the memory extension's MCP hub. */
	mcpHubEnv?: () => Promise<Record<string, string>>;
	/** Settings › Tools & extensions › Momo control tools (`agentControl`, default on), read per use; absent = off (the caller that answers the tools supplies it). */
	agentControlPref?: () => unknown;
	/** Settings › Agent behavior › pstack engineering mode (`pstack`, default on), read per spawn; absent = off (tests only). */
	pstackPref?: () => unknown;
	/** Settings › Agent behavior › ECC language and framework skills (`ecc`, default on), read per spawn; absent = off (tests only). */
	eccPref?: () => unknown;
	/** A tab's session became ready (every time; the caller keeps what it needs). */
	onReady?: () => void;
	/** Proxy env per spawn (GUI pref → inherited env → system proxy). */
	proxyEnv: () => Promise<Record<string, string>>;
	bridgeHealth: BridgeHealth;
	sessionKinds: SessionKindStore;
	/** The stored Settings › General conversation-language pref (`replyLanguage`), read per use. */
	replyLanguagePref: () => unknown;
	/** The stored Settings › Agent behavior › Default browser pref (`defaultBrowser`), read per spawn; absent = built-in (tests only). */
	defaultBrowserPref?: () => unknown;
	/**
	 * Settings › Agent behavior › Computer use (`computerUse`, default agent-desktop), read per spawn, with the managed
	 * tools dir and the app's bundled copy (`bundleDir`) the executable is picked from (src/main/agent-desktop.ts);
	 * absent = the built-in prelude with no engine env (tests only). Scheduled runs (`ompRunLauncher`) load no bridge
	 * and none of these roots, so stock's `computer.enabled` stays off there whichever engine is picked.
	 */
	computerUse?: { pref: () => unknown; toolsDir: string; bundleDir: string; platform: SetupPlatform };
	/** The stored Settings › General profile pref (`userProfile`), read per use. */
	userProfilePref: () => unknown;
	/** The prompt-suggestion switches (`nextPromptSuggestions`, `nextPromptInline`; both default on), read per use. */
	nextPromptPrefs: () => NextPromptSettings;
	/** The automatic-title switches (`autoTitle`, `autoTitleEvolve`; both default on), read per use. */
	autoTitlePrefs: () => AutoTitleSettings;
	/** The judge-assist switch (`judgeAssist`; default on), read per use. */
	judgeAssistPref: () => boolean;
	/** The composer delegation chip's last choice (`delegationMode`), read per spawn. */
	delegationPref: () => unknown;
	/** The stored Settings › Models & providers account-rotation pref (`accountRotation`), read per use. */
	accountRotationPref: () => unknown;
	/** The even-rotation ledger file every omp on this machine shares. */
	accountRotationLedger: string;
	/** The stored Settings › Models & accounts credit-use switch (`creditSpend`), read per use. */
	creditSpendPref?: () => unknown;
	/** The Momo model-role picks file every omp on this machine shares. */
	momoRolesFile?: string;
	/** The flags the workspace's launch profile adds to a spawn in `cwd` (the core's `launchFlags`), read per spawn. */
	launchFlags: (cwd: string) => string[];
	/** Grace period a closed tab's omp gets to shut down by itself (ai-memory's session-end rides it); absent: none. */
	gracefulStopMs?: () => number;
	/**
	 * `-e <root>` of ai-memory (Momo's own extension root) while memory is on, read at every spawn in the tab's
	 * folder (plus the `--config` that keeps a copy of ai-memory's extension in omp's agent dir out of it); absent: none.
	 */
	aiMemoryExtensionArgs?: (cwd: string) => Promise<string[]>;
	/** What a spawn in `cwd` adds when it is a bot's folder (flags and environment), read at every spawn. */
	botLaunch?: (cwd: string) => Promise<BotLaunch>;
	itemsFile?: string;
	/**
	 * The file memory's address is kept in (written by the core's memory service), passed as `MOMO_MEMORY` at every spawn
	 * for the bridge's memory recall; absent: no recall (tests).
	 */
	memoryStateFile?: string;
	/**
	 * Autopilot's coordinator (src/main/autopilot.ts), read per frame: it does not exist yet when the factory is
	 * made. Absent or null: autopilot frames pass through untouched.
	 */
	autopilot?: () => AutopilotFrameSink | null;
	/**
	 * The desktop slot (src/main/desktop-slot-host.ts), read per frame: it is built with the IPC handlers, after the
	 * factory. Absent or null: the bridge's slot frames go unanswered.
	 */
	desktopSlot?: () => DesktopSlotFrameSink | null;
	/** The bridge reported a changed file its session had not changed before (`checkout_files`; `sidecar` is that session's omp): the shared-checkout pass runs soon. Absent: the sweep finds it. */
	checkoutFiles?: (sidecar: object) => void;
	/** Present: every start goes through the core's one queue of omp starts (`sidecar/queue.rs`); absent: every start goes at once (tests). */
	startQueue?: SidecarOptions["startQueue"];
	/** The file that names the omps the app runs for the next launch's reap (omp-processes.ts); the lanes write it. Absent: none kept (tests). */
	ledgerFile?: string;
	/** The journal of the person's queued messages (`SidecarOptions.heldQueueFile`). Absent: kept in memory (tests). */
	heldQueueFile?: string;
	/** Where a tab on another backend keeps its last prompt suggestion across a relaunch (`SidecarOptions.suggestFile`). Absent: not kept (tests). */
	suggestFile?: string;
	/** Momo's `prefs.json`, where a tab on another backend keeps its approval mode (`SidecarOptions.prefsFile`). Absent: not kept (tests). */
	prefsFile?: string;
	/** Test seam: the lanes' clocks (`SidecarOptions.tuning`). */
	tuning?: SidecarOptions["tuning"];
	/** Saved default execution backend for new local tabs when none is specified explicitly. */
	defaultBackend?: () => IpcAgentBackendId | undefined;
	/**
	 * Resolved Coordinator default selection (`accountId`, `backend`, `modelSpec`, `subProvider`, isolated `env`)
	 * from Rust Core's `OrchestrationConfig` for new local tabs.
	 */
	defaultCoordinatorSelection?: () => LaunchSelection | undefined;
	/**
	 * The account of `backend` a local tab that is not new (a stored conversation, a folder Momo was opened on, a saved
	 * tab with no account of its own) runs under: an OMP one names no model, so a conversation keeps its own.
	 */
	defaultSelectionFor?: (backend: IpcAgentBackendId) => LaunchSelection | undefined;
	/**
	 * Resolves orchestration role selections
	 * from Rust Core's `OrchestrationConfig` for spawned worker/child sessions.
	 */
	workerSelection?: (route: WorkerRoute, pinned?: IpcAgentBackendId) => LaunchSelection | undefined;
	/**
	 * A role's selection (`resolveRoleSelection`). With `pinned`, only the role pool's models of that backend count
	 * (`AccountsCoreBridge.workerSelection`), so a worker pinned to a backend still runs a model its pool configures.
	 */
	resolveRoleSelection?: (role: OrchestrationRoleKey, pinned?: IpcAgentBackendId) => LaunchSelection | undefined;
	/**
	 * Resolves a restored tab's persisted `accountId` (with optional `model`/`subProvider`) back into
	 * its backend, model spec, subProvider, and isolated env overrides.
	 */
	resolveAccountSelection?: (ref: {
		accountId: string;
		modelId?: string;
		subProvider?: string | null;
	}) => LaunchSelection | undefined;
	/**
	 * When supplied and returning `false` (0 registered accounts on a fresh install),
	 * never auto-adopt host-detected CLIs or ambient backends, and defer sidecar startup
	 * (`needs_account`) until the user registers an account.
	 */
	hasRegisteredAccounts?: () => boolean;
	/** Unified detected default backend from machine setup when no explicit user pref is set. */
	detectedDefaultBackend?: () => IpcAgentBackendId | undefined;
	/**
	 * Awaits initial backend detection when a fresh unspecified local tab is opened before machine
	 * setup has reported its first backend snapshot, avoiding pinning CLI-only launches to OMP.
	 */
	awaitDetectedDefaultBackend?: () => Promise<IpcAgentBackendId | undefined>;
	/** Whose the processes an omp starts are (session-processes.ts); absent: none followed (tests). */
	sessionProcesses?: Pick<SessionProcesses, "open">;
	/**
	 * A tab the core's loss took still has no omp after `RECOVERY_NOTICE_MS` (`sidecar` is its manager): the caller
	 * tells the person and the tab's opener, once. Absent: nobody is told (tests).
	 */
	recoveryStuck?: (sidecar: SidecarManager, stuck: RecoveryStuck) => string | undefined;
}

/** The device language as a BCP 47 subtag (`ko`, `zh-Hant`): not the UI one, which ships only en/ko. */
export function deviceLanguage(): string | undefined {
	return deviceLanguageTag(app.getPreferredSystemLanguages(), app.getLocale());
}

/**
 * `origin`: the paired device a host tab serves (absent for this machine's own tabs). `web`: a tab the phone page
 * owns. Both are told where this computer's control socket is, as its own tabs are (`controlEnv`).
 */
export interface RestoredTabAccountSpec {
	workerRoute?: WorkerRoute;
	accountId?: string;
	model?: string;
	subProvider?: string | null;
	role?: OrchestrationRoleKey;
	/**
	 * A restored tab of another backend's title and who set it, as its saved layout kept them: a name typed before
	 * the session had a resume handle to carry it (`sidecar/auto_title.rs`).
	 */
	sessionTitle?: { text: string; source: string };
}

export type LocalSidecarFactory = (
	cwd: string,
	kind: "agent" | "chat",
	fresh: boolean,
	origin?: PromptOriginEnv,
	web?: boolean,
	botChat?: BotChatSpawn,
	itemWorkerTab?: string,
	parent?: string | null,
	restoredWslTag?: string | null,
	backend?: IpcAgentBackendId,
	resumeHandle?: unknown,
	restoredAccount?: RestoredTabAccountSpec,
) => SidecarManager;

/** What the factory hands the coordinator: the status to overlay, and the bridge's autopilot frames. */
export interface AutopilotFrameSink {
	overlay(sidecar: SidecarManager, frame: Record<string, unknown>): Record<string, unknown>;
	frame(sidecar: SidecarManager, frame: Record<string, unknown>): void;
}

/** What the factory hands the desktop slot: the bridge's `desktop_slot_*` frames of one omp process. */
export interface DesktopSlotFrameSink {
	frame(sidecar: SidecarManager, frame: Record<string, unknown>): void;
}

export function resolveEffectiveBackend(
	explicit: IpcAgentBackendId | undefined,
	opts: {
		fresh: boolean;
		origin?: PromptOriginEnv;
		web?: boolean;
		botChat?: BotChatSpawn;
		savedDefault?: IpcAgentBackendId;
		detectedDefault?: IpcAgentBackendId;
		hasRegisteredAccounts?: boolean;
	},
): IpcAgentBackendId | undefined {
	// R8 P1-9: Strict 0-account gate for ALL tabs (including paired-device new tabs when host has 0 accounts):
	// never collapse or fall through into stock OMP while zero accounts are enabled.
	if (opts.hasRegisteredAccounts === false) return undefined;
	if (explicit) return explicit;
	if (opts.botChat) return undefined;
	if (opts.origin || !opts.fresh || opts.web) return undefined;
	return opts.savedDefault ?? opts.detectedDefault;
}

/**
 * The backend a tab a paired computer opens on this one starts on (`LocalHostServices.createSidecar`: a fresh tab with
 * that device as its origin, no parent), as `localSidecarFactory` resolves it: the default coordinator's account, else
 * stock omp. Undefined while no account is enabled (such a tab waits for one).
 */
export function freshPeerTabBackend(
	deps: Pick<LocalSidecarDeps, "hasRegisteredAccounts" | "defaultCoordinatorSelection">,
): IpcAgentBackendId | undefined {
	const hasRegisteredAccounts = deps.hasRegisteredAccounts?.();
	const selection = hasRegisteredAccounts === false ? undefined : deps.defaultCoordinatorSelection?.();
	if (hasRegisteredAccounts !== undefined && !selection) return undefined;
	return selection?.backend ?? { kind: "omp" };
}

/**
 * The backend a fresh worker tab (one another session's agent opens: a parent and nothing restored) starts on, as
 * `localSidecarFactory` resolves it: the worker role's account, else the default coordinator's, else the saved or
 * detected default, else stock omp. Undefined while no account is enabled (such a tab waits for one). Read before the
 * tab exists, so a request its backend cannot serve is refused with nothing made (the core's `spawnBackend`).
 */
export function freshWorkerBackend(
	deps: Pick<
		LocalSidecarDeps,
		| "hasRegisteredAccounts"
		| "workerSelection"
		| "resolveRoleSelection"
		| "defaultCoordinatorSelection"
		| "defaultBackend"
		| "detectedDefaultBackend"
	>,
	route?: WorkerRoute,
): IpcAgentBackendId | undefined {
	const hasRegisteredAccounts = deps.hasRegisteredAccounts?.();
	const selection =
		hasRegisteredAccounts === false
			? undefined
			: route && deps.workerSelection
				? deps.workerSelection(route)
				: (deps.resolveRoleSelection?.("worker") ?? deps.defaultCoordinatorSelection?.());
	// A worker held for an account (none enabled) starts on nothing yet: which backend it gets is not known.
	if (hasRegisteredAccounts !== undefined && !selection) return undefined;
	return (
		resolveEffectiveBackend(selection?.backend, {
			fresh: true,
			savedDefault: selection?.backend ?? deps.defaultBackend?.(),
			detectedDefault: (deps.detectedDefaultBackend ?? detectedDefaultAgentBackend)(),
			hasRegisteredAccounts,
		}) ?? { kind: "omp" }
	);
}

export function localSidecarFactory(deps: LocalSidecarDeps): LocalSidecarFactory {
	const { bridgeDir, bridgeHealth, sessionKinds } = deps;
	let reportedPriorityFailure = false;
	return (
		cwd,
		kind,
		fresh,
		origin,
		web,
		botChat,
		itemWorkerTab,
		parent,
		restoredWslTag,
		backend,
		resumeHandle,
		restoredAccount,
	) => {
		if (botChat && (origin || web || kind !== "agent")) throw new Error("Bot chats require a local agent tab");
		const hasRegisteredAccounts = deps.hasRegisteredAccounts?.();
		const savedBackend = backend ?? { kind: "omp" };
		const workerRoute = fresh && !resumeHandle ? restoredAccount?.workerRoute : undefined;
		const isWorkerTab = Boolean(workerRoute) || restoredAccount?.role === "worker" || Boolean(parent);
		const requestedRole =
			workerRoute?.role ?? restoredAccount?.role ?? (isWorkerTab ? "worker" : "defaultCoordinator");
		const existingChat = Boolean(
			backend || botChat?.botChatSessionPath || (!fresh && !web && !origin && !isWorkerTab),
		);
		// The account a reopened conversation's handle records as its owner (`metadata.accountId`); none for OMP.
		const handleOwner = savedBackend.kind === "omp" ? undefined : resumeOwnerOf(resumeHandle);
		// A new worker another session's agent opens carries the backend the core's pre-flight checked
		// (`agent-control/host.ts` `#spawn`): it starts on that one, or waits for an account of it, never on another. So
		// does a paired owner's new managed worker opened here (`origin`, `remote/host-services.ts` `#open`), on the
		// account a tab a paired computer opens takes (`freshPeerTabBackend`) when that is of it.
		const peerWorker = Boolean(origin && itemWorkerTab);
		const pinned =
			fresh && !handleOwner && (isWorkerTab || peerWorker) && !restoredAccount?.accountId ? backend : undefined;
		const selectAccount = () => {
			if (hasRegisteredAccounts === false) return undefined;
			// A pinned worker asks its role pool for a model of the pinned backend (the pre-flight's pick may have
			// expired or the loads moved since): only when the pool configures none of that backend does it take the
			// backend's account default (`defaultSelectionFor`, the account's first cached model).
			if (workerRoute && deps.workerSelection) {
				const selected = deps.workerSelection(workerRoute, pinned);
				if (pinned && (!selected || !ipcBackendsEqual(selected.backend, pinned)))
					return deps.defaultSelectionFor?.(pinned);
				return selected;
			}
			if (pinned) {
				const role = isWorkerTab
					? (deps.resolveRoleSelection?.("worker", pinned) ?? deps.defaultCoordinatorSelection?.())
					: deps.defaultCoordinatorSelection?.();
				return role && ipcBackendsEqual(role.backend, pinned) ? role : deps.defaultSelectionFor?.(pinned);
			}
			if (restoredAccount?.accountId) {
				const saved = deps.resolveAccountSelection?.({
					accountId: restoredAccount.accountId,
					modelId: restoredAccount.model,
					subProvider: restoredAccount.subProvider ?? null,
				});
				if (saved) return saved;
				// A CLI thread may be private to the removed account. Wait for an explicit switch.
				if (savedBackend.kind !== "omp") return undefined;
			}
			// A conversation reopened by its handle (a paired device's closed tab on its host, a closed-tab entry) runs on
			// the account that owns it (`metadata.accountId`), while that account is enabled here with the handle's
			// backend. Without it the tab waits for an explicit pick: no other account (a role's, the default) resumes it,
			// or a Direct API journal would go to that account's server and a CLI thread another home keeps would not open.
			if (handleOwner) return ownerSelection(handleOwner, savedBackend);
			if (!botChat && restoredAccount?.role) {
				const role = deps.resolveRoleSelection?.(restoredAccount.role);
				if (role) return role;
			}
			if (existingChat) {
				// Keep a stock conversation's own model when OMP is registered. Without OMP,
				// use the enabled Coordinator and hand it the saved conversation.
				const sameBackend = deps.defaultSelectionFor?.(savedBackend);
				if (sameBackend || savedBackend.kind !== "omp") return sameBackend;
			} else if (isWorkerTab) {
				const worker = deps.resolveRoleSelection?.("worker");
				if (worker) return worker;
			}
			return deps.defaultCoordinatorSelection?.();
		};
		const ownerSelection = (owner: string, wanted: IpcAgentBackendId) => {
			const selection = deps.resolveAccountSelection?.({ accountId: owner });
			return selection && ipcBackendsEqual(selection.backend, wanted) ? selection : undefined;
		};
		const activeSelection = selectAccount();
		const deferUntilAccount = hasRegisteredAccounts !== undefined && !activeSelection;
		const savedDefault = activeSelection?.backend ?? deps.defaultBackend?.();
		const detectedDefault = deferUntilAccount
			? undefined
			: (deps.detectedDefaultBackend ?? detectedDefaultAgentBackend)();
		// R16 B4: A tab held for an account (none is enabled) keeps the backend it saved, so the account picked for it
		// continues its own session (`resumeHandle`) when it is of that backend; nothing starts until one is picked.
		const effectiveBackend = deferUntilAccount
			? backend
			: resolveEffectiveBackend(activeSelection?.backend ?? backend, {
					fresh,
					origin,
					web,
					botChat,
					savedDefault,
					detectedDefault,
					hasRegisteredAccounts,
				});
		const resolveInitialBackend =
			!deferUntilAccount &&
			effectiveBackend === undefined &&
			fresh &&
			!origin &&
			!web &&
			!botChat &&
			!backend &&
			!savedDefault &&
			deps.awaitDetectedDefaultBackend
				? deps.awaitDetectedDefaultBackend
				: undefined;
		const hostOptionsFor = (
			targetBackend: IpcAgentBackendId | undefined,
			wslTag?: string | null,
		): Pick<SidecarOptions, "wslProject" | "wslFallbackText"> => {
			const isNonOmp = targetBackend !== undefined && targetBackend.kind !== "omp";
			if (kind === "agent" && deps.wslProfile && !origin && !web && !isNonOmp && wslTag !== null) {
				return {
					wslProject: {
						profile: deps.wslProfile,
						bridgeDir,
						choiceCwd: deps.wslProjectRoot?.(cwd),
						tabTag: wslTag ?? randomBytes(16).toString("hex"),
						...(wslTag ? { resumePending: true as const } : {}),
						...(parent === null ? { parentUnknown: true as const } : parent ? { parent } : {}),
					},
					wslFallbackText: reason => mainT(`wsl.fallback.${reason}`),
				};
			}
			return { wslProject: undefined, wslFallbackText: undefined };
		};
		const trustedPath = botChat?.botChatSessionPath;
		const sessionFree = trustedPath
			? async (path: string) => {
					if (path !== trustedPath) return (await deps.sessionFree?.(path)) ?? "free";
					return (await deps.botSessionFree?.(path).catch(() => "owned" as const)) ?? "owned";
				}
			: deps.sessionFree;
		const effectiveAccountId = activeSelection?.accountId;
		const effectiveModel = activeSelection?.modelSpec;
		const effectiveSubProvider = activeSelection?.subProvider;
		const sc: SidecarManager = new SidecarManager({
			...(existingChat && savedBackend.kind === "omp" && activeSelection && activeSelection.backend.kind !== "omp"
				? { restoreStockHistory: true }
				: {}),
			...(effectiveBackend ? { backend: effectiveBackend } : {}),
			...(deferUntilAccount ? { deferUntilAccount: true } : {}),
			// A tab held for the account that owns its handle asks for it again on a restart (enabled again meanwhile).
			...(deferUntilAccount && handleOwner
				? { resolveHeldAccount: () => ownerSelection(handleOwner, savedBackend) }
				: {}),
			...(!deferUntilAccount && effectiveAccountId ? { accountId: effectiveAccountId } : {}),
			...(!deferUntilAccount && effectiveModel ? { model: effectiveModel } : {}),
			...(!deferUntilAccount && effectiveSubProvider !== undefined ? { subProvider: effectiveSubProvider } : {}),
			...(!deferUntilAccount && activeSelection?.env ? { accountEnv: activeSelection.env } : {}),
			// A role's speed tier (Coordinator for a new chat, Worker/Review/Fast helper for theirs); a saved tab keeps the
			// tier on its own resume handle.
			...(!deferUntilAccount && activeSelection?.speed ? { speed: activeSelection.speed } : {}),
			...(!deferUntilAccount && activeSelection?.effort ? { effort: activeSelection.effort } : {}),
			orchestrationRole: requestedRole,
			...(restoredAccount?.sessionTitle ? { sessionTitle: restoredAccount.sessionTitle } : {}),
			...(resolveInitialBackend ? { resolveInitialBackend } : {}),
			// Only the account that owns the handle resumes it (Rust's `compatible_with_account` checks the same).
			...(resumeHandle !== undefined &&
			(!activeSelection ||
				((!backend || ipcBackendsEqual(backend, activeSelection.backend)) &&
					(!handleOwner || handleOwner === activeSelection.accountId)))
				? { resumeHandle }
				: {}),
			botLaunch: deps.botLaunch,
			itemWorkerTab,
			itemWorkerPeer: origin?.deviceId,
			itemsFile: deps.itemsFile,
			reportPriorityFailure: reason => {
				if (reportedPriorityFailure) return;
				reportedPriorityFailure = true;
				writeRuntimeLog({ source: "process-priority", message: reason });
			},
			// The status keeps this reason (Settings, the status snapshot); localize it in the UI language.
			// While machine setup has omp missing or installing, a half-installed omp is not even resolved.
			omp: async () => {
				if (ompAvailability() === "missing") return { ok: false, error: ompFailureText({ kind: "not-found" }) };
				const resolution = await systemOmp();
				markStartup("omp-resolved", { ok: resolution.ok });
				return resolution.ok || !resolution.reason
					? resolution
					: { ...resolution, error: ompFailureText(resolution.reason) };
			},
			bridgeDir,
			...(deferUntilAccount ? {} : hostOptionsFor(effectiveBackend, restoredWslTag)),
			recomputeHostOptions: nextBackend => hostOptionsFor(nextBackend),
			builtinMcp: async () => {
				// The control tools' skill loads with them; the tools themselves follow the switch live (hostTools).
				const own =
					deps.agentControlPref && agentControlEnabled(deps.agentControlPref()) ? ["-e", deps.builtinDir] : [];
				const pstackRoot = resolveBuiltinPackDir(deps.builtinDir, deps.userDataDir, "pstack");
				const pstack = deps.pstackPref && pstackEnabled(deps.pstackPref()) ? ["-e", pstackRoot] : [];
				const eccRoot = resolveBuiltinPackDir(deps.builtinDir, deps.userDataDir, "ecc");
				const ecc = deps.eccPref && eccEnabled(deps.eccPref()) ? ["-e", eccRoot] : [];
				// The formal-verification skill (resources/momo-builtin/formal): no switch, every spawn, skill only.
				const formal = ["-e", join(deps.builtinDir, "formal")];
				// Jakub Krehel's interface skills (resources/momo-builtin/interfaces): no switch, every spawn, skills only.
				const interfaces = ["-e", resolveBuiltinPackDir(deps.builtinDir, deps.userDataDir, "interfaces")];
				const matt = ["-e", resolveBuiltinPackDir(deps.builtinDir, deps.userDataDir, "matt")];
				const ponytailDir = resolveBuiltinPackDir(deps.builtinDir, deps.userDataDir, "ponytail");
				const ponytailManagedEnv: Record<string, string> =
					ponytailDir !== join(deps.builtinDir, "ponytail")
						? { MOMO_PONYTAIL_DIR: join(ponytailDir, "skills") }
						: {};
				const ponytail = ["-e", join(bridgeDir, "ponytail.ts")];
				const memory = (await deps.aiMemoryExtensionArgs?.(cwd)) ?? [];
				const bot = (await deps.botLaunch?.(cwd)) ?? { args: [], env: {} };
				const hub = memory.length ? ((await deps.mcpHubEnv?.()) ?? {}) : {};
				// One table for this computer's tabs and the tabs it hosts for a paired device.
				const computer = deps.computerUse
					? await computerUseSpawn({
							...deps.computerUse,
							pref: deps.computerUse.pref(),
							builtinDir: deps.builtinDir,
						})
					: undefined;
				return {
					args: [
						...own,
						...(computer?.args ?? []),
						...pstack,
						...ecc,
						...formal,
						...interfaces,
						...matt,
						...ponytail,
						...memory,
						...bot.args,
					],
					// A chat (no project) keeps the packs' roots but not their section texts.
					env: {
						MOMO_PSTACK: pstack.length && kind === "agent" ? "1" : "0",
						MOMO_ECC: ecc.length && kind === "agent" ? "1" : "0",
						// The official extension resolves its session journal before this process-local default.
						PONYTAIL_DEFAULT_MODE: "full",
						...ponytailManagedEnv,
						...(deps.memoryStateFile ? { [MEMORY_ENV]: deps.memoryStateFile } : {}),
						...(computer?.env ?? {}),
						...hub,
						...bot.env,
					},
				};
			},
			hostTools: () => deps.agentControlPref !== undefined && agentControlEnabled(deps.agentControlPref()),
			cwd,
			kind,
			fresh,
			...botChat,
			promptOrigin: origin,
			controlEnv,
			proxyEnv: deps.proxyEnv,
			shellEnv: () => shellSpawnEnv(true),
			...(sessionFree ? { sessionFree, sessionOwnedText: () => mainT("omp.sessionOwned") } : {}),
			replyLanguage: () => resolveReplyLanguage(deps.replyLanguagePref(), replyLanguageName(deviceLanguage())),
			...(deps.defaultBrowserPref
				? {
						defaultBrowser: async () =>
							resolveAgentBrowser(
								parseDefaultBrowser(deps.defaultBrowserPref?.()),
								await agentBrowserStatus().catch(() => undefined),
							),
						defaultBrowserFallback: () => {
							const browser = resolveAgentBrowser(parseDefaultBrowser(deps.defaultBrowserPref?.()), undefined);
							return browser.kind === "unavailable" ? browser : undefined;
						},
						egoBrowserDir: async () => {
							const bin = await resolveEgoBrowser();
							return bin ? dirname(bin) : null;
						},
					}
				: {}),
			userProfile: () => normalizeUserProfile(deps.userProfilePref()),
			nextPrompt: deps.nextPromptPrefs,
			autoTitle: deps.autoTitlePrefs,
			judgeAssist: deps.judgeAssistPref,
			delegation: () => {
				const stored = deps.delegationPref();
				return isDelegationMode(stored) ? stored : "default";
			},
			accountRotation: () => parseAccountRotationPref(deps.accountRotationPref()),
			accountRotationLedger: deps.accountRotationLedger,
			...(deps.creditSpendPref ? { creditSpend: () => creditSpendEnabled(deps.creditSpendPref?.()) } : {}),
			...(deps.momoRolesFile ? { momoRolesFile: deps.momoRolesFile } : {}),
			launchFlags: deps.launchFlags,
			...(deps.gracefulStopMs ? { gracefulStopMs: deps.gracefulStopMs } : {}),
			...(deps.startQueue ? { startQueue: deps.startQueue } : {}),
			...(deps.ledgerFile ? { ledgerFile: deps.ledgerFile } : {}),
			...(deps.heldQueueFile ? { heldQueueFile: deps.heldQueueFile } : {}),
			...(deps.suggestFile ? { suggestFile: deps.suggestFile } : {}),
			...(deps.prefsFile ? { prefsFile: deps.prefsFile } : {}),
			...(deps.tuning ? { tuning: deps.tuning } : {}),
			...(deps.sessionProcesses ? { sessionProcesses: deps.sessionProcesses } : {}),
			// Test seam: the slow-start parity surface (e2e/parity.e2e.ts) waits seconds, not START_SLOW_MS.
			...(Number(process.env.MOMO_START_SLOW_MS) > 0 ? { startSlowMs: Number(process.env.MOMO_START_SLOW_MS) } : {}),
			bootModel: runtime => bootModelSelector(runtime, bridgeDir),
			// Finder-launched omp has no terminal, and a sidecar that dies before
			// it can write its own log only speaks through stderr — land the tail
			// in gui-runtime.jsonl so it is readable after the fact.
			reportFailure: report => {
				writeRuntimeLog(
					{
						source: "sidecar-restart",
						message: report.reason,
						details: { attempt: report.attempt, maxAttempts: report.maxAttempts, stderr: report.stderr },
					},
					{ cwd: report.cwd },
				);
			},
			reportSlowStart: report => {
				writeRuntimeLog(
					{
						source: "omp-slow-start",
						message: `omp has not answered ${Math.round(report.waitedMs / 1000)} s after its start; still waiting`,
						details: {
							stderr: report.stderr,
							ompLog: report.ompLog,
							ready: report.ready,
							unanswered: report.unanswered,
						},
					},
					{ cwd: report.cwd },
				);
			},
			// The way back after a lost core, step by step (source `core-loss`): the next loss names where a tab stopped.
			reportRecovery: (step, details) => writeRuntimeLog({ source: "core-loss", message: step, details }),
			// An input a start went on without (the Tauri host's proxy lookup that never answered, …).
			reportStartInput: (input, details) => writeRuntimeLog({ source: "omp-start-input", message: input, details }),
			...(deps.recoveryStuck ? { onRecoveryStuck: stuck => deps.recoveryStuck?.(sc, stuck) } : {}),
			// The coordinator adds what only main knows (children, ship queue) before a window sees the status.
			frameTransform: (frame): Record<string, unknown> =>
				frame.type === "autopilot_update" ? (deps.autopilot?.()?.overlay(sc, frame) ?? frame) : frame,
		});
		sc.on("status", ({ status }) => {
			if (status !== "ready") return;
			markStartup("sidecar-ready");
			deps.onReady?.();
		});
		sc.on("spawned", () => markStartup("omp-spawned"));
		sc.on("bridge", (result: BridgeConnectResult) => {
			markStartup("bridge-connected");
			void bridgeHealth.observe(result, sc);
		});
		// The bridge's goal time limit ran out (resources/gui-bridge/modes/goal.ts): pause through stock RPC `goal`
		// `pause`, the path that also gives back the pre-goal tool set and resets continuation (RpcGoalController
		// `#exit`); the bridge has no handle on that controller. A failed pause leaves the goal running and the
		// bridge reports the limit again.
		sc.on("frame", (frame: { type?: unknown }) => {
			if (frame.type !== "goal_time_limit_reached") return;
			void sc.rpcClient
				?.command({ type: "set_goal", action: "pause" })
				.then(response => {
					if (!response.success) throw new Error(response.error ?? "goal pause failed");
				})
				.catch((error: unknown) =>
					writeRuntimeLog(
						{ source: "goal-time-limit", message: error instanceof Error ? error.message : String(error) },
						{ cwd },
					),
				);
		});
		// The bridge's autopilot frames (cycle end, stop request, settled) are the coordinator's to act on.
		sc.on("frame", (frame: Record<string, unknown>) => {
			if (typeof frame.type === "string" && (AUTOPILOT_FRAME_TYPES as readonly string[]).includes(frame.type)) {
				deps.autopilot?.()?.frame(sc, frame);
			}
		});
		// The bridge's desktop slot frames (acquire, touch, release) are the slot's to act on; they reach no window.
		sc.on("frame", (frame: Record<string, unknown>) => {
			if (typeof frame.type === "string" && frame.type.startsWith("desktop_slot_")) {
				deps.desktopSlot?.()?.frame(sc, frame);
			}
		});
		// The bridge's `checkout_files` frame (a new changed file) only wakes main's shared-checkout pass.
		sc.on("frame", (frame: Record<string, unknown>) => {
			if (frame.type === CHECKOUT_FILES_EVENT) deps.checkoutFiles?.(sc);
		});
		// The bridge's `turn_stages` frame (a model call that waited long or ended with no output) is one runtime-log line.
		sc.on("frame", (frame: Record<string, unknown>) => {
			const report = turnStagesReport(frame);
			if (report) writeRuntimeLog(report, { cwd });
		});
		// omp has no session kind; remember which sessions chat tabs created.
		if (kind === "chat") sc.on("session", ({ sessionId }) => sessionId && sessionKinds.markChat(sessionId));
		return sc;
	};
}
