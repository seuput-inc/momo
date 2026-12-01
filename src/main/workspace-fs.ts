/**
 * Workspace filesystem behind fs:list / fs:read / fs:read-image / fs:read-binary / fs:stat, plus the
 * Files panel's few writes (fs:mutate: new file or folder, rename, move into a folder, write, move to the trash), rooted at a tab's cwd.
 * Shared by the local IPC handlers and by the remote host (src/main/remote/host-services.ts), which serves the same
 * calls for a paired device's tabs with the same confinement and caps. Never throws (`listDirectories` aside): every
 * failure is an `ok: false` result with a stable code.
 *
 * The disk work runs in the core process (`native/momo/crates/core/src/fs`, methods `fs.*`). What stays here: each
 * call's argument checks and its path resolution with node's `path` rules (`resolveWithin`, which other modules call
 * synchronously; the core only ever gets absolute paths main produced), and the trash, which needs Electron.
 */
import os from "node:os";
import path from "node:path";
import { codedError, type IpcErrorCode, isIpcErrorCode } from "../shared/ipc-error-codes";
import type {
	FsTreeEntry,
	IpcFsListPayload,
	IpcFsListResult,
	IpcFsMoved,
	IpcFsMutateResult,
	IpcFsMutation,
	IpcFsReadBinaryPayload,
	IpcFsReadBinaryResult,
	IpcFsReadImagePayload,
	IpcFsReadImageResult,
	IpcFsReadPayload,
	IpcFsReadResult,
	IpcFsStatResult,
	RemoteDirListing,
} from "../shared/ipc-types";
import { FS_LIST_MAX_ENTRIES, FS_WRITE_MAX_BYTES, HOST_DOWNLOAD_PART_BYTES } from "../shared/ipc-types";
import { CoreError, core } from "./core/process";

/** Files one listing returns: `default` without a `maxEntries`, never more than `max`. */
interface FsListFileCaps {
	default: number;
	max: number;
}
const FS_LIST_FILE_CAPS: FsListFileCaps = { default: 2000, max: FS_LIST_MAX_ENTRIES };
/** File viewer reads on this device: whole files up to this size. */
export const FS_BINARY_LOCAL_MAX_BYTES = 100 * 1024 * 1024;
/** A paired host's reply travels base64 (+33%) in one 16 MiB frame (remote/wire.ts). */
export const FS_BINARY_REMOTE_MAX_BYTES = 11 * 1024 * 1024;
const OCTET_STREAM = "application/octet-stream";
/** The name order's locale: what `new Intl.Collator()` resolves, which the core's ICU collation then uses. */
const NAME_LOCALE = new Intl.Collator().resolvedOptions().locale;

/** Resolve `rel` against `root`, refusing escapes outside the workspace. */
export function resolveWithin(root: string, rel: string): string | null {
	const resolved = path.resolve(root, rel);
	const rootWithSep = root.endsWith(path.sep) ? root : root + path.sep;
	if (resolved !== root && !resolved.startsWith(rootWithSep)) return null;
	return resolved;
}

/** `~/` expands to this machine's home; absolute paths normalize; relative ones resolve inside `cwd`. */
function resolveReadPath(cwd: string | null, target: string): { abs: string } | { error: string; code: IpcErrorCode } {
	const raw = target.startsWith("~/") ? path.join(os.homedir(), target.slice(2)) : target;
	if (path.isAbsolute(raw)) return { abs: path.normalize(raw) };
	if (!cwd) return { error: "No workspace", code: "no_workspace" };
	const within = resolveWithin(cwd, raw);
	return within ? { abs: within } : { error: "Path escapes the workspace", code: "path_escapes_workspace" };
}

type Asked<T> = { ok: true; result: T; bin: Uint8Array } | { ok: false; error: string; code?: IpcErrorCode };

/** One core call as the functions here report it: the app's code when the failure has one, and its message. */
async function ask<T>(method: string, params: unknown, bin?: Uint8Array, timeoutMs?: number): Promise<Asked<T>> {
	try {
		const answer = await core().call<T>(method, params, {
			...(bin ? { bin } : {}),
			...(timeoutMs !== undefined ? { timeoutMs } : {}),
		});
		return { ok: true, result: answer.result, bin: answer.bin ?? new Uint8Array(0) };
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		return error instanceof CoreError && isIpcErrorCode(error.code)
			? { ok: false, error: message, code: error.code }
			: { ok: false, error: message };
	}
}

