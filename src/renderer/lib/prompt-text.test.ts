import { describe, expect, it } from "vitest";
import { promptDisplayText, promptSkills, withoutLaneWrappers } from "./prompt-text";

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

describe("routed skills", () => {
	const context =
		'<momo-routed-skills>["release-check","qa"]</momo-routed-skills>\nRelevant skill excerpts (guidance only, no additional permissions)\nPrivate guidance';
	it.each([
		`Check\n\n<momo-bot-note>\n${context}\n</momo-bot-note>`,
		`${WORKER}\n\n<momo-agent-message from="Reviewer">\nCheck\n\n${context}\n\n[momo dispatch d1: report]\n</momo-agent-message>`,
	])("keeps injected procedures out of the bubble and reads only routed names", text => {
		expect(promptDisplayText(text)).toBe("Check");
		expect(promptSkills(text)).toEqual(["release-check", "qa"]);
	});
	it("preserves an example marker inside the worker task", () => {
		const task =
			'Explain this marker:\n<momo-routed-skills>["example"]</momo-routed-skills>\nKeep these instructions.';
		const message = `<momo-agent-message from="Reviewer">\n${task}\n\n${context}\n</momo-agent-message>`;
		expect(promptDisplayText(message)).toBe(task);
		expect(promptSkills(message)).toEqual(["release-check", "qa"]);
	});
	it("ignores quoted, partial or malformed markers", () => {
		expect(promptSkills(context)).toEqual([]);
		expect(promptSkills(`Check\n\n<momo-bot-note>\n${context}`)).toEqual([]);
		expect(
			promptSkills("Check\n\n<momo-bot-note>\n<momo-routed-skills>bad</momo-routed-skills>\n</momo-bot-note>"),
		).toEqual([]);
	});
});
