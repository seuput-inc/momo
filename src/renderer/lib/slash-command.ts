// Stock slash-commands/helpers/parse.parseSlashCommand grammar; synchronous GUI dispatch cannot import omp in the renderer.
export function parseSlashCommand(text: string): { name: string; args: string; text: string } | null {
	if (!text.startsWith("/")) return null;
	const body = text.slice(1);
	if (!body) return null;
	const whitespace = body.search(/\s/);
	const colon = body.indexOf(":");
	const separator = whitespace === -1 ? colon : colon === -1 ? whitespace : Math.min(whitespace, colon);
	return separator === -1
		? { name: body, args: "", text }
		: { name: body.slice(0, separator), args: body.slice(separator + 1).trim(), text };
}

/**
 * Whether stock reads `text` as a slash command. Its command name is the text up to the first whitespace or colon
 * (`parseSlashCommand`), and it runs the text only when that name is one of its commands: text that starts with an
 * absolute path (`/Users/me/x is my folder`, `/tmp is my folder`) goes to the model as plain text. `commandNames` are
 * the session's commands (stock's catalog and the GUI's own); without them (not read yet) a name without a `/` counts
 * as a command. The core's handoff reads it the same way (`sidecar/handoff.rs` `carries`).
 */
export function isSlashCommandText(text: string, commandNames?: ReadonlySet<string>): boolean {
	if (!text.startsWith("/")) return false;
	const name = text.slice(1).split(/[\s:]/, 1)[0] ?? "";
	if (name.includes("/")) return false;
	if (!commandNames || !name || name === "skill") return true;
	return commandNames.has(name);
}
