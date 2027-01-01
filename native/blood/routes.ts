import { accountListProvider, accountProviderKey } from "../../src/shared/account-provider";
import { accountModelKey, endpointOf, modelTabOf, type RegisteredAccount } from "../../src/shared/accounts";
import { type BackendId, DIRECT_API_PROVIDERS, PROVIDER_CLI_KINDS } from "../../src/shared/agent-backends";
import aliases from "../momo/crates/agent/src/accounts/provider-aliases.json";
import type { Compare } from "./verify";

export function verifyRoutes(compare: Compare) {
	const backends: BackendId[] = [
		{ kind: "omp" },
		...PROVIDER_CLI_KINDS.map(provider => ({ kind: "provider_cli" as const, provider })),
		...DIRECT_API_PROVIDERS.map(provider => ({ kind: "direct_api" as const, provider })),
	];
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
}

function registered({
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
