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

function loadFallbackHandler(options: Record<string, unknown>): void {
	const attach = { attachSidecar() {}, runRootOf: () => undefined };
	const inputs = {
		core: () => ({}),
		mainT: (_key: string, _lang: unknown, args: { label: string }) => args.label,
		autopilot: attach,
		desktopSlot: attach,
		ipcBackendsEqual,
		classifyFallbackTrigger,
		writeRuntimeLog: () => {},
		runTabSelectionSerialized: selection.runTabSelectionSerialized,
		currentCommittedSelectionVersion: selection.currentCommittedSelectionVersion,
		bumpCommittedSelectionVersion: selection.bumpCommittedSelectionVersion,
		readHistoryForSwitch: selection.readHistoryForSwitch,
		...options,
	};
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
			quotaNotice,
			stopAtLimit: () => "next reset",
			sidecarPool,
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
		});
		sidecarPool.onAcquire?.("tab-r14-fallback", sidecar);
		const gate = Promise.withResolvers<void>();
		const blocker = selection.runTabSelectionSerialized("tab-r14-fallback", () => gate.promise);
		const frame = { error: { code: scenario.code, message: scenario.message }, sessionSettled: true, id: "prompt1" };
		sidecar.emit("promptResult", frame);
		sidecar.emit("promptResult", frame);
		sidecar.status = "error";
		gate.resolve();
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
			name: "codex credit rejection",
			backend: { kind: "provider_cli", provider: "codex" },
			model: "gpt-6.3-astra",
			subProvider: null,
			error: { code: "turn_failed", message: "Your workspace is out of credits. Add credits to continue." },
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
		const submitted = Promise.withResolvers<void>();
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
					submitted.resolve();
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
		const quotaNotice = vi.fn();
		loadFallbackHandler({
			quotaNotice,
			stopAtLimit: () => "stopped",
			sidecarPool,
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
		});
		sidecarPool.onAcquire?.(tabId, sidecar);
		sidecar.emit("events", [
			{ type: "turn_start" },
			{ type: "notice", level: "error", ...scenario.error },
			{ type: "agent_end", messages: [] },
		]);
		await submitted.promise;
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

	it("keeps all four workers pending through a shared credit failure, retries once and stops when exhausted", async () => {
		const reason = "Your workspace is out of credits. Add credits to continue.";
		const model = "openai-codex/gpt-6.3-astra";
		const backend = { kind: "omp" };
		const preparing = new Map<string, Promise<void>>();
		const sidecarPool = {
			tabWindows: () => [],
			tabInventory: () => [],
			onAcquire: null as ((tab: string, sidecar: unknown) => void) | null,
			beginPendingStart: (tab: string) => {
				const ended = Promise.withResolvers<void>();
				preparing.set(tab, ended.promise);
				return {
					cancel: () => {
						preparing.delete(tab);
						ended.resolve();
					},
				};
			},
		};
		const quotaNotice = vi.fn();
		const quotaDecision = vi.fn(
			async (_core: unknown, accountId: string, _provider: unknown, _error: unknown, _options: unknown) =>
				accountId === "empty"
					? { action: "switch", accountId: "next", displayIdentity: "Next" }
					: { action: "stop" },
		);
		loadFallbackHandler({
			quotaNotice,
			stopAtLimit: () => "all exhausted",
			sidecarPool,
			deps: {
				accountsBridge: {
					hasEnabledBackend: () => false,
					quotaDecision,
					resolveAccountSelection: ({ accountId }: { accountId: string }) => ({
						accountId,
						backend,
						modelId: "gpt-6.3-astra",
						modelSpec: model,
						subProvider: "openai-codex",
						env: {},
					}),
				},
			},
		});
		const ready = Promise.withResolvers<void>();
		const final = { role: "assistant", stopReason: "error", errorMessage: reason };
		const failure = { type: "agent_end", messages: [final] };
		const workers = Array.from({ length: 4 }, (_, i) => {
			const tab = `credit-worker-${i}`;
			const switching = Promise.withResolvers<void>();
			const history = [{ role: "user", content: `worker task ${i}` }];
			const sidecar = Object.assign(new EventEmitter(), {
				accountId: "empty",
				backend,
				status: "ready",
				model,
				snapshotHistoryForSwitch: async () => ({ ok: true, history }),
				applyAccountSelection: vi.fn((sel: { accountId: string }) => {
					sidecar.accountId = sel.accountId;
					return true;
				}),
				waitForSwitchSettlement: vi.fn(async () => {
					switching.resolve();
					await ready.promise;
					return { ok: true };
				}),
				rpcClient: { command: vi.fn(async () => ({ success: true })) },
			});
			sidecarPool.onAcquire?.(tab, sidecar);
			sidecar.emit("events", [
				{ type: "agent_start" },
				{ type: "notice", level: "error", message: reason },
				{ type: "agent_end", messages: [{ role: "assistant", stopReason: i % 2 ? "aborted" : "stop" }] },
			]);
			expect(preparing.has(tab)).toBe(false);
			sidecar.emit("events", [{ type: "agent_start" }]);
			if (i === 0) {
				sidecar.emit("promptResult", {
					id: tab,
					sessionSettled: false,
					message: " ",
					error: { code: "insufficient_quota", message: reason },
				});
				sidecar.emit("sessionSettled");
			} else if (i === 1) {
				sidecar.emit("events", [
					{
						type: "notice",
						level: "error",
						code: "insufficient_quota",
						message: reason,
						resetsAtMs: 1800000000000,
					},
					{ type: "message_end", message: final },
					{ type: "notice", level: "error", message: "" },
					{ type: "turn_end", message: final },
					failure,
				]);
			} else if (i === 2) {
				sidecar.emit("events", [
					{ type: "auto_retry_start", errorMessage: reason },
					{ type: "agent_end", messages: [], isTerminal: false },
					{ type: "auto_retry_end", success: false, finalError: " " },
				]);
			} else {
				sidecar.emit("events", [failure]);
			}
			return { sidecar, history, tab, switching };
		});
		await Promise.all(workers.map(worker => worker.switching.promise));
		expect(new Set(preparing.keys())).toEqual(new Set(workers.map(worker => worker.tab)));
		expect(quotaDecision).toHaveBeenCalledTimes(4);
		for (const [, source, provider, error, options] of quotaDecision.mock.calls) {
			expect(source).toBe("empty");
			expect(provider).toBe("openai-codex");
			expect(error).toMatchObject({ message: reason });
			expect(options).toMatchObject({ phase: "error", model, excludeAccountIds: ["empty"] });
		}
		expect(quotaDecision.mock.calls.map(call => call[3])).toContainEqual(
			expect.objectContaining({ code: "insufficient_quota", resetsAtMs: 1800000000000 }),
		);
		ready.resolve();
		await Promise.all(preparing.values());
		expect(preparing.size).toBe(0);
		for (const { sidecar, history } of workers) {
			expect(sidecar.applyAccountSelection).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ accountId: "next", initialHistory: history }),
			);
			expect(sidecar.rpcClient.command).toHaveBeenCalledExactlyOnceWith({
				type: "prompt",
				message: expect.stringContaining("[momo-retry-turn]"),
			});
			sidecar.emit("events", [{ type: "agent_start" }, failure]);
		}
		await Promise.all(preparing.values());
		expect(preparing.size).toBe(0);
		expect(quotaDecision).toHaveBeenCalledTimes(8);
		for (const { sidecar } of workers) {
			expect(quotaNotice).toHaveBeenCalledWith(sidecar, "all exhausted");
			expect(sidecar.rpcClient.command).toHaveBeenCalledTimes(1);
		}
	});

	it.each([3, 10])("visits all %i exhausted accounts exactly once even if the decision cycles", async size => {
		const tabId = `tab-anti-loop-${size}`;
		const accounts = Array.from({ length: size }, (_, i) => `acc_${String.fromCharCode(97 + i)}`);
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
		const stopped = Promise.withResolvers<void>();
		const quotaNotice = vi.fn((_sidecar: unknown, text: string) => {
			if (text === "all-exhausted-stop") stopped.resolve();
		});
		const seenExcludes: string[][] = [];
		loadFallbackHandler({
			quotaNotice,
			stopAtLimit: () => "all-exhausted-stop",
			sidecarPool,
			deps: {
				accountsBridge: {
					hasEnabledBackend: () => false,
					// A stale decision can select the first account again. Stop on that first repeat.
					quotaDecision: async (
						_core: unknown,
						accountId: string,
						_provider: unknown,
						_error: unknown,
						options?: { excludeAccountIds?: string[] },
					) => {
						seenExcludes.push([...(options?.excludeAccountIds ?? [])]);
						const next = accounts[(accounts.indexOf(accountId) + 1) % size];
						return { action: "switch", accountId: next, displayIdentity: next };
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
		});
		sidecarPool.onAcquire?.(tabId, sidecar);
		sidecar.emit("events", [
			{ type: "turn_start" },
			{ type: "notice", level: "error", code: "account_quota_exhausted", message: "Account usage limit reached" },
			{ type: "agent_end", messages: [] },
		]);
		await stopped.promise;
		expect(quotaNotice).toHaveBeenCalledWith(sidecar, "all-exhausted-stop");
		expect(switches).toEqual(accounts.slice(1));
		expect(resumes).toEqual(accounts.slice(1));
		expect(seenExcludes).toEqual(accounts.map((_, i) => accounts.slice(0, i + 1)));
	});
});
