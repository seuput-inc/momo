/** A direct host call, an ACP title, or an MCP dispatcher envelope. Keep a recognized
 * tool visible with empty args while its JSON payload is still arriving. */
export function momoToolCall(
	name: string,
	args: Record<string, unknown>,
	match: (name: string) => string | undefined,
): { tool: string; args: Record<string, unknown> } | undefined {
	const named = match(name);
	if (!named && name !== "MCP Tool" && name !== "call_mcp_tool" && name !== "default_api:call_mcp_tool")
		return undefined;
	if (!args || typeof args !== "object" || Array.isArray(args)) return named ? { tool: named, args: {} } : undefined;
	if (args.ServerName !== undefined && args.ServerName !== "momo") return undefined;
	const tool = args.ToolName === undefined ? named : typeof args.ToolName === "string" && match(args.ToolName);
	if (!tool || (named && named !== tool)) return undefined;
	if (args.Arguments === undefined) return { tool, args };
	let payload = args.Arguments;
	if (typeof payload === "string") {
		try {
			payload = JSON.parse(payload);
		} catch {
			return { tool, args: {} };
		}
	}
	return {
		tool,
		args:
			payload && typeof payload === "object" && !Array.isArray(payload) ? (payload as Record<string, unknown>) : {},
	};
}
