/**
 * `momo-media://` — audio and video for the players, streamed from disk with HTTP range requests. The core owns the
 * streams (`native/momo/crates/base/src/fs/media.rs`): `fs:media-stream` and `fs:media-release` are its channels, it
 * turns the file main resolves (`resolveWorkspaceMedia`) into a page-owned token, and `fs.media.open` decides each
 * request's status, headers and file range. The shell streams a desktop page's requests itself
 * (`sessions/protocol_media.rs`); main streams only what its own servers ask for (the web host's `/blob` media, and
 * the scheme handler that keeps `momo-media` registered in the app session).
 */
import { createReadStream } from "node:fs";

import { core } from "./core/process";

export const MEDIA_SCHEME = "momo-media";

interface Opened {
	status: number;
	headers: [string, string][];
	file?: { path: string; start: number; end: number };
}

/** A player's request for a `momo-media://` URL, answered as the core decided, its range pulled from disk on demand. */
export async function openMedia(url: string, method: string, range: string | null | undefined): Promise<Response> {
	const { result } = await core().call<Opened>("fs.media.open", { url, method, range: range ?? null });
	const init = { status: result.status, headers: new Headers(result.headers) };
	if (!result.file) return new Response(null, init);
	// Pulled chunk by chunk, so a paused player stops the disk read (backpressure).
	const file = createReadStream(result.file.path, { start: result.file.start, end: result.file.end });
	const chunks = file[Symbol.asyncIterator]();
	const body = new ReadableStream<Uint8Array>({
		async pull(controller) {
			const next = await chunks.next();
			if (next.done) controller.close();
			else controller.enqueue(new Uint8Array(next.value as Buffer));
		},
		cancel() {
			file.destroy();
		},
	});
	return new Response(body, init);
}

/** Forgets every stream of a page that went away (its window closed). */
export function releaseMediaOwner(owner: number): void {
	core()
		.call("fs.media.releaseOwner", { owner })
		.catch(() => {});
}
