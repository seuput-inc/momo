import {
	type AccountModelRef,
	accountModelRefKey,
	emptyOrchestrationConfig,
	FALLBACK_TRIGGERS,
	type FallbackConfig,
	ORCHESTRATION_ROLES,
	type OrchestrationConfig,
	pruneAccountFromOrchestration,
	roleModels,
	withRoleModels,
} from "../../src/shared/orchestration";
import type { Compare } from "./verify";

export function verifyPools(compare: Compare) {
	const saved = ["", "one", "a:b", "기기"].flatMap(accountId =>
		["", "nova", "nova/2", "모델", "x:y"].flatMap(modelId =>
			[undefined, null, "", "vendor", "지역/경로", " "].flatMap(subProvider =>
				[undefined, "low", "high"].map(effort => ({ accountId, modelId, subProvider, effort })),
			),
		),
	);
	compare("pool_ref", saved, accountModelRefKey);
	// Keep original references in a table so optional speed, effort and provider
	// fields survive arbitrary moves, including equal keys with different settings.
	const refs: AccountModelRef[] = [
		{ accountId: "a", modelId: "nova", speed: "fast" },
		{ accountId: "b", modelId: "moon", subProvider: "demo", effort: "high" },
		{ accountId: "a", modelId: "nova", speed: "standard", effort: "low" },
		{ accountId: "다", modelId: "별", subProvider: null },
	];
	const index = (ref: AccountModelRef) => refs.indexOf(ref);
	const chains = (entries: Record<string, AccountModelRef[]>) =>
		Object.entries(entries).map(([role, models]) => ({ role, models: models.map(index) }));
	const state = (config: OrchestrationConfig) => ({
		primary: Object.fromEntries(
			ORCHESTRATION_ROLES.filter(role => config[role] !== undefined).map(role => [
				role,
				config[role] ? index(config[role]) : null,
			]),
		),
		alternates: config.roleAlternates ? chains(config.roleAlternates) : null,
	});
	const lists = [[], [refs[0]], [refs[1], refs[2]], [refs[0], refs[1], refs[0]], refs, [...refs].reverse()];
	const configs: OrchestrationConfig[] = [
		emptyOrchestrationConfig(),
		{ fallback: emptyOrchestrationConfig().fallback },
		{ ...emptyOrchestrationConfig(), roleAlternates: {} },
	];
	for (const [i, models] of lists.entries()) {
		const config = emptyOrchestrationConfig();
		config.roleAlternates = { future: [refs[3]] };
		for (const [j, role] of ORCHESTRATION_ROLES.entries()) {
			if ((i + j) % 3 !== 0) config[role] = refs[(i + j) % refs.length];
			if ((i + j) % 4 !== 0) config.roleAlternates[role] = models;
		}
		configs.push(config);
	}
	const reads = configs.flatMap(config => ORCHESTRATION_ROLES.map(role => ({ config, role })));
	compare(
		"pool_read",
		reads.map(({ config, role }) => ({ state: state(config), role })),
		(_, i) => roleModels(reads[i].config, reads[i].role).map(index),
	);
	const single = ORCHESTRATION_ROLES.map(role => ({
		role,
		config: withRoleModels(emptyOrchestrationConfig(), role, refs),
	}));
	const writes = [...reads, ...single].flatMap(({ config, role }) => lists.map(models => ({ config, role, models })));
	compare(
		"pool_write",
		writes.map(({ config, role, models }) => ({ state: state(config), role, models: models.map(index) })),
		(_, i) => {
			const { config, role, models } = writes[i];
			return state(withRoleModels(config, role, models));
		},
	);
	const fallbackState = ({ enabled, triggers, defaultChain, roleChains }: FallbackConfig) => ({
		enabled,
		triggers,
		defaultChain: defaultChain.map(index),
		roleChains: chains(roleChains),
	});
	const policies = lists.flatMap(defaultChain =>
		lists.flatMap(models =>
			[true, false].map(enabled => ({
				enabled,
				triggers: enabled ? [...FALLBACK_TRIGGERS] : [],
				defaultChain,
				roleChains: { worker: models, review: [], curator: [...models].reverse(), future: defaultChain },
			})),
		),
	);
	const filters = ["a", "b", "다", "missing"].map(accountId => ({
		owners: refs.map(ref => ref.accountId),
		accountId,
	}));
	const pruning = policies.flatMap(fallback => filters.map(filter => ({ fallback, filter })));
	compare(
		"pool_fallback",
		pruning.map(({ fallback, filter }) => ({ fallback: fallbackState(fallback), filter })),
		({ filter }, i) =>
			fallbackState(
				pruneAccountFromOrchestration({ fallback: pruning[i].fallback }, filter.accountId).config.fallback,
			),
	);
	const snapshots = [...configs, ...single.map(row => row.config)].flatMap(config => [
		config,
		...policies.filter((_, i) => i % 7 === 0).map(fallback => ({ ...config, fallback })),
	]);
	const edits = snapshots.flatMap(config => filters.map(filter => ({ config, filter })));
	const snapshot = (config: OrchestrationConfig) => ({
		state: state(config),
		fallback: fallbackState(config.fallback),
	});
	compare(
		"pool_prune",
		edits.map(({ config, filter }) => ({ ...snapshot(config), filter })),
		({ filter }, i) => {
			const { config, clearedRoles } = pruneAccountFromOrchestration(edits[i].config, filter.accountId);
			return { ...snapshot(config), clearedRoles };
		},
	);
}
