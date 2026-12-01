/**
 * The `tool_call` guard of a bot chat's host MCP scope (mcp-bot-scope.ts): refuses any call that reaches a host server
 * the scope leaves out (a subagent's, an eval cell's or a tool command's included). Apart from the scope module so that
 * stays dependency-free: the MCP module this imports while a scope holds loads stock.
 */
import { botMcpScope } from "./mcp-bot-scope";

const guarded = new WeakSet<object>();

/** The slice of omp's ExtensionAPI the guard needs. */
interface ToolCallHost {
	on(
		event: "tool_call",
		handler: (event: { toolName: string; input?: unknown }) => Promise<{ block: true; reason: string } | undefined>,
	): void;
}

/**
 * Adds the guard once per extension instance: index.ts to the main agent before the area modules load, the bots
 * module to every instance it installs on.
 */
export function guardBotMcpScope(pi: ToolCallHost): void {
	if (guarded.has(pi)) return;
	guarded.add(pi);
	pi.on("tool_call", async event => {
		if (botMcpScope() === null) return undefined;
		const { scopedToolRefusal } = await import("./mcp");
		const reason = await scopedToolRefusal(event.toolName, event.input);
		return reason ? { block: true, reason } : undefined;
	});
}
