import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../shared/rpc-types";
import { extractResultImage } from "./format";
import { sameDelivery, sameMessageContent } from "./message-identity";
import { recoverPromptPictures } from "./prompt-images";

describe("sameDelivery", () => {
	it("matches a live delivery to its page copy, which leaves out the thinking signature", () => {
		const live = {
			role: "assistant",
			timestamp: 5,
			content: [
				{ type: "thinking", thinking: "plan", thinkingSignature: "sig" },
				{ type: "text", text: "done" },
			],
		} as unknown as AgentMessage;
		const page = {
			role: "assistant",
			timestamp: 5,
			content: [
				{ type: "thinking", thinking: "plan" },
				{ type: "text", text: "done" },
			],
		} as unknown as AgentMessage;
		expect(sameDelivery(live, page)).toBe(true);
		const other = { ...page, content: [{ type: "thinking", thinking: "other" }] } as unknown as AgentMessage;
		expect(sameDelivery(live, other)).toBe(false);
	});
});

describe("sameMessageContent", () => {
	it("matches inline bytes to a data URL and refuses an image stripped by snapshot storage", () => {
		const data = "aGk=";
		const url = "data:image/png;base64,aGk=";
		const inline: AgentMessage = { role: "user", content: [{ type: "image", data, mimeType: "image/png" }] };
		const local: AgentMessage = { role: "user", content: [{ type: "image", mimeType: "image/png", data: url }] };
		expect(sameMessageContent(inline, local)).toBe(true);
		expect(extractResultImage(local.content)?.src).toBe(url);
		const seed = JSON.parse(JSON.stringify(inline, (key, value) => (key === "data" ? undefined : value)));
		expect(sameMessageContent(seed, inline)).toBe(false);
		expect(
			sameMessageContent(seed, {
				role: "user",
				content: [{ type: "image", mimeType: "image/png", data: "", blobUrl: "/blob/page" }],
			}),
		).toBe(false);
	});

	it("never substitutes different bytes for a missing picture, even on the same entry", async () => {
		const row = (data: string): AgentMessage => ({
			role: "user",
			entryId: "e",
			content: [{ type: "image", data, mimeType: "image/png" }],
		});
		const page = { messages: [row(`blob:sha256:${"0".repeat(64)}`)], totalMessages: 1, version: "v1" };
		const recovered = await recoverPromptPictures(page, [row("aGk=")], [row("invalid!")]);
		expect(recovered.messages).toBe(page.messages);
		expect(recovered.version).toBeUndefined();
	});

	it("reads an image-only prompt's empty text block as nothing, as the core's transcript records it", () => {
		const image = { type: "image", data: "aGk=", mimeType: "image/png" } as const;
		const echo: AgentMessage = { role: "user", content: [{ type: "text", text: "" }, image] };
		const recorded: AgentMessage = { role: "user", content: [image] };
		expect(sameMessageContent(echo, recorded)).toBe(true);
		const blank: AgentMessage = { role: "user", content: [{ type: "text", text: " \n" }, image] };
		expect(sameMessageContent(blank, recorded)).toBe(true);
		expect(sameMessageContent({ role: "user", content: [{ type: "text", text: "봐줘" }, image] }, recorded)).toBe(
			false,
		);
	});
});
