import { accountListProvider, accountProviderKey } from "../../src/shared/account-provider";
import {
	type AccountModelDescriptor,
	accountModelKey,
	endpointOf,
	modelTabOf,
	type RegisteredAccount,
	roleModelKey,
	uniqueRoleModels,
} from "../../src/shared/accounts";
import { type BackendId, DIRECT_API_PROVIDERS, PROVIDER_CLI_KINDS } from "../../src/shared/agent-backends";
import type { AccountModelRef } from "../../src/shared/orchestration";
import aliases from "../momo/crates/agent/src/accounts/provider-aliases.json";
import type { Compare } from "./verify";

export const backends: BackendId[] = [
	{ kind: "omp" },
	...PROVIDER_CLI_KINDS.map(provider => ({ kind: "provider_cli" as const, provider })),
	...DIRECT_API_PROVIDERS.map(provider => ({ kind: "direct_api" as const, provider })),
];

export function verifyRoutes(compare: Compare) {
	const providers = [
		null,
		"",
		...new Set([...Object.keys(aliases), ...Object.values(aliases)]),
		"anthropic-api-key",
		"anthropic-api-key-0",
		"anthropic-api-key-013",
		"anthropic-api-key-",
		"anthropic-api-key-７",
		"anthropic-api-key-1x",
		"toString",
		"__proto__",
		"알파",
	];
	compare(
		"route_provider",
		backends.flatMap(backend => providers.map(provider => ({ backend, provider, aliases }))),
		({ backend, provider }) => ({
			key: accountProviderKey(backend, provider),
			company: accountListProvider(backend, provider),
		}),
	);
	const endpoints = [
		undefined,
		null,
		"",
		"   ",
		"///",
		"\u3000https://demo.invalid/v1///\t",
		"https://demo.invalid/v1",
		"https://기기.invalid//a///",
		"url /",
		"https://demo.invalid:9443/",
	];
	const destinations = backends.flatMap(backend => endpoints.map(customBaseUrl => ({ backend, customBaseUrl })));
	const tabs = destinations.flatMap(destination =>
		[undefined, null, "", "open_ai", "antigravity", "anthropic-api-key-17", "별"].map(provider => ({
			destination,
			provider,
			omitted: provider === undefined,
			aliases,
		})),
	);
	compare("route_tab", tabs, ({ destination, provider }) => {
		const account = registered(destination);
		return { endpoint: endpointOf(account) ?? null, tab: modelTabOf(account, provider) };
	});
	const models = ["default", "auto", "nova", '별/"x"\\y\n'].flatMap(id =>
		[null, "", "openai-codex"].map(subProvider => ({ id, provider: "google", subProvider })),
	);
	const keys = destinations.flatMap(destination => models.map(model => ({ destination, model, aliases })));
	compare("route_model", keys, ({ destination, model }) => accountModelKey(registered(destination), model));
	const nova: AccountModelDescriptor = {
		id: "nova",
		name: "Nova",
		provider: "google",
		aliases: ["star", "default"],
		reasoningEfforts: ["low", "high"],
	};
	const stock: BackendId = { kind: "omp" };
	const cli: BackendId = { kind: "provider_cli", provider: "codex" };
	const accounts = [
		{
			id: "stock",
			destination: { backend: stock },
			cachedModels: [
				{ id: "moon", name: "Moon", provider: "omp", subProvider: "open_ai" },
				{ ...nova, subProvider: "google" },
			],
		},
		{ id: "cli", destination: { backend: cli }, cachedModels: [nova] },
		{
			id: "mirror",
			destination: { backend: stock, customBaseUrl: " https://demo.invalid/v1/ " },
			cachedModels: [{ ...nova, subProvider: "google" }],
		},
		{ id: "same", destination: { backend: stock, customBaseUrl: "https://demo.invalid/v1" }, cachedModels: [nova] },
		{ id: "empty", destination: { backend: cli }, cachedModels: [] },
	];
	const registry = accounts.map(({ id, destination, cachedModels }) => ({
		...registered(destination),
		id,
		cachedModels,
	}));
	const refs = [...accounts.map(a => a.id), "missing"].flatMap(accountId =>
		["nova", "nova-high", "nova-unknown", "moon", "star", "default", "@default", "auto", "별", "unknown", ""].flatMap(
			modelId => [null, "", "google", "open_ai"].map(subProvider => ({ accountId, modelId, subProvider })),
		),
	);
	compare(
		"route_role",
		refs.map(ref => ({ ref, accounts, aliases })),
		({ ref }) => roleModelKey(registry, ref),
	);
	// Compare positions to distinguish duplicate keys with different saved effort.
	const collisions: AccountModelRef[] = [
		{ accountId: "stock", modelId: "star", effort: "high" },
		{ accountId: "cli", modelId: "nova-low" },
		{ accountId: "mirror", modelId: "nova" },
		{ accountId: "same", modelId: "default" },
		{ accountId: "stock", modelId: "@default" },
		{ accountId: "missing", modelId: "nova", subProvider: "google" },
	];
	const batches: AccountModelRef[][] = [
		[],
		collisions,
		[...collisions].reverse(),
		...refs.map((ref, i) => {
			const sequence = [ref, ...collisions, { ...ref, effort: "low" }];
			return i % 2 ? sequence.reverse() : sequence;
		}),
	];
	compare(
		"route_unique",
		batches.map(items => ({ items, accounts, aliases })),
		({ items }) => uniqueRoleModels(registry, items).map(item => items.indexOf(item)),
	);
}

export function registered({
	backend,
	customBaseUrl,
}: Pick<RegisteredAccount, "backend" | "customBaseUrl">): RegisteredAccount {
	return {
		backend,
		customBaseUrl,
		kind: backend.kind,
		id: "demo",
		label: "Demo",
		enabled: true,
		status: { state: "ready" },
		createdAtMs: 0,
		updatedAtMs: 0,
		cachedModels: [],
		storage:
			backend.kind === "omp"
				? { kind: "omp_profile", isolated: true }
				: backend.kind === "provider_cli"
					? { kind: "managed_cli_home", isolated: true }
					: { kind: "encrypted_secret" },
	};
}
