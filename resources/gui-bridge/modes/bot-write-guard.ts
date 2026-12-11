import { realpathSync, statSync } from "node:fs";
import { sep } from "node:path";
import { BOT_HOST_MCP_ENV } from "../extensions/mcp-bot-scope";
import { readOnlyCommand, toolRefusal } from "../turn-scope";
import POLICY from "./bot-write-policy.json" with { type: "json" };

let folder = process.env[BOT_HOST_MCP_ENV] === undefined ? undefined : process.cwd();
export function holdBotFolder(root: string): void {
	folder ??= root;
}

interface Session {
	sessionManager?: { getCwd?(): string };
	getToolByName?(
		name: string,
	): { mode?: string; matcherPaths?(args: unknown): readonly string[] | undefined } | undefined;
}

type Event = { toolName: string; input?: unknown };

export async function botWriteRefusal(
	root: string,
	event: Event,
	session: Session | undefined,
): Promise<string | undefined> {
	const { toolName: tool, input } = event;
	if (tool === "edit" || tool === "write" || tool === "apply_patch") {
		try {
			const { resolveSyscallTarget, resolveToCwd } = await import("../omp/pi-coding-agent/tools/path-utils");
			const held = session?.getToolByName?.(tool === "apply_patch" ? "edit" : tool);
			const fields = (input ?? {}) as { path?: unknown };
			let paths: readonly string[] | undefined;
			if (tool === "write") {
				if (typeof fields.path !== "string") return POLICY.refusal;
				paths = [fields.path];
			} else if (held?.mode) {
				const { editInspect } = await import("../omp/pi-natives");
				const inspection = editInspect(held.mode, JSON.stringify(input));
				const matched = held.matcherPaths?.(input);
				if (!matched?.length) return POLICY.refusal;
				paths = [...matched, ...inspection.paths, ...inspection.fileOps.flatMap(op => (op.to ? [op.to] : []))];
			}
			if (!paths?.length) return POLICY.refusal;
			const cwd = session?.sessionManager?.getCwd?.() ?? process.cwd();
			const realRoot = realpathSync.native(root);
			const prefix = realRoot.endsWith(sep) ? realRoot : realRoot + sep;
			for (const raw of paths) {
				// Only ordinary file targets. Protocols, archive selectors and ambiguous paths are delegated.
				if (/[:[\]]/.test(raw.replace(/^[a-z]:[\\/]/i, "")) || raw.split(/[\\/]/).includes(".."))
					return POLICY.refusal;
				const path = await resolveSyscallTarget(resolveToCwd(raw, cwd), true);
				if (!path?.startsWith(prefix)) return POLICY.refusal;
				const stat = statSync(path, { throwIfNoEntry: false });
				if (stat && (!stat.isFile() || stat.nlink !== 1)) return POLICY.refusal;
			}
		} catch {
			return POLICY.refusal;
		}
	} else if (tool === "bash" || tool === "run_command") {
		const command = (input as { command?: unknown } | undefined)?.command;
		if (typeof command !== "string" || !(readOnlyCommand(command) || shortCommand(command))) return POLICY.refusal;
	} else if (
		[
			"ast_edit",
			"eval",
			"python",
			"node_repl",
			"task",
			"invoke_subagent",
			"exec_command",
			"vibe_spawn",
			"vibe_send",
			"debug",
			"ssh",
		].includes(tool) ||
		(tool === "lsp" && toolRefusal(tool, input)) ||
		(tool.startsWith("mcp__") && POLICY.fileTools.some(name => tool.endsWith(`_${name}`)))
	) {
		return POLICY.refusal;
	}
	return undefined;
}

function shortCommand(command: string): boolean {
	const cmd = command.trim().split(/\s+/, 1)[0];
	if (/^[a-z0-9 /_.\t-]+$/i.test(command) && POLICY.readCommands.includes(cmd)) return true;
	const prefix = POLICY.cliPrefixes.find(p => command.startsWith(p));
	if (!prefix) return false;
	const args = command.slice(prefix.length);
	return (
		POLICY.discovery.includes(args) ||
		POLICY.namedDiscovery.some(
			start => args.startsWith(start) && /^[a-z0-9_.][a-z0-9_.-]*$/i.test(args.slice(start.length)),
		)
	);
}

interface GuardHost {
	on(event: "tool_call", handler: (event: Event) => Promise<{ block: true; reason: string } | undefined>): void;
	pi: { MAIN_AGENT_ID: string; AgentRegistry: { global(): { get(id: string): { session: unknown } | undefined } } };
}
const guarded = new WeakSet<object>();
export function guardBotWrites(pi: GuardHost): void {
	if (guarded.has(pi)) return;
	guarded.add(pi);
	pi.on("tool_call", async event => {
		if (!folder) return undefined;
		const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session as Session | undefined;
		const reason = await botWriteRefusal(folder, event, session);
		return reason ? { block: true, reason } : undefined;
	});
}
