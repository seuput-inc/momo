const URI = /^[A-Za-z][A-Za-z0-9+.-]*:\/\//;
const WIN_DRIVE = /^[A-Za-z]:[\\/]/;
const MAC_PRIVATE = /^\/private(\/(?:var|tmp|etc)(?:\/|$))/;

/** Whether `path` starts with a Windows drive prefix (`C:\` or `C:/`). */
export const isWindowsDrivePath = (path: string): boolean => WIN_DRIVE.test(path);

/**
 * Lexical comparison key for a session path across platform spelling differences:
 * Windows drive/UNC paths normalize `\\?\`, separators, dot-segments and case;
 * POSIX paths normalize separators, dot-segments and macOS `/private/{var,tmp,etc}` aliases;
 * URI refs (e.g. `wsl://...`) stay literal.
 */
export function normalizeSessionPathKey(path: string): string {
	if (!path || URI.test(path)) return path;
	const p = path.startsWith("\\\\?\\UNC\\")
		? `\\\\${path.slice(8)}`
		: path.startsWith("\\\\?\\")
			? path.slice(4)
			: path;
	const win = WIN_DRIVE.test(p) || p.startsWith("\\\\");
	if (!win && !p.startsWith("/")) return p;
	const raw = win ? p.replaceAll("/", "\\").toLowerCase() : p;
	let prefix = "";
	let rest = raw;
	if (win && raw.startsWith("\\\\")) {
		const [host, share, ...tail] = raw.slice(2).split("\\").filter(Boolean);
		if (!share) return raw;
		prefix = `\\\\${host}\\${share}`;
		rest = tail.join("\\");
	} else if (win) {
		prefix = raw.slice(0, 2);
		rest = raw.slice(2);
	}
	const sep = win ? "\\" : "/";
	const stack: string[] = [];
	for (const part of rest.split(sep)) {
		if (!part || part === ".") continue;
		if (part === "..") stack.pop();
		else stack.push(part);
	}
	const out = `${prefix}${sep}${stack.join(sep)}`;
	return win ? out : out.replace(MAC_PRIVATE, "$1");
}

/** Whether two session file paths refer to the same session file across lexical/OS path aliases. */
export const sameSessionPath = (a: string | undefined | null, b: string | undefined | null): boolean =>
	Boolean(a && b && (a === b || normalizeSessionPathKey(a) === normalizeSessionPathKey(b)));

/** Find a non-ghost open tab in this window holding `sessionPath` on `device` (undefined = local). */
export const findSessionTab = <T extends { id: string; sessionPath?: string; device?: string; ghost?: boolean }>(
	tabs: readonly T[],
	sessionPath: string | undefined | null,
	device?: string,
): T | undefined =>
	sessionPath
		? tabs.find(tab => !tab.ghost && tab.device === device && sameSessionPath(tab.sessionPath, sessionPath))
		: undefined;
