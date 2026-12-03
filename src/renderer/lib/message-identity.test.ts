import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../shared/rpc-types";
import { sameDelivery, sameMessageContent } from "./message-identity";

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
