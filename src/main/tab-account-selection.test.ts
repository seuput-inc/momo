import { describe, expect, it, vi } from "vitest";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import { createOmpAccountSwitchHandler } from "./omp-account-switch";
import { applyTabAccountSelection, applyTabBackend, currentCommittedSelectionVersion } from "./tab-account-selection";

const ANTHROPIC: IpcAgentBackendId = { kind: "direct_api", provider: "anthropic" };
const OPENAI: IpcAgentBackendId = { kind: "direct_api", provider: "open_ai" };
const win = { id: 1 } as never;

describe("tab account selection (Codex R11)", () => {
	it("P1-5: an asleep tab's conversation is read and handed to the new account", async () => {
		const snapshot = vi.fn(async () => ({
			ok: true as const,
			history: [{ role: "user", content: "asleep context" }],
		}));
		const applied: Array<Record<string, unknown>> = [];
		const sidecar = {
			accountId: "acc_a",
			backend: ANTHROPIC,
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "asleep" as const,
			needsAccount: false,
			snapshotHistoryForSwitch: snapshot,
			applyAccountSelection: (sel: Record<string, unknown>) => {
				applied.push(sel);
				return true;
			},
			waitForSwitchSettlement: async () => ({ ok: true }),
		};
		const res = await applyTabAccountSelection(
			{ win },
			{ tabId: "tab-r11-asleep", accountId: "acc_b", backend: OPENAI, modelId: "gpt-5.4", subProvider: null },
			{
				sidecarPool: {
					sidecarForTab: () => sidecar as never,
					setTabBackend: () => true,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: () => true,
				},
			},
		);
		expect(res.ok).toBe(true);
		expect(snapshot).toHaveBeenCalledOnce();
		expect(applied[0]?.initialHistory).toEqual([{ role: "user", content: "asleep context" }]);
	});

	it("P1-6: a failed switch from a model-less account rolls the pool back to that account, like the sidecar", async () => {
		const recorded: Array<Record<string, unknown>> = [];
		const applied: Array<Record<string, unknown>> = [];
		const sidecar = {
			accountId: "acc_a",
			backend: ANTHROPIC,
			model: undefined,
			subProvider: null,
			status: "ready" as const,
			needsAccount: false,
			snapshotHistoryForSwitch: async () => ({ ok: true as const, history: [] }),
			applyAccountSelection: (sel: Record<string, unknown>) => {
				applied.push(sel);
				return true;
			},
			waitForSwitchSettlement: async () => ({ ok: false, error: "boot failed" }),
		};
		const res = await applyTabAccountSelection(
			{ win },
			{ tabId: "tab-r11-modelless", accountId: "acc_b", backend: OPENAI, modelId: "gpt-5.4", subProvider: null },
			{
				sidecarPool: {
					sidecarForTab: () => sidecar as never,
					setTabBackend: () => true,
					tabInventory: () => [],
					resumeFacts: () => [],
					recordTabSelection: (_w, _t, sel) => {
						recorded.push(sel as unknown as Record<string, unknown>);
						return true;
					},
				},
			},
		);
		expect(res.ok).toBe(false);
		expect(recorded.at(-1)).toMatchObject({ rollback: true, accountId: "acc_a", backend: ANTHROPIC, modelId: null });
		expect(applied.at(-1)).toMatchObject({ accountId: "acc_a", backend: ANTHROPIC, model: null });
	});

	it("P1-7: a hosted tab with no window here rolls back to the switched sidecar's own selection", async () => {
		const handler = createOmpAccountSwitchHandler({
			resolveAccountSelection: ({ accountId }) => ({
				accountId,
				backend: OPENAI,
				modelId: "gpt-5.4",
				subProvider: null,
				provider: "open_ai",
				modelSpec: "gpt-5.4",
				env: {},
			}),
			sidecarPool: () => ({
				tabInventory: () => [],
				resumeFacts: () => [],
				tabWindows: () => [],
				sidecarForTab: () => null,
				recordTabSelection: () => true,
			}),
			isHostedTabBusy: () => false,
		});
		const applied: Array<Record<string, unknown>> = [];
		const invalidateAccount = vi.fn(() => true);
		await expect(
			handler({
				tabId: "tab-r11-hosted",
				accountId: "acc_b",
				modelId: "gpt-5.4",
				currentSelection: () => ({ accountId: "acc_a", backend: ANTHROPIC, model: "claude-sonnet-4-6" }),
				applyAccountSelection: sel => {
					applied.push(sel);
					return true;
				},
				snapshotHistoryForSwitch: async () => ({ ok: true, history: [] }),
				waitForSwitchSettlement: async () => ({ ok: false, error: "boot failed" }),
				invalidateAccount,
			}),
		).rejects.toThrow("boot failed");
		expect(invalidateAccount).not.toHaveBeenCalled();
		expect(applied.at(-1)).toMatchObject({ accountId: "acc_a", backend: ANTHROPIC, model: "claude-sonnet-4-6" });
	});

	it("P2-9: a same-backend no-op keeps nothing staged and commits no selection version", async () => {
		const staged: Array<Array<{ role: string; content: string }>> = [];
		const sidecar = {
			accountId: "acc_a",
			backend: ANTHROPIC,
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "ready" as const,
			snapshotHistoryForSwitch: async () => ({ ok: true as const, history: [{ role: "user", content: "old" }] }),
			setPendingInitialHistory: (history: Array<{ role: string; content: string }>) => staged.push(history),
			waitForSwitchSettlement: async () => ({ ok: true }),
		};
		const before = currentCommittedSelectionVersion("tab-r11-noop");
		const ok = await applyTabBackend(win, "tab-r11-noop", ANTHROPIC, {
			sidecarForTab: () => sidecar as never,
			setTabBackend: () => "unchanged",
			recordTabSelection: () => true,
		});
		expect(ok).toBe(true);
		expect(staged.at(-1)).toEqual([]);
		expect(currentCommittedSelectionVersion("tab-r11-noop")).toBe(before);
	});

	it("R12 P1-5: tab:set-backend wakes an asleep tab to read it, and refuses when that fails", async () => {
		const setTabBackend = vi.fn(() => true as const);
		const snapshot = vi.fn(async () => ({ ok: false as const, error: "Could not wake the tab" }));
		const sidecar = {
			accountId: "acc_a",
			backend: ANTHROPIC,
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "asleep" as const,
			snapshotHistoryForSwitch: snapshot,
			setPendingInitialHistory: () => {},
		};
		const ok = await applyTabBackend(win, "tab-r12-asleep", OPENAI, {
			sidecarForTab: () => sidecar as never,
			setTabBackend,
			recordTabSelection: () => true,
		});
		expect(ok).toBe(false);
		expect(snapshot).toHaveBeenCalledOnce();
		expect(setTabBackend).not.toHaveBeenCalled();
	});

	it("R12 P2-6: a pool refusal thrown after staging leaves nothing staged for the next open", async () => {
		const staged: Array<Array<{ role: string; content: string }>> = [];
		const sidecar = {
			accountId: "acc_a",
			backend: ANTHROPIC,
			model: "claude-sonnet-4-6",
			subProvider: null,
			status: "ready" as const,
			snapshotHistoryForSwitch: async () => ({ ok: true as const, history: [{ role: "user", content: "old" }] }),
			setPendingInitialHistory: (history: Array<{ role: string; content: string }>) => staged.push(history),
		};
		await expect(
			applyTabBackend(win, "tab-r12-throw", OPENAI, {
				sidecarForTab: () => sidecar as never,
				setTabBackend: () => {
					throw new Error("no_account_for_backend");
				},
				recordTabSelection: () => true,
			}),
		).rejects.toThrow("no_account_for_backend");
		expect(staged.at(-1)).toEqual([]);
	});
});
