import { afterEach, describe, expect, it, vi } from "vitest";
import type { OrchestrationConfig, OrchestrationUpdateResponse } from "../../shared/orchestration";
import { useOrchestrationStore } from "./orchestration";

type Pending = (res: OrchestrationUpdateResponse) => void;

function withCoordinator(accountId: string): OrchestrationConfig {
	return {
		...useOrchestrationStore.getState().config,
		defaultCoordinator: { accountId, modelId: "claude-sonnet-4-6" },
	};
}

function mockUpdates(): Pending[] {
	const pending: Pending[] = [];
	Reflect.set(globalThis, "window", {
		omp: {
			orchestration: {
				update: () =>
					new Promise<OrchestrationUpdateResponse>(resolve => {
						pending.push(resolve);
					}),
			},
		},
	});
	return pending;
}

describe("saveOrchestrationAction", () => {
	afterEach(() => {
		useOrchestrationStore.getState().reset();
		Reflect.deleteProperty(globalThis, "window");
	});

	it("R11 P2-10: a delayed response without a revision never reverts a newer observed B", async () => {
		const pending = mockUpdates();
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_0"), revision: 4, coreInstanceId: "core-1" });

		const saveA = useOrchestrationStore.getState().save(withCoordinator("acct_a"));
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_b"), revision: 6, coreInstanceId: "core-1" });
		pending[0]?.({ ok: true, config: withCoordinator("acct_a") } as OrchestrationUpdateResponse);
		await saveA;

		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_b");
	});

	it("R11 P2-11: a retired Core's conflict never ends or fails the save in flight", async () => {
		const pending = mockUpdates();
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_0"), revision: 4, coreInstanceId: "core-old" });

		const staleSave = useOrchestrationStore.getState().save(withCoordinator("acct_a"));
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		// Core restarts; a new save goes to the new Core.
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_0"), revision: 0, coreInstanceId: "core-new" });
		const currentSave = useOrchestrationStore.getState().save(withCoordinator("acct_b"));
		await vi.waitFor(() => expect(pending).toHaveLength(2));
		expect(useOrchestrationStore.getState().saving).toBe(true);

		pending[0]?.({
			ok: false,
			error: "revision_conflict",
			config: withCoordinator("acct_old"),
			revision: 9,
			coreInstanceId: "core-old",
		});
		await staleSave;
		expect(useOrchestrationStore.getState().saving).toBe(true);
		expect(useOrchestrationStore.getState().saveError).toBeNull();

		pending[1]?.({ ok: true, config: withCoordinator("acct_b"), revision: 1, coreInstanceId: "core-new" });
		await currentSave;
		expect(useOrchestrationStore.getState().saving).toBe(false);
		expect(useOrchestrationStore.getState().config.defaultCoordinator?.accountId).toBe("acct_b");
	});

	it("R12 P2-7: an older save's same-revision success never clears the latest save's conflict", async () => {
		const pending = mockUpdates();
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_0"), revision: 4, coreInstanceId: "core-1" });

		const saveA = useOrchestrationStore.getState().save(withCoordinator("acct_a"));
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		const saveB = useOrchestrationStore.getState().save(withCoordinator("acct_b"));
		await vi.waitFor(() => expect(pending).toHaveLength(2));
		pending[1]?.({
			ok: false,
			error: "revision_conflict",
			config: withCoordinator("acct_a"),
			revision: 5,
			coreInstanceId: "core-1",
		});
		await saveB;
		const conflict = useOrchestrationStore.getState().saveError;
		expect(conflict).toContain("changed in another window");

		pending[0]?.({ ok: true, config: withCoordinator("acct_a"), revision: 5, coreInstanceId: "core-1" });
		await saveA;
		expect(useOrchestrationStore.getState().saveError).toBe(conflict);
		expect(useOrchestrationStore.getState().saving).toBe(false);
	});

	it("R12 P2-8: a retired Core's refusal is not a failure for the caller", async () => {
		const pending = mockUpdates();
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_0"), revision: 4, coreInstanceId: "core-old" });

		const staleSave = useOrchestrationStore.getState().save(withCoordinator("acct_a"));
		await vi.waitFor(() => expect(pending).toHaveLength(1));
		useOrchestrationStore
			.getState()
			.applySnapshot({ config: withCoordinator("acct_new"), revision: 0, coreInstanceId: "core-new" });
		pending[0]?.({
			ok: false,
			error: "revision_conflict",
			config: withCoordinator("acct_old"),
			revision: 9,
			coreInstanceId: "core-old",
		});
		await expect(staleSave).resolves.toMatchObject({ ok: true, revision: 0, coreInstanceId: "core-new" });
		expect(useOrchestrationStore.getState().saveError).toBeNull();
	});
});
