/** The host supplies the MCP list for Settings and app actions. The UI can also receive older host reasons. */
export type McpOffReason =
	/** Disabled in Momo's configuration or by an entry override. */
	| { kind: "disabled" }
	/** Available to import from another tool. */
	| { kind: "otherTool"; tool: string; provider: string }
	/** The source tool disabled the server. */
	| { kind: "offInTool"; tool: string; provider: string }
	/** The source tool's provider is disabled. */
	| { kind: "toolOff"; tool: string; provider: string }
	/** Momo project configuration is disabled. */
	| { kind: "projectConfigOff" }
	/** The bot's owner did not grant access to this server. */
	| { kind: "botScope" };

/** The servers that need syncing after a host change. */
export interface McpLiveChange {
	/** The servers whose configuration or credential changed; empty with `all`. */
	names: string[];
	/** Every server (a full reload). */
	all?: boolean;
}

/** `mcp_sync`'s answer: what this session did to follow the configuration on disk. */
export interface McpSyncResult {
	connected: string[];
	disconnected: string[];
	unchanged: string[];
	failed: string[];
}
