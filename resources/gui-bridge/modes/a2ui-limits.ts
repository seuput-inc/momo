/** Shared with the lazy renderer. Keep the bridge's catalog and validator out of that import. */
export const A2UI_LIMITS = {
	messagesBytes: 256 * 1024,
	components: 200,
	depth: 20,
	dataModelBytes: 256 * 1024,
	/** Errors reported per call: enough to fix several at once, few enough to read. */
	errors: 8,
} as const;

export function exceedsByteLimit(value: unknown, limit: number): boolean {
	try {
		const json = JSON.stringify(value) ?? "";
		// Avoid allocating a second buffer when even the UTF-16 length is over the limit.
		return json.length > limit || new TextEncoder().encode(json).length > limit;
	} catch {
		// An unserializable or excessively deep value cannot be a bounded wire message.
		return true;
	}
}

export const A2UI_SIZE_MESSAGE = `messages are over ${A2UI_LIMITS.messagesBytes / 1024} KB; send a smaller surface.`;
