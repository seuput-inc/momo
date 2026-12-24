/** Includes malformed reserved keys: only the core parses them; none may be opened as a file. */
export function isWslSessionRef(value: string): boolean {
	return /^momo-wsl:/i.test(value);
}
