import { createStore } from "zustand/vanilla";
import { concreteModel, concreteModelId, concreteModels, legacyModelAlias } from "../../shared/model-restore";
import type {
	AvailableModelsResult,
	ClaudeApiRoute,
	ModelCatalogUpdateFrame,
	ModelInfo,
	ProviderDiscoveryState,
	ProviderInfo,
	ProvidersResult,
	RpcCommand,
	RpcSessionState,
	ThinkingLevel,
} from "../../shared/rpc-types";
import { translate } from "../lib/i18n";
import { activeTabCommand, createScopedStoreHook, type TabCommand } from "./session-runtime-context";
import { toastError } from "./toast";
import type { TurnSelection } from "./turn-selection";

export interface ModelStore {
	nextTurn: TurnSelection | null;
	/** Receipt identities are local to this runtime. A read started before a pick cannot undo it. */
	modelPick?: symbol;
	effortPick?: symbol;
	speedPick?: symbol;
	nativeBackend: boolean;
	accountId: string | null;
	model: ModelInfo | null;
	modelAlias?: "default";
	claudeApiRoute: ClaudeApiRoute | null;
	/**
	 * The person's model while stock runs the session on a stand-in (a retry fallback; `get_state.chosenModel`): what
	 * the composer shows as chosen and every restart starts on. Null while `model`, the one answering, is their own.
	 */
	chosenModel: ModelInfo | null;
	thinkingLevel: ThinkingLevel | undefined;
	/** Configured selector ("auto" or a level) — what the composer picker checks, vs the effective `thinkingLevel`. */
	thinkingConfigured: ThinkingLevel | "auto" | undefined;
	/** The effort stock's auto classification picked for the latest turn (`thinking_level_changed.resolved`); unknown until a turn classifies. */
	thinkingAutoResolved: ThinkingLevel | undefined;
	/** Levels the active model supports; empty = model does not reason. */
	availableThinkingLevels: ThinkingLevel[];
	/** A faster service tier exists for the active model (priority / Claude fast mode); off = no Fast choice. */
	fastModeSupported: boolean;
	fastModeEnabled: boolean;
	fastModeActive: boolean;
	/** Stock `/fast ultra` applies to the active model (OpenAI's ultrafast tier). */
	ultrafastSupported: boolean;
	/** The active model runs on the ultrafast tier (fast mode is on too). */
	ultrafastEnabled: boolean;
	/** Stock `/slow` applies to the active model (flex tier on OpenAI/Google, low priority on Claude subscriptions). */
	slowModeSupported: boolean;
	slowModeEnabled: boolean;
	/** `global` (persisted config, e.g. Claude low priority) or `session` (this session's flex tier). */
	slowModeScope: "session" | "global" | undefined;
	tokensPerSecond: number | null;
	availableModels: ModelInfo[];
	/** Configured providers with auth state and model counts, from the same
	 * catalog generation as `availableModels`. Consumers must never keep a second
	 * copy: a catalog push and a `get_providers` read race, and only this store
	 * knows which generation won. */
	providers: ProviderInfo[];
	discoveryStates: ProviderDiscoveryState[];
	catalogRefreshPending: boolean;
	catalogGeneration: number;
	setFromState: (state: RpcSessionState, before?: ModelStore) => void;
	/** Fetch the model list from the active sidecar and commit it under its
	 * catalog generation. Force after any mutation that can change the catalog. */
	refreshAvailableModels: (forceRefresh?: boolean) => Promise<AvailableModelsResult>;
	/** Fetch provider rows and their catalog in one read, then commit both under
	 * the returned generation. `forceRefresh` must be true after any mutation
	 * (credential, models.yml, discovery): a non-forced read is satisfied by a
	 * still-fresh cache row and reports the old catalog. */
	refreshProviders: (forceRefresh?: boolean, retryKey?: string) => Promise<ProvidersResult>;
	applyCatalogUpdate: (update: ModelCatalogUpdateFrame) => void;
	/** Toggle fast mode via RPC and apply the returned {enabled, active} (fixes
	 * call sites that fired setFastMode and ignored the response, desyncing the store). */
	toggleFastMode: () => Promise<void>;
	/** Stock `set_slow_mode`; applies the returned `enabled`. */
	toggleSlowMode: () => Promise<void>;
	/** Stock `/fast ultra` (on) or back to off; applies the returned fast state. */
	toggleUltrafastMode: () => Promise<void>;
	/** Pick one speed tier: Standard is `/fast off` (it clears Ultrafast too), Fast `/fast on`, Ultrafast `/fast ultra`. */
	setSpeedMode: (mode: SpeedMode) => Promise<void>;
	/** Commit the queued tier on the destination runtime, after the model and effort. */
	applySpeedMode: (mode: SpeedMode, signal?: AbortSignal) => Promise<boolean>;
	reset: () => void;
}

