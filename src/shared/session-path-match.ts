const URI = /^[A-Za-z][A-Za-z0-9+.-]*:\/\//;
/** A Windows drive path (`C:\` or `C:/`). */
export const WIN_DRIVE = /^[A-Za-z]:[\\/]/;
const WIN_EXT_UNC = /^\\\\\?\\unc\\/i;
const MAC_PRIVATE = /^\/private(\/(?:var|tmp|etc)(?:\/|$))/;

export interface SessionPathMatchOptions {
	/** Whether paths come from a Windows host (treats `//server/share` as a Windows UNC path). */
	windows?: boolean;
}

/** Derive session-path matching options from a host's reported `process.platform` (e.g. `"win32"` / `"darwin"`). */
export const sessionPathOptionsForPlatform = (platform?: string): SessionPathMatchOptions | undefined =>
	platform ? { windows: platform === "win32" } : undefined;

function defaultWindowsHost(): boolean {
	if (typeof document !== "undefined") {
		const marked = document.documentElement?.dataset?.platform;
		if (marked === "win32") return true;
		if (marked === "darwin" || marked === "other") return false;
		if (marked !== "web") {
			const platform = typeof navigator !== "undefined" ? (navigator.platform ?? "").toLowerCase() : "";
			if (platform.startsWith("win")) return true;
		}
	}
	return typeof process !== "undefined" && process.platform === "win32";
}

/** Whether `path` starts with a Windows drive prefix (`C:\` or `C:/`). */
export const isWindowsDrivePath = (path: string): boolean => WIN_DRIVE.test(path);

/**
 * Lexical comparison key for a session path across platform spelling differences:
 * Windows drive/UNC paths normalize `\\?\`, separators, `.` segments and case (and on Windows hosts, `//server/share`
 * is treated as an equivalent UNC path);
 * POSIX paths normalize redundant separators (preserving an exact leading `//`, distinct from `/` and Windows `\\`),
 * `.` segments and macOS `/private/{var,tmp,etc}` aliases; `..` segments are never collapsed lexically because
 * symlinks can redirect their parent; URI refs (e.g. `wsl://...`) stay literal.
 */
export function normalizeSessionPathKey(path: string, options?: SessionPathMatchOptions): string {
	if (!path || URI.test(path)) return path;
	const windowsHost = options?.windows ?? defaultWindowsHost();
	const cache = windowsHost ? WINDOWS_KEYS : POSIX_KEYS;
	const cached = cache.get(path);
	if (cached !== undefined) return cached;
	if (cache.size >= KEY_CACHE_LIMIT) cache.clear();
	const key = pathKey(path, windowsHost);
	cache.set(path, key);
	return key;
}

/** Keys already worked out, per host kind, across repeated reads of a listing. Cleared whole when full. */
const KEY_CACHE_LIMIT = 4096;
const WINDOWS_KEYS = new Map<string, string>();
const POSIX_KEYS = new Map<string, string>();

/** `climb`: a `..` takes the folder before it away (never a root, a drive or a share) instead of staying in the key. */
function pathKey(path: string, windowsHost: boolean, climb = false): string {
	const normalized =
		windowsHost && path.startsWith("//") && !path.startsWith("///") ? path.replaceAll("/", "\\") : path;
	const p = WIN_EXT_UNC.test(normalized)
		? `\\\\${normalized.slice(8)}`
		: normalized.startsWith("\\\\?\\") && WIN_DRIVE.test(normalized.slice(4))
			? normalized.slice(4)
			: normalized;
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
	} else if (raw.startsWith("//") && !raw.startsWith("///")) {
		// POSIX preserves an exact leading `//` (implementation-defined, distinct from `/` and Windows `\\`).
		prefix = "/";
		rest = raw.slice(2);
	}
	const sep = win ? "\\" : "/";
	const stack: string[] = [];
	let hasParent = false;
	for (const part of rest.split(sep)) {
		if (!part || part === ".") continue;
		if (part === "..") {
			if (climb) {
				stack.pop();
				continue;
			}
			hasParent = true;
		}
		stack.push(part);
	}
	const out = `${prefix}${sep}${stack.join(sep)}`;
	return win || hasParent ? out : out.replace(MAC_PRIVATE, "$1");
}

/** Whether two session file paths refer to the same session file across lexical/OS path aliases. */
export const sameSessionPath = (
	a: string | undefined | null,
	b: string | undefined | null,
	options?: SessionPathMatchOptions,
): boolean =>
	Boolean(a && b && (a === b || normalizeSessionPathKey(a, options) === normalizeSessionPathKey(b, options)));

const PARENT = /(?:^|[\\/])\.\.(?:[\\/]|$)/;

/**
 * A folder's key with every `..` taken, unlike a session's own key: `/w/a/../b` starts with `/w/a/` and is not inside
 * it. Null where nothing says what a `..` climbs from (a URI, a relative path).
 */
function folderKey(path: string): string | null {
	if (!PARENT.test(path)) return normalizeSessionPathKey(path);
	if (URI.test(path)) return null;
	const key = pathKey(path, defaultWindowsHost(), true);
	return key.startsWith("/") || key.startsWith("\\\\") || WIN_DRIVE.test(key) ? key : null;
}

/**
 * Whether `folder` is `root` or lies inside it, by any spelling of either. Only a Windows path (a drive's or a share's)
 * is cut at a backslash: in a POSIX name it is a letter, so `/w/a\b` is a neighbour of `/w/a`.
 */
export function isPathWithin(folder: string, root: string): boolean {
	if (folder === root) return true;
	const inside = folderKey(folder);
	const base = folderKey(root);
	if (inside === null || base === null) return false;
	if (inside === base) return true;
	const separator = WIN_DRIVE.test(base) || base.startsWith("\\\\") ? "\\" : "/";
	return inside.startsWith(base.endsWith(separator) ? base : `${base}${separator}`);
}

/** The first matching item, like `find` with sameSessionPath, for every row of one listing. */
export function indexBySessionPath<T>(
	items: readonly T[],
	pathOf: (item: T) => string | undefined,
	options?: SessionPathMatchOptions,
): (path: string | undefined) => T | undefined {
	const paths = new Map<string, T>();
	const host = { windows: options?.windows ?? defaultWindowsHost() };
	for (const item of items) {
		const path = pathOf(item);
		if (!path) continue;
		const key = normalizeSessionPathKey(path, host);
		if (!paths.has(key)) paths.set(key, item);
	}
	return path => (path && paths.size ? paths.get(normalizeSessionPathKey(path, host)) : undefined);
}

interface SessionPathTab {
	id: string;
	sessionPath?: string;
	device?: string;
	ghost?: boolean;
}

const openPath = (tab: SessionPathTab, device?: string) =>
	!tab.ghost && tab.device === device ? tab.sessionPath : undefined;

/** The same lookup as findSessionTab across a whole session list. */
export function indexSessionTabs<T extends SessionPathTab>(
	tabs: readonly T[],
	device?: string,
	options?: SessionPathMatchOptions,
) {
	return indexBySessionPath(tabs, tab => openPath(tab, device), options);
}

/** Find a non-ghost open tab in this window holding `sessionPath` on `device` (undefined = local). */
export const findSessionTab = <T extends SessionPathTab>(
	tabs: readonly T[],
	sessionPath: string | undefined | null,
	device?: string,
	options?: SessionPathMatchOptions,
): T | undefined =>
	sessionPath ? tabs.find(tab => sameSessionPath(openPath(tab, device), sessionPath, options)) : undefined;
