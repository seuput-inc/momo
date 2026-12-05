// Protocol peer for scheduled runs. Its answer identifies the profile the production adapter actually passed.
import { createInterface } from "node:readline";

const [cli, ...args] = process.argv.slice(2);
if (args.includes("--version")) {
	console.log(cli === "codex" ? "codex-cli 0.172.0" : "2.5.21");
	process.exit(0);
}
const envKey = { claude: "CLAUDE_CONFIG_DIR", codex: "CODEX_HOME", agy: "ANTIGRAVITY_GEMINI_DIR" }[cli];
const text = `scheduled ${cli} with ${process.env[envKey]}`;
const write = frame => console.log(JSON.stringify(frame));
if (cli === "claude") {
	write({ type: "assistant", message: { content: [{ type: "text", text }] } });
	write({ type: "result", subtype: "success", is_error: false });
} else {
	for await (const line of createInterface({ input: process.stdin })) {
		const { id, method, params } = JSON.parse(line);
		if (id === undefined) continue;
		const reply = result => write({ jsonrpc: "2.0", id, result });
		if (method === "initialize") {
			reply(cli === "codex" ? { userAgent: cli } : { protocolVersion: 1, agentCapabilities: {} });
		} else if (method === "session/list") {
			reply({ sessions: [] });
		} else if (method === "session/new") {
			reply({ sessionId: "schedule-agy", modes: { currentModeId: "default" } });
		} else if (method === "session/prompt") {
			write({
				jsonrpc: "2.0",
				method: "session/update",
				params: {
					sessionId: "schedule-agy",
					update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } },
				},
			});
			reply({ stopReason: "end_turn" });
		} else if (method === "thread/start") {
			const limits = params.config.sandbox_workspace_write;
			reply({
				thread: { id: "schedule-codex" },
				approvalPolicy: params.approvalPolicy,
				approvalsReviewer: params.approvalsReviewer,
				sandbox: {
					type: "workspaceWrite",
					writableRoots: [],
					networkAccess: limits.network_access,
					excludeTmpdirEnvVar: limits.exclude_tmpdir_env_var,
					excludeSlashTmp: limits.exclude_slash_tmp,
				},
			});
		} else if (method === "turn/start") {
			const turn = { id: "schedule-turn", status: "completed" };
			reply({ turn });
			write({
				method: "item/agentMessage/delta",
				params: { threadId: params.threadId, turnId: turn.id, itemId: "item", delta: text },
			});
			write({ method: "turn/completed", params: { threadId: params.threadId, turn } });
		} else {
			reply({});
		}
	}
}
