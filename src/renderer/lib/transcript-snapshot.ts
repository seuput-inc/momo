/**
 * The newest transcript page of each open session, kept as a snapshot (`lib/snapshot-cache.ts`, kind
 * `transcript`) so a relaunch, a tab restored from the tab snapshot and a session opened again paint their last
 * rows at the first frame; the hydrate's live page then reconciles in place (rows whose content is unchanged
 * keep their objects, so nothing re-renders or moves).
 *
 * A seeded transcript is the guess, never the history: the store holds it with `restoredAt` set, it carries no
 * `prevCursor` (a cursor is bound to the live session snapshot), and `commitHydration` replaces it wholesale
 * instead of retaining it as loaded history.
 */
import type { IpcSessionDeleted } from "../../shared/ipc-types";
import { isNativeSessionId } from "../../shared/native-session";
import type { AgentMessage } from "../../shared/rpc-types";
import type { MessagesStore } from "../stores/messages";
import { messageIdentity, sameMessageContent } from "./message-identity";
import { ENTRY_MAX_CHARS, snapshotNs, snapshots } from "./snapshot-cache";

/** Messages kept per session: the live tail page is 200 and the first paint needs far fewer. */
export const TRANSCRIPT_SNAPSHOT_MESSAGES = 120;
/** A budget under the entry cap leaves room for the scrub's replacements and the envelope. */
const TRANSCRIPT_SNAPSHOT_CHARS = Math.floor(ENTRY_MAX_CHARS * 0.85);
/** The writes wait for a quiet moment: a stream appends a row every few milliseconds. */
export const TRANSCRIPT_WRITE_DELAY_MS = 2500;

interface TabIdentity {
	sessionPath?: string;
	sessionId?: string;
	device?: string;
}

export function transcriptKey(tab: TabIdentity): string | null {
	if (tab.sessionPath) return `path:${tab.sessionPath}`;
	return tab.sessionId ? `id:${tab.sessionId}` : null;
}

// The first frame can precede journal replay. Native snapshots made before agy's restore
// filter may contain raw prompts. Version only those rows, keeping file and model keys intact.
function snapshotKey(tab: TabIdentity, key: string): string {
	return !tab.sessionPath || isNativeSessionId(tab.sessionPath) ? `v2:${key}` : key;
}

/** What a text keeps, its end, in a newest row that does not fit whole (the host's `sessions/tail.rs` keeps as much). */
const CUT_TEXT_CHARS = 16_000;

/** `value` with every long text cut to its end and without pictures. */
function cutTexts(value: unknown): unknown {
	if (typeof value === "string") return value.length > CUT_TEXT_CHARS ? `…${value.slice(-CUT_TEXT_CHARS)}` : value;
	if (Array.isArray(value)) return value.filter(block => block?.type !== "image").map(cutTexts);
	if (typeof value !== "object" || value === null) return value;
	return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, cutTexts(entry)]));
}

/**
 * The newest rows of `messages` that fit one entry; committed rows only, never an unsent echo. A newest row over the
 * budget keeps the end of its texts: with no rows at all, a tab that let its own go came back blank (#1009).
 */
export function trimForSnapshot(messages: readonly AgentMessage[]): AgentMessage[] {
	const kept: AgentMessage[] = [];
	let chars = 0;
	for (let index = messages.length - 1; index >= 0 && kept.length < TRANSCRIPT_SNAPSHOT_MESSAGES; index--) {
		let message = messages[index] as AgentMessage;
		if (message.optimistic) continue;
		let size = JSON.stringify(message).length + 1;
		if (kept.length === 0 && size > TRANSCRIPT_SNAPSHOT_CHARS) {
			message = cutTexts(message) as AgentMessage;
			size = JSON.stringify(message).length + 1;
		}
		chars += size;
		if (chars > TRANSCRIPT_SNAPSHOT_CHARS) break;
		kept.push(message);
	}
	return kept.reverse();
}

/** The arrays this module put into stores: `commitHydration` tells them from rows the user loaded. */
const seeded = new WeakSet<readonly AgentMessage[]>();

export const isSeededTranscript = (messages: readonly AgentMessage[]): boolean => seeded.has(messages);

export function readTranscriptSnapshot(tab: TabIdentity): { messages: AgentMessage[]; at: number } | null {
	const key = transcriptKey(tab);
	if (!key) return null;
	const hit = snapshots().read<AgentMessage[]>("transcript", snapshotNs(tab.device), snapshotKey(tab, key));
	if (!hit || !Array.isArray(hit.value) || hit.value.length === 0) return null;
	return { messages: hit.value, at: hit.at };
}

/**
 * Put the tab's last page into an empty messages store. Returns the rows seeded (the caller rebuilds the tools
 * store from them), or null when the store already shows something or nothing is known.
 */
