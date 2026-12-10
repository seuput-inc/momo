import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { setTranscriptionTargets } from "../transcription-target";
import { type AgentHostContext, agentHostCommand, registeredProviders, withSessionMcp } from "./agent-host";

/** What the MCP handlers told the core's `pool.mcpChanged` (every live session follows, pool/mcp_live.rs). */
const mcpChanges = vi.hoisted((): unknown[] => []);
vi.mock("../core/process", async importOriginal => ({
	...(await importOriginal<typeof import("../core/process")>()),
	core: () => ({
		call: async (method: string, params: unknown) => {
			if (method === "pool.mcpChanged") mcpChanges.push(params);
			return { result: null };
		},
	}),
}));

/** A tab on another backend's host context: `ompTab` is a ready omp tab of this computer, or none. */
function hostCtx(ompTab: { command: ReturnType<typeof vi.fn> } | null = null) {
	const stock = vi.fn(async (_method: string, _params: Record<string, unknown>) => ({ pinned: true }) as never);
	const ctx: AgentHostContext = {
		lane: vi.fn(async () => ({ type: "response", command: "x", success: true }) as RpcResponse),
		cwd: "/repo",
		ompTab: () => ompTab as never,
		omp: async () => null,
		stock,
		core: vi.fn(async () => ({}) as never),
	};
	return { ctx, stock };
}

function ompTab() {
	return {
		command: vi.fn(
			async (command: RpcCommand) =>
				({ type: "response", command: command.type, success: true, data: "from omp" }) as RpcResponse,
		),
	};
}

function account(id: string, provider: string, modelProvider: string, modelId: string, state = "ready") {
	return {
		id,
		kind: "provider_cli",
		backend: { kind: "provider_cli", provider },
		label: id,
		enabled: true,
		identity: null,
		storage: { kind: "managed_cli_home", isolated: true },
		customBaseUrl: null,
		cachedModels: [{ id: modelId, name: modelId, provider: modelProvider, reasoning: true }],
		status: { state },
		createdAtMs: 1,
		updatedAtMs: 1,
	};
}

describe("registeredProviders", () => {
	it("names the account each model runs on, a signed-in one before an expired sibling", () => {
		const { models } = registeredProviders({
			revision: 1,
			accounts: [
				account("acc_claude_expired", "claude_code", "anthropic", "claude-opus-5-5", "needs_auth"),
				account("acc_claude", "claude_code", "anthropic", "claude-opus-5-5"),
				account("acc_agy", "antigravity", "google", "gemini-4-neon"),
				account("acc_codex", "codex", "openai-codex", "gpt-6.2-astra"),
			],
		});
		// A `set_model` of a row (the picker, `momo_session_open`) carries its account, so main switches the tab onto
		// that account's backend instead of setting `gemini-4-neon` on Claude Code.
		expect(
			models.map(model => [`${model.provider}/${model.id}`, (model as { accountId?: string }).accountId]),
		).toEqual([
			["anthropic/claude-opus-5-5", "acc_claude"],
			["google/gemini-4-neon", "acc_agy"],
			["openai-codex/gpt-6.2-astra", "acc_codex"],
		]);
	});
});

/** The host-level commands a tab on another backend answers without a bridge of its own (#142). */
describe("agentHostCommand on a tab with no omp", () => {
	afterEach(() => setTranscriptionTargets(null));

	it("leaves the approval mode to the tab's own lane, even beside an omp tab", () => {
		const { ctx } = hostCtx(ompTab());
		const command = { type: "set_setting", path: "tools.approvalMode", value: "yolo" } as RpcCommand;
		expect(agentHostCommand(command, ctx)).toBeUndefined();
		// Another setting is omp's own: an omp tab makes the change.
		expect(agentHostCommand({ type: "set_setting", path: "x", value: 1 } as RpcCommand, ctx)).toBeDefined();
	});

	it("pins a session in omp's pins file through an omp tab, else the stock helper", async () => {
		const tab = ompTab();
		const command = { id: "1", type: "set_session_pinned", sessionId: "s-1", pinned: true } as RpcCommand;
		const viaTab = await agentHostCommand(command, hostCtx(tab).ctx);
		expect(viaTab?.data).toBe("from omp");
		expect(tab.command).toHaveBeenCalledWith(command, undefined);

		const { ctx, stock } = hostCtx();
		const response = await agentHostCommand(command, ctx);
		expect(response).toMatchObject({ success: true, data: { pinned: true } });
		expect(stock).toHaveBeenCalledWith("sessions.setPinned", { sessionId: "s-1", pinned: true });
	});

	it("runs speech on any omp tab, else the person's speech service, else refuses with omp_required", async () => {
		const tab = ompTab();
		const take = { id: "2", type: "synthesize_speech", text: "hi" } as RpcCommand;
		expect((await agentHostCommand(take, hostCtx(tab).ctx))?.data).toBe("from omp");

		const refused = await agentHostCommand(take, hostCtx().ctx);
		expect(refused).toMatchObject({ success: false, code: "omp_required" });

		setTranscriptionTargets({ external: () => true } as never);
		const warmed = await agentHostCommand({ id: "3", type: "stt_warm" } as RpcCommand, hostCtx().ctx);
		expect(warmed).toMatchObject({ success: true, data: { warmed: false } });
		// The service only transcribes: speaking still needs omp's model.
		expect(await agentHostCommand(take, hostCtx().ctx)).toMatchObject({ success: false, code: "omp_required" });
	});

	it("answers a take's cancel in main, where the person's speech service runs", async () => {
		const cancel = vi.fn(() => ({ cancelled: true }));
		setTranscriptionTargets({ external: () => true, cancel } as never);
		const response = await agentHostCommand(
			{ id: "4", type: "transcribe_cancel", requestId: "r1" } as RpcCommand,
			hostCtx(ompTab()).ctx,
		);
		expect(response).toMatchObject({ success: true, data: { cancelled: true } });
		expect(cancel).toHaveBeenCalledWith("r1");
	});
});

