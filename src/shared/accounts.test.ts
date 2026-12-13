import { describe, expect, it } from "vitest";
import { type AccountModelDescriptor, findAccountModel, roleModelEffort } from "./accounts";

const AGY: AccountModelDescriptor[] = [
	{
		id: "gemini-4-neon",
		name: "Gemini 4 Neon",
		provider: "google",
		reasoningEfforts: ["low", "medium", "high", "xhigh"],
	},
	{ id: "gemini-4-carbon", name: "Gemini 4 Carbon", provider: "google", reasoningEfforts: ["low", "medium", "high"] },
	{ id: "gemini-pro-orchestrator", name: "Orchestrator (Carbon)", provider: "google" },
];

describe("findAccountModel", () => {
	it("names the listed row, and a saved Antigravity effort row's family (Rust effort_variant_of)", () => {
		expect(findAccountModel(AGY, "gemini-4-carbon")?.id).toBe("gemini-4-carbon");
		expect(findAccountModel(AGY, "gemini-4-neon-high")?.id).toBe("gemini-4-neon");
		expect(findAccountModel(AGY, "gemini-4-carbon-low")?.id).toBe("gemini-4-carbon");
		// A level the family does not offer, or a suffix that is no effort, is a model the catalog no longer lists.
		expect(findAccountModel(AGY, "gemini-4-carbon-xhigh")).toBeUndefined();
		expect(findAccountModel(AGY, "gemini-pro-orchestrator-neon")).toBeUndefined();
	});

	it("keeps to the saved sub-provider", () => {
		const omp: AccountModelDescriptor[] = [
			{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "omp", subProvider: "anthropic" },
			{ id: "claude-sonnet-4-6", name: "Sonnet", provider: "omp", subProvider: "bedrock" },
		];
		expect(findAccountModel(omp, "claude-sonnet-4-6", "bedrock")).toBe(omp[1]);
		expect(findAccountModel(omp, "claude-sonnet-4-6", "vertex")).toBeUndefined();
		expect(findAccountModel(omp, "claude-sonnet-4-6")).toBe(omp[0]);
	});

	it("names the row a saved Claude `default` alias was folded into, wherever that row sits", () => {
		const claude: AccountModelDescriptor[] = [
			{ id: "claude-sonnet-5-5", name: "Sonnet 5.5", provider: "anthropic", reasoningEfforts: ["low", "high"] },
			{
				id: "opus",
				name: "Opus 5.5",
				provider: "anthropic",
				reasoningEfforts: ["low", "high", "max"],
				speedModes: ["fast"],
				aliases: ["default"],
			},
		];
		expect(findAccountModel(claude, "default")).toBe(claude[1]);
		expect(findAccountModel(claude, "@default")).toBe(claude[0]);
		const account = { id: "acct", cachedModels: claude } as never;
		// The alias is the model itself, not an effort row: the saved effort stays the ref's own.
		expect(roleModelEffort([account], { accountId: "acct", modelId: "default", effort: "max" })).toEqual({
			model: claude[1],
			effort: "max",
		});
		expect(roleModelEffort([account], { accountId: "acct", modelId: "default" }).effort).toBeUndefined();
	});
});
