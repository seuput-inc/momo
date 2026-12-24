/**
 * The files attached in the harness: what `fs:upload-to-host` took stays in this page and reads back as main would read
 * it, so a file can be attached, posted in the fixture's group and shown. Any other path is none of theirs.
 */
import { IPC_COMMANDS } from "../../shared/ipc-types";

interface Held {
	bytes: Uint8Array<ArrayBuffer>;
	mime: string;
}

const files = new Map<string, Held>();
const MIME: Record<string, string> = { png: "image/png", jpg: "image/jpeg", mp4: "video/mp4", webm: "video/webm" };
const mimeOf = (path: string) => MIME[path.split(".").at(-1) ?? ""] ?? "application/octet-stream";

export function harnessUpload({ name, data }: { name: string; data: Uint8Array }) {
	const path = `/fixture/uploads/${files.size + 1}/${name}`;
	files.set(path, { bytes: new Uint8Array(data), mime: mimeOf(name) });
	return { ok: true, path };
}

/** The upload at `from` is the file `to` of a post now. */
export function moveHarnessFile(from: string, to: string): { mimeType: string; size: number } {
	const held = files.get(from);
	if (!held) throw new Error("An attached file is no longer there. Attach it again.");
	files.delete(from);
	files.set(to, held);
	return { mimeType: held.mime, size: held.bytes.length };
}

/** The answer of a file read for an attached file (`range`: that part of it); undefined for any other path or channel. */
export async function readHarnessFile(
	channel: string,
	path: string,
	range?: { offset: number; length: number },
): Promise<object | undefined> {
	const held = files.get(path);
	if (!held) return undefined;
	const { bytes, mime } = held;
	const facts = { ok: true, mime, size: bytes.length, mtimeMs: 1 };
	switch (channel) {
		case IPC_COMMANDS.FS_STAT:
		case IPC_COMMANDS.FS_FILE_PREVIEW:
			return facts;
		case IPC_COMMANDS.FS_READ_BINARY:
			if (!range) return { ...facts, data: bytes, truncated: false };
			return {
				...facts,
				data: bytes.slice(range.offset, range.offset + range.length),
				truncated: range.offset + range.length < bytes.length,
			};
		case IPC_COMMANDS.FS_MEDIA_STREAM:
			return { ...facts, url: URL.createObjectURL(new Blob([bytes], { type: mime })) };
		case IPC_COMMANDS.FS_READ_IMAGE: {
			const text = Array.from(bytes, byte => String.fromCharCode(byte)).join("");
			return { ...facts, dataUrl: `data:${mime};base64,${btoa(text)}` };
		}
		default:
			return undefined;
	}
}
