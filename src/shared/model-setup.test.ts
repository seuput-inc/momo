// The paired request shape. The executing core's prompt and parser cases live under stats/model_setup.
import { describe, expect, it } from "vitest";
import { type ModelSetupRequest, ModelSetupRequestSchema } from "./model-setup";

const REQUEST: ModelSetupRequest = {
	researchModel: "anthropic/claude-opus-4-1",
	defaultModel: "anthropic/claude-sonnet-4-5",
	models: [
		{
			selector: "anthropic/claude-sonnet-4-5",
			provider: "anthropic",
			name: "Claude Sonnet 4.5",
			contextWindow: 1_000_000,
			cost: { input: 3, output: 15 },
			intelligence: 61.4,
		},
		{ selector: "openai/gpt-5.2", provider: "openai", name: "GPT-5.2", contextWindow: 400_000 },
	],
	roles: [
		{ id: "default", name: "Default" },
		{ id: "smol", name: "Fast" },
		{ id: "advisor", name: "Advisor" },
		{ id: "reviewer", name: "Reviewer" },
	],
	language: "Korean",
};

describe("ModelSetupRequestSchema", () => {
	it("accepts a request and refuses flag-like or empty selections", () => {
		expect(ModelSetupRequestSchema.safeParse(REQUEST).success).toBe(true);
		expect(ModelSetupRequestSchema.safeParse({ ...REQUEST, researchModel: "--help" }).success).toBe(false);
		expect(ModelSetupRequestSchema.safeParse({ ...REQUEST, models: [] }).success).toBe(false);
		expect(ModelSetupRequestSchema.safeParse({ ...REQUEST, roles: [{ id: "a b", name: "x" }] }).success).toBe(false);
	});

	it("takes any number of picked models: the picker has no cap", () => {
		const many = Array.from({ length: 40 }, (_, index) => ({ selector: `p/m${index}`, provider: "p" }));
		expect(ModelSetupRequestSchema.safeParse({ ...REQUEST, models: many }).success).toBe(true);
	});
});
