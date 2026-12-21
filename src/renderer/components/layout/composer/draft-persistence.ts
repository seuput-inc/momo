/**
 * Unsent composer text outlives a renderer reload and an app relaunch. The per-tab composer store
 * lives in memory only (it already rides an omp restart, see tabs.ts), so each draft is also kept in
 * localStorage under its session: the session file (the id while there is none), on its device.
 *
 * A session with no message yet is also filed under its folder: stock writes the session file with
 * the first message, so a relaunch opens a new empty session there and the draft follows it. Only a
 * folder draft written before this page loaded is taken (`since`), so a second new tab in the same
 * folder never copies the draft another open tab is typing, and the first tab to take it claims it.
 *
 * Folded pastes are expanded; pictures are filed by opaque ID, never as bytes in localStorage.
 * The newest {@link MAX_DRAFTS} entries stay; a sent, cleared or evicted draft releases its pictures.
 *
 * Each draft's text has its own entry (`omp.composerDraft:<session key>`, a folder copy reads its session's), and a
 * small index holds every draft's time, length and pictures: a save writes the one text that changed and the index,
 * never the other drafts (they were one JSON entry, up to 50 drafts rewritten whole on every typing pause). That entry,
 * `omp.composerDrafts`, is moved over on the first read that finds it, whoever wrote it.
 */
import type { OmpApi } from "../../../../shared/ipc-types";
import type { ComposerImage, DraftFile, DraftPictureRef, DraftPictureSlot } from "../../../stores/composer";

/** Every draft's time, text length and pictures; no text. */
const INDEX_KEY = "omp.composerDrafts.index";
/** One draft's text, under its session key. */
const TEXT_PREFIX = "omp.composerDraft:";
/** The single entry every draft lived in before (one JSON object, rewritten whole on each save): read once and moved. */
const LEGACY_KEY = "omp.composerDrafts";
const MAX_DRAFTS = 50;
/** A draft longer than this is not kept across a reload (one 200k-character draft was a 400 KB rewrite per pause). */
export const MAX_DRAFT_CHARS = 100_000;

export interface DraftOwner {
	/** Paired host's deviceId; absent = this machine. */
	device?: string;
	sessionFile?: string | null;
	sessionId?: string | null;
	cwd?: string | null;
	/** No message yet: the session file may not exist after a relaunch. */
	empty: boolean;
}

export interface DraftKeys {
	session: string;
	folder?: string;
}

interface SavedDraft {
	text: string;
	attachments?: DraftFile[];
	at: number;
	images?: DraftPictureRef[];
}

/** A draft as the index holds it: its text is the entry of `session` (a folder copy's) or of its own key. */
interface IndexedDraft {
	at: number;
	/** Only entries with attachments store a JSON envelope in the session's text slot. */
	withFiles?: true;
	/** The text's length: a save of other text never reads the stored one to compare. */
	n: number;
	/** A folder copy: the session key whose draft it is, and whose text entry it reads. */
	session?: string;
	images?: DraftPictureRef[];
}

type DraftIndex = Record<string, IndexedDraft>;

type PictureFiles = OmpApi["draftPictures"];
type PictureError = (name: string, error: unknown) => void;
// A paired page files no picture on the computer: each would go up twice, once for the draft and once when sent, on a
// phone's data and its daily upload quota. Its pictures live in the page, which no automatic reload drops
// (`pageSafeMoment`); one reloaded by hand restores each as the "Attach again" chip.
const pictureFiles = () =>
	typeof window === "undefined" || window.document?.documentElement.dataset.platform === "web"
		? undefined
		: window.omp?.draftPictures;
const reportError: PictureError = (name, error) => console.warn("Draft picture:", name, error);
const pictureRefs = new WeakMap<ComposerImage, DraftPictureRef>();
const failedPuts = new WeakSet<ComposerImage>();

function pictureRef(slot: DraftPictureSlot): DraftPictureRef {
	if ("ref" in slot) return slot.ref;
	const held = slot.draftRef ?? pictureRefs.get(slot);
	if (held) return held;
	const mimeType = slot.content.mimeType;
	const ref = { id: crypto.randomUUID(), name: slot.name || `image.${mimeType.split("/")[1] || "png"}`, mimeType };
	pictureRefs.set(slot, ref);
	return ref;
}

function isPictureRef(value: unknown): value is DraftPictureRef {
	return (
		typeof value === "object" &&
		value !== null &&
		"id" in value &&
		typeof value.id === "string" &&
		"name" in value &&
		typeof value.name === "string" &&
		"mimeType" in value &&
		typeof value.mimeType === "string" &&
		value.mimeType.startsWith("image/")
	);
}

/** Where a draft is filed; undefined until the session is known. */
export function draftKeys(owner: DraftOwner): DraftKeys | undefined {
	const device = owner.device ?? "local";
	const session = owner.sessionFile || owner.sessionId;
	if (!session) return undefined;
	return {
		session: `${device}|session|${session}`,
		folder: owner.empty && owner.cwd ? `${device}|folder|${owner.cwd}` : undefined,
	};
}

