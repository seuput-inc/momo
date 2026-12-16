import { describe, expect, it, vi } from "vitest";
import { methods } from "../../resources/gui-bridge/settings";
import type { BridgeEnv, BridgeMethods } from "../../resources/gui-bridge/types";

// Keep the actual settings_get handler and capability probe. Replace the stock settings on disk.
vi.mock("../../resources/gui-bridge/health", async importOriginal => ({
	...(await importOriginal<typeof import("../../resources/gui-bridge/health")>()),
	guard: (_features: unknown, methods: BridgeMethods) => methods,
}));
vi.mock("../../resources/gui-bridge/claude-key-catalog", () => ({}));
vi.mock("../../resources/gui-bridge/thinking-default", () => ({ syncThinkingDefault: async () => {} }));
vi.mock("../../resources/gui-bridge/omp/pi-utils", () => ({ getAgentDir: () => ".", MAIN_CONFIG_FILENAMES: [] }));
vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/config/registry", () => ({
	lookup: (id: string) => ({ id, segments: [id], get: () => true }),
}));

const model = { provider: "acme", id: "chat" };

function read(registry: object, paths = ["extendedContext"], current: typeof model | null = model) {
	const session = { settings: {}, model: current, modelRegistry: registry };
	return methods.settings_get({ paths }, { session: () => session, pi: { pi: {} } } as unknown as BridgeEnv);
}

describe("settings_get extended context support", () => {
	it.each([
		[{ standard: 128000, extended: 256000 }, true],
		[{ standard: 128000, extended: 128000 }, false],
		[{ standard: 128000, extended: "256000" }, false],
		[undefined, false],
	] as const)("uses the active model's registry tiers %j", async (tiers, supported) => {
		const contextWindowTiers = vi.fn(() => tiers);
		expect(await read({ contextWindowTiers })).toMatchObject({
			values: { extendedContext: true },
			extendedContextModel: "acme/chat",
			extendedContextSupported: supported,
		});
		expect(contextWindowTiers).toHaveBeenCalledWith(model);
	});

	it("preserves settings without claiming support when the model or registry is unavailable", async () => {
		const contextWindowTiers = vi.fn(() => {
			throw new Error("catalog unavailable");
		});
		for (const result of [
			await read({}),
			await read({ contextWindowTiers }, undefined, null),
			await read({ contextWindowTiers }),
		]) {
			expect(result).toMatchObject({ values: { extendedContext: true } });
			expect(result).not.toHaveProperty("extendedContextSupported");
		}
		expect(contextWindowTiers).toHaveBeenCalledTimes(1);
	});

	it("does not consult the registry on unrelated reads", async () => {
		const contextWindowTiers = vi.fn();
		expect(await read({ contextWindowTiers }, ["other"])).not.toHaveProperty("extendedContextSupported");
		expect(contextWindowTiers).not.toHaveBeenCalled();
	});
});
