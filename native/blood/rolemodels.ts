import { roleEffortOptions } from "../../src/renderer/lib/role-effort";
import {
	type AccountModelDescriptor,
	findAccountModel,
	modelAnswersTo,
	type RegisteredAccount,
	roleModelEffort,
} from "../../src/shared/accounts";
import { legacyModelAlias } from "../../src/shared/model-restore";
import type { Compare } from "./verify";

export function verifyRoleModels(compare: Compare) {
	const spaces = ["", " ", "\r\n", "\t", "\u00a0", "\u3000", "\ufeff", "\u200b"];
	const names = [
		"",
		"default",
		"DEFAULT",
		"DeFaUlt",
		"@default",
		"default model",
		"default (auto)",
		"기본값",
		"기본 모델",
		"r/default",
		"r/@default",
		"default-1",
	];
	compare(
		"role_legacy",
		[null, ...spaces.flatMap(left => spaces.flatMap(right => names.map(name => left + name + right)))],
		value => legacyModelAlias(value ?? undefined) ?? null,
	);
	const ids = [
		...names,
		"nova",
		"NOVA",
		" nova ",
		"nova-high",
		"nova-auto",
		"nova-low",
		"nova-x",
		"nova-long-high",
		"별",
		"별-high",
		"alias",
		"Alias",
		" default ",
		"r/@DEFAULT",
		"other",
	];
	const rows: AccountModelDescriptor[] = [
		{
			id: "nova",
			name: "Nova",
			provider: "demo",
			subProvider: "one",
			reasoningEfforts: ["high", "off", "low", "high", "custom", "auto"],
		},
		{
			id: "nova",
			name: "Default (saved)",
			provider: "demo",
			subProvider: "two",
			aliases: ["alias", "default"],
			reasoningEfforts: ["low"],
		},
		{ id: "nova-high", name: "High", provider: "demo", subProvider: "one", reasoningEfforts: [] },
		{
			id: "other",
			name: "Other",
			provider: "demo",
			aliases: ["nova-high", "Alias", " DEFAULT "],
			reasoningEfforts: ["medium", "high"],
		},
		{ id: "@default", name: "Role", provider: "demo", aliases: ["default"] },
		{
			id: "별",
			name: "기본 모델",
			provider: "demo",
			subProvider: "one",
			aliases: [],
			reasoningEfforts: ["high", "low"],
		},
		{ id: "r/default", name: "", provider: "demo", reasoningEfforts: ["off", "auto"] },
		{
			id: "nova-long",
			name: "Long",
			provider: "demo",
			subProvider: "one",
			reasoningEfforts: ["high", "xhigh", "low"],
		},
	];
	compare(
		"role_answers",
		rows.flatMap(model => ids.map(modelId => ({ model, modelId }))),
		({ model, modelId }) => modelAnswersTo(model, modelId),
	);
	const catalogs = [[], rows, [...rows].reverse(), [rows[4]], ...rows.map((_, i) => rows.slice(i, i + 3))];
	const lookups = catalogs.flatMap(models =>
		ids.flatMap(modelId =>
			[null, "", "one", "two", "unknown"].map(subProvider => ({ models, modelId, subProvider })),
		),
	);
	compare(
		"role_lookup",
		lookups,
		({ models, modelId, subProvider }) => findAccountModel(models, modelId, subProvider) ?? null,
	);
	const accounts: Pick<RegisteredAccount, "id" | "kind" | "cachedModels">[] = [
		{ id: "native", kind: "provider_cli", cachedModels: [rows[0], rows[1], rows[5]] },
		{ id: "stock", kind: "omp", cachedModels: [rows[3], rows[0], rows[2]] },
	];
	const registered = (a: (typeof accounts)[number]): RegisteredAccount => ({
		...a,
		label: a.id,
		enabled: true,
		status: { state: "ready" },
		createdAtMs: 0,
		updatedAtMs: 0,
		backend: a.kind === "omp" ? { kind: "omp" } : { kind: "provider_cli", provider: "antigravity" },
		storage:
			a.kind === "omp" ? { kind: "omp_profile", isolated: true } : { kind: "managed_cli_home", isolated: true },
	});
	const refs = ["native", "stock", "absent"].flatMap(accountId =>
		ids.flatMap(modelId => [null, "one", "two", "missing"].map(subProvider => ({ accountId, modelId, subProvider }))),
	);
	const saved = refs.flatMap(ref => [undefined, "auto", ""].map(effort => ({ accounts, ref: { ...ref, effort } })));
	for (const ref of refs) {
		if (ref.modelId.endsWith("-high")) saved.push({ accounts, ref: { ...ref, effort: "low" } });
	}
	compare("role_effort", saved, ({ accounts: list, ref }) => {
		const { model, effort } = roleModelEffort(list.map(registered), ref);
		return { model: model ?? null, effort: effort ?? null };
	});
	const choices = [null, ...refs].flatMap(ref =>
		[accounts, [...accounts].reverse(), []].map(list => ({ accounts: list, ref })),
	);
	compare("role_options", choices, ({ accounts: list, ref }) => roleEffortOptions(list.map(registered), ref));
}
