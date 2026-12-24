import { createHash } from "node:crypto";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { loadOmpModule } from "../omp-package";
import { PROMPT_ORIGIN_ENTRY } from "../prompt-origin-contracts";
import { NO_TEXT_PROMPT } from "../session-list-contracts";
import { type PinsStock, setSessionPinned } from "../session-pins-core";
import { mapImagePayloads } from "./image-payloads";
import { assertSafeSessionForDelete, canonicalLocalPath, resolveSessionPathWithinRoot } from "./session-path";

/** The fields of stock's `SessionInfo` this helper reads; the rest pass through untouched. */
interface StockSessionInfo {
	path: string;
	id: string;
	size: number;
	modified: Date | string;
	firstMessage: string;
	/** Momo's: the paired device the first prompt came from (stock's journal holds Momo's prompt-origin entry). */
	promptOriginDevice?: string;
}

interface StockSessions {
	listing: {
		listAllSessions(storage: unknown, root: string): Promise<StockSessionInfo[]>;
		listSessionsReadOnly(directory: string, storage: unknown): Promise<StockSessionInfo[]>;
	};
	storage: StockStorage;
	/** Stock's storage that names only `file` in a listing, so stock projects one row without reading its siblings. */
	only(file: string): StockStorage;
}

interface StockStorage {
	deleteSessionWithArtifacts(sessionPath: string): Promise<void>;
	listFilesSync(directory: string, pattern: string): string[];
}

/** Stock modules for the first-prompt fill; loaded only once a row needs it. */
interface StockFirstPrompt {
	visitEntriesFromFileStream(
		filePath: string,
		visit: (entry: unknown) => boolean | undefined,
		options: { maxBytes: number },
	): Promise<unknown>;
	/** Stock's message text projection (the one its session listing uses). */
	textContent(content: string | readonly unknown[], separator: string): string;
}

/** The stock SessionManager surface `sessions.move` uses. */
interface StockSessionManagerStatic {
	open(
		filePath: string,
		sessionDir: undefined,
		storage: undefined,
		options: { throwIfMissing: boolean },
	): Promise<{ moveTo(cwd: string): Promise<void>; getSessionFile(): string | undefined; close(): Promise<void> }>;
}

async function loadStockSessions(): Promise<StockSessions> {
	const [listing, storageModule] = await Promise.all([
		loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/session-listing"),
		loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/session-storage"),
	]);
	const FileSessionStorage = storageModule.FileSessionStorage as new () => StockStorage;
	return {
		listing: listing as unknown as StockSessions["listing"],
		storage: new FileSessionStorage(),
		only(file) {
			const storage = new FileSessionStorage();
			// An omp without it lists the whole folder, and the core picks the row.
			if (typeof storage.listFilesSync !== "function") return storage;
			const list = storage.listFilesSync.bind(storage);
			storage.listFilesSync = (directory, pattern) =>
				list(directory, pattern).filter(entry => basename(entry) === basename(file));
			return storage;
		},
	};
}

async function loadStockFirstPrompt(): Promise<StockFirstPrompt | null> {
	try {
		const [loader, transcript] = await Promise.all([
			loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/session-loader"),
			loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/transcript/transcript-entry"),
		]);
		const { visitEntriesFromFileStream } = loader;
		const { textContent } = transcript;
		if (typeof visitEntriesFromFileStream !== "function" || typeof textContent !== "function")
			throw new Error("stock session-loader/transcript-entry exports changed");
		return {
			visitEntriesFromFileStream: visitEntriesFromFileStream as StockFirstPrompt["visitEntriesFromFileStream"],
			textContent: textContent as StockFirstPrompt["textContent"],
		};
	} catch (error) {
		// Best-effort fill: listing keeps stock's rows. Logged once (stderr), no session data.
		console.error(`stock-helper: first-prompt fill unavailable: ${error instanceof Error ? error.message : error}`);
		return null;
	}
}

