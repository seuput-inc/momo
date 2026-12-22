import { afterEach, expect, it, vi } from "vitest";
import { methods } from "../../resources/gui-bridge/settings";
import type { BridgeEnv, BridgeMethods } from "../../resources/gui-bridge/types";

vi.mock("../../resources/gui-bridge/health", () => ({
	guard: (_features: unknown, guarded: BridgeMethods) => guarded,
}));
vi.mock("../../resources/gui-bridge/claude-key-catalog", () => ({
	discoverClaudeKeys: async () => undefined,
	keyDiscoveryStates: () => [],
	keyOffer: () => undefined,
}));
vi.mock("../../resources/gui-bridge/codex-picker", () => ({
	pickerAccounts: async () => [],
	refreshForeignCatalog: async () => {},
	wireModel: (row: unknown) => row,
}));
vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/config/registry", () => ({ lookup: () => undefined }));
vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/config/model-roles", () => ({ roleCandidatePool: () => [] }));
vi.mock("../../resources/gui-bridge/omp/pi-utils", () => ({ getAgentDir: () => ".", MAIN_CONFIG_FILENAMES: [] }));

afterEach(() => {
	vi.useRealTimers();
});

function read(refresh: Promise<void>, forceRefresh: boolean) {
	let id = "cached";
	const session = {
		getAvailableModels: () => [{ id, provider: "example" }],
		modelRegistry: {
			authStorage: { credentials: { generation: 1, reload: async () => {} } },
			isBackgroundRefreshPending: () => false,
			refreshInBackground: () => {},
			awaitBackgroundRefresh: () =>
				refresh.then(() => {
					id = "new";
				}),
		},
	};
	return methods.models_catalog({ forceRefresh }, { session: () => session } as unknown as BridgeEnv);
}

it("waits beyond the initial snapshot for an explicit session catalog refresh", async () => {
	vi.useFakeTimers();
	const refresh = Promise.withResolvers<void>();
	const pending = read(refresh.promise, true);
	await vi.advanceTimersByTimeAsync(5_000);
	refresh.resolve();
	await expect(pending).resolves.toMatchObject({ refreshPending: false, models: [{ id: "new" }] });
});

it("reports a failed explicit refresh instead of saving the cached snapshot", async () => {
	const refresh = Promise.withResolvers<void>();
	const pending = read(refresh.promise, true);
	refresh.reject(new Error("offline"));
	await expect(pending).rejects.toThrow("offline");
});

it.each([
	[false, 4_000],
	[true, 20_000],
] as const)("bounds discovery with forceRefresh=%s", async (force, ms) => {
	vi.useFakeTimers();
	const pending = read(new Promise<void>(() => {}), force);
	await vi.advanceTimersByTimeAsync(ms);
	await expect(pending).resolves.toMatchObject({ refreshPending: true, models: [{ id: "cached" }] });
});
