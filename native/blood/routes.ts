import { accountListProvider, accountProviderKey } from "../../src/shared/account-provider";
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
}