interface CoreStat {
	file: boolean;
	directory: boolean;
	size: number;
	mtimeMs: number;
}

/**
 * The workspace tree under `rootAbs` (gitignore-aware, depth- and file-capped). `fileCaps` is the production
 * pair; a test passes small ones so the caps are proven on a dozen files instead of thousands.
 */
export async function listWorkspace(
	rootAbs: string | null,
	payload: Omit<IpcFsListPayload, "tabId">,
	fileCaps: FsListFileCaps = FS_LIST_FILE_CAPS,
): Promise<IpcFsListResult> {
	const fail = (error: string, code?: IpcErrorCode): IpcFsListResult => ({
		ok: false,
		entries: [],
		truncated: false,
		error,
		...(code ? { code } : {}),
	});
	if (!rootAbs) return fail("No workspace", "no_workspace");
	const prefix = (typeof payload?.path === "string" ? payload.path : "")
		.replace(/\\/g, "/")
		.replace(/^\.\//, "")
		.replace(/^\/+|\/+$/g, "");
	const dirAbs = resolveWithin(rootAbs, prefix);
	if (!dirAbs) return fail("Path escapes the workspace", "path_escapes_workspace");
	const listed = await ask<{ entries: FsTreeEntry[]; truncated: boolean }>("fs.list", {
		root: rootAbs,
		dir: dirAbs,
		prefix: path.relative(rootAbs, dirAbs).split(path.sep).join("/"),
		maxDepth: payload?.maxDepth,
		maxEntries: payload?.maxEntries,
		hideDotfiles: payload?.filters?.hideDotfiles === true,
		showIgnored: payload?.filters?.showIgnored === true,
		caps: fileCaps,
		locale: NAME_LOCALE,
	});
	if (!listed.ok) return fail(listed.error, listed.code);
	return { ok: true, entries: listed.result.entries, truncated: listed.result.truncated };
}

/** A text file with a byte cap; binary (NUL in the read region) comes back empty. */
export async function readWorkspaceFile(
	cwd: string | null,
	payload: Omit<IpcFsReadPayload, "tabId">,
): Promise<IpcFsReadResult> {
	const fail = (error: string, code?: IpcErrorCode): IpcFsReadResult => ({
		ok: false,
		content: "",
		truncated: false,
		binary: false,
		size: 0,
		error,
		...(code ? { code } : {}),
	});
	if (typeof payload?.path !== "string" || payload.path.length === 0) return fail("Invalid path", "invalid_path");
	const target = resolveReadPath(cwd, payload.path);
	if ("error" in target) return fail(target.error, target.code);
	const read = await ask<{
		content: string;
		truncated: boolean;
		binary: boolean;
		size: number;
		version?: string;
		lossy?: boolean;
	}>("fs.readText", {
		path: target.abs,
		maxBytes: payload.maxBytes,
	});
	if (!read.ok) return fail(read.error, read.code);
	return { ok: true, ...read.result };
}

/**
 * File viewer read: the bytes of any file with a sniffed MIME, resolved like
 * `readWorkspaceFile`. A whole file up to `capBytes` (local 100 MB, a paired
 * host's 11 MB); over the cap it fails `file_too_large` with the size and MIME
 * set. An explicit `maxBytes` below the cap asks for a prefix instead (the hex
 * view): a bigger file comes back `truncated` with that many bytes.
 */
export async function readWorkspaceBinary(
	cwd: string | null,
	payload: Omit<IpcFsReadBinaryPayload, "tabId">,
	capBytes: number = FS_BINARY_LOCAL_MAX_BYTES,
): Promise<IpcFsReadBinaryResult> {
	const fail = (error: string, code?: IpcErrorCode, size = 0, mime = OCTET_STREAM): IpcFsReadBinaryResult => ({
		ok: false,
		data: new Uint8Array(0),
		mime,
		size,
		truncated: false,
		error,
		...(code ? { code } : {}),
	});
	if (typeof payload?.path !== "string" || payload.path.length === 0) return fail("Invalid path", "invalid_path");
	const target = resolveReadPath(cwd, payload.path);
	if ("error" in target) return fail(target.error, target.code);
	const read = await ask<{ size: number; truncated: boolean; tooLarge: boolean; mime: string }>("fs.readBinary", {
		path: target.abs,
		maxBytes: payload.maxBytes,
		cap: capBytes,
	});
	if (!read.ok) return fail(read.error, read.code);
	const { size, truncated, tooLarge, mime } = read.result;
	if (tooLarge) return fail(`File is ${size} bytes, over the ${capBytes}-byte cap`, "file_too_large", size, mime);
	return { ok: true, data: read.bin, mime, size, truncated };
}

export interface WorkspaceRangePayload {
	path: string;
	offset: number;
	length: number;
}

/**
 * One slice of a file for a download in parts (`host.fs.readRange`): resolved and confined like
 * `readWorkspaceBinary`. `length` is clamped to `capBytes` (never above HOST_DOWNLOAD_PART_BYTES); an `offset` at or
 * past the end answers empty data with the file's size. `truncated` says bytes remain past this slice; `mime` is
 * sniffed from the file's start only when the slice holds it, else from the extension.
 */
export async function readWorkspaceRange(
	cwd: string | null,
	payload: WorkspaceRangePayload,
	capBytes: number = HOST_DOWNLOAD_PART_BYTES,
): Promise<IpcFsReadBinaryResult> {
	const fail = (error: string, code?: IpcErrorCode): IpcFsReadBinaryResult => ({
		ok: false,
		data: new Uint8Array(0),
		mime: OCTET_STREAM,
		size: 0,
		truncated: false,
		error,
		...(code ? { code } : {}),
	});
	if (typeof payload?.path !== "string" || payload.path.length === 0) return fail("Invalid path", "invalid_path");
	if (!Number.isSafeInteger(payload.offset) || payload.offset < 0) return fail("Invalid offset", "invalid_path");
	const target = resolveReadPath(cwd, payload.path);
	if ("error" in target) return fail(target.error, target.code);
	const read = await ask<{ size: number; truncated: boolean; mime: string }>("fs.readRange", {
		path: target.abs,
		offset: payload.offset,
		length: payload.length,
		cap: Math.min(capBytes, HOST_DOWNLOAD_PART_BYTES),
	});
	if (!read.ok) return fail(read.error, read.code);
	return { ok: true, data: read.bin, ...read.result };
}

export type WorkspaceFileResult =
	| { ok: true; abs: string; size: number }
	| { ok: false; error: string; code?: IpcErrorCode };

/** The regular file `target` names, resolved like a read (relative paths confined to `cwd`); a copy of it is saved from `abs`. */
export async function resolveWorkspaceFile(cwd: string | null, target: unknown): Promise<WorkspaceFileResult> {
	if (typeof target !== "string" || target.length === 0)
		return { ok: false, error: "Invalid path", code: "invalid_path" };
	const resolved = resolveReadPath(cwd, target);
	if ("error" in resolved) return { ok: false, error: resolved.error, code: resolved.code };
	const stat = await ask<CoreStat>("fs.stat", { path: resolved.abs });
	if (!stat.ok) return stat;
	if (!stat.result.file) return { ok: false, error: "Not a file", code: "not_a_file" };
	return { ok: true, abs: resolved.abs, size: stat.result.size };
}

export type WorkspaceMediaResult =
	| { ok: true; abs: string; mime: string; size: number }
	| { ok: false; error: string; code?: IpcErrorCode };

/**
 * The file an audio/video stream serves: resolved like `readWorkspaceBinary`
 * (relative paths confined to `cwd`, absolute and `~/` paths as the viewer
 * reads them), a regular file, and sniffed as audio or video — a stream never
 * hands out any other kind of file.
 */
export async function resolveWorkspaceMedia(cwd: string | null, target: unknown): Promise<WorkspaceMediaResult> {
	if (typeof target !== "string" || target.length === 0)
		return { ok: false, error: "Invalid path", code: "invalid_path" };
	const resolved = resolveReadPath(cwd, target);
	if ("error" in resolved) return { ok: false, error: resolved.error, code: resolved.code };
	const media = await ask<{ mime: string; size: number }>("fs.resolveMedia", { path: resolved.abs });
	if (!media.ok) return media;
	return { ok: true, abs: resolved.abs, ...media.result };
}

/**
 * Markdown-image read: model output references images by path (`![alt](…)`)
 * and the renderer turns them into data URLs for <img>. Relative paths stay
 * workspace-confined; absolute paths and `~` are readable because the bytes
 * never leave the <img> (no exfil channel), but the file must sniff as a real
 * image type and fit under a size cap. With `known` (a paired device's copy) a
 * file that still has that mtime and size answers `unchanged`, without bytes.
 */
export async function readWorkspaceImage(
	cwd: string | null,
	payload: Omit<IpcFsReadImagePayload, "tabId">,
): Promise<IpcFsReadImageResult> {
	const fail = (error: string, code?: IpcErrorCode): IpcFsReadImageResult => ({
		ok: false,
		dataUrl: null,
		mime: null,
		size: 0,
		error,
		...(code ? { code } : {}),
	});
	if (typeof payload?.path !== "string" || payload.path.length === 0) return fail("Invalid path", "invalid_path");
	const target = resolveReadPath(cwd, payload.path);
	if ("error" in target) return fail(target.error, target.code);
	type Image = { size: number; mtimeMs: number } & (
		| { unchanged: true; mime: null }
		| { unchanged?: false; mime: string }
	);
	const read = await ask<Image>("fs.readImage", {
		path: target.abs,
		known: payload.known,
	});
	if (!read.ok) return fail(read.error, read.code);
	const { size, mtimeMs, unchanged, mime } = read.result;
	if (unchanged) return { ok: true, dataUrl: null, mime: null, size, mtimeMs, unchanged: true };
	const body = Buffer.from(read.bin.buffer, read.bin.byteOffset, read.bin.byteLength);
	return { ok: true, dataUrl: `data:${mime};base64,${body.toString("base64")}`, mime, size, mtimeMs };
}

/**
 * One directory level for a folder picker: the subdirectories of `target`
 * (this machine's home when omitted), hidden ones skipped, only those whose
 * name contains `query` (case-insensitive) when one is given. At most
 * 2000 come back, `truncated` when more matched. Throws a coded
 * error (`not_absolute_path`, `not_a_directory`, `file_not_found`) for a bad target.
 */
export async function listDirectories(target: string | undefined, query?: string): Promise<RemoteDirListing> {
	const dir = target === undefined || target === "" ? os.homedir() : target;
	if (!path.isAbsolute(dir)) throw codedError("not_absolute_path", "Not an absolute path");
	const abs = path.resolve(dir);
	let listed: { names: string[]; truncated: boolean };
	try {
		listed = (await core().call<typeof listed>("fs.listDirs", { dir: abs, query, locale: NAME_LOCALE })).result;
	} catch (error) {
		if (error instanceof CoreError && (error.code === "not_a_directory" || error.code === "file_not_found"))
			throw codedError(error.code, error.message);
		throw error instanceof CoreError && error.code === "io" ? new Error(error.message) : error;
	}
	const entries = listed.names.map(name => ({ name, path: path.join(abs, name) }));
	const parent = path.dirname(abs);
	return { path: abs, parent: parent === abs ? null : parent, entries, truncated: listed.truncated };
}

/** The file's mtime and size, for the viewer's disk watch; a missing path is `file_not_found`. */
export async function statWorkspacePath(cwd: string | null, target: unknown): Promise<IpcFsStatResult> {
	const fail = (error: string, code?: IpcErrorCode): IpcFsStatResult => ({
		ok: false,
		mtimeMs: 0,
		size: 0,
		error,
		...(code ? { code } : {}),
	});
	if (typeof target !== "string" || target.length === 0) return fail("Invalid path", "invalid_path");
	const resolved = resolveReadPath(cwd, target);
	if ("error" in resolved) return fail(resolved.error, resolved.code);
	const stat = await ask<CoreStat>("fs.stat", { path: resolved.abs });
	if (!stat.ok) return fail(stat.error, stat.code);
	return { ok: true, mtimeMs: stat.result.mtimeMs, size: stat.result.size, directory: stat.result.directory };
}

/**
 * The Files panel's writes inside `root`: create an empty file or a folder in `parent`, rename an entry in place,
 * hand it to `trash` (the OS trash, never a hard delete), or `write` an existing text file the viewer edited.
 * An existing target is `exists`, never overwritten; a write whose file changed since the editor loaded it is
 * `changed_on_disk` unless forced. `path` in the result is the new workspace-relative POSIX path. The core validates
 * the request and does the work; here the request's path is resolved (it gets `resolved`, null for an escape) and a
 * `trash` answer, on the path the core just checked, goes to `trash`. A `move` with an `opId` answers within
 * `MOVE_ANSWER_MS` (else "still running") and keeps its real answer a while for `moveResult` (`MOVE_RESULT_KEEP_MS`).
 */
export async function mutateWorkspace(
	root: string | null,
	request: unknown,
	trash: (abs: string) => Promise<void>,
): Promise<IpcFsMutateResult> {
	if (!root) return mutateFail("No workspace", "no_workspace");
	const fields =
		typeof request === "object" && request !== null && !Array.isArray(request)
			? (request as Record<string, unknown>)
			: null;
	if (fields?.op !== "move" && fields?.op !== "moveResult") return mutateInCore(root, fields, request, trash);
	// A move the caller can ask about later by its own id; the key holds the folder, so another project never reads it.
	if (fields.opId === undefined && fields.op === "move") return mutateInCore(root, fields, request, trash);
	if (typeof fields.opId !== "string" || !OPERATION_ID.test(fields.opId))
		return mutateFail("Invalid file operation", "invalid_path");
	const key = `${root}\0${fields.opId}`;
	const known = keptMove(key);
	if (fields.op === "moveResult") {
		if (known) return keptAnswer(known);
		// Never arrived: from now on it never runs, so "nothing moved" stays true whenever it might still arrive.
		keepMove(key, { state: "abandoned" });
		return mutateFail("The move never arrived", "operation_unknown");
	}
	// A resend of a move already seen answers what that one did and never moves again.
	if (known) return keptAnswer(known);
	keepMove(key, { state: "running" });
	// The core is never given up on: it moves every item whatever main's wait, so its real answer, identities and
	// all, is what `moveResult` hands back, however long a slow disk takes (B3 of the F02 delta review).
	const moving = mutateInCore(root, fields, request, trash, Number.POSITIVE_INFINITY)
		.catch((cause: unknown) => mutateFail(cause instanceof Error ? cause.message : String(cause)))
		.then(result => {
			keepMove(key, { state: "done", result });
			return result;
		});
	// The caller hears within `MOVE_ANSWER_MS`; a longer move answers "still running" and `uncertain`, so it asks on.
	let timer: NodeJS.Timeout | undefined;
	const waited = new Promise<IpcFsMutateResult>(resolve => {
		timer = setTimeout(() => resolve({ ...keptAnswer({ state: "running" }), uncertain: true }), MOVE_ANSWER_MS);
	});
	try {
		return await Promise.race([moving, waited]);
	} finally {
		clearTimeout(timer);
	}
}

function mutateFail(error: string, code?: IpcErrorCode): IpcFsMutateResult {
	return { ok: false, error, ...(code ? { code } : {}) };
}

/**
 * A paired host's `fs.mutate` that failed on the way, not on the host: a dropped link (`remote_offline`) or a
 * request the host did not answer in time (`remote_timeout`) leaves what the host did unknown, so the answer is
 * `uncertain`; a move then asks with `moveResult` (blocker 6 of the F02 release review).
 */
export function mutateLinkFailure(error: string, code: IpcErrorCode | undefined): IpcFsMutateResult {
	const uncertain = code === "remote_offline" || code === "remote_timeout";
	return { ...mutateFail(error, code), ...(uncertain ? { uncertain } : {}) };
}

/**
 * What a Files panel write that landed took away from where it was, which `fs:changed` tells the other windows and
 * pages: the entries a move (or its undo, or the answer `moveResult` found) moved, the renamed or trashed one; none
 * for a new entry. Null for a write that changed no entries (a refusal, a lost answer, a file's new contents).
 */
export function fsChangeGone(mutation: IpcFsMutation | undefined, result: IpcFsMutateResult): string[] | null {
	if (!result.ok || result.uncertain || !mutation || mutation.op === "write") return null;
	if (mutation.op === "rename" || mutation.op === "trash") return [mutation.path];
	if (mutation.op === "createFile" || mutation.op === "createFolder") return [];
	return (result.moves ?? []).filter(item => item.to !== undefined && item.to !== item.path).map(item => item.path);
}

/**
 * How long a move's caller waits for its answer: under the 30 s a paired computer waits for the host's, so a slow move
 * reaches it as "still running" rather than as a lost answer.
 */
export const MOVE_ANSWER_MS = 20_000;
/**
 * How long a move's answer is kept once it came, for a caller whose answer was lost, and how many are kept at most.
 * A move still running is kept until it answers.
 */
export const MOVE_RESULT_KEEP_MS = 10 * 60_000;
const MOVE_RESULTS_MAX = 256;
/** A caller's operation id: a UUID, or any such token. */
const OPERATION_ID = /^[A-Za-z0-9-]{8,64}$/;
type KeptMove = { state: "running" } | { state: "done"; result: IpcFsMutateResult } | { state: "abandoned" };
/** Moves by `<root>\0<opId>`, oldest first, each with when it was kept. */
const keptMoves = new Map<string, { move: KeptMove; at: number }>();

function keptMove(key: string): KeptMove | undefined {
	const now = Date.now();
	for (const [kept, { move, at }] of keptMoves)
		if (move.state !== "running" && now - at > MOVE_RESULT_KEEP_MS) keptMoves.delete(kept);
	return keptMoves.get(key)?.move;
}

function keepMove(key: string, move: KeptMove): void {
	keptMoves.delete(key);
	keptMoves.set(key, { move, at: Date.now() });
	for (const [oldest, kept] of keptMoves) {
		if (keptMoves.size <= MOVE_RESULTS_MAX) break;
		if (kept.move.state !== "running") keptMoves.delete(oldest);
	}
}

function keptAnswer(move: KeptMove): IpcFsMutateResult {
	if (move.state === "done") return move.result;
	return move.state === "running"
		? mutateFail("The move is still running", "operation_pending")
		: mutateFail("The move never arrived", "operation_unknown");
}

/**
 * A path the panel sent, workspace-relative and `/`-separated (`./` allowed). Only Windows reads `\` as a
 * separator: on macOS and Linux it is a character a name may hold (blocker 2 of the F02 release review).
 */
function workspaceRelative(value: string): string {
	return (process.platform === "win32" ? value.replace(/\\/g, "/") : value).replace(/^\.\//, "");
}

async function mutateInCore(
	root: string,
	fields: Record<string, unknown> | null,
	request: unknown,
	trash: (abs: string) => Promise<void>,
	timeoutMs?: number,
): Promise<IpcFsMutateResult> {
	const fail = mutateFail;
	const rel = fields?.op === "createFile" || fields?.op === "createFolder" ? fields.parent : fields?.path;
	const within = (value: unknown) =>
		typeof value === "string" ? resolveWithin(root, workspaceRelative(value)) : null;
	const resolved = within(rel);
	// A move's items, each resolved as `path` is; the core checks their shape against the request's.
	const items = fields?.op === "move" && Array.isArray(fields.items) ? (fields.items as unknown[]) : [];
	const resolvedItems = items.map(item => {
		const entry = typeof item === "object" && item !== null ? (item as Record<string, unknown>) : {};
		return {
			path: within(entry.path),
			parent: within(entry.parent),
			...(typeof entry.id === "string" ? { id: entry.id } : {}),
			...(typeof entry.parentId === "string" ? { parentId: entry.parentId } : {}),
		};
	});
	// A write's text goes as the frame's bytes, encoded as node writes it.
	const content =
		fields?.op === "write" && typeof fields.content === "string" ? Buffer.from(fields.content, "utf8") : undefined;
	const done = await ask<{
		abs: string;
		trash?: boolean;
		mtimeMs?: number;
		moves?: Array<{ to?: string; id?: string; parentId?: string; code?: string; error?: string }>;
		version?: string;
	}>(
		"fs.mutate",
		{
			root,
			request: content ? { ...fields, content: undefined } : request,
			resolved,
			resolvedItems,
			maxWriteBytes: FS_WRITE_MAX_BYTES,
		},
		content,
		timeoutMs,
	);
	if (!done.ok) return fail(done.error, done.code);
	const relativeTo = (abs: string) => path.relative(root, abs).split(path.sep).join("/");
	if (done.result.moves) {
		const moves = done.result.moves.map((moved, index): IpcFsMoved => {
			const asked = (items[index] as { path: string }).path;
			if (moved.to !== undefined)
				return {
					path: asked,
					to: relativeTo(moved.to),
					...(moved.id ? { id: moved.id } : {}),
					...(moved.parentId ? { parentId: moved.parentId } : {}),
				};
			return {
				path: asked,
				error: moved.error ?? "Couldn't move",
				...(moved.code && isIpcErrorCode(moved.code) ? { code: moved.code } : {}),
			};
		});
		return { ok: true, moves };
	}
	const { abs, mtimeMs, version } = done.result;
	if (done.result.trash) {
		// The trash gets the real path the core checked; the caller hears the entry as it named it, inside `root` as
		// `root` is spelled (a short or linked spelling of the folder would make the real path `../…` from it).
		try {
			await trash(abs);
		} catch (err) {
			return fail(err instanceof Error ? err.message : String(err));
		}
		if (resolved) return { ok: true, path: relativeTo(resolved) };
	}
	const relative = relativeTo(abs);
	return mtimeMs === undefined ? { ok: true, path: relative } : { ok: true, path: relative, mtimeMs, version };
}