/** What the composer's model chip, thinking control and fast-mode switch read. */
const SELECTION_KEYS = [
	"nativeBackend",
	"accountId",
	"model",
	"modelAlias",
	"claudeApiRoute",
	"chosenModel",
	"thinkingLevel",
	"thinkingConfigured",
	"availableThinkingLevels",
	"fastModeSupported",
	"fastModeEnabled",
	"fastModeActive",
	"ultrafastSupported",
	"ultrafastEnabled",
	"slowModeSupported",
	"slowModeEnabled",
	"slowModeScope",
] as const satisfies readonly (keyof ModelStore)[];

export type ModelSelection = Pick<ModelStore, (typeof SELECTION_KEYS)[number]>;

export const pickerLevels = (s: ModelStore) => s.nextTurn?.target?.levels ?? s.availableThinkingLevels;
export const pickerNative = (s: ModelStore) => s.nextTurn?.target?.nativeBackend ?? s.nativeBackend;
export const pickerEffort = (s: ModelStore) => s.nextTurn?.effort ?? s.thinkingConfigured ?? s.thinkingLevel;

/** One speed tier per chat (Rust `agent::speed::SpeedMode`). */
export type SpeedMode = "standard" | "fast" | "ultrafast";

/** The tier the chat runs on: Ultrafast implies fast mode is on too. */
export function speedModeOf(state: Pick<ModelStore, "fastModeEnabled" | "ultrafastEnabled">): SpeedMode {
	if (state.ultrafastEnabled) return "ultrafast";
	return state.fastModeEnabled ? "fast" : "standard";
}

/** The tiers the active model offers, Standard first; just Standard when it has no faster tier. */
export function speedModeOptions(state: Pick<ModelStore, "fastModeSupported" | "ultrafastSupported">): SpeedMode[] {
	const modes: SpeedMode[] = ["standard"];
	if (state.fastModeSupported) modes.push("fast");
	if (state.ultrafastSupported) modes.push("ultrafast");
	return modes;
}

/** The selection half of a `get_state` snapshot. */
export function snapshotModelSelection(state: RpcSessionState): ModelSelection {
	return {
		model: concreteModel(state.model) ?? null,
		modelAlias: legacyModelAlias(state.model?.id),
		accountId: state.accountId ?? null,
		nativeBackend: Boolean(state.backend && state.backend.kind !== "omp"),
		claudeApiRoute: state.claudeApiRoute ?? null,
		chosenModel: concreteModel(state.chosenModel) ?? null,
		thinkingLevel: state.thinkingLevel,
		thinkingConfigured: state.thinkingConfigured,
		availableThinkingLevels: state.availableThinkingLevels ?? [],
		fastModeSupported: state.fastModeSupported ?? false,
		fastModeEnabled: state.fastModeEnabled,
		fastModeActive: state.fastModeActive,
		ultrafastSupported: state.ultrafastSupported ?? false,
		ultrafastEnabled: state.ultrafastEnabled ?? false,
		slowModeSupported: state.slowModeSupported ?? false,
		slowModeEnabled: state.slowModeEnabled ?? false,
		slowModeScope: state.slowModeScope,
	};
}

