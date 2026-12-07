import { afterEach, describe, expect, it, vi } from "vitest";
import type { RpcCommand, RpcResponse } from "../../shared/rpc-types";
import { setTranscriptionTargets } from "../transcription-target";
import { type AgentHostContext, agentHostCommand, registeredProviders } from "./agent-host";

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