/** Whose text entry a draft reads: its session's for a folder copy, else its own. */
const textOwner = (key: string, draft: IndexedDraft): string => draft.session ?? key;

function readText(storage: Storage, key: string, draft: IndexedDraft): string | null {
	return storage.getItem(TEXT_PREFIX + textOwner(key, draft));
}

const pictureList = (value: unknown): DraftPictureRef[] => (Array.isArray(value) ? value.filter(isPictureRef) : []);

function parseIndex(raw: string | null): DraftIndex {
	const parsed: unknown = JSON.parse(raw ?? "{}");
	if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
	const index: DraftIndex = {};
	for (const [key, value] of Object.entries(parsed)) {
		if (typeof value !== "object" || value === null) continue;
		if (!("at" in value) || typeof value.at !== "number" || !("n" in value) || typeof value.n !== "number") continue;
		const session = "session" in value && typeof value.session === "string" ? value.session : undefined;
		const images = "images" in value ? pictureList(value.images) : [];
		index[key] = {
			at: value.at,
			n: value.n,
			...("withFiles" in value && value.withFiles === true ? { withFiles: true as const } : {}),
			...(session === undefined ? {} : { session }),
			...(images.length ? { images } : {}),
		};
	}
	return index;
}

/** The old single entry's drafts, each with its own copy of the text. */
function parseLegacy(raw: string): Record<string, SavedDraft & { session?: string }> {
	try {
		const parsed: unknown = JSON.parse(raw);
		if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
		const drafts: Record<string, SavedDraft & { session?: string }> = {};
		for (const [key, value] of Object.entries(parsed)) {
			if (typeof value !== "object" || value === null) continue;
			if (!("text" in value) || typeof value.text !== "string" || !("at" in value) || typeof value.at !== "number")
				continue;
			const session = "session" in value && typeof value.session === "string" ? value.session : undefined;
			const images = "images" in value ? pictureList(value.images) : [];
			drafts[key] = {
				text: value.text,
				at: value.at,
				...(session === undefined ? {} : { session }),
				...(images.length ? { images } : {}),
			};
		}
		return drafts;
	} catch {
		return {};
	}
}

/**
 * Every draft as the index holds it, with the old single entry's moved in first when it is there: its text entries
 * written, the newer of two copies of a draft kept, then the old entry removed. Storage full midway leaves the old
 * entry, so the next read moves what is left.
 */
function readIndex(storage: Storage): DraftIndex {
	let index: DraftIndex;
	try {
		index = parseIndex(storage.getItem(INDEX_KEY));
	} catch {
		index = {};
	}
	let raw: string | null;
	try {
		raw = storage.getItem(LEGACY_KEY);
	} catch {
		return index;
	}
	if (raw === null) return index;
	const moved: DraftIndex = { ...index };
	try {
		// Session drafts before folder copies: a copy reads its session's text, and writes it only if none is there.
		const legacy = Object.entries(parseLegacy(raw)).sort(
			([, a], [, b]) => Number(a.session !== undefined) - Number(b.session !== undefined),
		);
		for (const [key, draft] of legacy) {
			const held = moved[key];
			if (held && held.at >= draft.at) continue;
			const owner = draft.session ?? key;
			if (draft.session === undefined || storage.getItem(TEXT_PREFIX + owner) === null)
				storage.setItem(TEXT_PREFIX + owner, draft.text);
			moved[key] = {
				at: draft.at,
				n: draft.text.length,
				...(draft.session === undefined ? {} : { session: draft.session }),
				...(draft.images?.length ? { images: draft.images } : {}),
			};
		}
		if (writeIndex(storage, moved, moved, pictureFiles(), reportError)) storage.removeItem(LEGACY_KEY);
	} catch {
		// Storage full: the old entry stays and is moved on a later read.
	}
	return moved;
}

/**
 * Keep the newest {@link MAX_DRAFTS} of `drafts` in the index; a text entry no kept draft reads goes, and a picture
 * file only after the last reference (including a folder copy) was successfully unfiled.
 */
function writeIndex(
	storage: Storage,
	before: DraftIndex,
	drafts: DraftIndex,
	files: PictureFiles | undefined,
	onError: PictureError,
): boolean {
	const newest = Object.entries(drafts)
		.sort(([, a], [, b]) => b.at - a.at)
		.slice(0, MAX_DRAFTS);
	try {
		if (newest.length === 0) storage.removeItem(INDEX_KEY);
		else storage.setItem(INDEX_KEY, JSON.stringify(Object.fromEntries(newest)));
		const read = new Set(newest.map(([key, draft]) => textOwner(key, draft)));
		for (const [key, draft] of [...Object.entries(before), ...Object.entries(drafts)]) {
			const owner = textOwner(key, draft);
			if (read.has(owner)) continue;
			read.add(owner);
			storage.removeItem(TEXT_PREFIX + owner);
		}
		const kept = new Set(newest.flatMap(([, draft]) => draft.images?.map(ref => ref.id) ?? []));
		for (const old of Object.values(before)) {
			for (const { id, name } of old.images ?? []) {
				if (kept.has(id)) continue;
				kept.add(id);
				void files?.remove(id).catch(error => onError(name, error));
			}
		}
		return true;
	} catch {
		// Storage full or unavailable: the draft stays in memory for this window's life.
		return false;
	}
}

