/**
 * Wiring tests for multi-backend SidecarManager (P0-1 & P0-2):
 * - Non-OMP `backend` and `resumeHandle` reach Rust `sidecar.open`.
 * - `switchBackend()` disposes the old lane and opens a fresh `sidecar.open` with the new backend.
 * - Non-OMP `sidecar.spawned` (`executionHost: "agent"`) + translated transcript frames deliver
 *   live assistant text and turn completion to `"events"` subscribers.
 */
import { mkdtemp, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ipcErrorCode } from "../shared/ipc-error-codes";
import type { IpcAgentBackendId } from "../shared/ipc-types";
import type { AgentSessionEvent, RpcCommand, RpcResponse } from "../shared/rpc-types";
import { type CoreCallOptions, CoreError, type CoreProcess } from "./core/process";
import { gitSync, initRepo, pathExists, stockShapedWorktree } from "./local/git/test-repos";
import { nativeBinPath } from "./native-bin";

type CoreListener = (data: unknown, bin: Uint8Array | null, generation: number) => void;

const coreState = vi.hoisted(() => {
	const listeners = new Map<string, Set<CoreListener>>();
	const calls: Array<{ method: string; params: Record<string, unknown> }> = [];
	const openResolvers: Array<() => void> = [];
	/** What a core method answers instead of `{}` (by method name). */
	const answers = new Map<string, unknown>();
	/** A real momo-core for tests that exercise its services. */
	const real: { core: CoreProcess | null } = { core: null };
	const mockCore = {
		generation: 1,
		stops: 0,
		hubEndpoint: () => {
			if (!real.core) throw new Error("This test needs a running core for the hub");
			return real.core.hubEndpoint();
		},
		hubEndpointGeneration: () => real.core?.hubEndpointGeneration() ?? 0,
		/** Like `CoreProcess.on`: answers with the unsubscribe a `CorePort` calls when it closes. */
		on(event: string, listener: CoreListener): () => void {
			let set = listeners.get(event);
			if (!set) {
				set = new Set();
				listeners.set(event, set);
			}
			set.add(listener);
			const added = set;
			return () => {
				added.delete(listener);
			};
		},
		call: vi.fn((method: string, params: Record<string, unknown>, options?: CoreCallOptions) => {
			calls.push({ method, params });
			if (real.core && !method.startsWith("sidecar.") && !method.startsWith("accounts."))
				return real.core.call(method, params, options);
			if (method === "sidecar.open" || method === "sidecar.openBot") {
				return new Promise<void>(resolve => {
					openResolvers.push(resolve);
				});
			}
			return Promise.resolve({ result: answers.has(method) ? answers.get(method) : {} });
		}),
		push: vi.fn((_method: string, _params?: Record<string, unknown>, _bin?: Uint8Array) => {}),
		/** `CoreProcess.envSinceStart`, which a git runner main builds (`local/git/exec.ts` `ownEnv`) reads. */
		envSinceStart: (): Record<string, string> => real.core?.envSinceStart() ?? {},
		emit(event: string, data: unknown, bin: Uint8Array | null = null, generation = 1) {
			for (const listener of listeners.get(event) ?? []) {
				listener(data, bin, generation);
			}
		},
		reset() {
			calls.length = 0;
			openResolvers.length = 0;
			answers.clear();
			mockCore.call.mockClear();
			mockCore.push.mockClear();
		},
	};
	return { mockCore, calls, openResolvers, answers, real };
});

vi.mock("./core/process", () => ({
	CoreError: class CoreError extends Error {
		constructor(
			public readonly code: string,
			message: string,
		) {
			super(message);
		}
	},
	core: () => coreState.mockCore,
}));

/** The stock helper's folder reads (`stock-helper/folder.ts`): each answers with what it was asked, or `refuse`. */
const stockState = vi.hoisted(() => {
	const calls: Array<{ method: string; params: Record<string, unknown> }> = [];
	const state = {
		calls,
		refuse: null as Error | null,
		request: async (method: string, params: Record<string, unknown> = {}) => {
			calls.push({ method, params });
			if (state.refuse) throw state.refuse;
			return { method, params };
		},
	};
	return state;
});
const stockHelper = vi.hoisted(() => ({
	request: vi.fn((method: string, params?: Record<string, unknown>) => stockState.request(method, params)),
}));

vi.mock("./stock-helper", async importOriginal => ({
	...(await importOriginal<typeof import("./stock-helper")>()),
	stockHelperRequest: stockHelper.request,
}));

/** The core's tombstones (a hub instance): a paired device's tab here opens no deleted session. */
vi.mock("./deleted-sessions", async importOriginal => ({
	...(await importOriginal<typeof import("./deleted-sessions")>()),
	deletedSessions: () => ({
		has: () => false,
		which: (paths: readonly string[]) => paths.map(() => false),
		at: () => undefined,
	}),
}));

const { SidecarManager } = await import("./sidecar");
const { resolveEffectiveBackend } = await import("./sidecar-factory");
const { awaitInitialBackendDetection, followSetupState, ompAvailability, resetOmpAvailability } = await import(
	"./omp-availability"
);
const { CoreProcess: RealCoreProcess } = await vi.importActual<typeof import("./core/process")>("./core/process");

const CODEX_BACKEND: IpcAgentBackendId = { kind: "provider_cli", provider: "codex" };
const DIRECT_ANTHROPIC: IpcAgentBackendId = { kind: "direct_api", provider: "anthropic" };