let loaded: Promise<StockSessions> | undefined;
function stockSessions(): Promise<StockSessions> {
	loaded ??= loadStockSessions();
	return loaded;
}
let firstPromptLoaded: Promise<StockFirstPrompt | null> | undefined;

function paths(params: unknown): {
	sessionsRoot: string;
	canonicalSessionsRoot?: string;
	sessionPath?: string;
	requestedSessionPath?: string;
} {
	if (
		typeof params !== "object" ||
		params === null ||
		!("sessionsRoot" in params) ||
		typeof params.sessionsRoot !== "string" ||
		!isAbsolute(params.sessionsRoot)
	)
		throw new Error("Invalid sessions root");
	const sessionsRoot = resolve(params.sessionsRoot);
	if (!("sessionPath" in params)) return { sessionsRoot };
	if (typeof params.sessionPath !== "string" || !isAbsolute(params.sessionPath))
		throw new Error("Invalid session path");
	const verified = resolveSessionPathWithinRoot(params.sessionPath, sessionsRoot);
	if (!verified) throw new Error("Invalid session path");
	return {
		sessionsRoot,
		canonicalSessionsRoot: verified.sessionsRoot,
		sessionPath: verified.sessionPath,
		requestedSessionPath: resolve(params.sessionPath),
	};
}

/**
 * The session id in a journal's header (stock keys the ownership lease by it); undefined when unreadable. Read as
 * stock's `readSessionHeaderIdSync` does: a 64 KB prefix, past the fixed-width title slot stock writes first
 * (`parseTitleSlotFromContent`, session-title-slot), then the header line.
 */
async function sessionHeaderId(sessionPath: string): Promise<string | undefined> {
	let prefix = await Bun.file(sessionPath)
		.slice(0, 64 * 1024)
		.text()
		.catch(() => "");
	const slots = await loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/session-title-slot").catch(
		() => null,
	);
	const parseSlot = slots?.parseTitleSlotFromContent;
	if (typeof parseSlot !== "function") throw new Error("stock session-title-slot exports changed");
	if ((parseSlot as (content: string) => unknown)(prefix)) prefix = prefix.slice(prefix.indexOf("\n") + 1);
	const end = prefix.indexOf("\n");
	const line = end === -1 ? prefix : prefix.slice(0, end);
	if (!line.trim()) return undefined;
	try {
		const entry: unknown = JSON.parse(line);
		if (typeof entry === "object" && entry !== null && "type" in entry && entry.type === "session" && "id" in entry)
			return typeof entry.id === "string" ? entry.id : undefined;
	} catch {}
	return undefined;
}

/** Stock session-listing's placeholder when its bounded prefix scan finds no first prompt. */
const NO_MESSAGES = "(no messages)";
/** First message of a session that has conversation but no prompt text (e.g. an image-only prompt). */
const NO_TEXT_LABEL = NO_TEXT_PROMPT;
/** Most bytes streamed to find a first prompt (stock's own header read bound). */
const FIRST_PROMPT_READ_LIMIT = 1024 * 1024;
/** Journal entries stock writes around a session that are not conversation (header, settings, hidden notices). */
const HEADER_ENTRY_TYPES = new Set([
	"title",
	"session",
	"thinking_level_change",
	"service_tier_change",
	"model_change",
	"model_preset",
	"sampling_change",
	"custom",
	"custom_message",
]);
/**
 * What a scanned row resolves to, keyed by path, valid for one `modified:size` stamp: the first prompt ("" for a
 * file read to its end without one, null to keep stock's), and the device that prompt came from.
 */
const firstPrompts = new Map<string, { stamp: string; firstMessage: string | null; origin: string | undefined }>();
/** A first prompt that is another session's agent brief (`wrapAgentMessage`): the opener may be on another device. */
const AGENT_BRIEF = "<momo-agent-message ";

