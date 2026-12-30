/**
 * What is written and attached in a group's box, by room (`roomKey`), for this window's life: another view, a new post meanwhile or
 * a post that failed loses neither the words nor the files.
 *
 * A file goes to the upload store of the computer that keeps the group as soon as it is attached (from a phone through
 * its page's own upload), as the composer's do; the post waits for it and names it there, and that core keeps it with it
 * (`service/work/room_files.rs`).
 */
import { create } from "zustand";
import { ROOM_FILES_MAX } from "../../../../shared/bots";
import { roomFilesTab, UPLOAD_PART_BYTES } from "../../../../shared/ipc-types";
import type { useT } from "../../../lib/i18n";
import { imageReference, removePictureReferences } from "../../../lib/picture-references";
import { type RoomRef, roomKey, toRoom } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import { offsetPictureReferences, prependToDraft } from "../../../stores/composer";
import { toast, toastError } from "../../../stores/toast";
import { webRuntime } from "../../../web/runtime";
import { insertAtSelection } from "../../layout/composer/input-area-utils";
import { viewerKind } from "../../panels/viewers/file-kind";

type Translate = ReturnType<typeof useT>;

export interface RoomDraftFile {
	id: string;
	/** The same file attached again has the same one. */
	key: string;
	name: string;
	/** A picture's own bytes, for its thumbnail. */
	preview?: string;
	/** Its optional sheet of moments must follow all numbered pictures in the model input. */
	video: boolean;
	/** Where it landed; absent while it is on its way. */
	path?: string;
	/** How much of it has landed, 0 to 1; absent for one that goes whole. */
	share?: number;
	/** Its way here cannot be cut short. */
	whole: boolean;
}

export interface RoomDraft {
	text: string;
	files: readonly RoomDraftFile[];
	/** The post on its way, until the core has it. */
	posting: { messageId: string; text: string; files: readonly RoomDraftFile[] } | null;
	/** A member's name to put in where the caret is, picked outside the box; the box takes it. */
	mention?: string;
}

const EMPTY: RoomDraft = { text: "", files: [], posting: null };

export const useRoomDrafts = create<Record<string, RoomDraft>>()(() => ({}));

/** Uploads on their way, by file: whether each landed, and what stops it. */
const uploads = new Map<string, { landed: Promise<boolean>; stop: () => void }>();
/** The post that came back, by room: sent again unchanged it is the same one, which the core keeps once. */
const returned = new Map<string, { messageId: string; content: string }>();

export function useRoomDraft(room: RoomRef): RoomDraft {
	const key = roomKey(room);
	return useRoomDrafts(drafts => drafts[key] ?? EMPTY);
}
const draftOf = (room: string): RoomDraft => useRoomDrafts.getState()[room] ?? EMPTY;

function change(room: string, part: Partial<RoomDraft>): void {
	const draft = { ...draftOf(room), ...part };
	const { [room]: _, ...others } = useRoomDrafts.getState();
	const kept = draft.text || draft.files.length > 0 || draft.posting || draft.mention;
	useRoomDrafts.setState(kept ? { ...others, [room]: draft } : others, true);
}

export function setRoomText(room: RoomRef, text: string): void {
	change(roomKey(room), { text });
}

/** `@name` for the room's box, from a name in a post or a member's row; undefined once the box has it. */
export function setRoomMention(room: RoomRef, name: string | undefined): void {
	change(roomKey(room), { mention: name });
}

export function roomPictures(files: readonly RoomDraftFile[]) {
	return files.filter(file => file.preview);
}

/** The native folder bridge already bound this path to the room. Keep the ordinary post/retry path. */
export function attachRoomFolder(room: RoomRef, name: string, path: string): void {
	const id = roomKey(room);
	const { files } = draftOf(id);
	if (files.some(file => file.path === path)) return;
	const folder = { id: crypto.randomUUID(), key: path, name, path, whole: true, video: false };
	change(id, { files: [...files, folder] });
}

/** Changes the file `id` where it is, in the box or in the post on its way; null takes it out. */
function changeFile(room: string, id: string, next: (file: RoomDraftFile) => RoomDraftFile | null): void {
	const draft = draftOf(room);
	const { posting } = draft;
	const post = posting?.files.some(file => file.id === id) ? posting : null;
	const { files: held, text } = post ?? draft;
	const file = held.find(file => file.id === id);
	if (!file) return;
	const updated = next(file);
	const part = { files: held.flatMap(item => (item === file ? (updated ?? []) : item)), text };
	if (!updated && file.preview) {
		const pictures = roomPictures(held);
		part.text = removePictureReferences(part.text, pictures.length, pictures.indexOf(file) + 1);
	}
	change(room, post ? { posting: { ...post, ...part } } : part);
}

function release({ preview }: RoomDraftFile): void {
	if (preview) URL.revokeObjectURL(preview);
}

/** Takes the file out; one on its way stops, and a post that waited for it comes back to the box. */
export function removeRoomFile(room: RoomRef, id: string): void {
	uploads.get(id)?.stop();
	changeFile(roomKey(room), id, file => {
		release(file);
		return null;
	});
}

async function upload(
	{ device }: RoomRef,
	file: File,
	t: Translate,
	signal: AbortSignal,
	onProgress: (share: number) => void,
): Promise<string> {
	// A web page sends it to its own computer; the app's window has no path to give. A paired computer keeps its own.
	const sent = !device && (await window.omp.fs.pathForFile(file));
	if (sent) return sent;
	const answer = await window.omp.fs.uploadToHost(roomFilesTab(device), file, { onProgress, signal });
	if (answer.ok && answer.path) return answer.path;
	const { name } = file;
	const host = device && useBotsStore.getState().state.remote?.find(known => known.device === device)?.name;
	if (host) {
		const reason = answer.error ?? "";
		if (answer.code === "disk_full") throw new Error(t("input.files.hostDiskFull", { name, device: host }));
		if (answer.code === "upload_refused") throw new Error(t("input.files.hostRefused", { name, device: host }));
		throw new Error(t("input.files.hostFailed", { name, device: host, reason }));
	}
	if (answer.code === "disk_full") throw new Error(t("input.files.localDiskFull", { name }));
	if (answer.code === "upload_refused") throw new Error(t("input.files.localRefused", { name }));
	throw new Error(t("input.files.localFailed", { name, reason: answer.error ?? "" }));
}

