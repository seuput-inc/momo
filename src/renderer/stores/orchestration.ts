/**
 * Renderer Zustand store for Orchestration roles (Coordinator, Worker, Review, Fast Helper)
 * and Multi-Account Failover chains, with cross-window live sync.
 */

import { create } from "zustand";
import { emptyOrchestrationConfig } from "../../shared/account-channels";
import type {
	AccountModelRef,
	FallbackTrigger,
	OrchestrationConfig,
	OrchestrationGetResponse,
	OrchestrationRoleKey,
	OrchestrationUpdateResponse,
} from "../../shared/orchestration";

export interface OrchestrationStoreState {
	config: OrchestrationConfig;
	revision: number;
	coreInstanceId: string | null;
	loaded: boolean;
	loading: boolean;
	saving: boolean;
	error: string | null;
	load(force?: boolean): Promise<OrchestrationConfig>;
	/** Apply a fresh snapshot pushed from main (cross-window sync). */
	applySnapshot(snapshot: OrchestrationGetResponse): void;
	save(config: OrchestrationConfig): Promise<OrchestrationUpdateResponse>;
	setRole(
		role: OrchestrationRoleKey,
		ref: AccountModelRef | AccountModelRef[] | null,
	): Promise<OrchestrationUpdateResponse>;
	setFallbackEnabled(enabled: boolean): Promise<OrchestrationUpdateResponse>;
	toggleFallbackTrigger(trigger: FallbackTrigger): Promise<OrchestrationUpdateResponse>;
	setDefaultFallbackChain(chain: AccountModelRef[]): Promise<OrchestrationUpdateResponse>;
	setRoleFallbackChain(role: string, chain: AccountModelRef[]): Promise<OrchestrationUpdateResponse>;
	reset(): void;
}

function orchestrationApi() {
	return typeof window !== "undefined" ? window.omp?.orchestration : undefined;
}

type AccountOpsModule = typeof import("./account-ops");
let loadedOps: AccountOpsModule | null = null;
export function registerOrchestrationOps(ops: AccountOpsModule): void {
	loadedOps = ops;
}
const runOps = <T>(fn: (m: AccountOpsModule) => Promise<T>): Promise<T> =>
	loadedOps
		? fn(loadedOps)
		: import("./account-ops").then(m => {
				loadedOps = m;
				return fn(m);
			});

export function createOrchestrationStore(getApi = orchestrationApi) {
	let boundOnChanged: NonNullable<ReturnType<typeof orchestrationApi>>["onChanged"] | undefined;
	let unsubscribeOrchestrationSync: (() => void) | null = null;
	const retiredCoreInstances = new Set<string>();
	let coreInstanceEpoch = 0;

	function ensureOrchestrationSync(): void {
		const onChanged = getApi()?.onChanged;
		if (!onChanged) return;
		if (boundOnChanged === onChanged && unsubscribeOrchestrationSync) return;
		unsubscribeOrchestrationSync?.();
		boundOnChanged = onChanged;
		unsubscribeOrchestrationSync = onChanged(snapshot => {
			store.getState().applySnapshot(snapshot);
		});
	}

	const store = create<OrchestrationStoreState>((set, get) => {
		const ctx = () => ({
			set,
			get,
			ensureSync: ensureOrchestrationSync,
			getCoreInstanceEpoch: () => coreInstanceEpoch,
			getApi,
			isRetiredCoreInstance: (id: string | null | undefined) => Boolean(id && retiredCoreInstances.has(id)),
		});
		return {
			config: emptyOrchestrationConfig(),
			revision: 0,
			coreInstanceId: null,
			loaded: false,
			loading: false,
			saving: false,
			error: null,

			applySnapshot: snapshot => {
				set(state => {
					const nextInstance = snapshot.coreInstanceId ?? null;
					// R9 P2-12: Reject any delayed snapshot/response carrying a retired `coreInstanceId`
					// that was already superseded by a newer Core restart.
					if (nextInstance && retiredCoreInstances.has(nextInstance)) {
						return state.loading ? { loading: false } : state;
					}
					// R8 P2-13: Reset monotonic revision ceiling when Rust Core restarts with a new `coreInstanceId`.
					const restarted = Boolean(nextInstance && state.coreInstanceId && nextInstance !== state.coreInstanceId);
					if (restarted && state.coreInstanceId) {
						retiredCoreInstances.add(state.coreInstanceId);
						coreInstanceEpoch += 1;
					}
					if (state.loaded && !restarted && snapshot.revision < state.revision) {
						return state.loading ? { loading: false } : state;
					}
					return {
						config: snapshot.config,
						revision: snapshot.revision,
						coreInstanceId: nextInstance ?? state.coreInstanceId,
						loaded: true,
						loading: false,
						error: null,
					};
				});
			},

			load: async (force = false) => {
				const api = getApi();
				if (!api) {
					set({ loaded: true, loading: false });
					return get().config;
				}
				ensureOrchestrationSync();
				if (get().loaded && !force && !get().error) return get().config;
				const revAtStart = get().revision;
				const instanceAtStart = get().coreInstanceId;
				const instanceEpochAtStart = coreInstanceEpoch;
				set({ loading: true, error: null });
				try {
					const res = await api.get();
					const current = get();
					const resInstance = res.coreInstanceId ?? null;
					if (resInstance && retiredCoreInstances.has(resInstance)) {
						set({ loading: false });
						return current.config;
					}
					if (
						coreInstanceEpoch !== instanceEpochAtStart &&
						(!resInstance || resInstance !== current.coreInstanceId)
					) {
						set({ loading: false });
						return current.config;
					}
					const restarted = Boolean(
						resInstance && current.coreInstanceId && resInstance !== current.coreInstanceId,
					);
					const sameInstance = !resInstance || !instanceAtStart || resInstance === instanceAtStart;
					if (
						!restarted &&
						((current.loaded && res.revision < current.revision) ||
							(sameInstance && current.revision > revAtStart && res.revision <= revAtStart))
					) {
						set({ loading: false });
						return current.config;
					}
					get().applySnapshot(res);
					return get().config;
				} catch (cause) {
					set({ loaded: true, loading: false, error: cause instanceof Error ? cause.message : String(cause) });
					return get().config;
				}
			},

			save: nextConfig => runOps(m => m.saveOrchestrationAction(ctx(), nextConfig)),
			setRole: (role, ref) => runOps(m => m.setRoleAction(ctx(), role, ref)),
			setFallbackEnabled: enabled => runOps(m => m.setFallbackEnabledAction(ctx(), enabled)),
			toggleFallbackTrigger: trigger => runOps(m => m.toggleFallbackTriggerAction(ctx(), trigger)),
			setDefaultFallbackChain: chain => runOps(m => m.setDefaultFallbackChainAction(ctx(), chain)),
			setRoleFallbackChain: (role, chain) => runOps(m => m.setRoleFallbackChainAction(ctx(), role, chain)),

			reset: () => {
				unsubscribeOrchestrationSync?.();
				unsubscribeOrchestrationSync = null;
				boundOnChanged = undefined;
				retiredCoreInstances.clear();
				coreInstanceEpoch = 0;
				set({
					config: emptyOrchestrationConfig(),
					revision: 0,
					coreInstanceId: null,
					loaded: false,
					loading: false,
					saving: false,
					error: null,
				});
			},
		};
	});

	return store;
}
export const useOrchestrationStore = createOrchestrationStore();