describe("SidecarManager multi-backend wiring", () => {
	afterEach(() => {
		coreState.mockCore.reset();
	});

	it("submits a prepared turn to its pool ticket and waits for its numbered answer", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = coreState.calls.find(c => c.method === "sidecar.open")!.params.tab;
		coreState.mockCore.emit("sidecar.spawned", { tab, cmd: 2, spawnId: 1, wrapped: false, executionHost: "agent" });
		try {
			const client = sidecar.rpcClient!;
			const command = { type: "steer", id: "gui-m-19", message: "continue" } as const;
			const ticket = { pool: 7, win: 3, tab: "pooled-tab", token: 11 };
			const pending = sidecar.submitPoolTurn(client, command, 3123, ticket, 1);
			const submitted = coreState.calls.find(c => c.method === "pool.submitTurn")!.params;
			expect(submitted).toMatchObject({ tab, turn: ticket, command, timeoutMs: 3123 });
			const response = { type: "response", command: "steer", id: command.id, success: true };
			coreState.mockCore.emit(
				"sidecar.answer",
				{ tab, cmd: 2, seq: submitted.seq },
				Buffer.from(JSON.stringify(response)),
			);
			await expect(pending).resolves.toMatchObject(response);
			await expect(sidecar.submitPoolTurn(client, command, 3123, ticket, 2)).resolves.toMatchObject({
				success: false,
				code: "sidecar_not_connected",
			});
			expect(coreState.calls.filter(c => c.method === "pool.submitTurn")).toHaveLength(1);
		} finally {
			sidecar.dispose();
		}
	});

	it("returns native turn refusals over RPC and preserves a lost connection as a transport error", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = coreState.calls.find(c => c.method === "sidecar.open")!.params.tab;
		coreState.mockCore.emit("sidecar.spawned", { tab, cmd: 2, spawnId: 1, wrapped: false, executionHost: "agent" });
		try {
			for (const type of ["prompt", "steer", "follow_up"] as const) {
				coreState.mockCore.call.mockRejectedValueOnce(
					new CoreError("unsupported_capability", "Invalid attachment"),
				);
				await expect(sidecar.rpcClient!.stock({ type, message: "look" })).resolves.toMatchObject({
					success: false,
					code: "unsupported_capability",
				});
			}
			coreState.mockCore.call.mockRejectedValueOnce(new CoreError("unsupported_capability", "Cannot compact"));
			await expect(sidecar.rpcClient!.command({ type: "compact" })).resolves.toMatchObject({
				success: false,
				code: "unsupported_capability",
				error: "Cannot compact",
			});
			coreState.mockCore.call.mockRejectedValueOnce(new CoreError("core_exited", "lost reply"));
			await expect(sidecar.rpcClient!.stock({ type: "prompt", message: "look" })).rejects.toThrow("lost reply");
		} finally {
			sidecar.dispose();
		}
	});

	it("reopens a fresh quota switch with the target runtime's launch settings exactly once", () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "fixture" }),
			cwd: "/repo",
			fresh: true,
			backend: { kind: "omp" },
			accountId: "profile",
			subProvider: "openai-codex",
			model: "gpt-test",
			prefsFile: "/fixture/prefs.json",
		});
		try {
			sidecar.start();
			const original = coreState.calls.find(c => c.method === "sidecar.open")!.params;
			expect(original.spawnRotation).toBe("reopen_on_backend_change");
			coreState.mockCore.emit("sidecar.agentBackend", {
				tab: original.tab,
				cmd: 2,
				backend: CODEX_BACKEND,
				accountId: "cli",
				model: "gpt-test",
				subProvider: null,
				reopenForRotation: true,
			});
			const opens = coreState.calls.filter(c => c.method === "sidecar.open");
			expect(opens).toHaveLength(2);
			expect(opens[1].params).toMatchObject({
				backend: CODEX_BACKEND,
				accountId: "cli",
				model: "gpt-test",
				prefsFile: "/fixture/prefs.json",
				spawnRotation: "already_selected",
			});
			expect(opens[1].params.tab).not.toBe(original.tab);
			expect(opens[1].params.subProvider).toBeUndefined();
		} finally {
			sidecar.dispose();
		}
	});

	it("passes non-OMP backend and resumeHandle to Rust sidecar.open and reopens on switchBackend", () => {
		const resumeHandle = { backend: CODEX_BACKEND, nativeId: "thread-99", cwd: "/repo" };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			backend: CODEX_BACKEND,
			resumeHandle,
		});

		sidecar.start();

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		expect(openCall).toBeDefined();
		expect(openCall?.params.backend).toEqual(CODEX_BACKEND);
		expect(openCall?.params.resumeHandle).toEqual(resumeHandle);
		expect(sidecar.backend).toEqual(CODEX_BACKEND);

		const firstTab = openCall?.params.tab as string;
		// The lane the backend registers its CLI children under: the resource read finds them by it.
		expect(sidecar.laneTab).toBe(firstTab);
		coreState.mockCore.emit("sidecar.speed", { tab: firstTab, cmd: openCall?.params.seq, speed: "fast" });

		// Switching backend disposes the old lane and opens a fresh lane with the new backend.
		sidecar.switchBackend(DIRECT_ANTHROPIC);

		const disposeCall = coreState.calls.find(c => c.method === "sidecar.dispose" && c.params.tab === firstTab);
		expect(disposeCall).toBeDefined();

		const opens = coreState.calls.filter(c => c.method === "sidecar.open");
		expect(opens.length).toBe(2);
		expect(opens[1]?.params.tab).not.toBe(firstTab);
		expect(sidecar.laneTab).toBe(opens[1]?.params.tab);
		expect(opens[1]?.params.backend).toEqual(DIRECT_ANTHROPIC);
		expect(opens[1]?.params.resumeHandle).toBeUndefined();
		expect(opens[1]?.params.speed).toBe("fast");
		expect(sidecar.backend).toEqual(DIRECT_ANTHROPIC);

		sidecar.dispose();
	});

	it("hands a restored tab's kept name and its source to the lane of another backend, never to an omp", () => {
		const sessionTitle = { text: "CSV 내보내기 필터", source: "user" };
		for (const backend of [DIRECT_ANTHROPIC, { kind: "omp" } as const]) {
			coreState.mockCore.reset();
			const sidecar = new SidecarManager({
				omp: async () => ({ ok: false, error: "omp not needed" }),
				cwd: "/repo",
				fresh: false,
				backend,
				sessionTitle,
			});
			sidecar.start();
			const open = coreState.calls.find(c => c.method === "sidecar.open");
			if (backend.kind === "omp") {
				expect(open?.params.sessionTitle).toBeUndefined();
				expect(open?.params.sessionTitleSource).toBeUndefined();
			} else {
				expect(open?.params.sessionTitle).toBe("CSV 내보내기 필터");
				expect(open?.params.sessionTitleSource).toBe("user");
			}
			sidecar.dispose();
		}
	});

	it.each(["xhigh", "auto"])(
		"sends a role's speed tier and effort %s to sidecar.open only while the lane has no resume handle of its own",
		effort => {
			const fresh = new SidecarManager({
				omp: async () => ({ ok: false, error: "omp not needed" }),
				cwd: "/repo",
				fresh: true,
				backend: DIRECT_ANTHROPIC,
				speed: "fast",
				effort,
			});
			fresh.start();
			expect(coreState.calls.find(c => c.method === "sidecar.open")?.params).toMatchObject({
				speed: "fast",
				effort,
			});
			fresh.dispose();
			coreState.mockCore.reset();

			// A saved tab's handle carries the tier the person left it on: the role's never overrides it.
			const saved = new SidecarManager({
				omp: async () => ({ ok: false, error: "omp not needed" }),
				cwd: "/repo",
				fresh: false,
				backend: CODEX_BACKEND,
				resumeHandle: { backend: CODEX_BACKEND, nativeId: "thread-7", cwd: "/repo" },
				speed: "fast",
				effort,
			});
			saved.start();
			const params = coreState.calls.find(c => c.method === "sidecar.open")?.params;
			expect(params).not.toHaveProperty("speed");
			expect(params).not.toHaveProperty("effort");
			saved.dispose();
		},
	);

	it("keeps a CLI tab's prompt history in Momo's own store across a restart, with no omp installed", async () => {
		// A CLI-only computer: machine setup found no omp, so nothing may reach the stock helper.
		resetOmpAvailability();
		followSetupState({
			phase: "done",
			ompReady: false,
			defaultBackend: CODEX_BACKEND,
			items: [
				{
					id: "omp",
					presence: { kind: "missing", reason: "not-found" },
					phase: "idle",
					message: null,
					error: null,
				},
			],
		} as unknown as Parameters<typeof followSetupState>[0]);
		expect(ompAvailability()).toBe("missing");
		stockHelper.request.mockClear();
		const userData = await mkdtemp(join(tmpdir(), "momo-prompt-history-"));
		// What main starts: the real momo-core, told the profile folder (`MOMO_USER_DATA`).
		const startCore = () => {
			const started = new RealCoreProcess({ binary: () => nativeBinPath("momo-core") });
			started.userDataDir = userData;
			coreState.real.core = started;
			return started;
		};
		const openCliTab = (resumeHandle?: unknown) => {
			const sidecar = new SidecarManager({
				omp: async () => ({ ok: false, error: "omp not installed" }),
				cwd: "/repo",
				fresh: true,
				backend: CODEX_BACKEND,
			});
			sidecar.start();
			const tab = coreState.calls.findLast(c => c.method === "sidecar.open")?.params.tab as string;
			const cmd = (coreState.calls.findLast(c => c.method === "sidecar.start")?.params.seq as number) ?? 2;
			coreState.mockCore.emit("sidecar.spawned", { tab, cmd, spawnId: 1, wrapped: false, executionHost: "agent" });
			// The CLI lane names its native session in the resume handle of a turn, never in `sidecar.session`.
			if (resumeHandle) coreState.mockCore.emit("sidecar.resumeHandle", { tab, cmd, resumeHandle });
			return sidecar;
		};
		try {
			const first = startCore();
			const before = openCliTab({ backend: CODEX_BACKEND, nativeId: "thread-1", cwd: "/repo" });
			const rpc = before.rpcClient!;
			expect(
				await rpc.command({ type: "history_record", prompt: "refactor the parser", cwd: "/repo" }),
			).toMatchObject({
				success: true,
				command: "history_record",
				data: { skipped: false },
			});
			expect(await rpc.command({ type: "history_record", prompt: "rename the lexer", cwd: "/other" })).toMatchObject(
				{
					success: true,
					data: { skipped: false },
				},
			);
			for (const secret of [
				"/login sk-ant-oat01-abcdefghijklmnopqrstuvwxyz",
				"/join https://example.invalid/room#key",
				"/mcp add github --token ghp_secret",
				"my key is sk-proj-ABCDEFGHIJKLMNOPQRSTUVWXYZ012345",
				"   ",
			])
				expect(await rpc.command({ type: "history_record", prompt: secret, cwd: "/repo" })).toMatchObject({
					success: true,
					data: { skipped: true },
				});
			before.dispose();
			await first.stop();

			// Momo restarted: a new core over the same profile, a new tab.
			startCore();
			const after = openCliTab();
			const reader = after.rpcClient!;
			const recent = await reader.command({ type: "history_recent", limit: 200, cwd: "/repo" });
			expect(recent).toMatchObject({ success: true, command: "history_recent" });
			expect(recent.success && recent.data).toEqual([
				{
					prompt: "refactor the parser",
					created_at: expect.any(Number),
					cwd: "/repo",
					sessionId: "thread-1",
					useCount: 1,
				},
			]);
			const all = await reader.command({ type: "history_recent", limit: 200 });
			expect(all.success && (all.data as Array<{ prompt: string }>).map(entry => entry.prompt)).toEqual([
				"rename the lexer",
				"refactor the parser",
			]);
			const found = await reader.command({ type: "history_search", query: "PARSER", limit: 5, cwd: "/repo" });
			expect(found.success && (found.data as Array<{ prompt: string }>).map(entry => entry.prompt)).toEqual([
				"refactor the parser",
			]);
			const elsewhere = await reader.command({ type: "history_search", query: "parser", limit: 5, cwd: "/other" });
			expect(elsewhere).toMatchObject({ success: true, data: [] });
			// Neither omp's helper nor the lane served any of it.
			expect(stockHelper.request).not.toHaveBeenCalled();
			expect(coreState.calls.filter(c => c.method === "sidecar.command")).toEqual([]);
			after.dispose();
		} finally {
			await coreState.real.core?.stop();
			coreState.real.core = null;
			resetOmpAvailability();
			await rm(userData, { recursive: true, force: true });
		}
	}, 60_000);

	it("tells a tab on another backend's lane its prompt-suggestion switch and viewers, then only what changes", async () => {
		const prefs = { suggestions: true, inline: true };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
			nextPrompt: () => ({ ...prefs }),
			suggestFile: "/data/next-prompt-kept.json",
		});
		sidecar.start();
		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		// The lane starts from what main knew at its open: on, and nobody shows the tab yet; it keeps its last
		// suggestion across a relaunch in the file main names.
		expect(openCall?.params).toMatchObject({
			suggestions: true,
			suggestShown: false,
			suggestFile: "/data/next-prompt-kept.json",
		});
		const tab = String(openCall?.params.tab);
		const sent = () =>
			coreState.calls
				.filter(c => c.method === "sidecar.command")
				.filter(c => (c.params.command as { type: string }).type.startsWith("next_prompt_"));
		const told = () => sent().map(c => c.params.command as { type: string });
		let answered = 0;
		/** The lane answers every command sent since the last answer: accepted, or refused. */
		const answer = (success: boolean) => {
			for (const call of sent().slice(answered)) {
				const command = (call.params.command as { type: string }).type;
				const response = success
					? { type: "response", command, success: true }
					: { type: "response", command, success: false, error: "busy" };
				coreState.mockCore.emit(
					"sidecar.answer",
					{ tab, cmd: 2, seq: call.params.seq },
					new Uint8Array(Buffer.from(JSON.stringify(response), "utf8")),
				);
			}
			answered = sent().length;
		};

		// A window shows it before the spawn: the lane hears it once it spawned, never through a bridge.
		sidecar.setShown("windows", true);
		expect(told()).toEqual([]);
		coreState.mockCore.emit("sidecar.spawned", { tab, cmd: 2, spawnId: 1, wrapped: false, executionHost: "agent" });
		await vi.waitFor(() => expect(told()).toEqual([{ type: "next_prompt_shown", shown: true }]));

		// While it is in flight nothing else goes; once accepted, unchanged pushes send nothing.
		prefs.suggestions = false;
		sidecar.syncNextPrompt();
		expect(told()).toHaveLength(1);
		answer(true);
		await vi.waitFor(() =>
			expect(told()).toEqual([
				{ type: "next_prompt_shown", shown: true },
				{ type: "next_prompt_set", suggestions: false, inline: true },
			]),
		);
		answer(true);
		await new Promise(resolve => setTimeout(resolve, 0));
		sidecar.syncNextPrompt();
		sidecar.setShown("device", true);
		expect(told()).toHaveLength(2);

		// A refused command was never heard: the next change sends it again, with the newest state.
		sidecar.setShown("windows", false);
		sidecar.setShown("device", false);
		await vi.waitFor(() => expect(told()).toHaveLength(3));
		answer(false);
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(told()).toHaveLength(3);
		prefs.suggestions = true;
		sidecar.syncNextPrompt();
		await vi.waitFor(() =>
			expect(told().slice(3)).toEqual([
				{ type: "next_prompt_set", suggestions: true, inline: true },
				{ type: "next_prompt_shown", shown: false },
			]),
		);
		sidecar.dispose();
	});

	it("hands a tab on another backend's lane the conversation language and profile, then each change (#142)", async () => {
		const prefs: { language: string | undefined; profile: { name: string; experience: "expert" | null } } = {
			language: "Korean",
			profile: { name: "", experience: null },
		};
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
			replyLanguage: () => prefs.language,
			userProfile: () => prefs.profile,
		});
		sidecar.start();
		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		// The lane opens with the sections omp's bridge would add to its system prompt: none for an empty profile.
		expect(openCall?.params.replyLanguage).toEqual(expect.stringContaining("write your replies, plans"));
		expect(openCall?.params.replyLanguage).toEqual(expect.stringContaining("in Korean"));
		expect(openCall?.params.userProfile).toBeNull();
		const tab = String(openCall?.params.tab);
		const told = () =>
			coreState.calls
				.filter(c => c.method === "sidecar.command")
				.map(c => c.params.command as { type: string; replyLanguage?: string | null; userProfile?: string | null })
				.filter(command => command.type === "standing_sections_set");
		coreState.mockCore.emit("sidecar.spawned", { tab, cmd: 2, spawnId: 1, wrapped: false, executionHost: "agent" });
		await new Promise(resolve => setTimeout(resolve, 0));
		// Nothing changed since the open: nothing is sent at the spawn.
		expect(told()).toEqual([]);

		prefs.profile = { name: "Jin", experience: "expert" };
		sidecar.syncUserProfile();
		await vi.waitFor(() => expect(told()).toHaveLength(1));
		expect(told()[0]?.userProfile).toEqual(expect.stringContaining('Address the user as "Jin"'));
		expect(told()[0]?.replyLanguage).toEqual(expect.stringContaining("in Korean"));
		// English (or off) is stock's own language: the section leaves.
		prefs.language = "English";
		sidecar.syncReplyLanguage();
		await vi.waitFor(() => expect(told()).toHaveLength(2));
		expect(told()[1]?.replyLanguage).toBeNull();
		// The same state again sends nothing.
		sidecar.syncReplyLanguage();
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(told()).toHaveLength(2);
		sidecar.dispose();
	});

	it("still tells a tab on another backend's lane a change made while a send it then refused was in flight", async () => {
		const prefs = { suggestions: true, inline: true };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
			nextPrompt: () => ({ ...prefs }),
		});
		sidecar.start();
		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = String(openCall?.params.tab);
		const sent = () =>
			coreState.calls
				.filter(c => c.method === "sidecar.command")
				.filter(c => (c.params.command as { type: string }).type.startsWith("next_prompt_"));
		const told = () => sent().map(c => c.params.command as { type: string });
		let answered = 0;
		const answer = (success: boolean) => {
			for (const call of sent().slice(answered)) {
				const command = (call.params.command as { type: string }).type;
				const response = success
					? { type: "response", command, success: true }
					: { type: "response", command, success: false, error: "busy" };
				coreState.mockCore.emit(
					"sidecar.answer",
					{ tab, cmd: 2, seq: call.params.seq },
					new Uint8Array(Buffer.from(JSON.stringify(response), "utf8")),
				);
			}
			answered = sent().length;
		};
		coreState.mockCore.emit("sidecar.spawned", { tab, cmd: 2, spawnId: 1, wrapped: false, executionHost: "agent" });

		// The switch goes off; while that send is in flight a window starts showing the tab.
		prefs.suggestions = false;
		sidecar.syncNextPrompt();
		await vi.waitFor(() => expect(told()).toEqual([{ type: "next_prompt_set", suggestions: false, inline: true }]));
		sidecar.setShown("windows", true);
		expect(told()).toHaveLength(1);
		// The lane refuses it: the newer state still goes, once, the refused switch with it.
		answer(false);
		await vi.waitFor(() =>
			expect(told().slice(1)).toEqual([
				{ type: "next_prompt_set", suggestions: false, inline: true },
				{ type: "next_prompt_shown", shown: true },
			]),
		);
		// Refused again with nothing new meanwhile: no loop.
		answer(false);
		await new Promise(resolve => setTimeout(resolve, 0));
		expect(told()).toHaveLength(3);
		sidecar.dispose();
	});

	it("delivers non-OMP translated transcript frames and agentEvent to live subscribers", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: DIRECT_ANTHROPIC,
		});

		const receivedEvents: AgentSessionEvent[] = [];
		const rawAgentEvents: unknown[] = [];
		sidecar.on("events", (batch: AgentSessionEvent[]) => receivedEvents.push(...batch));
		sidecar.on("agentEvent", (ev: unknown) => rawAgentEvents.push(ev));

		sidecar.start();
		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = openCall?.params.tab as string;
		const cmd = (coreState.calls.find(c => c.method === "sidecar.start")?.params.seq as number) ?? 2;

		// Core emits sidecar.spawned with executionHost: "agent" so SidecarManager wires EventBatcher + RpcClient.
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
		});
		expect(sidecar.rpcClient).not.toBeNull();
		expect(sidecar.processAlive).toBe(true);

		const sendFrame = (obj: Record<string, unknown>) => {
			const bin = new Uint8Array(Buffer.from(JSON.stringify(obj), "utf8"));
			coreState.mockCore.emit("sidecar.frame", { tab, cmd }, bin, 1);
		};

		const timestamp = 1_700_000_000_000;
		const assistantPartial = {
			role: "assistant",
			content: [{ type: "text", text: "Hello from Direct API" }],
			timestamp,
		};
		sendFrame({ type: "agent_start", sessionId: "direct:tab-1" });
		sendFrame({ type: "turn_start" });
		const queued = {
			type: "queue_update",
			steering: [],
			followUp: [{ id: "q1", text: "second", timestamp, editable: true }],
		};
		sendFrame(queued);
		sendFrame({
			type: "message_start",
			messageId: "agent-anthropic-1",
			message: { role: "assistant", content: [], timestamp },
		});
		sendFrame({
			type: "message_update",
			messageId: "agent-anthropic-1",
			message: assistantPartial,
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "Hello from Direct API" },
		});
		sendFrame({
			type: "message_end",
			messageId: "agent-anthropic-1",
			message: { ...assistantPartial, stopReason: "stop" },
		});
		sendFrame({ type: "turn_end", message: { ...assistantPartial, stopReason: "stop" } });
		sendFrame({ type: "agent_end", messages: [{ ...assistantPartial, stopReason: "stop" }], isTerminal: true });

		coreState.mockCore.emit("sidecar.agentEvent", {
			tab,
			cmd,
			backend: DIRECT_ANTHROPIC,
			event: { type: "text_delta", text: "Hello from Direct API" },
		});

		// EventBatcher flushes within one frame (~16ms).
		await new Promise(resolve => setTimeout(resolve, 40));

		expect(receivedEvents.map(e => e.type)).toEqual([
			"agent_start",
			"turn_start",
			"queue_update",
			"message_start",
			"message_update",
			"message_end",
			"turn_end",
			"agent_end",
		]);
		expect(receivedEvents).toContainEqual(queued);
		const updateEv = receivedEvents.find(e => e.type === "message_update");
		expect(updateEv && "assistantMessageEvent" in updateEv && updateEv.assistantMessageEvent.type).toBe("text_delta");
		expect(rawAgentEvents.length).toBe(1);

		sidecar.dispose();
	});

	it("R2-P0-1: stale sidecar.open completion or failure cannot remove a newly opened lane subscription", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});

		sidecar.start();
		expect(coreState.openResolvers.length).toBe(1);
		const resolveFirstOpen = coreState.openResolvers[0]!;

		// Switch backend before the first lane's open promise resolves.
		sidecar.switchBackend(DIRECT_ANTHROPIC);
		expect(coreState.openResolvers.length).toBe(2);

		const opens = coreState.calls.filter(c => c.method === "sidecar.open");
		const secondTab = opens[1]?.params.tab as string;

		// Resolve the STALE first open promise and flush microtasks.
		resolveFirstOpen();
		await Promise.resolve();
		await Promise.resolve();

		// Events emitted for the newly opened second lane MUST still be received!
		const statuses: string[] = [];
		sidecar.on("status", (payload: { status: string }) => statuses.push(payload.status));
		const startSeq = (coreState.calls.filter(c => c.method === "sidecar.start").at(-1)?.params.seq as number) ?? 2;
		coreState.mockCore.emit("sidecar.status", {
			tab: secondTab,
			cmd: startSeq,
			payload: { status: "ready", cwd: "/repo" },
		});

		expect(statuses).toContain("ready");
		expect(sidecar.status).toBe("ready");

		// A subsequent command must reuse the active lane (not open a duplicate 3rd lane because #opened stayed true).
		sidecar.adoptCwd("/repo/sub");
		expect(coreState.calls.filter(c => c.method === "sidecar.open").length).toBe(2);

		sidecar.dispose();
	});

	it("R2-P0-3: generates fresh UUID v4 lane identifiers instead of PID-counter strings", () => {
		const uuidV4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
		const a = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: DIRECT_ANTHROPIC,
		});
		const b = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: DIRECT_ANTHROPIC,
		});

		a.start();
		b.start();

		const opens = coreState.calls.filter(c => c.method === "sidecar.open");
		const tabA = opens[0]?.params.tab as string;
		const tabB = opens[1]?.params.tab as string;

		expect(tabA).toMatch(uuidV4);
		expect(tabB).toMatch(uuidV4);
		expect(tabA).not.toBe(tabB);

		a.dispose();
		b.dispose();
	});

	it("R2-P1-4: recomputes host/WSL launch options cleanly when switching between WSL OMP and CLI backends", () => {
		const wslProject = {
			profile: "C:/Users/test/AppData/Roaming/momo",
			bridgeDir: "C:/app/gui-bridge",
			tabTag: "wsl-tag-1",
		};
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: { kind: "omp" },
			wslProject,
			recomputeHostOptions: nextBackend =>
				nextBackend?.kind === "omp"
					? { wslProject: { ...wslProject, tabTag: "wsl-tag-recomputed" }, wslFallbackText: () => "fallback" }
					: { wslProject: undefined, wslFallbackText: undefined },
		});

		sidecar.start();
		const firstOpen = coreState.calls.find(c => c.method === "sidecar.open");
		expect(firstOpen?.params.wslProject).toEqual(wslProject);

		// Switching from WSL OMP -> local CLI must strip stale wslProject.
		sidecar.switchBackend(CODEX_BACKEND);
		const opensAfterCli = coreState.calls.filter(c => c.method === "sidecar.open");
		expect(opensAfterCli.length).toBe(2);
		expect(opensAfterCli[1]?.params.backend).toEqual(CODEX_BACKEND);
		expect(opensAfterCli[1]?.params.wslProject).toBeUndefined();
		expect(sidecar.wslTabTag).toBeUndefined();

		// Switching back to OMP recomputes fresh WSL host options.
		sidecar.switchBackend({ kind: "omp" });
		const opensAfterOmp = coreState.calls.filter(c => c.method === "sidecar.open");
		expect(opensAfterOmp.length).toBe(3);
		expect((opensAfterOmp[2]?.params.wslProject as { tabTag?: string } | undefined)?.tabTag).toBe(
			"wsl-tag-recomputed",
		);
		expect(sidecar.wslTabTag).toBe("wsl-tag-recomputed");

		sidecar.dispose();
	});

	it("R2-P1-2: CLI-only first run selects detected CLI backend when no explicit pref is saved", () => {
		const claude: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
		// No explicit backend, no saved pref, detected CLI backend -> picks detected CLI backend instead of OMP.
		expect(
			resolveEffectiveBackend(undefined, {
				fresh: true,
				savedDefault: undefined,
				detectedDefault: claude,
			}),
		).toEqual(claude);
		// Explicit saved pref overrides detected default.
		expect(
			resolveEffectiveBackend(undefined, {
				fresh: true,
				savedDefault: DIRECT_ANTHROPIC,
				detectedDefault: claude,
			}),
		).toEqual(DIRECT_ANTHROPIC);
		// Explicit per-tab backend overrides both.
		expect(
			resolveEffectiveBackend(CODEX_BACKEND, {
				fresh: true,
				savedDefault: DIRECT_ANTHROPIC,
				detectedDefault: claude,
			}),
		).toEqual(CODEX_BACKEND);
		// Non-fresh / remote / web tabs do not overwrite existing session backend with detected default.
		expect(
			resolveEffectiveBackend(undefined, {
				fresh: false,
				savedDefault: undefined,
				detectedDefault: claude,
			}),
		).toBeUndefined();
	});

	it("R3-P1-3: pre-detection fresh tab awaits initial backend discovery on CLI-only systems instead of locking to OMP", async () => {
		resetOmpAvailability();
		const claude: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
		const resolvedEvents: IpcAgentBackendId[] = [];
		const wslProject = {
			profile: "C:\\Users\\test\\AppData\\Roaming\\momo",
			bridgeDir: "C:\\bridge",
			tabTag: "wsl-tag-pre-detect",
		};

		const sidecar = new SidecarManager({
			cwd: "/repo",
			fresh: true,
			omp: async () => ({ ok: false, error: "omp not found" }),
			wslProject,
			recomputeHostOptions: nextBackend =>
				nextBackend && nextBackend.kind !== "omp"
					? { wslProject: undefined, wslFallbackText: undefined }
					: { wslProject, wslFallbackText: undefined },
			resolveInitialBackend: () => awaitInitialBackendDetection(2_000),
		});
		sidecar.on("backendResolved", (b: IpcAgentBackendId) => resolvedEvents.push(b));

		// Tab starts BEFORE setup detection has settled: must NOT immediately open an OMP lane.
		sidecar.start();
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(0);

		// Machine setup completes on a CLI-only host (OMP missing, claude_code available).
		followSetupState({
			phase: "done",
			ompReady: false,
			defaultBackend: claude,
			items: [
				{
					id: "omp",
					presence: { kind: "missing", reason: "not-found" },
					phase: "idle",
					message: null,
					error: null,
				},
			],
		} as unknown as Parameters<typeof followSetupState>[0]);

		await vi.waitFor(() => {
			expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(1);
		});

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		expect(openCall?.params.backend).toEqual(claude);
		expect(openCall?.params.wslProject).toBeUndefined();
		expect(sidecar.backend).toEqual(claude);
		expect(resolvedEvents).toEqual([claude]);

		sidecar.dispose();
		resetOmpAvailability();
	});

	it("R3-P1-5: rejected checkpoint/sleep leaves lane active and RPC handle unretired until sleep succeeds", async () => {
		const sidecar = new SidecarManager({
			cwd: "/repo",
			backend: DIRECT_ANTHROPIC,
			omp: async () => ({ ok: false, error: "unused" }),
		});
		sidecar.start();

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = String(openCall?.params.tab);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: 2,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: 2,
			payload: { status: "ready", cwd: "/repo" },
		});
		expect(sidecar.status).toBe("ready");
		expect(sidecar.processAlive).toBe(true);
		const liveRpc = sidecar.rpcClient;
		expect(liveRpc).not.toBeNull();

		// Reject the first `sidecar.sleep` (simulating checkpoint failure).
		coreState.mockCore.call.mockImplementationOnce(
			async (method: string, params: Record<string, unknown>): Promise<void> => {
				coreState.calls.push({ method, params });
				throw new Error("disk full while writing checkpoint");
			},
		);

		await expect(sidecar.sleep()).rejects.toThrow("disk full while writing checkpoint");
		expect(sidecar.status).toBe("ready");
		expect(sidecar.processAlive).toBe(true);
		expect(sidecar.rpcClient).toBe(liveRpc);

		// Now allow `sidecar.sleep` to succeed: only then does the lane transition to asleep & retire RPC.
		await sidecar.sleep();
		expect(sidecar.status).toBe("asleep");
		expect(sidecar.processAlive).toBe(false);
		expect(sidecar.rpcClient).toBeNull();

		sidecar.dispose();
	});

	it("R4-P1-3: worktree-gated pre-open does not skip sidecar.start after initial backend resolution", async () => {
		resetOmpAvailability();
		const claude: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
		const resolvedEvents: IpcAgentBackendId[] = [];
		const gateDeferred = Promise.withResolvers<string | null>();
		const wslProject = {
			profile: "C:\\Users\\test\\AppData\\Roaming\\momo",
			bridgeDir: "C:\\bridge",
			tabTag: "wsl-tag-gated",
		};

		const sidecar = new SidecarManager({
			cwd: "/repo",
			fresh: true,
			omp: async () => ({ ok: false, error: "omp not found" }),
			wslProject,
			recomputeHostOptions: nextBackend =>
				nextBackend && nextBackend.kind !== "omp"
					? { wslProject: undefined, wslFallbackText: undefined }
					: { wslProject, wslFallbackText: undefined },
			resolveInitialBackend: () => awaitInitialBackendDetection(2_000),
		});
		sidecar.on("backendResolved", (b: IpcAgentBackendId) => resolvedEvents.push(b));

		// SidecarPool installs the worktree start gate BEFORE calling start().
		sidecar.setStartGate(async () => gateDeferred.promise);
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(0);
		expect(coreState.calls.filter(c => c.method === "sidecar.gate")).toHaveLength(0);

		sidecar.start();
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(0);
		expect(coreState.calls.filter(c => c.method === "sidecar.start")).toHaveLength(0);

		// Machine setup completes on a CLI-only host (claude_code detected).
		followSetupState({
			phase: "done",
			ompReady: false,
			defaultBackend: claude,
			items: [
				{
					id: "omp",
					presence: { kind: "missing", reason: "not-found" },
					phase: "idle",
					message: null,
					error: null,
				},
			],
		} as unknown as Parameters<typeof followSetupState>[0]);

		await vi.waitFor(() => {
			expect(coreState.calls.filter(c => c.method === "sidecar.start")).toHaveLength(1);
		});

		const methods = coreState.calls.map(c => c.method);
		expect(methods).toEqual(["sidecar.open", "sidecar.gate", "sidecar.start"]);
		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		expect(openCall?.params.backend).toEqual(claude);
		expect(openCall?.params.wslProject).toBeUndefined();
		expect(sidecar.backend).toEqual(claude);
		expect(resolvedEvents).toEqual([claude]);

		gateDeferred.resolve(null);
		sidecar.dispose();
		resetOmpAvailability();
	});

	it("R4-P1-4: delayed sleep confirmation from generation N never retires generation N+1 RPC after wake", async () => {
		const sidecar = new SidecarManager({
			cwd: "/repo",
			backend: DIRECT_ANTHROPIC,
			omp: async () => ({ ok: false, error: "unused" }),
		});
		sidecar.start();

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = String(openCall?.params.tab);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: 2,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: 2,
			payload: { status: "ready", cwd: "/repo" },
		});
		const rpcGen1 = sidecar.rpcClient;
		expect(rpcGen1).not.toBeNull();

		// Hold the generation-N `sidecar.sleep` confirmation pending.
		const sleepGate = Promise.withResolvers<void>();
		coreState.mockCore.call.mockImplementationOnce(
			async (method: string, params: Record<string, unknown>): Promise<{ result: Record<string, never> }> => {
				coreState.calls.push({ method, params });
				await sleepGate.promise;
				return { result: {} };
			},
		);

		const delayedSleep = sidecar.sleep();

		// Before sleep confirms, wake the tab (generation N+1) and spawn its fresh RPC handle.
		const wakeCall = sidecar.wake();
		const wakeCallRecord = coreState.calls.find(c => c.method === "sidecar.wake");
		const wakeSeq = Number(wakeCallRecord?.params.seq ?? 4);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: wakeSeq,
			spawnId: 2,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: wakeSeq,
			payload: { status: "ready", cwd: "/repo" },
		});
		await wakeCall;

		const rpcGen2 = sidecar.rpcClient;
		expect(rpcGen2).not.toBeNull();
		expect(rpcGen2).not.toBe(rpcGen1);
		expect(sidecar.status).toBe("ready");
		expect(sidecar.processAlive).toBe(true);

		// Now let the delayed generation-N sleep confirmation resolve.
		sleepGate.resolve();
		await delayedSleep;

		// Generation N+1's RPC handle and ready state MUST remain intact.
		expect(sidecar.rpcClient).toBe(rpcGen2);
		expect(sidecar.processAlive).toBe(true);
		expect(sidecar.status).toBe("ready");

		sidecar.dispose();
	});

	it("R5-P1-2: switching backend during in-flight initial detection supersedes detection and reaches ready", async () => {
		const detection = Promise.withResolvers<IpcAgentBackendId | undefined>();
		const claude: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
		const resolvedEvents: IpcAgentBackendId[] = [];
		const sidecar = new SidecarManager({
			cwd: "/repo",
			fresh: true,
			omp: async () => ({ ok: false, error: "omp not needed" }),
			resolveInitialBackend: () => detection.promise,
		});
		sidecar.on("backendResolved", (b: IpcAgentBackendId) => resolvedEvents.push(b));

		// Start kicks off initial backend detection and predicts `starting` before any lane is opened.
		sidecar.start();
		expect(sidecar.status).toBe("starting");
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(0);

		// Explicitly switch backend while detection is still pending.
		sidecar.switchBackend(DIRECT_ANTHROPIC);

		// Must immediately open and start the newly requested backend instead of remaining stuck in `starting`.
		const opens = coreState.calls.filter(c => c.method === "sidecar.open");
		const starts = coreState.calls.filter(c => c.method === "sidecar.start");
		expect(opens).toHaveLength(1);
		expect(starts).toHaveLength(1);
		expect(opens[0]?.params.backend).toEqual(DIRECT_ANTHROPIC);
		expect(sidecar.backend).toEqual(DIRECT_ANTHROPIC);

		// Late completion of the superseded initial detection must NOT disturb the chosen backend or open another lane.
		detection.resolve(claude);
		await Promise.resolve();
		await Promise.resolve();
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(1);
		expect(sidecar.backend).toEqual(DIRECT_ANTHROPIC);
		expect(resolvedEvents).toEqual([]);

		// Core spawns and marks the chosen lane ready.
		const tab = String(opens[0]?.params.tab);
		const startSeq = Number(starts[0]?.params.seq ?? 2);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: startSeq,
			payload: { status: "ready", cwd: "/repo" },
		});

		expect(sidecar.status).toBe("ready");
		expect(sidecar.processAlive).toBe(true);
		expect(sidecar.rpcClient).not.toBeNull();

		sidecar.dispose();
	});

	it("R5-P1-3: sleep/wake race returning woke=false retires superseded RPC without touching a newer live RPC", async () => {
		const sidecar = new SidecarManager({
			cwd: "/repo",
			backend: DIRECT_ANTHROPIC,
			omp: async () => ({ ok: false, error: "unused" }),
		});
		sidecar.start();

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = String(openCall?.params.tab);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: 2,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: 2,
			payload: { status: "ready", cwd: "/repo" },
		});
		const rpcGen1 = sidecar.rpcClient;
		expect(rpcGen1).not.toBeNull();

		// 1. `sleep()` in flight -> `wake()` returns `{ woke: false }` -> `sleep()` confirms: old RPC MUST be retired.
		const sleepGate = Promise.withResolvers<void>();
		coreState.mockCore.call.mockImplementationOnce(
			async (method: string, params: Record<string, unknown>): Promise<{ result: Record<string, never> }> => {
				coreState.calls.push({ method, params });
				await sleepGate.promise;
				return { result: {} };
			},
		);
		coreState.mockCore.call.mockImplementationOnce(
			async (
				method: string,
				params: Record<string, unknown>,
			): Promise<{ result: { woke: boolean; status: string; cwd: string } }> => {
				coreState.calls.push({ method, params });
				return { result: { woke: false, status: "ready", cwd: "/repo" } };
			},
		);

		const pendingSleep = sidecar.sleep();
		const wakeResult = await sidecar.wake();
		expect(wakeResult).toEqual({ woke: false, status: "ready", cwd: "/repo" });

		// Sleep has not yet confirmed, so rpcGen1 stays live until confirmation arrives.
		expect(sidecar.rpcClient).toBe(rpcGen1);

		sleepGate.resolve();
		await pendingSleep;

		expect(sidecar.rpcClient).toBeNull();
		expect(sidecar.processAlive).toBe(false);
		expect(sidecar.status).toBe("asleep");
		await expect(rpcGen1!.stock({ type: "get_state" })).rejects.toThrow("Sidecar disconnected");

		// 2. Wake spawns a fresh generation (`rpcGen2`); a late `woke: false` from an older wake must NOT touch `rpcGen2`.
		sidecar.start();
		const startSeq = Number(coreState.calls.filter(c => c.method === "sidecar.start").at(-1)?.params.seq ?? 5);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: 2,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: startSeq,
			payload: { status: "ready", cwd: "/repo" },
		});
		const rpcGen2 = sidecar.rpcClient;
		expect(rpcGen2).not.toBeNull();
		expect(rpcGen2).not.toBe(rpcGen1);

		const wakeGate = Promise.withResolvers<{ result: { woke: boolean; status: string; cwd: string } }>();
		coreState.mockCore.call.mockImplementationOnce(
			async (
				method: string,
				params: Record<string, unknown>,
			): Promise<{ result: { woke: boolean; status: string; cwd: string } }> => {
				coreState.calls.push({ method, params });
				return wakeGate.promise;
			},
		);
		const staleWake = sidecar.wake();
		// A newer generation (`rpcGen3`) spawns before `staleWake` resolves with `woke: false`.
		const wakeSeq = Number(coreState.calls.filter(c => c.method === "sidecar.wake").at(-1)?.params.seq ?? 6);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: wakeSeq,
			spawnId: 3,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: wakeSeq,
			payload: { status: "ready", cwd: "/repo" },
		});
		const rpcGen3 = sidecar.rpcClient;
		expect(rpcGen3).not.toBeNull();
		expect(rpcGen3).not.toBe(rpcGen2);

		wakeGate.resolve({ result: { woke: false, status: "asleep", cwd: "/repo" } });
		await staleWake;

		expect(sidecar.rpcClient).toBe(rpcGen3);
		expect(sidecar.processAlive).toBe(true);
		expect(sidecar.status).toBe("ready");

		sidecar.dispose();
	});

	it("R6-P1-1: stale sleep confirmation from gen N never records into a newer wake generation or retires gen N+1 RPC", async () => {
		const sidecar = new SidecarManager({
			cwd: "/repo",
			backend: DIRECT_ANTHROPIC,
			omp: async () => ({ ok: false, error: "unused" }),
		});
		sidecar.start();

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = String(openCall?.params.tab);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: 2,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: 2,
			payload: { status: "ready", cwd: "/repo" },
		});
		const rpcGen1 = sidecar.rpcClient;
		expect(rpcGen1).not.toBeNull();

		// 1. Start sleep(gen N) and hold its confirmation pending.
		const sleepGenNGate = Promise.withResolvers<void>();
		coreState.mockCore.call.mockImplementationOnce(
			async (method: string, params: Record<string, unknown>): Promise<{ result: Record<string, never> }> => {
				coreState.calls.push({ method, params });
				await sleepGenNGate.promise;
				return { result: {} };
			},
		);
		const staleSleep = sidecar.sleep();

		// 2. Wake into gen N+1 and spawn its fresh live RPC (`rpcGen2`).
		const wake1 = sidecar.wake();
		const wake1Seq = Number(coreState.calls.filter(c => c.method === "sidecar.wake").at(-1)?.params.seq ?? 4);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: wake1Seq,
			spawnId: 2,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: wake1Seq,
			payload: { status: "ready", cwd: "/repo" },
		});
		await wake1;
		const rpcGen2 = sidecar.rpcClient;
		expect(rpcGen2).not.toBeNull();
		expect(rpcGen2).not.toBe(rpcGen1);

		// 3. A subsequent no-op wake on the already-ready gen N+1 is in flight when stale sleep(gen N) confirms.
		const wake2Gate = Promise.withResolvers<{ result: { woke: boolean; status: string; cwd: string } }>();
		coreState.mockCore.call.mockImplementationOnce(
			async (
				method: string,
				params: Record<string, unknown>,
			): Promise<{ result: { woke: boolean; status: string; cwd: string } }> => {
				coreState.calls.push({ method, params });
				return wake2Gate.promise;
			},
		);
		const noopWakeOnGen2 = sidecar.wake();

		// Stale sleep(gen N) finishes first — must NOT record `#sleptDuringGen` onto gen N+1's wake.
		sleepGenNGate.resolve();
		await staleSleep;

		// No-op wake resolves `{ woke: false, status: "ready" }` — must NOT retire `rpcGen2` or predict `asleep`!
		wake2Gate.resolve({ result: { woke: false, status: "ready", cwd: "/repo" } });
		await noopWakeOnGen2;

		expect(sidecar.rpcClient).toBe(rpcGen2);
		expect(sidecar.processAlive).toBe(true);
		expect(sidecar.status).toBe("ready");

		sidecar.dispose();
	});

	it("R6-P1-2: restart during in-flight initial detection clears detection flag so subsequent start reaches ready", async () => {
		const detection = Promise.withResolvers<IpcAgentBackendId | undefined>();
		const claude: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
		const sidecar = new SidecarManager({
			cwd: "/repo",
			fresh: true,
			omp: async () => ({ ok: false, error: "omp not needed" }),
			resolveInitialBackend: () => detection.promise,
		});

		// Kick off initial backend detection (openGen = 0, detection in flight).
		sidecar.start();
		expect(sidecar.status).toBe("starting");
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(0);

		// Restart while detection is in flight — opens the lane and advances openGen.
		sidecar.restart();
		expect(coreState.calls.filter(c => c.method === "sidecar.open")).toHaveLength(1);
		expect(coreState.calls.filter(c => c.method === "sidecar.restart")).toHaveLength(1);

		// Late completion of the superseded detection must not leave `#resolvingDefaultBackend` stuck true.
		detection.resolve(claude);
		await Promise.resolve();
		await Promise.resolve();

		// A subsequent `start()` MUST NOT be ignored and must reach ready.
		const startsBefore = coreState.calls.filter(c => c.method === "sidecar.start").length;
		sidecar.start();
		const starts = coreState.calls.filter(c => c.method === "sidecar.start");
		expect(starts.length).toBe(startsBefore + 1);

		const openCall = coreState.calls.find(c => c.method === "sidecar.open");
		const tab = String(openCall?.params.tab);
		const startSeq = Number(starts.at(-1)?.params.seq ?? 3);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: startSeq,
			payload: { status: "ready", cwd: "/repo" },
		});

		expect(sidecar.status).toBe("ready");
		expect(sidecar.processAlive).toBe(true);
		expect(sidecar.rpcClient).not.toBeNull();

		sidecar.dispose();
	});
	it("R11 P1-1: a normal spawn of the replacement lane is not a superseded switch", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		sidecar.switchBackend(DIRECT_ANTHROPIC);
		const settled = sidecar.waitForSwitchSettlement(1_000);

		const tab = String(coreState.calls.filter(c => c.method === "sidecar.open").at(-1)?.params.tab);
		const startSeq = Number(coreState.calls.filter(c => c.method === "sidecar.start").at(-1)?.params.seq);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: 1,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: startSeq, payload: { status: "ready", cwd: "/repo" } });

		await expect(settled).resolves.toEqual({ ok: true });

		// A genuinely newer switch still supersedes the pending wait.
		const second = sidecar.waitForSwitchSettlement(1_000);
		expect(await Promise.race([second, Promise.resolve("ready-now")])).toEqual({ ok: true });
		sidecar.switchBackend(CODEX_BACKEND);
		const third = sidecar.waitForSwitchSettlement(1_000);
		sidecar.switchBackend(DIRECT_ANTHROPIC);
		const tab3 = String(coreState.calls.filter(c => c.method === "sidecar.open").at(-1)?.params.tab);
		const seq3 = Number(coreState.calls.filter(c => c.method === "sidecar.start").at(-1)?.params.seq);
		coreState.mockCore.emit("sidecar.status", { tab: tab3, cmd: seq3, payload: { status: "ready", cwd: "/repo" } });
		await expect(third).resolves.toEqual({ ok: false, error: "Tab switch was superseded" });

		sidecar.dispose();
	});
	it("R11 P1-4: the switch snapshot asks Core with a command the WSL lane permits", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: 1,
			wrapped: false,
			executionHost: "wsl",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: startSeq, payload: { status: "ready", cwd: "/repo" } });

		const snapshot = sidecar.snapshotHistoryForSwitch(1_000);
		await new Promise(resolve => setTimeout(resolve, 0));
		const command = coreState.calls.find(c => c.method === "sidecar.command");
		expect((command?.params.command as { type?: string } | undefined)?.type).toBe("get_messages");
		const response = {
			type: "response",
			command: "get_messages",
			success: true,
			data: { messages: [{ role: "user", content: [{ type: "text", text: "Account A: codename ORION" }] }] },
		};
		coreState.mockCore.emit(
			"sidecar.answer",
			{ tab, cmd: startSeq, seq: command?.params.seq },
			new Uint8Array(Buffer.from(JSON.stringify(response), "utf8")),
		);
		await expect(snapshot).resolves.toEqual({
			ok: true,
			history: [{ role: "user", content: "Account A: codename ORION" }],
		});

		sidecar.dispose();
	});
	it("R11 P1-5: snapshotting an asleep tab wakes it on its session and reads it", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		const spawn = (cmd: number) => {
			coreState.mockCore.emit("sidecar.spawned", {
				tab,
				cmd,
				spawnId: cmd,
				wrapped: false,
				executionHost: "agent",
				pid: null,
			});
			coreState.mockCore.emit("sidecar.status", { tab, cmd, payload: { status: "ready", cwd: "/repo" } });
		};
		spawn(startSeq);
		await sidecar.sleep();
		expect(sidecar.status).toBe("asleep");

		const snapshot = sidecar.snapshotHistoryForSwitch(1_000);
		await new Promise(resolve => setTimeout(resolve, 0));
		const wake = coreState.calls.find(c => c.method === "sidecar.wake");
		expect(wake).toBeDefined();
		spawn(Number(wake?.params.seq));
		await new Promise(resolve => setTimeout(resolve, 0));
		const command = coreState.calls.find(c => c.method === "sidecar.command");
		expect((command?.params.command as { type?: string } | undefined)?.type).toBe("get_messages");
		const response = {
			type: "response",
			command: "get_messages",
			success: true,
			data: { messages: [{ role: "assistant", content: "asleep context" }] },
		};
		coreState.mockCore.emit(
			"sidecar.answer",
			{ tab, seq: command?.params.seq },
			new Uint8Array(Buffer.from(JSON.stringify(response), "utf8")),
		);
		await expect(snapshot).resolves.toEqual({
			ok: true,
			history: [{ role: "assistant", content: "asleep context" }],
		});

		sidecar.dispose();
	});

	it("R13-6: a tab whose wake failed (error) is refused again, never switched with empty history", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: startSeq,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: startSeq, payload: { status: "ready", cwd: "/repo" } });
		// The tab holds a conversation (read once while it was ready).
		const read = sidecar.snapshotHistoryForSwitch(1_000);
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.command")).toBe(true));
		const get = coreState.calls.find(c => c.method === "sidecar.command");
		const messages = [{ role: "user", content: "context before sleep" }];
		coreState.mockCore.emit(
			"sidecar.answer",
			{ tab, seq: get?.params.seq },
			new Uint8Array(
				Buffer.from(
					JSON.stringify({ type: "response", command: "get_messages", success: true, data: { messages } }),
				),
			),
		);
		await expect(read).resolves.toEqual({ ok: true, history: messages });
		await sidecar.sleep();
		expect(sidecar.status).toBe("asleep");

		const { applyTabBackend } = await import("./tab-account-selection");
		const pool = {
			sidecarForTab: () => sidecar as never,
			recordTabSelection: () => true,
			setTabBackend: vi.fn(() => true as const),
		};
		const run = () => applyTabBackend({ id: 1 } as never, tab, DIRECT_ANTHROPIC, pool);
		const first = run();
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.wake")).toBe(true));
		const wake = coreState.calls.find(c => c.method === "sidecar.wake");
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: wake?.params.seq,
			payload: { status: "error", cwd: "/repo", message: "wake failed" },
		});
		await expect(first).resolves.toBe(false);
		expect(sidecar.status).toBe("error");

		const opensBefore = coreState.calls.filter(c => c.method === "sidecar.open").length;
		await expect(run()).resolves.toBe(false);
		expect(pool.setTabBackend).not.toHaveBeenCalled();
		expect(coreState.calls.filter(c => c.method === "sidecar.open").length).toBe(opensBefore);
		sidecar.dispose();
	});

	it("R15-11: a tab whose account was removed keeps its conversation into the next account's backend", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
			accountId: "acc_codex",
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: startSeq,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: startSeq, payload: { status: "ready", cwd: "/repo" } });

		// Settings › Accounts: the tab's account is removed; the tab waits for another one.
		expect(sidecar.invalidateAccount("acc_codex")).toBe(true);
		expect(sidecar.status).toBe("waiting");
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.command")).toBe(true));
		const get = coreState.calls.find(c => c.method === "sidecar.command");
		expect((get?.params.command as { type?: string } | undefined)?.type).toBe("get_messages");
		const messages = [
			{ role: "user", content: "Remember codename ORION" },
			{ role: "assistant", content: "Stored ORION." },
		];
		coreState.mockCore.emit(
			"sidecar.answer",
			{ tab, seq: get?.params.seq },
			new Uint8Array(
				Buffer.from(
					JSON.stringify({ type: "response", command: "get_messages", success: true, data: { messages } }),
				),
			),
		);
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.kill")).toBe(true));

		// The person picks an account of another backend.
		const { applyTabAccountSelection } = await import("./tab-account-selection");
		const pool = {
			sidecarForTab: () => sidecar as never,
			setTabBackend: () => true,
			tabInventory: () => [],
			resumeFacts: () => [],
			recordTabSelection: () => true,
		};
		const opensBefore = coreState.calls.filter(c => c.method === "sidecar.open").length;
		const selected = applyTabAccountSelection(
			{ win: { id: 1 } as never },
			{ tabId: tab, accountId: "acc_claude", modelId: "claude-sonnet", backend: DIRECT_ANTHROPIC },
			{ sidecarPool: pool as never },
		);
		await vi.waitFor(() =>
			expect(coreState.calls.filter(c => c.method === "sidecar.open").length).toBe(opensBefore + 1),
		);
		const open = coreState.calls.filter(c => c.method === "sidecar.open").at(-1);
		expect(open?.params.initialHistory).toEqual(messages);
		const tab2 = String(open?.params.tab);
		const seq2 = Number(coreState.calls.filter(c => c.method === "sidecar.start").at(-1)?.params.seq);
		coreState.mockCore.emit("sidecar.status", { tab: tab2, cmd: seq2, payload: { status: "ready", cwd: "/repo" } });
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	/** A tab picks another account in its account menu (`tabs:set-selection`), with a pool that accepts it. */
	async function selectAccount(
		sidecar: InstanceType<typeof SidecarManager>,
		tab: string,
		selection: { accountId: string; modelId: string; backend: IpcAgentBackendId },
	) {
		const { applyTabAccountSelection } = await import("./tab-account-selection");
		const pool = {
			sidecarForTab: () => sidecar as never,
			setTabBackend: () => true,
			tabInventory: () => [],
			resumeFacts: () => [],
			recordTabSelection: () => true,
		};
		return applyTabAccountSelection(
			{ win: { id: 1 } as never },
			{ tabId: tab, ...selection },
			{ sidecarPool: pool as never },
		);
	}

	/** The next `sidecar.open` after `before` opens, then reads ready; returns its params. */
	async function nextOpenReady(before: number) {
		await vi.waitFor(() => expect(coreState.calls.filter(c => c.method === "sidecar.open").length).toBe(before + 1));
		const open = coreState.calls.filter(c => c.method === "sidecar.open").at(-1);
		const tab = String(open?.params.tab);
		const seq = Number(coreState.calls.filter(c => c.method === "sidecar.start").at(-1)?.params.seq);
		coreState.mockCore.emit("sidecar.status", { tab, cmd: seq, payload: { status: "ready", cwd: "/repo" } });
		return open?.params;
	}

	const SAVED = [
		{ role: "user", content: [{ type: "text", text: "Remember codename ORION" }] },
		{ role: "assistant", content: [{ type: "text", text: "Stored ORION." }] },
	];
	const SAVED_HISTORY = [
		{ role: "user", content: "Remember codename ORION" },
		{ role: "assistant", content: "Stored ORION." },
	];

	it("R16 B1: a Direct API tab whose account was disabled keeps its conversation after its backend reports exited", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: DIRECT_ANTHROPIC,
			accountId: "acc_direct",
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: startSeq,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: startSeq, payload: { status: "ready", cwd: "/repo" } });

		expect(sidecar.invalidateAccount("acc_direct")).toBe(true);
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.command")).toBe(true));
		const get = coreState.calls.find(c => c.method === "sidecar.command");
		coreState.mockCore.emit(
			"sidecar.answer",
			{ tab, seq: get?.params.seq },
			new Uint8Array(
				Buffer.from(
					JSON.stringify({ type: "response", command: "get_messages", success: true, data: { messages: SAVED } }),
				),
			),
		);
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.kill")).toBe(true));
		// The stopped Direct API backend reports its exit after the stop.
		const killSeq = Number(coreState.calls.find(c => c.method === "sidecar.kill")?.params.seq);
		coreState.mockCore.emit("sidecar.status", { tab, cmd: killSeq, payload: { status: "exited", cwd: "/repo" } });
		expect(sidecar.status).toBe("exited");

		const opensBefore = coreState.calls.filter(c => c.method === "sidecar.open").length;
		const selected = selectAccount(sidecar, tab, {
			accountId: "acc_omp",
			modelId: "anthropic/claude-sonnet-4-6",
			backend: { kind: "omp" },
		});
		const open = await nextOpenReady(opensBefore);
		expect(open?.initialHistory).toEqual(SAVED_HISTORY);
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	it("R16 B2: a restored tab that never started keeps its saved conversation when its account goes first", async () => {
		coreState.answers.set("agent.persistedHistory", { messages: SAVED });
		const resumeHandle = { backend: DIRECT_ANTHROPIC, nativeId: "direct:saved-1" };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			backend: DIRECT_ANTHROPIC,
			accountId: "acc_direct",
			resumeHandle,
		});
		expect(sidecar.status).toBe("asleep");
		expect(sidecar.invalidateAccount("acc_direct")).toBe(true);

		const selected = selectAccount(sidecar, "tab-restored", {
			accountId: "acc_omp",
			modelId: "anthropic/claude-sonnet-4-6",
			backend: { kind: "omp" },
		});
		const open = await nextOpenReady(0);
		expect(open?.initialHistory).toEqual(SAVED_HISTORY);
		expect(coreState.calls.find(c => c.method === "agent.persistedHistory")?.params).toEqual({ resumeHandle });
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	it("R16 B2: a restored OMP tab that never started keeps its session's conversation when its account goes first", async () => {
		coreState.answers.set("agent.persistedHistory", { messages: SAVED });
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			accountId: "acc_omp",
		});
		(sidecar as { rememberSessionFile?: (path: string) => void }).rememberSessionFile?.("/sessions/a.jsonl");
		expect(sidecar.invalidateAccount("acc_omp")).toBe(true);

		const selected = selectAccount(sidecar, "tab-restored-omp", {
			accountId: "acc_direct",
			modelId: "claude-sonnet-4-6",
			backend: DIRECT_ANTHROPIC,
		});
		const open = await nextOpenReady(0);
		expect(open?.initialHistory).toEqual(SAVED_HISTORY);
		expect(coreState.calls.find(c => c.method === "agent.persistedHistory")?.params).toEqual({
			sessionPath: "/sessions/a.jsonl",
		});
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	it.each([
		CODEX_BACKEND,
		DIRECT_ANTHROPIC,
		{ kind: "provider_cli", provider: "antigravity" } as const,
		{ kind: "provider_cli", provider: "claude_code" } as const,
	])("opens $provider with its folder's current bot permission before starting", async backend => {
		for (const mode of ["always-ask", "write", null] as const) {
			const ready = Promise.withResolvers<void>();
			const sidecar = new SidecarManager({
				cwd: "/bot",
				fresh: true,
				backend,
				bridgeDir: "/bridge",
				omp: async () => ({ ok: false, error: "unused" }),
				botChatId: "bot",
				botChatPort: 8,
				botLaunch: async cwd => {
					expect(cwd).toBe("/bot");
					await ready.promise;
					return { args: [], env: {}, approvalMode: mode };
				},
			});
			try {
				const before = coreState.calls.length;
				sidecar.start();
				expect(coreState.calls.slice(before).some(call => call.method === "sidecar.start")).toBe(false);
				ready.resolve();
				await vi.waitFor(() =>
					expect(coreState.calls.slice(before).some(call => call.method === "sidecar.start")).toBe(true),
				);
				const calls = coreState.calls.slice(before);
				const open = calls.find(call => call.method === "sidecar.openBot");
				expect(open?.params.backend).toEqual(backend);
				expect(open?.params.approvalMode).toBe(mode ?? undefined);
				expect(calls.findIndex(call => call.method === "sidecar.openBot")).toBeLessThan(
					calls.findIndex(call => call.method === "sidecar.start"),
				);
			} finally {
				sidecar.dispose();
			}
		}
	});

	it("refuses to start a non-OMP lane when its folder permissions cannot be read", async () => {
		const sidecar = new SidecarManager({
			cwd: "/bot",
			fresh: true,
			backend: CODEX_BACKEND,
			omp: async () => ({ ok: false, error: "unused" }),
			botLaunch: async () => {
				throw new Error("Bot settings unavailable");
			},
		});
		try {
			sidecar.start();
			await vi.waitFor(() =>
				expect(sidecar.statusPayload).toMatchObject({ status: "error", message: "Bot settings unavailable" }),
			);
			expect(coreState.calls.some(call => ["sidecar.open", "sidecar.start"].includes(call.method))).toBe(false);
		} finally {
			sidecar.dispose();
		}
	});

	it("holds the pinned bot opener until a registered account is selected", () => {
		const path = "/bot/session.jsonl";
		const sidecar = new SidecarManager({
			cwd: "/bot",
			fresh: false,
			omp: async () => ({ ok: false, error: "unused" }),
			bridgeDir: "/bridge",
			botChatId: "bot",
			botChatPort: 8,
			botChatSessionPath: path,
			deferUntilAccount: true,
		});
		try {
			sidecar.restart(undefined, path);
			expect(sidecar.statusPayload).toMatchObject({ status: "waiting", needsAccount: true });
			expect(coreState.calls.some(c => c.method.startsWith("sidecar.open"))).toBe(false);
			expect(sidecar.applyAccountSelection({ accountId: "registered", backend: CODEX_BACKEND })).toBe(true);
			expect(coreState.calls.find(c => c.method === "sidecar.openBot")?.params).toMatchObject({
				accountId: "registered",
				backend: CODEX_BACKEND,
				botId: "bot",
				botChatPort: 8,
				sessionPath: path,
			});
			expect(sidecar.needsAccount).toBe(false);
		} finally {
			sidecar.dispose();
		}
	});

	it("R16 B4: a saved Direct API tab from before accounts, held at needs_account, resumes its own journal under the picked account", async () => {
		const resumeHandle = { backend: DIRECT_ANTHROPIC, nativeId: "direct:legacy-1" };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			backend: DIRECT_ANTHROPIC,
			resumeHandle,
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: startSeq,
			payload: {
				status: "error",
				cwd: "/repo",
				code: "needs_account",
				message: "No account configured. Add an account to start a session.",
				needsAccount: true,
			},
		});
		expect(sidecar.status).toBe("error");

		const selected = selectAccount(sidecar, tab, {
			accountId: "acc_direct",
			modelId: "claude-sonnet-4-6",
			backend: DIRECT_ANTHROPIC,
		});
		const open = await nextOpenReady(1);
		expect(open?.accountId).toBe("acc_direct");
		expect(open?.backend).toEqual(DIRECT_ANTHROPIC);
		expect(open?.resumeHandle).toEqual(resumeHandle);
		expect(open?.initialHistory).toBeUndefined();
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	it("R16 B2a: a restored tab names its saved session to the core, which keeps it if the account's profile is removed", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			accountId: "acc_omp_isolated",
		});
		(sidecar as { rememberSessionFile?: (path: string) => void }).rememberSessionFile?.(
			"/accounts/omp/acc_omp_isolated/sessions/a.jsonl",
		);
		await vi.waitFor(() =>
			expect(coreState.calls.find(c => c.method === "agent.keepSavedSession")?.params).toEqual({
				sessionPath: "/accounts/omp/acc_omp_isolated/sessions/a.jsonl",
			}),
		);
		sidecar.dispose();
	});

	it("R16 B4: a Direct API tab held for an account picks one of another provider: its journal is read and handed over", async () => {
		coreState.answers.set("agent.persistedHistory", { messages: SAVED });
		const resumeHandle = { backend: DIRECT_ANTHROPIC, nativeId: "direct:legacy-2" };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			backend: DIRECT_ANTHROPIC,
			resumeHandle,
			deferUntilAccount: true,
		});
		const openai = { kind: "direct_api" as const, provider: "open_ai" as const };
		const selected = selectAccount(sidecar, "tab-legacy-openai", {
			accountId: "acc_openai",
			modelId: "gpt-5",
			backend: openai,
		});
		const open = await nextOpenReady(0);
		expect(open?.backend).toEqual(openai);
		expect(open?.resumeHandle).toBeUndefined();
		expect(open?.initialHistory).toEqual(SAVED_HISTORY);
		expect(coreState.calls.find(c => c.method === "agent.persistedHistory")?.params).toEqual({ resumeHandle });
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	it("a held Direct API tab whose journal account B owns, picked onto A: B's conversation is handed over, not resumed", async () => {
		coreState.answers.set("agent.persistedHistory", { messages: SAVED });
		const resumeHandle = { backend: DIRECT_ANTHROPIC, nativeId: "direct:owned-b", metadata: { accountId: "acc_b" } };
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			backend: DIRECT_ANTHROPIC,
			resumeHandle,
			deferUntilAccount: true,
		});
		const selected = selectAccount(sidecar, "tab-held-b-to-a", {
			accountId: "acc_a",
			modelId: "claude-sonnet-4-6",
			backend: DIRECT_ANTHROPIC,
		});
		const open = await nextOpenReady(0);
		expect(open?.accountId).toBe("acc_a");
		expect(open?.resumeHandle).toBeUndefined();
		expect(open?.initialHistory).toEqual(SAVED_HISTORY);
		expect(coreState.calls.find(c => c.method === "agent.persistedHistory")?.params).toEqual({ resumeHandle });
		await expect(selected).resolves.toEqual({ ok: true, error: null });
		sidecar.dispose();
	});

	it.each([
		["Direct API", DIRECT_ANTHROPIC],
		["Provider CLI", CODEX_BACKEND],
	])(
		"a held %s tab picked onto B, the account that owns its session, resumes that session itself",
		async (_, backend) => {
			const resumeHandle = { backend, nativeId: "owned-by-b", cwd: "/repo", metadata: { accountId: "acc_b" } };
			const sidecar = new SidecarManager({
				omp: async () => ({ ok: false, error: "omp not needed" }),
				cwd: "/repo",
				fresh: false,
				backend,
				resumeHandle,
				deferUntilAccount: true,
			});
			const selected = selectAccount(sidecar, "tab-held-b-to-b", { accountId: "acc_b", modelId: "m-1", backend });
			const open = await nextOpenReady(0);
			expect(open?.accountId).toBe("acc_b");
			expect(open?.resumeHandle).toEqual(resumeHandle);
			expect(open?.initialHistory).toBeUndefined();
			expect(coreState.calls.some(c => c.method === "agent.persistedHistory")).toBe(false);
			await expect(selected).resolves.toEqual({ ok: true, error: null });
			sidecar.dispose();
		},
	);

	it("a tab held for the account that owns its session resumes it on a restart once that account is enabled again", async () => {
		const resumeHandle = {
			backend: CODEX_BACKEND,
			nativeId: "thread-b",
			cwd: "/repo",
			metadata: { accountId: "acc_b" },
		};
		let enabled = false;
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: false,
			backend: CODEX_BACKEND,
			resumeHandle,
			deferUntilAccount: true,
			resolveHeldAccount: () =>
				enabled
					? { accountId: "acc_b", backend: CODEX_BACKEND, modelSpec: "gpt-5.4", subProvider: null, env: {} }
					: undefined,
		});
		const mirrored: unknown[] = [];
		sidecar.on("agentBackend", payload => mirrored.push(payload));
		// What a paired device's Restart (`tab.restart`) calls on the host's tab.
		sidecar.restart();
		expect(sidecar.statusPayload).toMatchObject({ status: "waiting", needsAccount: true });
		expect(coreState.calls.some(c => c.method === "sidecar.open")).toBe(false);
		enabled = true;
		sidecar.restart();
		const open = await nextOpenReady(0);
		expect(open?.accountId).toBe("acc_b");
		expect(open?.resumeHandle).toEqual(resumeHandle);
		expect(sidecar.needsAccount).toBe(false);
		// The pool's binding follows (sidecar-pool.ts mirrors `agentBackend` into `recordTabSelection`).
		expect(mirrored).toEqual([{ backend: CODEX_BACKEND, accountId: "acc_b", model: "gpt-5.4", subProvider: null }]);
		sidecar.dispose();
	});

	it("R16 B5: a mail that woke the tab with the prior conversation survives the next switch with its reply", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: startSeq,
			spawnId: startSeq,
			wrapped: false,
			executionHost: "agent",
			pid: null,
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: startSeq, payload: { status: "ready", cwd: "/repo" } });
		const read = sidecar.snapshotHistoryForSwitch(1_000);
		await vi.waitFor(() => expect(coreState.calls.some(c => c.method === "sidecar.command")).toBe(true));
		const get = coreState.calls.find(c => c.method === "sidecar.command");
		const handed =
			"Continue this conversation seamlessly. Prior conversation history before account switch:\nUser: Remember codename ORION\nAssistant: Stored ORION.\n\nCurrent user message:\n";
		const messages = [
			{
				role: "custom",
				customType: "momo.mail",
				display: true,
				content: [
					{ type: "text", text: handed },
					{ type: "text", text: "[Mail from worker] Which codename should the release use?" },
				],
			},
			{ role: "assistant", content: [{ type: "text", text: "Use ORION." }] },
			{ role: "custom", customType: "other.extension", display: true, content: "not a turn" },
		];
		coreState.mockCore.emit(
			"sidecar.answer",
			{ tab, seq: get?.params.seq },
			new Uint8Array(
				Buffer.from(
					JSON.stringify({ type: "response", command: "get_messages", success: true, data: { messages } }),
				),
			),
		);
		const snapshot = await read;
		expect(snapshot.ok).toBe(true);
		const history = snapshot.ok ? snapshot.history : [];
		expect(history).toHaveLength(2);
		expect(history[0]?.role).toBe("user");
		expect(history[0]?.content).toContain("Remember codename ORION");
		expect(history[0]?.content).toContain("Which codename should the release use?");
		expect(history[1]).toEqual({ role: "assistant", content: "Use ORION." });
		sidecar.dispose();
	});

	it("R13-6: an error tab that never held a conversation (first launch failed) may switch", async () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: CODEX_BACKEND,
		});
		sidecar.start();
		const tab = String(coreState.calls.find(c => c.method === "sidecar.open")?.params.tab);
		const startSeq = Number(coreState.calls.find(c => c.method === "sidecar.start")?.params.seq);
		coreState.mockCore.emit("sidecar.status", {
			tab,
			cmd: startSeq,
			payload: { status: "error", cwd: "/repo", message: "bad credentials" },
		});
		expect(sidecar.status).toBe("error");
		await expect(sidecar.snapshotHistoryForSwitch(1_000)).resolves.toEqual({ ok: true, history: [] });
		sidecar.dispose();
	});
});

