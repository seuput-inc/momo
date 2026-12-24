/**
 * The text a paste holds beside its files: a picture copied with its caption. A file manager's copy also carries the
 * files' names (or paths) as text; that text is the files themselves, so it is none.
 */
export function textBesideFiles(text: string, files: readonly File[]): string {
	const names = new Set(files.map(file => file.name));
	const lines = text
		.split(/\r?\n/)
		.map(line => line.trim())
		.filter(line => line !== "");
	return lines.some(line => !names.has(line) && !names.has(line.split(/[\\/]/).at(-1) ?? "")) ? text : "";
}
