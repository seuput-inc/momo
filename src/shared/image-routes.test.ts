import { describe, expect, it } from "vitest";
import type { BackendId } from "./agent-backends";
import { canGenerateImage } from "./image-routes";

const on = (backend: BackendId, id: string, subProvider?: string) =>
	canGenerateImage({ backend }, { id, provider: subProvider ?? "", subProvider });
const omp = (provider: string, id: string) => on({ kind: "omp" }, id, provider);

// The same table as the core's only_routes_that_make_images_count_as_image_models (image_generation/tests.rs).
describe("canGenerateImage", () => {
	it("counts any model of a service that makes the image itself", () => {
		expect(on({ kind: "provider_cli", provider: "antigravity" }, "gemini-4-neon")).toBe(true);
		expect(on({ kind: "provider_cli", provider: "codex" }, "gpt-6.3-astra")).toBe(true);
		expect(omp("antigravity-cli", "gemini-4-neon")).toBe(true);
		expect(omp("openai-codex", "gpt-6.3-astra")).toBe(true);
		expect(on({ kind: "direct_api", provider: "open_ai" }, "gpt-6.3-astra")).toBe(true);
		expect(on({ kind: "direct_api", provider: "open_ai_compatible" }, "test-image")).toBe(true);
	});

	it("counts no chat-only route, Google AI Ultra's Gemini included (#648)", () => {
		expect(omp("google-ai-ultra", "gemini-4-neon")).toBe(false);
		expect(on({ kind: "omp" }, "gemini-4-neon")).toBe(false);
		expect(on({ kind: "provider_cli", provider: "claude_code" }, "claude-opus-5-5")).toBe(false);
		expect(on({ kind: "direct_api", provider: "open_router" }, "google/gemini-3-pro-image")).toBe(false);
	});

	it("counts only an image model where the model makes the image", () => {
		expect(omp("google", "gemini-4-neon")).toBe(false);
		expect(omp("google", "gemini-nano-banana-3")).toBe(true);
		expect(omp("openrouter", "google/gemini-3-pro-image")).toBe(true);
		expect(on({ kind: "direct_api", provider: "google" }, "gemini-4-neon")).toBe(false);
		expect(on({ kind: "direct_api", provider: "google" }, "imagen-4.0-generate-001")).toBe(true);
	});
});
