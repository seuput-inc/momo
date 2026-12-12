import providerAliases from "../../native/momo/crates/agent/src/accounts/provider-aliases.json";
import { isClaudeKeyProvider } from "../../resources/gui-bridge/claude-key-id";
import type { BackendId } from "./agent-backends";

/** Same vendor across registry backend ids and stock provider ids. Unknown endpoints keep their own id. */
export function accountProviderKey(backend: BackendId, subProvider?: string | null): string {
	const id = backend.kind === "omp" ? subProvider || "omp" : backend.provider;
	return Object.hasOwn(providerAliases, id) ? providerAliases[id as keyof typeof providerAliases] : id;
}

/** Presentation only. A model served through Antigravity belongs to Google even when its name says Claude. */
export function accountListProvider(backend: BackendId, provider?: string | null) {
	const key = accountProviderKey(backend, provider);
	if (key === "antigravity-cli") return "google";
	return isClaudeKeyProvider(key) ? "anthropic" : key;
}

/** Only concrete model ids can name the same model across providers. */
export function modelListKey(id: string, company: string, custom = false): string {
	return JSON.stringify([custom || id === "default" || id === "auto" ? company : null, id]);
}
