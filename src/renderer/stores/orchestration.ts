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

export const useOrchestrationStore = create<OrchestrationStoreState>((set, get) => ({
	config: emptyOrchestrationConfig(),
	revision: 0,
	loaded: false,
	loading: false,
	saving: false,
	error: null,

	applySnapshot: snapshot => {
		set(state => {
			// Strict monotonic revision guard: never roll back orchestration config to an older revision.
			if (state.loaded && snapshot.revision < state.revision) {
				return state.loading ? { loading: false } : state;
			}
			return {
				config: snapshot.config,
				revision: snapshot.revision,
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
		if (get().loaded && !force && !get().error) {
			return get().config;
		}
		const revAtStart = get().revision;
		set({ loading: true, error: null });
		try {
			const res = await api.get();
			const current = get();
			if (
				(current.loaded && res.revision < current.revision) ||
				(current.revision > revAtStart && res.revision <= revAtStart)
			) {
				set({ loading: false });
				return current.config;
			}
			get().applySnapshot(res);
			return get().config;
		} catch (cause) {
			set({
				loaded: true,
				loading: false,
				error: cause instanceof Error ? cause.message : String(cause),
			});
			return get().config;
		}
	},

	save: async nextConfig => {
		const api = orchestrationApi();
		if (!api) return { ok: false, error: "Orchestration API unavailable" };
		ensureOrchestrationSync();
		const expectedRevision = get().loaded ? get().revision : undefined;
		set({ saving: true, error: null });
		try {
			const res = await api.update({
				config: nextConfig,
				...(expectedRevision !== undefined ? { expectedRevision } : {}),
			});
			if (res.ok && res.config) {
				const savedConfig = res.config;
				set(state => {
					const nextRev = res.revision ?? state.revision + 1;
					if (state.loaded && nextRev < state.revision) {
						return { saving: false, error: null };
					}
					return {
						config: savedConfig,
						revision: nextRev,
						loaded: true,
						saving: false,
						error: null,
					};
				});
			} else if (res.error === "revision_conflict" && res.config) {
				// Another window updated orchestration concurrently: adopt the latest authoritative snapshot
				// instead of silently clobbering it, and surface the conflict cleanly.
				get().applySnapshot({
					config: res.config,
					revision: res.revision ?? get().revision,
				});
				set({
					saving: false,
					error: "Orchestration settings changed in another window; refreshed latest configuration.",
				});
			} else {
				set({
					saving: false,
					error: res.error ?? "Failed to update orchestration settings",
				});
			}
			return res;
		} catch (cause) {
			const message = cause instanceof Error ? cause.message : String(cause);
			set({ saving: false, error: message });
			return { ok: false, error: message };
		}
	},

	setRole: (role, ref) => {
		const current = get().config;
		return get().save({ ...current, [role]: ref });
	},

	setFallbackEnabled: enabled => {
		const current = get().config;
		return get().save({
			...current,
			fallback: { ...current.fallback, enabled },
		});
	},

	toggleFallbackTrigger: trigger => {
		const current = get().config;
		const exists = current.fallback.triggers.includes(trigger);
		const nextTriggers = exists
			? current.fallback.triggers.filter(item => item !== trigger)
			: [...current.fallback.triggers, trigger];
		return get().save({
			...current,
			fallback: { ...current.fallback, triggers: nextTriggers },
		});
	},

	setDefaultFallbackChain: chain => {
		const current = get().config;
		return get().save({
			...current,
			fallback: { ...current.fallback, defaultChain: chain },
		});
	},

	setRoleFallbackChain: (role, chain) => {
		const current = get().config;
		const nextRoleChains = { ...current.fallback.roleChains };
		if (chain.length === 0) {
			delete nextRoleChains[role];
		} else {
			nextRoleChains[role] = chain;
		}
		return get().save({
			...current,
			fallback: { ...current.fallback, roleChains: nextRoleChains },
		});
	},

	reset: () => {
		unsubscribeOrchestrationSync?.();
		unsubscribeOrchestrationSync = null;
		boundOnChanged = undefined;
		set({
			config: emptyOrchestrationConfig(),
			revision: 0,
			loaded: false,
			loading: false,
			saving: false,
			error: null,
		});
	},
}));
