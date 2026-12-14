import {
	type AccountModelDescriptor,
	accountProviderKey,
	findAccountModel,
	type RegisteredAccount,
	roleModelEffort,
} from "../../../../shared/accounts";
import type { AccountModelRef } from "../../../../shared/orchestration";

// Saved roles can precede the first live listing. These two CLI catalog snapshots (Codex model/list
// and Claude Code initialization) describe existing selections only, never new picker entries.
const savedModels: AccountModelDescriptor[] = [
	{
		id: "gpt-6.3-astra",
		provider: "openai",
		name: "GPT-6.3-Astra",
		reasoningEfforts: ["low", "medium", "high", "xhigh", "max", "ultra", "persistent"],
		speedModes: ["fast"],
	},
	{
		id: "claude-fable-5-2",
		provider: "anthropic",
		name: "Fable 5.2",
		reasoningEfforts: ["low", "medium", "high", "xhigh", "max"],
		speedModes: ["fast"],
	},
];

function providerKey(provider: string) {
	const id = provider === "codex-cli" ? "codex" : provider === "claude-code" ? "claude_code" : provider;
	return accountProviderKey({ kind: "omp" }, id);
}

/** Resolve presentation only. A metadata donor must never replace a saved route or become a picker option. */
export function roleDisplayAccounts(accounts: readonly RegisteredAccount[], ref: AccountModelRef) {
	// The account store already applied withServableModels. Don't scan the catalog again for each role row.
	const active = accounts.filter(account => account.enabled);
	const owner = active.find(account => account.id === ref.accountId);
	const { model } = roleModelEffort(active, ref);
	const savedId = model?.id ?? ref.modelId;
	const slash = savedId.indexOf("/");
	const id = savedId.slice(slash + 1);
	const seed = savedModels.find(row => row.id === id);
	const provider = ref.subProvider || model?.subProvider || (slash > 0 && savedId.slice(0, slash)) || model?.provider;
	let vendor = provider
		? providerKey(provider)
		: owner && owner.kind !== "omp"
			? accountProviderKey(owner.backend)
			: seed?.provider;
	const rows: AccountModelDescriptor[] = model ? [model] : [];
	let source = owner;
	for (const account of active) {
		if (account === owner && model) continue;
		const candidates = account.cachedModels.filter(
			row => !vendor || providerKey(row.subProvider || row.provider) === vendor,
		);
		const row = (slash > 0 ? findAccountModel(candidates, savedId) : undefined) ?? findAccountModel(candidates, id);
		if (!row) continue;
		vendor ??= providerKey(row.subProvider || row.provider);
		source ??= account;
		if (account === owner) rows.unshift(row);
		else rows.push(row);
	}
	if (seed && seed.provider === vendor) {
		source ??= active.find(account => accountProviderKey(account.backend) === vendor || account.kind === "omp");
		rows.push(seed);
	}
	const first = rows[0];
	if (!first || !source) return accounts;
	const name = rows.find(row => row.name?.trim() && row.name !== row.id)?.name ?? first.name;
	const reasoningEfforts =
		first.reasoning === false
			? first.reasoningEfforts
			: rows.find(row => row.reasoningEfforts?.length)?.reasoningEfforts;
	// A reported tier restriction takes precedence over a peer or the snapshot.
	const tiers = first.serviceTiers;
	const reported = tiers && (tiers.length > 0 || vendor !== "openai");
	const speedModes = first.speedModes?.length
		? first.speedModes
		: rows
				.find(row => row.speedModes?.length)
				?.speedModes?.filter(
					mode => !reported || tiers.includes(mode) || (mode === "fast" && tiers.includes("priority")),
				);
	const display = { ...first, name, reasoningEfforts, speedModes };
	if (model) {
		if (model.name === name && model.reasoningEfforts === reasoningEfforts && model.speedModes === speedModes)
			return accounts;
		return accounts.map(account =>
			account === owner
				? { ...account, cachedModels: account.cachedModels.map(row => (row === model ? display : row)) }
				: account,
		);
	}
	// AccountModelSelect reads the held label from all accounts but lists only enabled accounts.
	// Keep a missing reference visible without advertising it or changing what an effort/speed edit saves.
	return [
		{
			...source,
			id: ref.accountId,
			enabled: false,
			cachedModels: [{ ...display, id: ref.modelId, subProvider: ref.subProvider }],
		},
		...accounts,
	];
}
