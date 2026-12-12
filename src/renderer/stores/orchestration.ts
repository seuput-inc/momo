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
import { accountOpsLoader, createRegistrySync, initialRegistry, type RegistryState } from "./account-sync";
import { useAccountsStore } from "./accounts";

export interface OrchestrationStoreState extends RegistryState {
	config: OrchestrationConfig;
	saving: boolean;
	/** Load errors block edits. A failed save leaves the loaded revision usable. */
	saveError: string | null;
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

const { register: registerOrchestrationOps, run: runOps } = accountOpsLoader();

export { registerOrchestrationOps };

export function createOrchestrationStore(getApi = orchestrationApi, accountsStore = useAccountsStore) {
	return create<OrchestrationStoreState>((set, get) => {
		const sync = createRegistrySync(
			getApi,
			get,
			set,
			api => api.get(),
			state => state.config,
		);
		const ctx = {
			set,
			get,
			getApi,
			getAccounts: () => accountsStore.getState(),
			ensureSync: sync.ensureSync,
			getCoreInstanceEpoch: sync.getCoreInstanceEpoch,
			isRetiredCoreInstance: sync.isRetiredCoreInstance,
		};
		const initial = () => ({
			...initialRegistry,
			config: emptyOrchestrationConfig(),
			saving: false,
			saveError: null,
		});
		return {
			...initial(),

			applySnapshot: snapshot =>
				set(state => {
					const meta = sync.accept(state, snapshot);
					if (!meta) return state.loading ? { loading: false } : state;
					return { ...meta, config: snapshot.config, saveError: null };
				}),
			load: sync.load,

			save: nextConfig => runOps(m => m.saveOrchestrationAction(ctx, nextConfig)),
			setRole: (role, ref) => runOps(m => m.setRoleAction(ctx, role, ref)),
			setFallbackEnabled: enabled => runOps(m => m.setFallbackEnabledAction(ctx, enabled)),
			toggleFallbackTrigger: trigger => runOps(m => m.toggleFallbackTriggerAction(ctx, trigger)),
			setDefaultFallbackChain: chain => runOps(m => m.setDefaultFallbackChainAction(ctx, chain)),
			setRoleFallbackChain: (role, chain) => runOps(m => m.setRoleFallbackChainAction(ctx, role, chain)),

			reset: () => {
				sync.reset();
				set(initial());
			},
		};
	});
}
export const useOrchestrationStore = createOrchestrationStore();
