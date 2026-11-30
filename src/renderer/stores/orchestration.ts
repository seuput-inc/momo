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
	setRole(role: OrchestrationRoleKey, ref: AccountModelRef | null): Promise<OrchestrationUpdateResponse>;
	setFallbackEnabled(enabled: boolean): Promise<OrchestrationUpdateResponse>;
	toggleFallbackTrigger(trigger: FallbackTrigger): Promise<OrchestrationUpdateResponse>;
	setDefaultFallbackChain(chain: AccountModelRef[]): Promise<OrchestrationUpdateResponse>;
	setRoleFallbackChain(role: string, chain: AccountModelRef[]): Promise<OrchestrationUpdateResponse>;
	reset(): void;
}

function orchestrationApi() {
	return typeof window !== "undefined" ? window.omp?.orchestration : undefined;
}

let boundOnChanged: NonNullable<ReturnType<typeof orchestrationApi>>["onChanged"] | undefined;
let unsubscribeOrchestrationSync: (() => void) | null = null;

function ensureOrchestrationSync(): void {
	const onChanged = orchestrationApi()?.onChanged;
	if (!onChanged) return;
	if (boundOnChanged === onChanged && unsubscribeOrchestrationSync) return;
	unsubscribeOrchestrationSync?.();
	boundOnChanged = onChanged;
	unsubscribeOrchestrationSync = onChanged(snapshot => {
		useOrchestrationStore.getState().applySnapshot(snapshot);
	});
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

export const useOrchestrationStore = create<OrchestrationStoreState>((set, get) => {
	const ctx = () => ({ set, get, ensureSync: ensureOrchestrationSync });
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
				// R8 P2-13: Reset monotonic revision ceiling when Rust Core restarts with a new `coreInstanceId`.
				const restarted = Boolean(nextInstance && state.coreInstanceId && nextInstance !== state.coreInstanceId);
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
			const api = orchestrationApi();
			if (!api) {
				set({ loaded: true, loading: false });
				return get().config;
			}
			ensureOrchestrationSync();
			if (get().loaded && !force && !get().error) return get().config;
			const revAtStart = get().revision;
			const instanceAtStart = get().coreInstanceId;
			set({ loading: true, error: null });
			try {
				const res = await api.get();
				const current = get();
				const restarted = Boolean(
					res.coreInstanceId && current.coreInstanceId && res.coreInstanceId !== current.coreInstanceId,
				);
				const sameInstance = !res.coreInstanceId || !instanceAtStart || res.coreInstanceId === instanceAtStart;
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