/**
 * Stock lists a session's first prompt from a 4 KB prefix only. Anything stock
 * persists before it, e.g. the xd:// device inventory notice an MCP server with
 * many tools writes, hides the prompt, and the row reads "(no messages)". Stream
 * the journal with stock's loader up to the first user message and take its text
 * the way the listing does. A file read to its end without one is a header-only
 * session (stock writes one when a chat is deleted and the next one starts):
 * its first message becomes "", so the sidebar treats it as empty instead of
 * listing the English placeholder as a conversation that comes back after every delete.
 * A row whose first prompt is an agent brief is streamed too, for the prompt-origin entry of that prompt: a session a
 * paired device's agent opened here has its opener on that device, not in this list. The bridge journals that entry
 * on the prompt's `message_end` (prompt-origin-core.ts), so after the prompt: the read goes on to the next message.
 */
async function withFirstPrompts(rows: StockSessionInfo[]): Promise<StockSessionInfo[]> {
	const scanned = (row: StockSessionInfo) =>
		row.firstMessage === NO_MESSAGES || row.firstMessage.startsWith(AGENT_BRIEF);
	if (!rows.some(scanned)) return rows;
	firstPromptLoaded ??= loadStockFirstPrompt();
	const stock = await firstPromptLoaded;
	if (!stock) return rows;
	await Promise.all(
		rows.map(async row => {
			if (!scanned(row)) return;
			const stamp = `${new Date(row.modified).getTime()}:${row.size}`;
			const apply = (found: { firstMessage: string | null; origin: string | undefined }) => {
				if (found.firstMessage !== null && row.firstMessage === NO_MESSAGES) row.firstMessage = found.firstMessage;
				if (found.origin) row.promptOriginDevice = found.origin;
			};
			const cached = firstPrompts.get(row.path);
			if (cached?.stamp === stamp) return apply(cached);
			let text = "";
			let origin: string | undefined;
			// Only a journal of header/settings entries is an empty session. A message of any role
			// (an image-only prompt has no text), a shown custom message or an unknown entry type
			// is conversation: stock's messageCount comes from the same 4 KB prefix, so clearing such
			// a row would hide a real session.
			let conversation = false;
			try {
				await stock.visitEntriesFromFileStream(
					row.path,
					entry => {
						if (typeof entry !== "object" || entry === null || !("type" in entry)) {
							conversation = true;
							return undefined;
						}
						if (entry.type !== "message") {
							if (
								entry.type === "custom" &&
								"customType" in entry &&
								entry.customType === PROMPT_ORIGIN_ENTRY &&
								"data" in entry &&
								typeof entry.data === "object" &&
								entry.data !== null &&
								"deviceId" in entry.data &&
								typeof entry.data.deviceId === "string"
							) {
								origin = entry.data.deviceId;
								// The first prompt's own origin, journaled right after it: nothing more to read.
								if (text) return false;
							}
							if (!HEADER_ENTRY_TYPES.has(String(entry.type))) conversation = true;
							else if (entry.type === "custom_message" && !("display" in entry && entry.display === false))
								conversation = true;
							return undefined;
						}
						conversation = true;
						// The message after the first prompt: its origin, if any, came before this.
						if (text) return false;
						if (!("message" in entry) || typeof entry.message !== "object" || entry.message === null)
							return undefined;
						const message = entry.message;
						if (!("role" in message) || message.role !== "user" || !("content" in message)) return undefined;
						const content = message.content;
						if (typeof content !== "string" && !Array.isArray(content)) return undefined;
						text = stock.textContent(content, " ");
						// A person's prompt has no device to find; an agent's brief may have one after it.
						return text && !text.startsWith(AGENT_BRIEF) ? false : undefined;
					},
					{ maxBytes: FIRST_PROMPT_READ_LIMIT },
				);
			} catch {
				// Unreadable now (stock's own scan skips such files too): keep stock's row.
				return;
			}
			// No text but conversation (an image-only prompt) or too large to tell: label it so it stays listed;
			// only a header-only file read to its end is empty.
			const firstMessage = text || (!conversation && row.size <= FIRST_PROMPT_READ_LIMIT ? "" : NO_TEXT_LABEL);
			const found = { stamp, firstMessage, origin };
			firstPrompts.set(row.path, found);
			apply(found);
		}),
	);
	return rows;
}

