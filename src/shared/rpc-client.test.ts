import { describe, expect, it } from "vitest";
import captured from "../../native/momo/crates/agentctl/src/agentctl/service/work/captured.json";
import { createSessionRpcClient, timeoutForCommand } from "./rpc-client";
import type { RpcResponse } from "./rpc-types";

describe("model RPC timeouts", () => {
	it("allows a forced catalog read to outlast discovery while normal reads keep the default", async () => {
		const calls: Array<number | undefined> = [];
		const rpc = createSessionRpcClient(async (command, timeoutMs) => {
			calls.push(timeoutMs);
			return { type: "response", command: command.type, success: true };
		});
		await rpc.getAvailableModels();
		await rpc.getAvailableModels(true);
		expect(calls).toEqual([undefined, 30_000]);
	});

	it("keeps a legacy host's internal backend restriction out of model role errors", async () => {
		const rpc = createSessionRpcClient(async command => ({
			type: "response",
			command: command.type,
			success: false,
			error: "Command `get_model_roles` is only available on the OMP backend (active backend: claude_code)",
		}));
		expect(await rpc.getModelRoles()).toMatchObject({ success: true, data: { roles: [] } });
	});

	it("gives model switches enough time for provider/session reconfiguration", async () => {
		const calls: Array<{ type: string; timeoutMs: number | undefined }> = [];
		const response: RpcResponse = { type: "response", command: "set_model", success: true };
		const rpc = createSessionRpcClient(async (command, timeoutMs) => {
			calls.push({ type: command.type, timeoutMs });
			return response;
		});

		await rpc.setModel("openai", "gpt-test");
		await rpc.cycleModel();

		expect(calls).toEqual([
			{ type: "set_model", timeoutMs: 30_000 },
			{ type: "cycle_model", timeoutMs: 30_000 },
		]);
	});

	it("waits for a ✨ title past the core's whole budget (45 s of models, then up to 5 s to stop one)", async () => {
		const calls: Array<number | undefined> = [];
		const rpc = createSessionRpcClient(async (_command, timeoutMs) => {
			calls.push(timeoutMs);
			return { type: "response", command: "regenerate_session_title", success: true };
		});
		await rpc.regenerateSessionTitle();
		expect(calls).toEqual([55_000]);
	});

	// Claude Code may stay silent for 900 s while it compacts (`a_compaction_outlives_the_longest_silence…` in the core).
	it("waits for a compaction as long as the core's own table does", () => {
		const table: Array<{ in: string[]; out?: number | null }> = captured.timeoutForCommand;
		const core = table.find(row => row.in[0] === "compact")?.out;
		expect(core).toBeGreaterThan(900_000);
		expect(timeoutForCommand({ type: "compact" })).toBe(core);
	});

	it("reassembles paged transcripts without requesting the oversized snapshot", async () => {
		const messages = [
			{ role: "user" as const, content: "first", timestamp: 1 },
			{ role: "assistant" as const, content: [{ type: "text" as const, text: "second" }], timestamp: 2 },
		];
		const calls: string[] = [];
		const rpc = createSessionRpcClient(async command => {
			calls.push(command.type);
			if (command.type !== "get_transcript_page")
				return { type: "response", command: command.type, success: false, error: "unexpected command" };
			return {
				type: "response",
				command: "get_transcript_page",
				success: true,
				data:
					command.cursor === undefined
						? { messages: [messages[0]], totalMessages: messages.length, nextCursor: "next" }
						: { messages: [messages[1]], totalMessages: messages.length },
			};
		});

		expect(await rpc.getTranscript()).toEqual({
			type: "response",
			command: "get_transcript",
			success: true,
			data: { messages },
		});
		expect(calls).toEqual(["get_transcript_page", "get_transcript_page"]);
	});
});
