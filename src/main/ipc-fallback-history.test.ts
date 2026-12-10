/**
 * R14-10: The auto-fallback switch (a provider error on a live tab) reads the tab's history through the same
 * `readHistoryForSwitch` as a direct switch, for every tab state: a 429 that left the tab in `error` must not switch
 * it to another account with no history. Runs the real handler from `ipc.ts` (`sidecarPool.onAcquire`) against stubs.
 */
import { EventEmitter } from "node:events";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { transformSync } from "esbuild";
import { describe, expect, it, vi } from "vitest";
import { ipcBackendsEqual } from "../shared/account-channels";
import { classifyFallbackTrigger } from "./accounts-bridge";
import * as selection from "./tab-account-selection";

function loadFallbackHandler(inputs: Record<string, unknown>): void {
	const source = readFileSync(join(__dirname, "ipc.ts"), "utf8");
	const start = source.indexOf("sidecarPool.onAcquire =");
	const end = source.indexOf("// Sessions of this computer that share");
	expect(start).toBeGreaterThan(0);
	expect(end).toBeGreaterThan(start);
	const { code } = transformSync(source.slice(start, end), { loader: "ts" });
	new Function(...Object.keys(inputs), code)(...Object.values(inputs));
}

describe("auto-fallback history read", () => {
	it.each([
		{ code: "unavailable", message: "503 unavailable", historyOk: false, decision: "stay", snapshots: 1, swaps: 0 },
		{ code: "429", message: "retry-after-ms=10000", historyOk: true, decision: "stay", snapshots: 0, swaps: 0 },
		{
			code: "usage_limit_reached",
			message: "Account usage limit reached",
			historyOk: true,
			decision: "switch",
			snapshots: 1,
			swaps: 1,
		},
		{
			code: "usage_limit_reached",
			message: "Account usage limit reached",
			historyOk: true,
			decision: "stop",
			snapshots: 0,
			swaps: 0,
		},
	])("settles $code with decision $decision", async scenario => {
		let snapshots = 0;
		const replacements: unknown[] = [];
		const sidecar = Object.assign(new EventEmitter(), {
			accountId: "acc_a",
			backend: { kind: "provider_cli", provider: "codex" },
			status: "ready",
			model: "test",
			sessionPath: "A.jsonl",
			snapshotHistoryForSwitch: async () => {
				snapshots++;
				if (scenario.historyOk)
					return { ok: true as const, history: [{ role: "user", content: "prior question" }] };
				return { ok: false as const, error: "Cannot read existing conversation" };
			},
			applyAccountSelection: (selectionArg: unknown) => {
				replacements.push(selectionArg);
				return true;
			},
		});
		const sidecarPool: { onAcquire: ((tab: string, sidecar: unknown) => void) | null } & Record<string, unknown> = {
			tabWindows: () => [],
			tabInventory: () => [],
			onAcquire: null,
		};
		const attach = { attachSidecar() {} };
		const quotaNotice = vi.fn();
		const target = {
			accountId: "acc_b",
			backend: { kind: "omp" },
			modelId: "gpt-test",
			subProvider: "openai-codex",
			modelSpec: "openai-codex/gpt-test",
			env: {},
		};
		const resolveAccountSelection = vi.fn(() => target);
		loadFallbackHandler({
			core: () => ({}),
			mainT: (_key: string, _lang: unknown, args: { label: string }) => args.label,
			quotaNotice,
			stopAtLimit: () => "next reset",
			sidecarPool,
			autopilot: attach,
			desktopSlot: attach,
			deps: {
				accountsBridge: {
					quotaDecision: async () => ({
						action: scenario.decision,
						accountId: "acc_b",
						displayIdentity: "Next",
						modelId: target.modelId,
						subProvider: target.subProvider,
					}),
					resolveAccountSelection,
					selectNextFallback: () => ({
						accountId: "acc_b",
						backend: { kind: "direct_api", provider: "anthropic" },
						modelId: "test",
						modelSpec: "test",
						env: {},
					}),
				},
			},
			ipcBackendsEqual,
			classifyFallbackTrigger,
			writeRuntimeLog: () => {},
			runTabSelectionSerialized: selection.runTabSelectionSerialized,
			currentCommittedSelectionVersion: selection.currentCommittedSelectionVersion,
			bumpCommittedSelectionVersion: selection.bumpCommittedSelectionVersion,
			readHistoryForSwitch: selection.readHistoryForSwitch,
		});
		sidecarPool.onAcquire?.("tab-r14-fallback", sidecar);
		let release: () => void = () => {};
		const blocker = selection.runTabSelectionSerialized(
			"tab-r14-fallback",
			() => new Promise<void>(resolve => (release = resolve)),
		);
		await new Promise(resolve => setTimeout(resolve, 1));
		const frame = { error: { code: scenario.code, message: scenario.message }, sessionSettled: true, id: "prompt1" };
		sidecar.emit("promptResult", frame);
		sidecar.emit("promptResult", frame);
		sidecar.status = "error";
		release();
		await blocker;
		await selection.runTabSelectionSerialized("tab-r14-fallback", () => {});
		expect(snapshots).toBe(scenario.snapshots);
		expect(replacements).toHaveLength(scenario.swaps);
		if (scenario.swaps) {
			expect(resolveAccountSelection).toHaveBeenCalledWith({
				accountId: "acc_b",
				modelId: "gpt-test",
				subProvider: "openai-codex",
			});
			expect(replacements[0]).toMatchObject({
				accountId: "acc_b",
				preserveSession: false,
				initialHistory: [{ role: "user", content: "prior question" }],
			});
			expect(quotaNotice).toHaveBeenCalledExactlyOnceWith(sidecar, "Next");
		}
		if (scenario.decision === "stop") expect(quotaNotice).toHaveBeenCalledExactlyOnceWith(sidecar, "next reset");
	});

	it.each([
		{
			name: "claude_code",
			backend: { kind: "provider_cli", provider: "claude_code" },
			model: "claude-sonnet-4-6",
			subProvider: null,
			error: {
				code: "account_quota_exhausted",
				message: "Account usage limit reached",
				resetsAtMs: Date.now() + 60_000,
			},
			expectedFirstCmd: "retry",
		},
		{
			name: "codex",
			backend: { kind: "provider_cli", provider: "codex" },
			model: "gpt-6.2-sol",
			subProvider: null,
			error: { code: "usageLimitExceeded", message: "You've hit your usage limit" },
			expectedFirstCmd: "retry",
		},
		{
			name: "antigravity",
			backend: { kind: "provider_cli", provider: "antigravity" },
			model: "gemini-4-neon",
			subProvider: null,
			error: { code: "account_quota_exhausted", message: "RESOURCE_EXHAUSTED: Quota exceeded" },
			expectedFirstCmd: "retry",
		},
		{
			name: "direct_api",
			backend: { kind: "direct_api", provider: "anthropic" },
			model: "claude-sonnet-4-6",
			subProvider: null,
			error: { code: "rate_limit_error", message: "HTTP 429 retry-after-ms=10000" },
			expectedFirstCmd: "retry",
		},
		{
			name: "omp (missing subProvider inferred from model)",
			backend: { kind: "omp" },
			model: "anthropic/claude-sonnet-4-6",
			subProvider: null,
			error: { code: "usage_limit_reached", message: "Account usage limit reached" },
			expectedFirstCmd: "prompt",
		},
	])("auto-resumes interrupted turn after mid-turn quota switch on $name", async scenario => {
		const tabId = `tab-resume-${scenario.name}`;
		const commands: Array<{ type: string; message?: string }> = [];
		const quotaCalls: Array<{ accountId: string; provider?: string | null; options?: Record<string, unknown> }> = [];
		const sidecar = Object.assign(new EventEmitter(), {
			accountId: "acc_a",
			backend: scenario.backend,
			status: "ready",
			model: scenario.model,
			subProvider: scenario.subProvider as string | null,
			sessionPath: "A.jsonl",
			rpcClient: {
				command: vi.fn(async (cmd: { type: string; message?: string }) => {
					commands.push(cmd);
					if (cmd.type === "retry") return { success: true, data: { retried: true } };
					return { success: true };
				}),
			},
			snapshotHistoryForSwitch: async () => ({
				ok: true as const,
				history: [{ role: "user", content: "Fix the bug in app.ts" }],
			}),
			applyAccountSelection: vi.fn((sel: { accountId: string; subProvider?: string | null }) => {
				sidecar.accountId = sel.accountId;
				sidecar.subProvider = sel.subProvider ?? null;
				return true;
			}),
			waitForSwitchSettlement: vi.fn(async () => ({ ok: true })),
		});
		const sidecarPool = {
			tabWindows: () => [],
			tabInventory: () => [],
			noteTouched: vi.fn(),
			onAcquire: null as ((tab: string, sidecar: unknown) => void) | null,
		};
		const attach = { attachSidecar() {}, runRootOf: () => undefined };
		const quotaNotice = vi.fn();
		loadFallbackHandler({
			core: () => ({}),
			mainT: (_key: string, _lang: unknown, args: { label: string }) => args.label,
			quotaNotice,
			stopAtLimit: () => "stopped",
			sidecarPool,
			autopilot: attach,
			desktopSlot: attach,
			deps: {
				accountsBridge: {
					hasEnabledBackend: () => false,
					quotaDecision: async (
						_core: unknown,
						accountId: string,
						provider: string | null | undefined,
						_error: unknown,
						options?: Record<string, unknown>,
					) => {
						quotaCalls.push({ accountId, provider, options });
						return { action: "switch", accountId: "acc_b", displayIdentity: "Account B" };
					},
					resolveAccountSelection: (ref: {
						accountId: string;
						modelId?: string;
						subProvider?: string | null;
					}) => ({
						accountId: ref.accountId,
						backend: scenario.backend,
						modelId: ref.modelId ?? scenario.model,
						modelSpec: ref.modelId ?? scenario.model,
						subProvider: ref.subProvider ?? null,
						env: {},
					}),
					selectNextFallback: () => undefined,
				},
			},
			ipcBackendsEqual,
			classifyFallbackTrigger,
			writeRuntimeLog: () => {},
			runTabSelectionSerialized: selection.runTabSelectionSerialized,
			currentCommittedSelectionVersion: selection.currentCommittedSelectionVersion,
			bumpCommittedSelectionVersion: selection.bumpCommittedSelectionVersion,
			readHistoryForSwitch: selection.readHistoryForSwitch,
		});
		sidecarPool.onAcquire?.(tabId, sidecar);
		sidecar.emit("events", [
			{ type: "turn_start" },
			{ type: "notice", level: "error", ...scenario.error },
			{ type: "agent_end", messages: [] },
		]);
		await new Promise(resolve => setTimeout(resolve, 20));
		expect(sidecar.accountId).toBe("acc_b");
		expect(sidecar.waitForSwitchSettlement).toHaveBeenCalledTimes(1);
		expect(sidecarPool.noteTouched).toHaveBeenCalledWith(tabId);
		expect(commands).toHaveLength(1);
		expect(commands[0]?.type).toBe(scenario.expectedFirstCmd);
		if (scenario.backend.kind === "omp") {
			expect(quotaCalls[0]?.provider).toBe("anthropic");
			expect(commands[0]?.message).toContain("[momo-retry-turn]");
		}
		expect(quotaCalls[0]?.options).toMatchObject({
			model: scenario.model,
			phase: "error",
			excludeAccountIds: ["acc_a"],
		});
	});

	it("prevents infinite loop and ping-pong across multi-hop failover when every account hits limit", async () => {
		const tabId = "tab-anti-loop";
		const switches: string[] = [];
		const resumes: string[] = [];
		const sidecar = Object.assign(new EventEmitter(), {
			accountId: "acc_a",
			backend: { kind: "provider_cli", provider: "claude_code" },
			status: "ready",
			model: "claude-sonnet-4-6",
			subProvider: null as string | null,
			rpcClient: {
				command: vi.fn(async () => {
					resumes.push(sidecar.accountId);
					// Every switched account immediately hits quota limit on the resumed turn!
					queueMicrotask(() => {
						sidecar.emit("events", [
							{
								type: "notice",
								level: "error",
								code: "account_quota_exhausted",
								message: "Account usage limit reached",
							},
							{ type: "agent_end", messages: [] },
						]);
					});
					return { success: true, data: { retried: true } };
				}),
			},
			snapshotHistoryForSwitch: async () => ({
				ok: true as const,
				history: [{ role: "user", content: "Do work" }],
			}),
			applyAccountSelection: vi.fn((sel: { accountId: string }) => {
				switches.push(sel.accountId);
				sidecar.accountId = sel.accountId;
				return true;
			}),
			waitForSwitchSettlement: vi.fn(async () => ({ ok: true })),
		});
		const sidecarPool = {
			tabWindows: () => [],
			tabInventory: () => [],
			noteTouched: vi.fn(),
			onAcquire: null as ((tab: string, sidecar: unknown) => void) | null,
		};
		const attach = { attachSidecar() {}, runRootOf: () => undefined };
		const quotaNotice = vi.fn();
		const seenExcludes: string[][] = [];
		loadFallbackHandler({
			core: () => ({}),
			mainT: (_key: string, _lang: unknown, args: { label: string }) => args.label,
			quotaNotice,
			stopAtLimit: () => "all-exhausted-stop",
			sidecarPool,
			autopilot: attach,
			desktopSlot: attach,
			deps: {
				accountsBridge: {
					hasEnabledBackend: () => false,
					// Even if a buggy decision tried to ping-pong back to acc_a after acc_b -> acc_c, the guard must stop!
					quotaDecision: async (
						_core: unknown,
						accountId: string,
						_provider: unknown,
						_error: unknown,
						options?: { excludeAccountIds?: string[] },
					) => {
						seenExcludes.push([...(options?.excludeAccountIds ?? [])]);
						if (accountId === "acc_a") return { action: "switch", accountId: "acc_b", displayIdentity: "B" };
						if (accountId === "acc_b") return { action: "switch", accountId: "acc_c", displayIdentity: "C" };
						return { action: "switch", accountId: "acc_a", displayIdentity: "A" };
					},
					resolveAccountSelection: (ref: { accountId: string }) => ({
						accountId: ref.accountId,
						backend: sidecar.backend,
						modelId: "claude-sonnet-4-6",
						modelSpec: "claude-sonnet-4-6",
						subProvider: null,
						env: {},
					}),
					selectNextFallback: () => undefined,
				},
			},
			ipcBackendsEqual,
			classifyFallbackTrigger,
			writeRuntimeLog: () => {},
			runTabSelectionSerialized: selection.runTabSelectionSerialized,
			currentCommittedSelectionVersion: selection.currentCommittedSelectionVersion,
			bumpCommittedSelectionVersion: selection.bumpCommittedSelectionVersion,
			readHistoryForSwitch: selection.readHistoryForSwitch,
		});
		sidecarPool.onAcquire?.(tabId, sidecar);
		sidecar.emit("events", [
			{ type: "turn_start" },
			{ type: "notice", level: "error", code: "account_quota_exhausted", message: "Account usage limit reached" },
			{ type: "agent_end", messages: [] },
		]);
		await new Promise(resolve => setTimeout(resolve, 60));
		expect(switches).toEqual(["acc_b", "acc_c"]);
		expect(resumes).toEqual(["acc_b", "acc_c"]);
		expect(seenExcludes).toEqual([["acc_a"], ["acc_a", "acc_b"], ["acc_a", "acc_b", "acc_c"]]);
		expect(quotaNotice).toHaveBeenCalledWith(sidecar, "all-exhausted-stop");
	});
});