async function helperPinsStock(): Promise<PinsStock> {
	const [pins, atomic, utils] = await Promise.all([
		loadOmpModule<Pick<PinsStock, "loadPinnedSessionIds">>(
			"pi-coding-agent/session/session-pins",
			"loadPinnedSessionIds",
		),
		loadOmpModule<Pick<PinsStock, "replaceFileAtomically">>(
			"pi-coding-agent/utils/atomic-file",
			"replaceFileAtomically",
		),
		loadOmpModule<Pick<PinsStock, "getAgentDir" | "withFileLock">>("pi-utils", "getAgentDir", "withFileLock"),
	]);
	return {
		loadPinnedSessionIds: pins.loadPinnedSessionIds,
		replaceFileAtomically: atomic.replaceFileAtomically,
		getAgentDir: utils.getAgentDir,
		withFileLock: utils.withFileLock,
	};
}

/** The placeholder never crosses the wire: a row whose prompt could not be read has no first message. */
function withoutPlaceholder(rows: StockSessionInfo[]): StockSessionInfo[] {
	for (const row of rows) if (row.firstMessage === NO_MESSAGES) row.firstMessage = "";
	return rows;
}

/** Read-only probes the stock worker answers at once, beside its serial queue (`createDispatcher`): a restored tab's
 * omp spawns only after `sessions.owned` answers, and queued behind launch's session-list scan it waited ~0.3–0.5 s
 * for the scan, not the lease. The probe takes the lease for an instant and touches no journal. A pick of a saved
 * session waits for the other two (its row says kind and folder, its tail is what the pane shows), and behind a
 * scan it waited as long as the scan took, seconds on a slow disk (#1009). Both read one journal and write nothing. */
export const UNQUEUED_METHODS: Readonly<Record<string, true>> = {
	"sessions.owned": true,
	"sessions.row": true,
	"sessions.tail": true,
};

/** Stock's SHA-256 address without blob-store writes: stored transcript reads must stay read-only. */
export function withImageRefs<T>(messages: T): T {
	return mapImagePayloads(messages, (record, data) => {
		if (data.length < 1024) return null; // Stock's BLOB_EXTERNALIZE_THRESHOLD; existing references are shorter.
		const hash = createHash("sha256").update(Buffer.from(data, "base64")).digest("hex");
		return { ...record, data: `blob:sha256:${hash}` };
	});
}

/** The messages of the stored session `params` names, along its persisted leaf (`sessions.messages`). */
async function storedMessages(params: unknown): Promise<unknown[]> {
	const { sessionPath } = paths(params);
	if (!sessionPath) throw new Error("Invalid session path");
	const loader = await loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/session-loader");
	const read = loader.loadSessionMessagesReadOnly;
	if (typeof read !== "function")
		throw new Error("This omp cannot read stored sessions (loadSessionMessagesReadOnly).");
	return (await (read as (path: string) => Promise<unknown[]>)(sessionPath)) ?? [];
}

