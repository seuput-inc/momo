/** Main-side worker: stock models.yml schemas/catalog need Bun, not Electron's Node runtime. */
import { isClaudeKeyAccount, offeredClaudeModels } from "../claude-key-models";
import { availableLoginProviders } from "../login-providers";
import { ompModuleFile } from "../omp-package";

interface CatalogModel {
	api: string;
	id: string;
	name?: string;
	reasoning?: boolean;
	thinking?: {
		mode: string;
		efforts: string[];
		defaultLevel?: string;
		effortMap?: Record<string, string>;
		supportsDisplay?: boolean;
		requiresEffort?: boolean;
		unverified?: boolean;
	};
	input?: string[];
	supportsTools?: boolean;
	cost?: Record<string, number>;
	contextWindow?: number;
	maxTokens?: number;
	premiumMultiplier?: number;
	omitMaxOutputTokens?: boolean;
}

interface Schema {
	assert(value: unknown): unknown;
	get(...keys: Array<string | number>): Schema;
	ir: unknown;
}
async function stockSchema(): Promise<Schema> {
	// Runtime-selected: the schema belongs to the user's resolved omp installation.
	const module = await import(ompModuleFile("pi-coding-agent/config/models-config-schema"));
	const schema = module.ModelsConfigSchema as Schema;
	if (typeof schema?.assert !== "function" || typeof schema.get !== "function") {
		throw new Error("Installed omp has no ModelsConfigSchema");
	}
	return schema;
}
function literals(ir: unknown): string[] {
	if (!ir || typeof ir !== "object") return [];
	const node = ir as Record<string, unknown>;
	if (node.k === "lit" && typeof node.v === "string") return [node.v];
	if (node.k === "union" && Array.isArray(node.members)) return node.members.flatMap(literals);
	if (node.k === "sub" && node.schema && typeof node.schema === "object") {
		return literals((node.schema as Record<string, unknown>).ir);
	}
	return [];
}
// Read-only entitlement checks can wait on a provider. Never block a deletion behind that read.
export const UNQUEUED_METHODS = { "models.claudeOffers": true } as const;

export const methods: Record<string, (params: unknown) => Promise<unknown>> = {
	"models.claudeOffers": async params => {
		const input = params as Parameters<typeof isClaudeKeyAccount>[0] & { apiKey?: string; onlyIfAbsent: boolean };
		if (!isClaudeKeyAccount(input)) return { action: "forget" };
		if (!input.onlyIfAbsent && !input.apiKey) return { action: "keep" };
		const offered = await offeredClaudeModels(input.baseUrl, input.apiKey?.trim() ?? "");
		return { action: "register", models: Array.from(offered, ([id, model]) => ({ id, ...model })) };
	},
	// This method table is also loaded in Node tests; only the Bun worker may load bun:sqlite.
	"models.keyReceiptRegister": async params => {
		const { dir, provider, fingerprint, confirmedAt, models } = params as {
			dir: string;
			provider: string;
			fingerprint: string;
			confirmedAt: number;
			models: string[];
		};
		const { registerKeyReceipt } = await import("../claude-key-receipts");
		registerKeyReceipt(dir, provider, fingerprint, confirmedAt, models);
		return null;
	},
	"models.keyReceiptForget": async params => {
		const { dir, provider } = params as { dir: string; provider: string };
		const { forgetKeyReceipt } = await import("../claude-key-receipts");
		forgetKeyReceipt(dir, provider);
		return null;
	},
	"catalog.roster": async () => {
		const schema = await stockSchema();
		// Runtime-selected: catalog modules belong to the resolved omp installation.
		const [providers, auth, models, oauth] = await Promise.all([
			import(ompModuleFile("pi-catalog/compat/providers")),
			import(ompModuleFile("pi-catalog/compat/auth")),
			import(ompModuleFile("pi-catalog/models")),
			import(ompModuleFile("pi-ai/oauth")),
		]);
		if (typeof providers.providerEntries !== "function" || typeof auth.authProviders !== "function") {
			throw new Error("Installed omp cannot determine built-in providers");
		}
		const provider = schema.get("providers", "_gui");
		const options = (...keys: Array<string | number>) => literals(provider.get(...keys).ir);
		return {
			loginProviders: availableLoginProviders(oauth).map(({ id, name }) => ({ id, name })),
			builtinProviders: [
				...new Set([
					...Object.keys(providers.providerEntries()),
					...auth.authProviders().map((entry: { id: string }) => entry.id),
				]),
			],
			anthropicModels: models.getBundledModels("anthropic").flatMap((model: CatalogModel) => {
				if (model.api !== "anthropic-messages" || !model.id) return [];
				// Persist only stock's configurable vocabulary, not computed flags or a provisional ladder.
				const thinking = model.thinking?.unverified ? undefined : model.thinking;
				const cost = model.cost;
				return [
					{
						id: model.id,
						name: model.name,
						reasoning: model.thinking?.unverified ? undefined : model.reasoning,
						thinking: thinking && {
							mode: thinking.mode,
							efforts: thinking.efforts,
							defaultLevel: thinking.defaultLevel,
							effortMap: thinking.effortMap,
							supportsDisplay: thinking.supportsDisplay,
							requiresEffort: thinking.requiresEffort,
						},
						input: model.input,
						supportsTools: model.supportsTools,
						cost: cost && {
							input: cost.input,
							output: cost.output,
							cacheRead: cost.cacheRead,
							cacheWrite: cost.cacheWrite,
						},
						contextWindow: model.contextWindow,
						maxTokens: model.maxTokens,
						premiumMultiplier: model.premiumMultiplier,
						omitMaxOutputTokens: model.omitMaxOutputTokens,
					},
				];
			}),
			apis: options("api"),
			auth: options("auth"),
			discovery: options("discovery", "type"),
			thinkingModes: options("models", 0, "thinking", "mode"),
			efforts: options("models", 0, "thinking", "efforts", 0),
		};
	},
	// Stock reads models.yml with Bun.YAML (config-file.ts), so the core's editor checks every text it reads or
	// writes against this parse: `raw` as parsed, `config` as ModelsConfigSchema normalizes it.
	"models.validate": async params => {
		const schema = await stockSchema();
		if (!params || typeof params !== "object" || !("text" in params) || typeof params.text !== "string") {
			throw new Error("text is required");
		}
		let raw: unknown;
		try {
			raw = Bun.YAML.parse(params.text) ?? {};
		} catch (error) {
			return { error: `models.yml: ${error instanceof Error ? error.message : String(error)}` };
		}
		try {
			return { raw, config: schema.assert(structuredClone(raw)) };
		} catch {
			// Schema errors may include credential values: never send or log those values.
			return { error: "models.yml does not satisfy stock omp ModelsConfigSchema" };
		}
	},
};
