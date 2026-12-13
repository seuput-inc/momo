import { expect, it } from "vitest";
import { bytesToBase64 } from "./base64";

it("encodes raw bytes exactly across chunk boundaries and beyond the WebView's argument limit", () => {
	for (const length of [0, 1, 0x8000, 0x20001]) {
		const bytes = Uint8Array.from({ length }, (_, i) => i & 255);
		expect(bytesToBase64(bytes)).toBe(Buffer.from(bytes).toString("base64"));
	}
});