/** Attaches picked, dropped or pasted files; one that cannot go says why. Settles once all are here or were given up. */
export async function attachRoomFiles(
	room: RoomRef,
	picked: readonly File[],
	t: Translate,
	directories?: ReadonlySet<File>,
	selection?: { start: number; end: number; place: (caret: number) => void },
): Promise<void> {
	const { text, files: held } = draftOf(roomKey(room));
	const keys = new Set(held.map(file => file.key));
	const added: { entry: RoomDraftFile; file: File }[] = [];
	let duplicates = 0;
	let over = false;
	for (const file of picked) {
		const { name } = file;
		const key = `${name}\0${file.size}\0${file.lastModified}`;
		if (directories?.has(file)) toast({ variant: "warning", message: t("bots.groups.files.folder", { name }) });
		else if (file.size === 0) toast({ variant: "warning", message: t("input.files.empty", { name }) });
		else if (keys.has(key)) duplicates++;
		else if (held.length + added.length >= ROOM_FILES_MAX) over = true;
		else {
			keys.add(key);
			const kind =
				!file.type || file.type === "application/octet-stream" ? viewerKind(name) : file.type.split("/")[0];
			const preview = kind === "image" ? URL.createObjectURL(file) : undefined;
			const whole = webRuntime() !== null || file.size <= UPLOAD_PART_BYTES;
			added.push({ entry: { id: crypto.randomUUID(), key, name, preview, video: kind === "video", whole }, file });
		}
	}
	if (duplicates > 0) toast({ variant: "info", message: t("input.files.duplicates", { count: duplicates }) });
	if (over) toast({ variant: "warning", message: t("bots.groups.files.max", { max: ROOM_FILES_MAX }) });
	if (added.length === 0) return;
	const entries = added.map(({ entry }) => entry);
	const count = roomPictures(held).length;
	const refs = roomPictures(entries).map((_, i) => imageReference(count + i + 1));
	const edit = refs.length
		? insertAtSelection(text, selection?.start ?? text.length, selection?.end ?? text.length, refs.join(" "))
		: null;
	if (edit) selection?.place(edit.caret);
	change(roomKey(room), { text: edit?.text ?? text, files: [...held, ...entries] });
	await Promise.all(added.map(({ entry, file }) => send(room, entry, file, t)));
}

function send(room: RoomRef, { id, name }: RoomDraftFile, file: File, t: Translate): Promise<boolean> {
	const stop = new AbortController();
	const key = roomKey(room);
	const share = (share: number) => changeFile(key, id, held => ({ ...held, share }));
	const landed = upload(room, file, t, stop.signal, share).then(
		path => {
			changeFile(key, id, held => ({ ...held, path, share: undefined }));
			return !stop.signal.aborted;
		},
		(cause: unknown) => {
			if (stop.signal.aborted) return false;
			const reason = cause instanceof Error ? cause.message : String(cause);
			toast({ variant: "error", message: reason || t("input.files.localFailed", { name, reason }) });
			removeRoomFile(room, id);
			return false;
		},
	);
	uploads.set(id, { landed, stop: () => stop.abort() });
	return landed.finally(() => uploads.delete(id));
}

/** Posts what is in the box once its files are here. One that fails comes back to the box, with what was added since. */
export async function postRoomDraft(to: RoomRef, t: Translate): Promise<boolean> {
	const room = roomKey(to);
	const { text: written, files, posting } = draftOf(room);
	const text = written.trim();
	if (posting || (!text && files.length === 0)) return false;
	const content = JSON.stringify([text, files.map(file => file.id)]);
	const before = returned.get(room);
	const messageId = before?.content === content ? before.messageId : crypto.randomUUID();
	returned.delete(room);
	change(room, { text: "", files: [], posting: { messageId, text, files } });
	const back = () => {
		const { text: since, files: added, posting: left } = draftOf(room);
		returned.set(room, { messageId, content });
		// Neither the words that did not go nor those written meanwhile are lost, in the order they were written.
		const kept = left?.files ?? [];
		const next = offsetPictureReferences(since, roomPictures(added).length, roomPictures(kept).length);
		const both = prependToDraft(left?.text ?? text, next);
		change(room, { text: both, files: [...kept, ...added], posting: null });
		return false;
	};
	const landed = await Promise.all(files.map(file => uploads.get(file.id)?.landed ?? true));
	if (landed.includes(false)) return back();
	try {
		const ready = draftOf(room).posting?.files ?? [];
		// turn_media::of_files can inline a video sheet as a picture. Keep it after the numbered stills.
		const end = ready.findLastIndex(file => file.preview) + 1;
		const ordered = ready.slice(0, end).sort((a, b) => Number(a.video) - Number(b.video));
		const attachments = ordered.concat(ready.slice(end)).flatMap(({ path }) => (path ? [{ path }] : []));
		await useBotsStore.getState().command({
			action: "roomPost",
			...toRoom(to),
			text,
			messageId,
			...(attachments.length > 0 && { attachments }),
		});
		change(room, { posting: null });
		files.forEach(release);
		return true;
	} catch (error) {
		toastError({ title: t("bots.groups.postFailed"), error });
		return back();
	}
}
