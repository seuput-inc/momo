/**
 * Stock's tool-command classifier and tokenizer, faked for the bot guards' unit tests (tool-command-line.ts): the
 * session's `bash` vouches for exactly the lines a test lists and the core registered the `host` tools. The real
 * classifier and tokenizer run in bridge-bot-tool-commands-stock.test.ts.
 */

/** Stand-in for stock's `tokenizeShellSegments`, for unquoted test lines only. */
export function tokenizeShellSegments(command: string): string[][] {
	return command
		.split(/&&|\|\||[;|\n]/)
		.map(part => part.trim().split(/\s+/).filter(Boolean))
		.filter(words => words.length > 0);
}

export function toolCommandSession(lines: readonly string[], host: readonly string[]) {
	return {
		getToolByName: (name: string) =>
			name === "bash" ? { servesToolCommandLine: (command: string) => lines.includes(command) } : undefined,
		hasRpcHostTool: (name: string) => host.includes(name),
	};
}
