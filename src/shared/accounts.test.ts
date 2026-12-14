import { describe, expect, it } from "vitest";
import {
	type AccountModelDescriptor,
	enabledAccounts,
	findAccountModel,
	type RegisteredAccount,
	roleModelEffort,
	withServableModels,
} from "./accounts";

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

describe("an OMP profile's unregistered stock routes (#613)", () => {
	const sonnet = {
		id: "claude-sonnet-4-6",
		name: "Claude Sonnet 4.6",
		provider: "anthropic",
		subProvider: "anthropic",
	};
	// What stock omp lists on an Apple silicon Mac with Apple Intelligence on, for a profile that never set Apple up.
	const apple = {
		id: "on-device",
		name: "Apple AFM 3 Core Advanced",
		provider: "apple",
		subProvider: "apple",
		contextWindow: 8_192,
	};
	const bedrock = { ...sonnet, provider: "amazon-bedrock", subProvider: "amazon-bedrock" };
	const profile = (ompProviders: string[] | undefined): RegisteredAccount => ({
		id: "acct_omp",
		kind: "omp",
		backend: { kind: "omp" },
		label: "OMP",
		enabled: true,
		identity: null,
		storage: { kind: "omp_profile", isolated: ompProviders !== undefined },
		ompProviders,
		cachedModels: [sonnet, apple, bedrock],
		status: { state: "ready" },
		createdAtMs: 1,
		updatedAtMs: 1,
	});
	const ids = (account: RegisteredAccount) => account.cachedModels.map(m => `${m.subProvider}/${m.id}`);

	it("never offers Apple's on-device model or Bedrock to a profile that did not register them", () => {
		// A paired host whose core predates the gate still sends these rows beside its registrations.
		expect(ids(enabledAccounts([profile(["anthropic"])])[0])).toEqual(["anthropic/claude-sonnet-4-6"]);
		expect(ids(withServableModels(profile([])))).toEqual(["anthropic/claude-sonnet-4-6"]);
	});

	it("keeps a route the profile registered (its models.yml entry or credential row)", () => {
		expect(ids(withServableModels(profile(["anthropic", "apple", "amazon-bedrock"])))).toEqual([
			"anthropic/claude-sonnet-4-6",
			"apple/on-device",
			"amazon-bedrock/claude-sonnet-4-6",
		]);
	});

	it("leaves an existing-host profile (no registration list) and an untouched catalog as they are", () => {
		const host = profile(undefined);
		expect(withServableModels(host)).toBe(host);
		const clean = { ...profile(["anthropic"]), cachedModels: [sonnet] };
		expect(withServableModels(clean)).toBe(clean);
	});
});