/**
 * A tab on another backend names its session only in the lane's `sidecar.resumeHandle` (never `sidecar.session`):
 * SidecarManager turns a verified handle into the tab's `"session"`, so a paired device's tab holds its native id, the
 * host keeps it when the idle grace closes the tab, and the device's reopen continues it. ⌘N's `null` clears it.
 */
describe("a tab on another backend's native session from its lane's resume handle", () => {
	const DIRECT_HANDLE = { backend: DIRECT_ANTHROPIC, nativeId: "direct:abc", cwd: "/repo" };
	/** Lane `tab` tells main its resume handle (fenced by its last command), as the core's agent lane does. */
	const tellHandle = (tab: string, resumeHandle: unknown) => {
		const cmd = coreState.calls.findLast(c => c.params.tab === tab && typeof c.params.seq === "number")?.params.seq;
		coreState.mockCore.emit("sidecar.resumeHandle", { tab, cmd: cmd ?? 2, resumeHandle });
	};
	const laneOf = (index = -1) =>
		String(coreState.calls.filter(c => c.method === "sidecar.open").at(index)?.params.tab);

	afterEach(() => {
		vi.useRealTimers();
		coreState.mockCore.reset();
	});

	it("names the verified native id once, an empty session on ⌘N, and nothing for an OMP tab or a foreign handle", () => {
		const sidecar = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
			backend: DIRECT_ANTHROPIC,
		});
		const sessions: unknown[] = [];
		sidecar.on("session", identity => sessions.push(identity));
		sidecar.start();
		const tab = laneOf();

		// Turn 1 mints the id; every later turn reports the same handle again.
		tellHandle(tab, DIRECT_HANDLE);
		tellHandle(tab, DIRECT_HANDLE);
		expect(sessions).toEqual([{ sessionId: "direct:abc", sessionFile: "direct:abc" }]);
		// A handle of another backend owns no session of this tab.
		tellHandle(tab, { backend: CODEX_BACKEND, nativeId: "thread-9" });
		expect(sessions).toHaveLength(1);
		// ⌘N: the new conversation has no handle yet.
		tellHandle(tab, null);
		tellHandle(tab, null);
		expect(sessions).toEqual([{ sessionId: "direct:abc", sessionFile: "direct:abc" }, {}]);
		expect(sidecar.resumeHandle).toBeUndefined();
		sidecar.dispose();

		// A stock omp's tab names its session in `sidecar.session` only.
		const omp = new SidecarManager({
			omp: async () => ({ ok: false, error: "omp not needed" }),
			cwd: "/repo",
			fresh: true,
		});
		const ompSessions: unknown[] = [];
		omp.on("session", identity => ompSessions.push(identity));
		omp.start();
		const ompTab = laneOf();
		tellHandle(ompTab, DIRECT_HANDLE);
		tellHandle(ompTab, null);
		expect(ompSessions).toEqual([]);
		omp.dispose();
	});

	it("a paired device's tab: Turn 1's id survives the idle grace close and reopens; ⌘N clears it", async () => {
		vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
		const { LocalHostServices } = await import("./remote/host-services");
		const work = await mkdtemp(join(tmpdir(), "momo-native-host-"));
		const started = new RealCoreProcess({ binary: () => nativeBinPath("momo-core") });
		started.userDataDir = work;
		const managers: Array<InstanceType<typeof SidecarManager>> = [];
		const restores: unknown[] = [];
		const services = new LocalHostServices({
			createSidecar: (cwd, kind, fresh, _origin, _tab, restore) => {
				restores.push(restore);
				const sidecar = new SidecarManager({
					omp: async () => ({ ok: false, error: "omp not needed" }),
					cwd,
					kind,
					fresh,
					backend: restore?.backend ?? DIRECT_ANTHROPIC,
					resumeHandle: restore?.resumeHandle,
					accountId: restore?.accountId ?? "acct-claude",
					model: restore?.model ?? "claude-haiku-4-5",
				});
				managers.push(sidecar);
				return sidecar;
			},
			hostName: () => "Host B",
			sessionIndex: {
				list: async () => [],
				relist: () => {},
				searchContent: async () => [],
				kindFor: async () => "agent",
				recordedCwd: async () => null,
				deleteSession: async () => {},
				moveSession: async (path: string) => path,
				sessionsDir: join(work, "sessions"),
				readMessages: async () => [],
			},
			renameStoredSession: async () => {},
			defaultWorkspace: () => work,
			macPermissions: { status: async () => null, request: async () => null },
			launchProfiles: { launchProfile: () => ({}), updateLaunchProfile: () => ({}) },
			machine: { abortBenchmark: async () => {}, abortModelSetup: async () => {} } as never,
			localTabs: {
				sessionOwner: () => null,
				sessionOwnerIsLive: () => false,
				sessionRunning: () => false,
				commandForSession: async () => {
					throw new Error("no window tab");
				},
				closeSessionTab: async () => true,
				noteSessionName: () => {},
				allSidecars: () => [],
				viewForDevice: () => null,
				stopSession: async () => {},
				windowSessionFiles: () => new Set(),
				noteTouched: () => {},
				notePrompted: () => {},
				beginMove: () => () => {},
			},
			trashItem: async () => {},
			graceMs: 1_000,
		});
		const device = (id = "device-x") => {
			const events: Array<{ event: string; data: unknown }> = [];
			const peer = { deviceId: id, name: id, staticPub: "pub", nodeId: `n-${id}`, login: null, pairedAt: 0 };
			const conn = {
				peer,
				emit: (event: string, data: unknown) => void events.push({ event, data }),
				tabEvent: (_tab: number, rtab: string, name: string, arg: unknown) =>
					void events.push({ event: "tab.event", data: { rtab, name, arg } }),
				flushTab() {},
				dropTab() {},
				close() {},
			};
			const sessions = () =>
				events
					.map(entry => entry.data as { name?: string; arg?: unknown })
					.filter(data => data?.name === "session")
					.map(data => data.arg);
			return { peer, conn, sessions };
		};
		const disposed = (index: number) =>
			coreState.calls.some(c => c.method === "sidecar.dispose" && c.params.tab === laneOf(index));
		try {
			coreState.real.core = started;
			const x = device();
			await services.call(x.peer, "tab.open", { rtab: "t1", cwd: work, fresh: true }, x.conn as never);
			await services.call(x.peer, "tab.start", { rtab: "t1" }, x.conn as never);
			// Turn 1 on the Direct API lane mints the native session: the device's tab holds it for its reconnect.
			const handle = { backend: DIRECT_ANTHROPIC, nativeId: "direct:abc", cwd: work };
			tellHandle(laneOf(0), handle);
			expect(x.sessions()).toEqual([{ sessionId: "direct:abc", sessionFile: "direct:abc" }]);

			// The device goes away; the idle grace closes the tab and keeps its native session for that device.
			services.disconnected(x.peer as never, x.conn as never);
			vi.advanceTimersByTime(1_000);
			expect(disposed(0)).toBe(true);

			// Another device never reopens it, and an id this device's tab never held opens nothing.
			for (const [other, sessionPath] of [
				[device("device-y"), "direct:abc"],
				[device(), "direct:forged"],
			] as const) {
				const refused = await services
					.call(other.peer, "tab.open", { rtab: "r", cwd: work, sessionPath }, other.conn as never)
					.catch((error: unknown) => error);
				expect(ipcErrorCode(refused)).toBe("session_not_open");
			}
			expect(managers).toHaveLength(1);

			const back = device();
			const reopened = await services.call(
				back.peer,
				"tab.open",
				{ rtab: "t1", cwd: "/elsewhere", sessionPath: "direct:abc" },
				back.conn as never,
			);
			expect(reopened).toEqual({ cwd: work, kind: "agent", attached: false });
			expect(restores[1]).toEqual({
				cwd: work,
				kind: "agent",
				backend: DIRECT_ANTHROPIC,
				resumeHandle: handle,
				accountId: "acct-claude",
				model: "claude-haiku-4-5",
			});
			await services.call(back.peer, "tab.start", { rtab: "t1" }, back.conn as never);
			const reopenedLane = laneOf(1);
			expect(
				coreState.calls.find(c => c.method === "sidecar.open" && c.params.tab === reopenedLane)?.params,
			).toMatchObject({
				backend: DIRECT_ANTHROPIC,
				resumeHandle: handle,
				accountId: "acct-claude",
				model: "claude-haiku-4-5",
			});
			// The lane reports the handle it resumed: the same session, so the device hears nothing new.
			tellHandle(reopenedLane, handle);
			expect(back.sessions()).toEqual([]);

			// ⌘N: the new conversation has no handle; the device's tab drops the old id, and the grace close keeps none.
			tellHandle(reopenedLane, null);
			expect(back.sessions()).toEqual([{}]);
			services.disconnected(back.peer as never, back.conn as never);
			vi.advanceTimersByTime(1_000);
			expect(disposed(1)).toBe(true);
			const again = device();
			const refused = await services
				.call(again.peer, "tab.open", { rtab: "t1", cwd: work, sessionPath: "direct:abc" }, again.conn as never)
				.catch((error: unknown) => error);
			expect(ipcErrorCode(refused)).toBe("session_not_open");
		} finally {
			for (const sidecar of managers) sidecar.dispose();
			coreState.real.core = null;
			await started.stop();
			await rm(work, { recursive: true, force: true });
		}
	});
});

