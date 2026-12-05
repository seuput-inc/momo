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
if (cli === "claude" && args.includes("--print") && args.includes("--input-format")) {
	write({
		type: "control_response",
		response: {
			request_id: "catalog",
			response: {
				models: [{ value: "sonnet", displayName: "Sonnet", supportedEffortLevels: ["high"] }],
			},
		},
	});
} else if (cli === "claude") {
	const flag = name => (args.includes(name) ? args[args.indexOf(name) + 1] : "default");
	write({ type: "system", subtype: "api_retry", error: "retrying test request" });
	write({
		type: "assistant",
		message: {
			content: [{ type: "text", text: `${text} effort=${flag("--effort")} mode=${flag("--permission-mode")}` }],
		},
	});
	write({ type: "result", subtype: "success", is_error: false });
} else {
	let threadId;
	for await (const line of createInterface({ input: process.stdin })) {
		const { id, method, params, result } = JSON.parse(line);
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
			threadId = params.threadId;
			reply({ turn: { id: "schedule-turn", status: "inProgress" } });
			write({
				id: 901,
				method: "item/commandExecution/requestApproval",
				params: {
					threadId,
					turnId: "schedule-turn",
					itemId: "cmd",
					command: "example",
					cwd: process.cwd(),
					availableDecisions: ["accept", "decline"],
				},
			});
		} else if (id === 901 && !method) {
			const turn = { id: "schedule-turn", status: "completed" };
			write({
				method: "item/agentMessage/delta",
				params: { threadId, turnId: turn.id, itemId: "item", delta: `${text} approval=${result.decision}` },
			});
			write({ method: "turn/completed", params: { threadId, turn } });
		} else {
			reply({});
		}
	}
}
