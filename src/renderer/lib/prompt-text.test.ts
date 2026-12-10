import { describe, expect, it } from "vitest";
import { promptDisplayText, withoutLaneWrappers } from "./prompt-text";

const NOTE = "<momo-bot-note>\nOpen items:\n- #16 Phase 4: preview\n- #148 sync\n</momo-bot-note>";
const WORKER = "<momo-worker>\nAnother agent opened this session.\n- Work only here.\n</momo-worker>";

describe("withoutLaneWrappers (#252)", () => {
	it("takes off the bot note a lane put after the owner's words", () => {
		expect(withoutLaneWrappers(`미리보기 좀 보여줄래 앞으로?\n\n${NOTE}`)).toBe("미리보기 좀 보여줄래 앞으로?");
		expect(withoutLaneWrappers(`line one\nline two\n\n${NOTE}\n`)).toBe("line one\nline two");
		expect(withoutLaneWrappers(`\n\n${NOTE}`)).toBe("");
	});

	it("takes off the worker contract ahead of a prompt", () => {
		expect(withoutLaneWrappers(`${WORKER}\n\nDo the task`)).toBe("Do the task");
		expect(withoutLaneWrappers(`${WORKER}\n\nDo the task\n\n${NOTE}`)).toBe("Do the task");
	});

	it("leaves a prompt that only mentions the tags as it is", () => {
		const typed = "Why does <momo-bot-note> show up in my bubble?";
		expect(withoutLaneWrappers(typed)).toBe(typed);
		const inline = `before ${NOTE} after`;
		expect(withoutLaneWrappers(inline)).toBe(inline);
	});

	it("reads the same in previews, copy and quote", () => {
		expect(promptDisplayText(`Ship it?\n\n${NOTE}`)).toBe("Ship it?");
	});
});
