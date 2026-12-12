export interface BridgeClient {
	/** Call a bridge method; rejects with the bridge's error message, or when disconnected. */
	request<T = unknown>(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<T>;
	readonly connected: boolean;
}
export class LocalCommandError extends Error {
	constructor(
		message: string,
		readonly code: string,
	) {
		super(message);
		this.name = "LocalCommandError";
	}
}