export const methods: Record<string, (params: unknown) => Promise<unknown>> = {
	"sessions.parseDates": async groups => {
		if (!Array.isArray(groups)) throw new Error("Invalid session date groups");
		return groups.map(group => {
			if (!Array.isArray(group)) throw new Error("Invalid session dates");
			for (const token of group) {
				if (typeof token !== "string") throw new Error("Invalid session date");
				const date: unknown = JSON.parse(token);
				if (typeof date !== "string") throw new Error("Expected a session timestamp string");
				const at = Date.parse(date);
				if (Number.isFinite(at)) return at;
			}
			return null;
		});
	},
	// omp's pins file for a tab with no omp session (a chat on another backend): the bridge's own write, with the
	// installed omp's lock and atomic replace (`session-pins.ts`).
	"sessions.setPinned": async params => {
		const record = (params ?? {}) as { sessionId?: unknown; pinned?: unknown };
		const sessionId = typeof record.sessionId === "string" ? record.sessionId.trim() : "";
		if (!sessionId) throw new Error("Session id cannot be empty");
		return { pinned: await setSessionPinned(sessionId, record.pinned === true, undefined, helperPinsStock) };
	},
	"sessions.list": async params => {
		const { sessionsRoot } = paths(params);
		const { listing, storage } = await stockSessions();
		const rows = await withFirstPrompts(await listing.listAllSessions(storage, sessionsRoot));
		const listed = new Set(rows.map(row => row.path));
		for (const path of firstPrompts.keys()) if (!listed.has(path)) firstPrompts.delete(path);
		return withoutPlaceholder(rows);
	},
	/** The one row stock lists for the file, as a list of at most one: an open needs no other row of its folder. */
	"sessions.row": async params => {
		const { requestedSessionPath: file } = paths(params);
		if (!file) throw new Error("Invalid session path");
		const { listing, only } = await stockSessions();
		return withoutPlaceholder(await withFirstPrompts(await listing.listSessionsReadOnly(dirname(file), only(file))));
	},
	/** Stock `deleteSessionWithArtifacts`; like stock's own `dropSession`, a file already gone (a tab's session never written) counts as deleted. */
	"sessions.delete": async params => {
		const { canonicalSessionsRoot, sessionPath } = paths(params);
		if (!sessionPath || !canonicalSessionsRoot) throw new Error("Invalid session path");
		assertSafeSessionForDelete(sessionPath, canonicalSessionsRoot);
		const { storage } = await stockSessions();
		try {
			await storage.deleteSessionWithArtifacts(sessionPath);
		} catch (error) {
			if (!(error instanceof Error && "code" in error && error.code === "ENOENT")) throw error;
		}
		return null;
	},
	/** Where `sessions.move` will put the session, for the core to claim first; the same path when it is already there. */
	"sessions.planMove": async params => {
		const { sessionPath, sessionsRoot } = paths(params);
		const cwd = typeof params === "object" && params !== null && "cwd" in params ? params.cwd : undefined;
		if (!sessionPath || typeof cwd !== "string" || !isAbsolute(cwd) || !(await sessionHeaderId(sessionPath)))
			throw new Error("Cannot move this stored session.");
		const { sessionDirForCwd } = await loadOmpModule<{ sessionDirForCwd(cwd: string, root: string): string }>(
			"pi-coding-agent/session/session-paths",
			"sessionDirForCwd",
		);
		const file = join(sessionDirForCwd(canonicalLocalPath(cwd), sessionsRoot), basename(sessionPath));
		if (canonicalLocalPath(file) === canonicalLocalPath(sessionPath)) return sessionPath;
		if (!resolveSessionPathWithinRoot(file, sessionsRoot) || (await Bun.file(file).exists()))
			throw new Error("The destination session path is unavailable.");
		return file;
	},
	/** Materialize the host's stock Home before its first window or first message. */
	"sessions.botHome": async params => {
		if (
			typeof params !== "object" ||
			!params ||
			!("cwd" in params) ||
			typeof params.cwd !== "string" ||
			!isAbsolute(params.cwd)
		)
			throw new Error("Invalid bot folder");
		const { SessionManager } = await loadOmpModule<{
			SessionManager: {
				getDefaultSessionDir(cwd: string): string;
				create(cwd: string): {
					ensureOnDisk(): Promise<void>;
					getSessionFile(): string;
					getSessionId(): string;
					close(): Promise<void>;
				};
			};
		}>("pi-coding-agent/session/session-manager");
		if ("list" in params && params.list === true) {
			const { listing, storage } = await stockSessions();
			const rows = await listing.listSessionsReadOnly(SessionManager.getDefaultSessionDir(params.cwd), storage);
			return rows.map(({ path, id, modified }) => ({ path, id, modified, cwd: params.cwd }));
		}
		const manager = SessionManager.create(params.cwd);
		try {
			await manager.ensureOnDisk();
			return { path: manager.getSessionFile(), id: manager.getSessionId() };
		} finally {
			await manager.close();
		}
	},
	/**
	 * Move a stored session (no live tab holds it) to another project folder:
	 * stock `SessionManager.moveTo`, the same relocation `/move` runs, artifacts
	 * included. Stock refuses while another live omp writes the session.
	 */
	"sessions.move": async params => {
		const { sessionPath } = paths(params);
		if (!sessionPath) throw new Error("Invalid session path");
		const cwd = typeof params === "object" && params !== null && "cwd" in params ? params.cwd : undefined;
		if (typeof cwd !== "string" || !isAbsolute(cwd)) throw new Error("Invalid target folder");
		const { SessionManager } = await loadOmpModule<{ SessionManager: StockSessionManagerStatic }>(
			"pi-coding-agent/session/session-manager",
		);
		const manager = await SessionManager.open(sessionPath, undefined, undefined, { throwIfMissing: true });
		try {
			await manager.moveTo(resolve(cwd));
			return { sessionPath: manager.getSessionFile() ?? sessionPath };
		} finally {
			await manager.close();
		}
	},
	/**
	 * Whether another live omp process owns the session (stock's ownership lease, `tryAcquireSessionLease`, keyed by
	 * the journal header's id). An omp that opens a session owned elsewhere moves it to a new file, so main waits for
	 * the owner to let go before it starts one on it (an update's relaunch while the last launch's omp still exits).
	 * Probing takes the lease for an instant and releases it before answering.
	 */
	"sessions.owned": async params => {
		const { sessionPath } = paths(params);
		if (!sessionPath) throw new Error("Invalid session path");
		const unknown =
			typeof params === "object" &&
			params !== null &&
			"requireFreeLease" in params &&
			params.requireFreeLease === true;
		const id = await sessionHeaderId(sessionPath);
		if (!id) return unknown;
		const storage = await loadOmpModule<Record<string, unknown>>("pi-coding-agent/session/session-storage");
		const tryAcquire = storage.tryAcquireSessionLease;
		if (typeof tryAcquire !== "function") return unknown;
		const lease = (tryAcquire as (sessionId: string) => { release(): void } | null)(id);
		if (!lease) return true;
		lease.release();
		return false;
	},
	/**
	 * A stored session's transcript, read-only: stock `loadSessionMessagesReadOnly` (no writer, no lock, safe against a
	 * file a live omp writes), the messages along the persisted leaf. The control tools' `momo_session_read` pages it.
	 */
	"sessions.messages": async params => {
		const messages = await storedMessages(params);
		return typeof params === "object" && params !== null && "imageRefs" in params && params.imageRefs === true
			? withImageRefs(messages)
			: messages;
	},
	/**
	 * The end of `sessions.messages`, for a tab to paint while its omp starts: only these rows cross the pipe. The core
	 * bounds them further (`sessions/tail.rs`, whose `ROWS` this is).
	 */
	"sessions.tail": async params => (await storedMessages(params)).slice(-120),
	/**
	 * Where stock keeps a handed-over session on this computer (`sessions/ipc/lifecycle.rs` `hand_off`): the blob store
	 * (`getBlobsDir`) and, for `cwd`, the session folder stock would open there (`SessionManager.getDefaultSessionDir`,
	 * the folder `moveTo` relocates into).
	 */
	"sessions.handoff_paths": async params => {
		const cwd = typeof params === "object" && params !== null && "cwd" in params ? params.cwd : undefined;
		if (cwd !== undefined && (typeof cwd !== "string" || !isAbsolute(cwd))) throw new Error("Invalid folder");
		const [{ SessionManager }, { getBlobsDir }] = await Promise.all([
			loadOmpModule<{ SessionManager: { getDefaultSessionDir(cwd: string): string } }>(
				"pi-coding-agent/session/session-manager",
				"SessionManager",
			),
			loadOmpModule<{ getBlobsDir(): string }>("pi-utils", "getBlobsDir"),
		]);
		return {
			blobsDir: getBlobsDir(),
			...(cwd === undefined ? {} : { sessionDir: SessionManager.getDefaultSessionDir(resolve(cwd)) }),
		};
	},
};