/** The model the person chose for the session: the one a fallback stands in for, else the one answering. */
export function chosenModelOf(state: Pick<ModelStore, "model" | "chosenModel">): ModelInfo | null {
	if (state.chosenModel && concreteModelId(state.chosenModel.id)) return state.chosenModel;
	return state.model && concreteModelId(state.model.id) ? state.model : null;
}

/** True when nothing wrote the selection between two reads of one store. */
export function sameModelSelection(before: ModelStore, after: ModelStore): boolean {
	return (
		before.modelPick === after.modelPick &&
		before.effortPick === after.effortPick &&
		before.speedPick === after.speedPick &&
		SELECTION_KEYS.every(key => before[key] === after[key])
	);
}

interface CatalogSnapshot {
	models?: ModelInfo[];
	providers?: ProviderInfo[];
	/** Absent means the read did not describe discovery, so the commit must not
	 * clear what an earlier one reported. */
	discoveryStates?: ProviderDiscoveryState[];
	refreshPending?: boolean;
	generation: number;
}

const initialState = {
	nextTurn: null,
	modelPick: undefined,
	effortPick: undefined,
	speedPick: undefined,
	nativeBackend: false,
	accountId: null,
	model: null as ModelInfo | null,
	modelAlias: undefined,
	claudeApiRoute: null as ClaudeApiRoute | null,
	chosenModel: null as ModelInfo | null,
	thinkingLevel: undefined as ThinkingLevel | undefined,
	thinkingConfigured: undefined as ThinkingLevel | "auto" | undefined,
	thinkingAutoResolved: undefined as ThinkingLevel | undefined,
	availableThinkingLevels: [] as ThinkingLevel[],
	fastModeSupported: false,
	fastModeEnabled: false,
	fastModeActive: false,
	ultrafastSupported: false,
	ultrafastEnabled: false,
	slowModeSupported: false,
	slowModeEnabled: false,
	slowModeScope: undefined as "session" | "global" | undefined,
	tokensPerSecond: null as number | null,
	availableModels: [] as ModelInfo[],
	providers: [] as ProviderInfo[],
	discoveryStates: [] as ProviderDiscoveryState[],
	catalogRefreshPending: false,
	catalogGeneration: 0,
};

