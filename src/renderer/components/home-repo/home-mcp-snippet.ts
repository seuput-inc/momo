/** The CLI resolves the local binding. No account or repository data belongs in the client config. */
export function homeMcpSnippet(): string {
	return JSON.stringify({ mcpServers: { "momo-home": { command: "momo", args: ["home", "mcp"] } } }, null, 2);
}
