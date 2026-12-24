import type { AgentMessage, ImageContent, MessagesPage } from "../../shared/rpc-types";
import { WEB_BLOB_URL_PREFIX } from "../../shared/web-protocol";
import { base64ToBytes } from "../web/download";
import { attachedBlocks } from "./prompt-media";

export const BLOB_REF_PREFIX = "blob:sha256:";

export function imageBytes(data: string, mimeType: string): string {
	const prefix = `data:${mimeType};base64,`;
	return data?.startsWith(prefix) ? data.slice(prefix.length) : data;
}

/** A retry of an outbox item keeps its id. A new send of a recalled picture gets a new one. */
export function promptImages(images: readonly ImageContent[], deliveryId?: string): ImageContent[] {
	if (!images.length) return [];
	const clientMessageId = deliveryId ?? crypto.randomUUID();
	return images.map(image => ({ ...image, clientMessageId }));
}

/** How long a message waits for its large pictures to land on the session's computer; then the copies go alone. */
const ORIGINALS_WAIT_MS = 10_000;

/** Puts on each block of a message about to go where the full picture it is a smaller copy of was kept. */
export async function nameOriginals(
	blocks: readonly ImageContent[],
	originals: readonly (Promise<string | undefined> | undefined)[],
): Promise<void> {
	if (!originals.some(Boolean)) return;
	const { promise: late, resolve } = Promise.withResolvers<undefined>();
	const timer = setTimeout(resolve, ORIGINALS_WAIT_MS, undefined);
	await Promise.all(
		originals.map(async (original, at) => {
			const path = await Promise.race([original, late]);
			const block = blocks[at];
			if (path && block) block.path = path;
		}),
	);
	clearTimeout(timer);
}

/** The pictures the person attached. */
export function pictures(message: AgentMessage): ImageContent[] {
	return message.role === "user" && Array.isArray(message.content)
		? attachedBlocks(message.content).filter(block => block.type === "image")
		: [];
}

// The web shim takes this attempt's hook only when it actually starts a POST.
// Desktop sends with the same image shape go straight to the RPC.
interface PromptUpload {
	signal: AbortSignal;
	dispatch: () => void;
}
const uploads = new Map<string, () => PromptUpload>();

export function trackPromptUpload(
	pending: AgentMessage,
	onUpload: () => void,
	onDispatch: () => void,
): (() => void) | undefined {
	const id = pictures(pending)[0]?.clientMessageId;
	if (!id) return;
	let active: AbortController | undefined;
	const begin = () => {
		uploads.delete(id);
		onUpload();
		const controller = new AbortController();
		active = controller;
		return {
			signal: controller.signal,
			dispatch: () => {
				// A late receipt from a previous outbox attempt can cancel this retry.
				controller.signal.throwIfAborted();
				active = undefined;
				onDispatch();
			},
		};
	};
	uploads.set(id, begin);
	return () => {
		if (uploads.get(id) === begin) uploads.delete(id);
		active?.abort();
	};
}

export function beginPromptUpload(id: string | undefined): PromptUpload | undefined {
	return id ? uploads.get(id)?.() : undefined;
}

/** A web page gets new URLs for the same pictures on each read. A scrubbed snapshot has neither URL nor bytes. */
export function samePromptPictures(left: AgentMessage, right: AgentMessage): boolean {
	const a = pictures(left);
	const b = pictures(right);
	if (a.length !== b.length) return false;
	if (left.entryId && right.entryId && left.entryId !== right.entryId) return false;
	const waiting = left.optimistic && !left.optimisticDelivered;
	if (waiting && (right.promptFrom || right.fromOtherViewer)) return false;
	return a.every((image, i) => {
		const other = b[i];
		if (image.clientMessageId && other.clientMessageId) {
			if (image.clientMessageId !== other.clientMessageId) return false;
			if (left.optimistic) return true;
		}
		if (image.mimeType !== other.mimeType) return false;
		const web = image.blobUrl?.startsWith(WEB_BLOB_URL_PREFIX);
		const otherWeb = other.blobUrl?.startsWith(WEB_BLOB_URL_PREFIX);
		if (web || otherWeb) {
			if (web && otherWeb) return true;
			const inline = web ? other : image;
			return !!inline.data && !inline.data.startsWith(BLOB_REF_PREFIX);
		}
		return imageBytes(image.data, image.mimeType) === imageBytes(other.data, other.mimeType);
	});
}

/**
 * A paired host may have sent the picture live but declined its later blob read. Recover only bytes that
 * verify against the page's address. A repeated caption or a position in the transcript proves nothing.
 */
export async function recoverPromptPictures(
	page: MessagesPage,
	live: AgentMessage[],
	committed: AgentMessage[],
): Promise<MessagesPage> {
	const missing = new Set<string>();
	const ids = new Set<string>();
	for (const row of page.messages) {
		for (const image of pictures(row)) {
			if (!image.data?.startsWith(BLOB_REF_PREFIX)) continue;
			missing.add(image.data);
			if (row.entryId) ids.add(row.entryId);
		}
	}
	if (!missing.size) return page;
	const found = new Map<string, string>();
	for (const row of [...live, ...committed.filter(row => row.entryId && ids.has(row.entryId))]) {
		for (const image of pictures(row)) {
			if (!missing.size) break;
			const data = imageBytes(image.data, image.mimeType);
			if (!data || data.startsWith(BLOB_REF_PREFIX)) continue;
			try {
				const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", base64ToBytes(data)));
				const ref = BLOB_REF_PREFIX + Array.from(hash, byte => byte.toString(16).padStart(2, "0")).join("");
				if (missing.delete(ref)) found.set(ref, data);
			} catch {
				// A malformed picture or unavailable Web Crypto must not fail the transcript read.
			}
		}
	}
	// Do not vouch for missing bytes with ifVersion. The next tab switch can retry the blob read.
	const version = missing.size ? undefined : page.version;
	if (!found.size) return { ...page, version };
	const messages = page.messages.map(row => {
		if (!Array.isArray(row.content) || !pictures(row).some(image => found.has(image.data))) return row;
		const content = row.content.map(block => {
			const data = block.type === "image" && found.get(block.data);
			return data ? { ...block, data } : block;
		});
		return { ...row, content };
	});
	return { ...page, version, messages };
}