/** Save metadata synchronously (also on pagehide); write the bytes only for newly filed pictures. */
export function saveDraft(
	storage: Storage,
	keys: DraftKeys,
	text: string,
	{
		now = Date.now(),
		pictures = [],
		attachments = [],
		files = pictureFiles(),
		onError = reportError,
	}: {
		now?: number;
		attachments?: readonly DraftFile[];
		pictures?: readonly DraftPictureSlot[];
		files?: PictureFiles;
		onError?: PictureError;
	} = {},
): "saved" | "cleared" | "tooLarge" {
	const withFiles = attachments.length > 0;
	if (withFiles) text = JSON.stringify({ text, attachments });
	const result =
		text.length > MAX_DRAFT_CHARS ? "tooLarge" : text.trim() !== "" || pictures.length > 0 ? "saved" : "cleared";
	const keep = result === "saved";
	const before = readIndex(storage);
	const current = before[keys.session];
	const refs = keep ? pictures.map(pictureRef) : [];
	const unchanged =
		keep &&
		current !== undefined &&
		current.n === text.length &&
		!!current.withFiles === withFiles &&
		(current.images?.length ?? 0) === refs.length &&
		refs.every((ref, i) => current.images?.[i]?.id === ref.id) &&
		readText(storage, keys.session, current) === text;
	if (!unchanged) {
		const drafts = { ...before };
		for (const [key, saved] of Object.entries(drafts)) if (saved.session === keys.session) delete drafts[key];
		delete drafts[keys.session];
		// Nothing filed for this session and nothing to file (an empty composer shown again): nothing to write.
		if (!keep && Object.keys(drafts).length === Object.keys(before).length) return result;
		if (keep) {
			try {
				storage.setItem(TEXT_PREFIX + keys.session, text);
			} catch {
				// Storage full or unavailable: the draft stays in memory for this window's life.
				return result;
			}
			const draft = {
				at: now,
				n: text.length,
				...(withFiles ? { withFiles: true as const } : {}),
				...(refs.length ? { images: refs } : {}),
			};
			drafts[keys.session] = draft;
			if (keys.folder !== undefined) drafts[keys.folder] = { ...draft, session: keys.session };
		}
		if (!writeIndex(storage, before, drafts, files, onError)) return result;
	}
	if (keep && files) {
		const held = new Set(current?.images?.map(ref => ref.id));
		for (const slot of pictures) {
			if (!("content" in slot)) continue;
			const ref = pictureRef(slot);
			if (held.has(ref.id) && !failedPuts.has(slot)) continue;
			failedPuts.delete(slot);
			void files.put(ref.id, slot.content).catch(error => {
				failedPuts.add(slot);
				onError(ref.name, error);
			});
		}
	}
	return result;
}

function unpackDraft(text: string, entry: IndexedDraft): SavedDraft {
	const meta = { at: entry.at, ...(entry.images?.length ? { images: entry.images } : {}) };
	if (entry.withFiles) {
		try {
			const saved: unknown = JSON.parse(text);
			if (
				saved &&
				typeof saved === "object" &&
				"text" in saved &&
				typeof saved.text === "string" &&
				"attachments" in saved &&
				Array.isArray(saved.attachments)
			) {
				const attachments = saved.attachments.filter(
					(file: unknown): file is DraftFile =>
						typeof file === "string" ||
						(typeof file === "object" &&
							file !== null &&
							"name" in file &&
							typeof file.name === "string" &&
							"content" in file &&
							typeof file.content === "string"),
				);
				return { ...meta, text: saved.text, attachments };
			}
		} catch {
			// A plain text entry may have been written before its index update failed.
		}
	}
	return { ...meta, text };
}

/**
 * The session's own draft, else a folder draft written before `since` (claimed: it moves to this
 * session, so no other tab takes it too).
 */
export function loadDraft(storage: Storage, keys: DraftKeys, since: number, now = Date.now()): SavedDraft | undefined {
	const drafts = readIndex(storage);
	const own = drafts[keys.session];
	const ownText = own === undefined ? null : readText(storage, keys.session, own);
	if (own && ownText !== null) return unpackDraft(ownText, own);
	const folder = keys.folder === undefined ? undefined : drafts[keys.folder];
	if (keys.folder === undefined || !folder || folder.at >= since) return undefined;
	const text = readText(storage, keys.folder, folder);
	if (text === null) return undefined;
	const draft = unpackDraft(text, { ...folder, at: now });
	const moved = { ...drafts };
	delete moved[keys.folder];
	try {
		storage.setItem(TEXT_PREFIX + keys.session, text);
	} catch {
		// Storage full: this tab shows the draft, and the folder keeps it.
		return draft;
	}
	moved[keys.session] = {
		at: now,
		n: text.length,
		withFiles: folder.withFiles,
		...(folder.images?.length ? { images: folder.images } : {}),
	};
	writeIndex(storage, drafts, moved, pictureFiles(), reportError);
	return draft;
}
