import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { MediaPlayer } from "./MediaPlayer";

const preload = (props: Partial<Parameters<typeof MediaPlayer>[0]>) =>
	/preload="(\w+)"/.exec(
		renderToStaticMarkup(<MediaPlayer kind="video" label="clip.mp4" src="momo-media://stream/clip" {...props} />),
	)?.[1];

describe("MediaPlayer", () => {
	it("reads a file only as far as its picture needs", () => {
		expect(preload({ poster: "data:image/jpeg;base64,/9j/" })).toBe("none");
		expect(preload({ posterComing: true })).toBe("none");
		expect(preload({})).toBe("metadata");
		// WebKit draws no first frame from the metadata alone.
		expect(preload({ opened: true })).toBe("auto");
	});
});
