/**
 * Literal paths for A2UI File and Media. The bridge and the lazy views check the same input, including replayed
 * calls from an older client. Resolve against the session host only after this check, with its normal workspace
 * permissions. As with chat file links, a local file URL can include localhost and a Windows drive.
 */
export function a2uiLocalPath(raw: unknown): string | undefined {
	if (typeof raw !== "string") return undefined;
	const value = raw.trim();
	const local = value.replace(/^file:\/\/(?:localhost)?(?=\/)/i, "");
	let path: string;
	try {
		path = decodeURIComponent(local);
	} catch {
		return undefined;
	}
	if (/[\p{Cc}]/u.test(path)) return undefined;
	path = path.trim();
	if (local !== value) path = path.replace(/^\/(?=[a-z]:[\\/])/i, "");
	const normalized = path.replaceAll("\\", "/");
	if (!path || normalized.startsWith("//")) return undefined;
	const rest = normalized.replace(/^[a-z]:\/(?!\/)/i, "");
	if (rest.includes(":") || rest.split("/").some(part => part.trimEnd() === "..")) return undefined;
	return path;
}