export const createModelStore = (command: TabCommand = activeTabCommand, selectSpeed?: ModelStore["setSpeedMode"]) =>
	createStore<ModelStore>()((set, get) => {
		const changeSpeed = async (cmd: RpcCommand, title: string) => {
			let failure: unknown;
			try {
				const response = await command(cmd);
				if (response.success) return response;
				failure = response;
			} catch (error) {
				failure = error;
			}
			toastError({ title: translate(title), error: failure });
			return undefined;
		};
		/** Commit one catalog read, dropping anything older than what is already applied. */
		const applyCatalog = (snapshot: CatalogSnapshot): void => {
			set(state =>
				snapshot.generation < state.catalogGeneration
					? {}
					: {
							...(snapshot.models ? { availableModels: snapshot.models } : {}),
							...(snapshot.providers ? { providers: snapshot.providers } : {}),
							...(snapshot.discoveryStates ? { discoveryStates: snapshot.discoveryStates } : {}),
							...(snapshot.refreshPending !== undefined
								? { catalogRefreshPending: snapshot.refreshPending }
								: {}),
							catalogGeneration: snapshot.generation,
						},
			);
		};
		const readCatalog = async (
			type: "get_available_models" | "get_providers",
			forceRefresh: boolean,
			retryKey?: string,
		): Promise<CatalogSnapshot> => {
			if (get().nativeBackend) return { models: [], providers: [], generation: get().catalogGeneration };
			const response = await command({ type, forceRefresh, ...(retryKey && { retryKey }) });
			if (!response.success) throw new Error(response.error);
			const data = response.data as Partial<ProvidersResult> | undefined;
			return {
				models: data?.models && concreteModels(data.models),
				providers: data?.providers,
				discoveryStates: data?.discoveryStates,
				refreshPending: data?.refreshPending,
				generation: data?.generation ?? 0,
			};
		};
		return {
			...initialState,
			// A re-read keeps the classified effort only while auto still runs at that effort.
			setFromState: (state, before) =>
				set(current => {
					if (before && current.modelPick !== before.modelPick) return current;
					return {
						...snapshotModelSelection(state),
						thinkingAutoResolved:
							state.thinkingConfigured === "auto" &&
							((state.backend && state.backend.kind !== "omp") ||
								state.thinkingLevel === current.thinkingAutoResolved)
								? state.thinkingLevel
								: undefined,
						tokensPerSecond: state.tokensPerSecond,
						...(before &&
							current.effortPick !== before.effortPick && {
								thinkingLevel: current.thinkingLevel,
								thinkingConfigured: current.thinkingConfigured,
								thinkingAutoResolved: current.thinkingAutoResolved,
							}),
						...(before &&
							current.speedPick !== before.speedPick && {
								fastModeEnabled: current.fastModeEnabled,
								fastModeActive: current.fastModeActive,
								ultrafastEnabled: current.ultrafastEnabled,
							}),
					};
				}),
			/** Both catalog reads describe the same generation axis, so they commit
			 * through one path: whatever a response actually carried is applied, and
			 * anything older than the applied generation is dropped. */
			refreshAvailableModels: async (forceRefresh = false) => {
				const snapshot = await readCatalog("get_available_models", forceRefresh);
				applyCatalog(snapshot);
				return {
					models: snapshot.models ?? [],
					discoveryStates: snapshot.discoveryStates ?? [],
					refreshPending: snapshot.refreshPending ?? false,
					generation: snapshot.generation,
				} satisfies AvailableModelsResult;
			},
			refreshProviders: async (forceRefresh = false, retryKey) => {
				const snapshot = await readCatalog("get_providers", forceRefresh, retryKey);
				applyCatalog(snapshot);
				return {
					providers: snapshot.providers ?? [],
					models: snapshot.models ?? [],
					discoveryStates: snapshot.discoveryStates ?? [],
					refreshPending: snapshot.refreshPending ?? false,
					generation: snapshot.generation,
				} satisfies ProvidersResult;
			},
			applyCatalogUpdate: update =>
				applyCatalog({
					models: update.models && concreteModels(update.models),
					providers: update.providers,
					discoveryStates: update.discoveryStates,
					refreshPending: update.refreshPending,
					generation: update.generation,
				}),
			toggleFastMode: () => get().setSpeedMode(get().fastModeEnabled ? "standard" : "fast"),
			toggleSlowMode: async () => {
				const res = await changeSpeed(
					{ type: "set_slow_mode", enabled: !get().slowModeEnabled },
					"input.runSettings.slow",
				);
				if (res) {
					const data = res.data as { enabled?: boolean } | undefined;
					set({ slowModeEnabled: data?.enabled ?? false });
				}
			},
			toggleUltrafastMode: () => get().setSpeedMode(get().ultrafastEnabled ? "standard" : "ultrafast"),
			setSpeedMode:
				selectSpeed ??
				(async mode => {
					await get().applySpeedMode(mode);
				}),
			applySpeedMode: async (mode, signal) => {
				const before = get();
				const res = await changeSpeed(
					mode === "ultrafast"
						? { type: "set_ultrafast_mode", enabled: true }
						: { type: "set_fast_mode", enabled: mode === "fast" },
					mode === "ultrafast" ? "input.runSettings.ultrafast" : "model.fastMode",
				);
				if (signal?.aborted || before.modelPick !== get().modelPick) return false;
				if (res) {
					const data = res.data as { enabled?: boolean; active?: boolean; ultrafast?: boolean } | undefined;
					if (typeof data?.enabled !== "boolean") return false;
					// Stock's `/fast on` is the priority tier and its off clears ultrafast too.
					set({
						speedPick: Symbol(),
						fastModeEnabled: data.enabled,
						fastModeActive: data.active ?? false,
						ultrafastEnabled: data.ultrafast ?? false,
					});
					return speedModeOf(get()) === mode;
				}
				return false;
			},
			reset: () => set(initialState),
		};
	});

const defaultModelStore = createModelStore();
export const useModelStore = createScopedStoreHook("model", defaultModelStore);
