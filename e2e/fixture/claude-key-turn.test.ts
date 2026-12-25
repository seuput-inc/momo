import { expect, it } from "vitest";
import { turnPrompt } from "../claude-key-fixture";

const user = (text: string) => ({ role: "user", content: [{ text }] });
const clock = user("Session host clock: 2026-12-25 21:25:38 GMT+9 (Asia/Seoul)");

// What stock 19.8 sends for a prompt typed in Momo: the prompt, then the bridge's clock as a user message of its own.
it("reads the prompt a turn answers past the hidden clock that follows it", () => {
	expect(turnPrompt([user("<system-reminder>…</system-reminder>\ntest-key-turn-1"), clock])).toBe("test-key-turn-1");
	expect(turnPrompt([user("test-key-turn-1"), clock, user("test-key-turn-2"), clock])).toBe("test-key-turn-2");
});

it("reads none on a continuation and on stock's own requests", () => {
	const continued = user("Continue the interrupted request in the conversation above.");
	expect(turnPrompt([user("test-key-turn-1"), clock, continued, clock])).toBeUndefined();
	expect(turnPrompt([user("Compress into one routing hint of at most 12 words:")])).toBeUndefined();
});