/**
 * MCP on a tab with no omp (#177): an agent in an Antigravity, Claude Code, Codex or direct-API chat installs a remote
 * server and signs in to it. Its lane runs no omp, so these used to be refused as omp-only.
 */
describe("agentHostCommand's MCP changes on a tab with no omp", () => {
	afterEach(() => {
		mcpChanges.length = 0;
	});

	function helper(answers: Record<string, unknown>) {
		const { ctx } = hostCtx();
		const stock = vi.fn(
			async (method: string, _params: Record<string, unknown>, _options?: { timeoutMs?: number }) => {
				if (!Object.hasOwn(answers, method)) throw new Error(`unexpected ${method}`);
				return answers[method] as never;
			},
		);
		ctx.stock = stock;
		mcpChanges.length = 0;
		return { ctx, stock, changes: mcpChanges };
	}

	it("adds a server through an omp tab in its folder, else with stock's writer in the helper", async () => {
		const tab = ompTab();
		const add = {
			id: "5",
			type: "mcp_add",
			name: "mobbin",
			scope: "user",
			config: { transport: "http", url: "https://api.mobbin.com/mcp" },
		} as unknown as RpcCommand;
		expect((await agentHostCommand(add, hostCtx(tab).ctx))?.data).toBe("from omp");

		const server = { name: "mobbin", enabled: true, authState: "required" };
		const { ctx, stock, changes } = helper({ "mcp.add": { added: true, server } });
		expect(await agentHostCommand(add, ctx)).toMatchObject({ success: true, data: { added: true, server } });
		expect(stock).toHaveBeenCalledWith("mcp.add", {
			cwd: "/repo",
			name: "mobbin",
			scope: "user",
			config: { transport: "http", url: "https://api.mobbin.com/mcp" },
		});
		// Every live omp session picks the new server up.
		expect(changes).toEqual([{ names: ["mobbin"] }]);
	});

	it("signs in with the helper even beside an omp tab, for long enough, and tells live sessions once it is done", async () => {
		const tab = ompTab();
		const { ctx, stock, changes } = helper({ "mcp.signIn": { ok: true } });
		ctx.ompTab = () => tab as never;
		const response = await agentHostCommand({ id: "6", type: "mcp_reauth", name: "mobbin" } as RpcCommand, ctx);
		expect(response).toMatchObject({ success: true, data: { ok: true } });
		expect(tab.command).not.toHaveBeenCalled();
		const [method, params, options] = stock.mock.calls[0];
		expect([method, params]).toEqual(["mcp.signIn", { cwd: "/repo", name: "mobbin" }]);
		expect(options?.timeoutMs).toBeGreaterThan(5 * 60_000);
		expect(changes).toEqual([{ names: ["mobbin"] }]);
	});

	it("answers a second sign-in with oauth_busy, a cancelled one without a change, and passes a cancel on", async () => {
		const busy = helper({ "mcp.signIn": { busy: "mobbin" } });
		expect(
			await agentHostCommand({ id: "7", type: "mcp_reauth", name: "other" } as RpcCommand, busy.ctx),
		).toMatchObject({ success: false, code: "oauth_busy" });

		const cancelled = helper({
			"mcp.signIn": { ok: false, error: "cancelled" },
			"mcp.signInCancel": { cancelled: true },
		});
		expect(
			await agentHostCommand({ id: "8", type: "mcp_reauth", name: "mobbin" } as RpcCommand, cancelled.ctx),
		).toMatchObject({ success: true, data: { ok: false, error: "cancelled" } });
		expect(cancelled.changes).toEqual([]);
		expect(
			await agentHostCommand({ id: "9", type: "mcp_reauth_cancel", name: "mobbin" } as RpcCommand, cancelled.ctx),
		).toMatchObject({ success: true, data: { cancelled: true } });
		expect(cancelled.stock).toHaveBeenLastCalledWith("mcp.signInCancel", { name: "mobbin" });

		expect(
			await agentHostCommand({ id: "10", type: "mcp_reauth", name: " " } as RpcCommand, cancelled.ctx),
		).toMatchObject({ success: false, code: "invalid_params" });
	});

	it("tests a server live in the helper", async () => {
		const { ctx, stock } = helper({ "mcp.test": { ok: true, toolNames: ["search_screens"], toolCount: 1 } });
		const response = await agentHostCommand({ id: "11", type: "mcp_test", name: "mobbin" } as RpcCommand, ctx);
		expect(response).toMatchObject({ success: true, data: { ok: true, toolCount: 1 } });
		expect(stock.mock.calls[0].slice(0, 2)).toEqual([
			"mcp.test",
			{ cwd: "/repo", name: "mobbin", config: undefined },
		]);
	});
	it("lists the folder's servers with what this tab's own backend gets of each, from disk or beside an omp tab (#186)", async () => {
		const mobbin = {
			name: "mobbin",
			transport: "http",
			status: "connected",
			toolCount: 1,
			enabled: true,
			authed: true,
		};
		const aws = {
			name: "aws-mcp",
			transport: "stdio",
			status: "disconnected",
			toolCount: 0,
			enabled: true,
			authed: false,
		};
		const own = {
			backend: "antigravity",
			servers: [
				{ name: "mobbin", passed: true, transport: "http" },
				{ name: "aws-mcp", passed: false, reason: "unsupported" },
			],
		};
		const { ctx, stock } = helper({ "folder.mcpServers": { servers: [mobbin, aws] } });
		const lane = vi.fn(
			async (command: RpcCommand) =>
				({ type: "response", command: command.type, success: true, data: own }) as RpcResponse,
		);
		ctx.lane = lane;
		const listed = await agentHostCommand({ id: "12", type: "get_mcp_servers" } as RpcCommand, ctx);
		expect(stock).toHaveBeenCalledWith("folder.mcpServers", { cwd: "/repo" });
		expect(lane.mock.calls[0][0]).toEqual({ type: "get_session_mcp" });
		expect(listed).toMatchObject({
			success: true,
			data: {
				servers: [
					{ ...mobbin, session: { name: "mobbin", passed: true, transport: "http", backend: "antigravity" } },
					{ ...aws, session: { name: "aws-mcp", passed: false, reason: "unsupported", backend: "antigravity" } },
				],
			},
		});

		// Beside an omp tab in the folder its list (that session's connections) still says what this tab gets.
		const tab = {
			command: vi.fn(
				async (command: RpcCommand) =>
					({ type: "response", command: command.type, success: true, data: { servers: [mobbin] } }) as RpcResponse,
			),
		};
		ctx.ompTab = () => tab as never;
		expect(await agentHostCommand({ id: "13", type: "get_mcp_servers" } as RpcCommand, ctx)).toMatchObject({
			data: { servers: [{ name: "mobbin", session: { passed: true, backend: "antigravity" } }] },
		});

		// A lane that cannot say (an older core) leaves the list as it is.
		ctx.lane = vi.fn(async () => {
			throw new Error("gone");
		});
		expect(await agentHostCommand({ id: "14", type: "get_mcp_servers" } as RpcCommand, ctx)).toMatchObject({
			success: true,
			data: { servers: [mobbin] },
		});
	});

	it("leaves a list as it is when either answer has another shape", () => {
		const listing = { servers: [{ name: "x" }] } as never;
		expect(withSessionMcp(listing, {} as never)).toBe(listing);
		expect(withSessionMcp({} as never, { backend: "codex", servers: [] })).toEqual({});
	});

	it("passes the sign-in's live test on (#186)", async () => {
		const { ctx } = helper({ "mcp.signIn": { ok: true, connected: true, toolCount: 3 } });
		expect(await agentHostCommand({ id: "15", type: "mcp_reauth", name: "mobbin" } as RpcCommand, ctx)).toMatchObject(
			{
				success: true,
				data: { ok: true, connected: true, toolCount: 3 },
			},
		);
	});
});
