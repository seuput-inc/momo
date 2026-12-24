/** What the page reads back from the core's note on a message's media (`core/src/pool/turn_media.rs` writes it). */
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ImageContent } from "../../shared/rpc-types";
import { nameOriginals, pictures } from "./prompt-images";
import { attachedBlocks, ownMessage } from "./prompt-media";

const picture = (data: string): ImageContent => ({ type: "image", data, mimeType: "image/png" });
const note = (...lines: string[]) =>
	`\n\n<momo-bot-note>\nAttached media (added by Momo, not typed):\n${lines.join("\n")}\n</momo-bot-note>`;
const REDUCED = '- Picture 2 is a smaller copy. Original: "/up/wide shot.png" (7680×4320, 24.1 MB).';
const SHEET =
	'- Video "/up/clip.mp4" (0:12 long, 1920×1080, 48.0 MB). Picture 3 shows 9 moments of it, left to right and top to bottom: 0:00, 0:01.';

describe("a message whose media the core made smaller", () => {
	it("gives a reduced picture its file and leaves out the picture of a video's moments", () => {
		const text = { type: "text" as const, text: `look${note(REDUCED, SHEET)}` };
		const content = [text, picture("a"), picture("b"), picture("sheet")];
		expect(attachedBlocks(content)).toEqual([text, picture("a"), { ...picture("b"), path: "/up/wide shot.png" }]);
		expect(pictures({ role: "user", content })).toHaveLength(2);
	});

	it("returns the same blocks for a message with no such note, or one the person quoted", () => {
		const plain = [{ type: "text" as const, text: "hi" }, picture("a")];
		expect(attachedBlocks(plain)).toBe(plain);
		const quoted = [{ type: "text" as const, text: `${SHEET}\nwhat is this?` }, picture("a")];
		expect(attachedBlocks(quoted)).toBe(quoted);
	});

	it("gives a queued message back as it was written", () => {
		const queued = { text: `look${note(REDUCED, SHEET)}`, images: [picture("a"), picture("b"), picture("sheet")] };
		expect(ownMessage(queued)).toEqual({
			text: "look",
			images: [picture("a"), { ...picture("b"), path: "/up/wide shot.png" }],
		});
		const typed = { text: "look", images: [picture("a")] };
		expect(ownMessage(typed)).toBe(typed);
	});
});

describe("nameOriginals", () => {
	afterEach(() => vi.useRealTimers());

	it("puts each kept file on its own block, and nothing on one that was not kept", async () => {
		const blocks = [picture("a"), picture("b"), picture("c")];
		await nameOriginals(blocks, [undefined, Promise.resolve("/up/b.png"), Promise.resolve(undefined)]);
		expect(blocks).toEqual([picture("a"), { ...picture("b"), path: "/up/b.png" }, picture("c")]);
	});

	it("lets the message go with the copy when a file is still on its way after ten seconds", async () => {
		vi.useFakeTimers();
		const blocks = [picture("a")];
		const named = nameOriginals(blocks, [Promise.withResolvers<string>().promise]);
		await vi.advanceTimersByTimeAsync(10_000);
		await named;
		expect(blocks).toEqual([picture("a")]);
	});
});