export function seedTranscript(
	store: { getState(): MessagesStore; setState(patch: Partial<MessagesStore>): void },
	tab: TabIdentity,
): AgentMessage[] | null {
	const state = store.getState();
	if (state.messages.length > 0 || state.liveMessages.length > 0) return null;
	const snapshot = readTranscriptSnapshot(tab);
	if (!snapshot) return null;
	paintSeed(store, snapshot.messages, snapshot.at);
	return snapshot.messages;
}

function paintSeed(store: { setState(patch: Partial<MessagesStore>): void }, rows: AgentMessage[], at: number): void {
	seeded.add(rows);
	store.setState({ messages: rows, prevCursor: undefined, restoredAt: at });
}

/**
 * `seedTranscript` for rows read from the session's journal (lib/stored-tail.ts), which arrive later than the tab: false
 * when the store has been read or shows anything by then, a failure included.
 */
export function seedStoredRows(
	store: { getState(): MessagesStore; setState(patch: Partial<MessagesStore>): void },
	rows: AgentMessage[],
): boolean {
	const state = store.getState();
	if (state.historyRead || state.pageError !== null || state.messages.length > 0 || state.liveMessages.length > 0)
		return false;
	paintSeed(store, rows, Date.now());
	return true;
}

/**
 * What a row shows beside its `content`, by role: a seed can hold a long one cut to its end, and a prompt from another
 * device has its label only in the live page (a journal's end and a live delivery name no sender).
 */
const SHOWN = [
	"model",
	"provider",
	"thinkingLevel",
	"thinkingAutoResolved",
	"reasoningEffort",
	"usage",
	"command",
	"code",
	"output",
	"summary",
	"shortSummary",
	"errorMessage",
	"details",
	"files",
	"promptFrom",
	"fromOtherViewer",
] as const satisfies (keyof AgentMessage)[];

const sameRow = (left: AgentMessage, right: AgentMessage): boolean =>
	sameMessageContent(left, right) && SHOWN.every(key => JSON.stringify(left[key]) === JSON.stringify(right[key]));

/**
 * `fetched` with the seeded row's object wherever the content is the same, so unchanged rows do not re-render. A row
 * seeded from a journal has no entry id yet (lib/stored-tail.ts): it is found by its identity and takes the page's id.
 */
export function reuseSeededRows(fetched: AgentMessage[], current: readonly AgentMessage[]): AgentMessage[] {
	if (!isSeededTranscript(current)) return fetched;
	const byId = new Map<string, AgentMessage>();
	const unnamed = new Map<string, AgentMessage>();
	for (const message of current) {
		const identity = message.entryId ? undefined : messageIdentity(message);
		if (message.entryId) byId.set(message.entryId, message);
		else if (identity) unnamed.set(identity, message);
	}
	return fetched.map(message => {
		const named = message.entryId ? byId.get(message.entryId) : undefined;
		const old = named ?? (unnamed.size > 0 ? unnamed.get(messageIdentity(message) ?? "") : undefined);
		if (!old || !sameRow(old, message)) return message;
		if (!named) {
			// Two rows that share an identity are two rows: the object stands for one of them.
			unnamed.delete(messageIdentity(message) ?? "");
			old.entryId = message.entryId;
		}
		return old;
	});
}

/** The tab that showed this session closed: the page's memory keeps no copy of its rows (`SnapshotCache.release`). */
export function releaseTranscriptSnapshot(tab: TabIdentity): void {
	const key = transcriptKey(tab);
	if (key) snapshots().release("transcript", snapshotNs(tab.device), snapshotKey(tab, key));
}

/**
 * The session is deleted on its computer (`device` undefined: this one), and said so: its rows go from the storage too.
 * `names` are all a tab may have shown it by; a delete that was refused or failed keeps them for the reopening.
 */
export function removeTranscriptSnapshots(names: readonly (string | null | undefined)[], device?: string): void {
	for (const name of new Set(names)) {
		if (!name) continue;
		for (const tab of [{ sessionPath: name }, { sessionId: name }])
			snapshots().remove("transcript", snapshotNs(device), snapshotKey(tab, transcriptKey(tab) ?? ""));
	}
}

/** The names a delete's answer verified (`IpcSessionDeleted`); a paired computer from before that answer says none. */
export function deletedNames(answer: IpcSessionDeleted | null | undefined): string[] {
	const names: unknown = answer?.sessionPaths;
	return Array.isArray(names) ? names.filter(name => typeof name === "string") : [];
}

/**
 * Coalesced, idle-time write of the tab's newest rows; the key is read when it runs (the path may be new by then).
 * Returns the key written under, or null when nothing was written.
 */
export function writeTranscriptSnapshot(tab: TabIdentity, messages: readonly AgentMessage[]): string | null {
	const key = transcriptKey(tab);
	if (!key || messages.length === 0 || seeded.has(messages)) return null;
	snapshots().write("transcript", snapshotNs(tab.device), snapshotKey(tab, key), trimForSnapshot(messages));
	return key;
}