/**
 * Item 160: a tab on Claude Code or Antigravity answers the app's host-level asks (Settings' five agent sections,
 * skills, hooks, context files, MCP servers, roles, usage, providers, directories, security, omp's worktrees and update
 * check) instead of passing them to its lane, which refuses every omp command with `unsupported_backend_command`.
 */
describe("a provider CLI tab's host-level commands", () => {
	const CLAUDE: IpcAgentBackendId = { kind: "provider_cli", provider: "claude_code" };
	const ANTIGRAVITY: IpcAgentBackendId = { kind: "provider_cli", provider: "antigravity" };
	const opened: Array<InstanceType<typeof SidecarManager>> = [];
	/** What a folder read reads on disk: `stock-helper/folder.ts`'s method for the tab's folder. */
	const FOLDER_READS = [
		[{ type: "get_settings_schema" }, "folder.settingsSchema", {}],
		[{ type: "get_settings", paths: ["theme"] }, "folder.settings", { paths: ["theme"] }],
		[{ type: "get_skills" }, "folder.skills", {}],
		[{ type: "get_skill_detail", name: "review" }, "folder.skillDetail", { name: "review" }],
		[{ type: "get_hooks" }, "folder.hooks", {}],
		[{ type: "get_context_files" }, "folder.contextFiles", {}],
		[{ type: "get_mcp_servers" }, "folder.mcpServers", {}],
		[{ type: "get_security_dashboard" }, "folder.securityDashboard", {}],
		[{ type: "get_security_scan", scanId: "scan-1" }, "folder.securityScan", { scanId: "scan-1" }],
	] as const;

	afterEach(() => {
		for (const sidecar of opened.splice(0)) sidecar.dispose();
		coreState.mockCore.reset();
		stockState.calls.length = 0;
		stockState.refuse = null;
	});

	/** A tab whose lane is up: `backend` undefined is an omp tab (with its bridge), else a lane of that backend. */
	function readyTab(cwd: string, backend?: IpcAgentBackendId, omp = false) {
		const sidecar = new SidecarManager({
			omp: async () =>
				omp
					? {
							ok: true,
							runtime: { bin: "omp", version: "19.2.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
						}
					: { ok: false, error: "omp is not installed" },
			cwd,
			fresh: true,
			...(backend ? { backend } : {}),
		});
		opened.push(sidecar);
		const before = coreState.calls.length;
		sidecar.start();
		const tab = String(coreState.calls.slice(before).find(c => c.method === "sidecar.open")?.params.tab);
		coreState.mockCore.emit("sidecar.spawned", {
			tab,
			cmd: 2,
			spawnId: 1,
			wrapped: false,
			...(backend ? { executionHost: "agent" } : {}),
		});
		coreState.mockCore.emit("sidecar.status", { tab, cmd: 2, payload: { status: "ready", cwd } });
		expect(sidecar.status).toBe("ready");
		return Object.assign(sidecar, { tabId: tab });
	}

	function clientOf(sidecar: InstanceType<typeof SidecarManager>) {
		const rpc = sidecar.rpcClient;
		if (!rpc) throw new Error("no client");
		return rpc;
	}

	/** What a tab asked its own lane, but for `get_session_mcp`: the MCP list's "what this tab's backend gets" (#186). */
	const laneCommands = () =>
		coreState.calls.filter(
			c => c.method === "sidecar.command" && (c.params.command as { type?: string })?.type !== "get_session_mcp",
		);

	/** `command` on `rpc`, the lane answering a `get_session_mcp` it asks on the way as the real one does. */
	async function folderRead(sidecar: ReturnType<typeof readyTab>, command: RpcCommand): Promise<RpcResponse> {
		const before = coreState.calls.length;
		const answer = clientOf(sidecar).command(command as never);
		if (command.type === "get_mcp_servers") {
			const asked = await vi.waitFor(() => {
				const found = coreState.calls
					.slice(before)
					.find(
						c =>
							c.method === "sidecar.command" &&
							(c.params.command as { type?: string })?.type === "get_session_mcp",
					);
				if (!found) throw new Error("the lane was not asked");
				return found;
			});
			const response = {
				type: "response",
				command: "get_session_mcp",
				success: true,
				data: { backend: "claude_code", servers: [] },
			};
			coreState.mockCore.emit(
				"sidecar.answer",
				{ tab: sidecar.tabId, cmd: 2, seq: asked.params.seq },
				new Uint8Array(Buffer.from(JSON.stringify(response), "utf8")),
			);
		}
		return answer;
	}

	it("creates a workspace from a Codex tab and removes a legacy worktree from Claude without omp", async () => {
		const home = await realpath(await mkdtemp(join(tmpdir(), "momo-native-worktree-")));
		const repo = join(home, "repo");
		vi.stubEnv("MOMO_TEST_MOMO_HOME", home);
		const started = new RealCoreProcess({ binary: () => nativeBinPath("momo-core") });
		started.userDataDir = home;
		coreState.real.core = started;
		try {
			await initRepo(repo);
			const codex = clientOf(readyTab(repo, CODEX_BACKEND));
			const made = await codex.command({ type: "worktree_create", name: "ui-probe", prepare: false });
			const workspace = join(home, "momo", "workspaces", "repo", "ui-probe");
			expect(made).toMatchObject({ success: true, data: { path: workspace, branch: "momo/ui-probe" } });
			expect(gitSync(workspace, "branch", "--show-current")).toBe("momo/ui-probe");
			const legacy = await stockShapedWorktree(repo, join(home, ".omp", "wt"), "gui-legacy");
			for (const backend of [
				CODEX_BACKEND,
				CLAUDE,
				ANTIGRAVITY,
				{ kind: "direct_api", provider: "anthropic" },
			] as const) {
				const tab = clientOf(readyTab(workspace, backend));
				expect(await tab.command({ type: "get_git_status" })).toMatchObject({
					success: true,
					data: { isRepo: true, branch: "momo/ui-probe", staged: 0, unstaged: 0, untracked: 0 },
				});
			}
			expect(
				await codex.command({ type: "autopilot_branch_status", root: repo, base: "HEAD", branch: "momo/ui-probe" }),
			).toMatchObject({
				success: true,
				data: { ahead: 0, behind: 0 },
			});
			// The shared Changes handlers also enforce the same nested-repository boundary on a standalone tab.
			const outside = { type: "get_git_changes", repo: "../outside" } as const;
			expect(await codex.command(outside)).toMatchObject({
				success: false,
				code: "invalid_path",
			});
			for (const target of [{ path: workspace, branch: "momo/ui-probe" }, legacy]) {
				const tab = clientOf(readyTab(target.path, CLAUDE));
				expect(await tab.command({ type: "get_git_status" })).toMatchObject({
					success: true,
					data: { branch: target.branch },
				});
				expect(await tab.command({ type: "worktree_removal_preview", ...target })).toMatchObject({ success: true });
				expect(await tab.command({ type: "worktree_remove", ...target })).toMatchObject({ success: true });
				expect(await pathExists(target.path)).toBe(false);
			}
			expect(laneCommands()).toEqual([]);
		} finally {
			coreState.real.core = null;
			await started.stop();
			vi.unstubAllEnvs();
			await rm(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
		}
	}, 60_000);

	/** One registered Claude Code account with its cached models, as the core's `accounts.list` answers. */
	const ACCOUNTS = {
		revision: 1,
		accounts: [
			{
				id: "acc-claude",
				kind: "provider_cli",
				backend: CLAUDE,
				label: "Work",
				enabled: true,
				storage: { kind: "managed_cli_home", isolated: true },
				cachedModels: [
					{ id: "claude-opus-5-5", name: "Claude Opus 5.5", provider: "anthropic" },
					{ id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", provider: "anthropic" },
				],
				status: { state: "ready" },
				createdAtMs: 1,
				updatedAtMs: 1,
			},
		],
	};

	it.each([
		["Claude Code", CLAUDE],
		["Antigravity", ANTIGRAVITY],
	])("with zero omp tabs, %s reads its own folder's data on disk and never asks its lane", async (_name, backend) => {
		const tab = readyTab("/repo", backend);
		const rpc = clientOf(tab);
		for (const [command, method, extra] of FOLDER_READS) {
			const response = await folderRead(tab, command as RpcCommand);
			expect(response, command.type).toMatchObject({ success: true, data: { method } });
			expect(stockState.calls.at(-1), command.type).toEqual({ method, params: { cwd: "/repo", ...extra } });
		}
		await expect(rpc.command({ type: "get_directories" })).resolves.toMatchObject({
			success: true,
			data: { directories: [{ path: "/repo", primary: true }] },
		});
		await expect(rpc.command({ type: "get_agent_worktrees" })).resolves.toMatchObject({ data: { entries: [] } });
		await expect(rpc.command({ type: "clear_agent_worktrees" } as never)).resolves.toMatchObject({
			success: true,
			data: { removed: 0, failed: 0 },
		});
		await expect(rpc.command({ type: "get_omp_update" })).resolves.toMatchObject({ data: { installed: false } });
		// A change needs an omp to make it: refused by name, not as the lane's raw "only available on the OMP backend".
		const write = await rpc.command({ type: "set_setting", path: "x", value: 1 } as never);
		expect(write).toMatchObject({ success: false, code: "omp_required" });
		expect(laneCommands()).toEqual([]);
	});

	it("answers a tab on another backend's host commands without a bridge instead of the lane's OMP-only refusal (#142)", async () => {
		const rpc = clientOf(readyTab("/repo", CLAUDE));
		// omp's pins file through the stock helper while no omp tab runs.
		await expect(
			rpc.command({ type: "set_session_pinned", sessionId: "s-1", pinned: true } as never),
		).resolves.toMatchObject({ success: true });
		expect(stockState.calls.at(-1)).toEqual({
			method: "sessions.setPinned",
			params: { sessionId: "s-1", pinned: true },
		});
		// Speech needs omp's model or the person's service: refused by name, not by the lane.
		await expect(rpc.command({ type: "synthesize_speech", text: "hi" } as never)).resolves.toMatchObject({
			success: false,
			code: "omp_required",
		});
		expect(laneCommands()).toEqual([]);
	});

	it("with zero omp tabs, usage reads the core's ledger and providers the accounts registered in Momo", async () => {
		const ledger = { source: "ledger", reports: [{ provider: "anthropic", account: "Work", limits: [] }] };
		coreState.answers.set("usage.reports", ledger);
		coreState.answers.set("accounts.list", ACCOUNTS);
		const rpc = clientOf(readyTab("/repo", ANTIGRAVITY));
		await expect(rpc.command({ type: "get_usage" })).resolves.toMatchObject({ success: true, data: ledger });
		const providers = await rpc.command({ type: "get_providers" } as never);
		expect(providers).toMatchObject({
			success: true,
			data: {
				providers: [{ id: "anthropic", authenticated: true, account: "Claude Code", modelCount: 2 }],
				models: [
					{ provider: "anthropic", id: "claude-opus-5-5", name: "Claude Opus 5.5" },
					{ provider: "anthropic", id: "claude-sonnet-5-5", name: "Claude Sonnet 5.5" },
				],
			},
		});
		// The worker setup calls this before setting the model inherited from its bot.
		await expect(rpc.command({ type: "get_available_models" })).resolves.toMatchObject({
			success: true,
			data: { models: [{ id: "claude-opus-5-5" }, { id: "claude-sonnet-5-5" }] },
		});
		expect(laneCommands()).toEqual([]);
	});

	it("a signed-out account never hides the models of a ready account of the same provider", async () => {
		const [ready] = ACCOUNTS.accounts;
		const expired = { ...ready, id: "acc-old", label: "Old", status: { state: "needs_auth" } };
		coreState.answers.set("accounts.list", { revision: 2, accounts: [expired, ready] });
		const rpc = clientOf(readyTab("/repo", ANTIGRAVITY));
		const providers = await rpc.command({ type: "get_providers" } as never);
		expect(providers).toMatchObject({
			success: true,
			data: {
				providers: [{ id: "anthropic", authenticated: true, account: "Claude Code · #claude", modelCount: 2 }],
				models: [
					{ provider: "anthropic", id: "claude-opus-5-5" },
					{ provider: "anthropic", id: "claude-sonnet-5-5" },
				],
			},
		});
	});

	it("with omp not installed, a folder read says omp is unavailable instead of showing nothing there", async () => {
		const { OmpUnavailableError } = await import("./omp-availability");
		stockState.refuse = new OmpUnavailableError("omp is not installed yet");
		const rpc = clientOf(readyTab("/repo", CLAUDE));
		await expect(rpc.command({ type: "get_skills" })).resolves.toMatchObject({
			success: false,
			code: "omp_unavailable",
		});
		await expect(rpc.command({ type: "get_directories" })).resolves.toMatchObject({ success: true });
	});

	it("never answers a folder's read from an omp tab in another folder, and asks its own folder's omp tab", async () => {
		const elsewhere = readyTab("/project-b");
		const elsewhereAsked = vi.spyOn(clientOf(elsewhere), "command").mockImplementation(async command => ({
			type: "response",
			command: command.type,
			success: true,
			data: { from: "project-b" },
		}));
		const own = readyTab("/project-a", CLAUDE);
		const rpc = clientOf(own);
		for (const [command, method] of FOLDER_READS) {
			const response = await folderRead(own, command as RpcCommand);
			expect(response, command.type).toMatchObject({ success: true, data: { method } });
			expect(stockState.calls.at(-1)?.params.cwd, command.type).toBe("/project-a");
		}
		expect(elsewhereAsked).not.toHaveBeenCalled();
		// Usage is the user's, whichever folder: another folder's live omp answers it.
		await expect(rpc.command({ type: "get_usage" }, 5_000)).resolves.toMatchObject({ data: { from: "project-b" } });
		expect(elsewhereAsked).toHaveBeenCalledWith(expect.objectContaining({ type: "get_usage" }), 5_000);

		const here = readyTab("/project-a");
		const hereAsked = vi
			.spyOn(clientOf(here), "command")
			.mockResolvedValue({ type: "response", command: "get_skills", success: true, data: { from: "project-a" } });
		const before = stockState.calls.length;
		await expect(rpc.command({ type: "get_skills" })).resolves.toMatchObject({ data: { from: "project-a" } });
		// The directories are this tab's own, not the session of the omp tab beside it.
		await expect(rpc.command({ type: "get_directories" })).resolves.toMatchObject({
			data: { directories: [{ path: "/project-a", primary: true }] },
		});
		expect(hereAsked).toHaveBeenCalledTimes(1);
		expect(stockState.calls.length).toBe(before);
		expect(elsewhereAsked).toHaveBeenCalledTimes(1);
		expect(laneCommands()).toEqual([]);
	});

	it("forgets the conversation's handle when the lane starts a new one (⌘N)", async () => {
		const sidecar = readyTab("/repo", ANTIGRAVITY);
		const handles: unknown[] = [];
		sidecar.on("resumeHandle", handle => handles.push(handle));
		const handle = { backend: ANTIGRAVITY, nativeId: "conv-1", cwd: "/repo" };
		coreState.mockCore.emit("sidecar.resumeHandle", { tab: sidecar.tabId, cmd: 2, resumeHandle: handle });
		coreState.mockCore.emit("sidecar.resumeHandle", { tab: sidecar.tabId, cmd: 2, resumeHandle: null });
		expect(handles).toEqual([handle, null]);
	});

	it("still sends the tab's own conversation commands to its lane", async () => {
		const cli = readyTab("/repo", CLAUDE);
		void cli.rpcClient?.command({ type: "new_session" }).catch(() => {});
		void cli.rpcClient?.command({ type: "agent_control_worker", from: "Boss" } as never).catch(() => {});
		await Promise.resolve();
		expect(laneCommands().map(c => (c.params.command as { type: string }).type)).toEqual([
			"new_session",
			"agent_control_worker",
		]);
	});
});
