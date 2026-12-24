import { describe, expect, it } from "vitest";
import type { Bot } from "../../../../shared/bots";
import { mentionAt, mentionOptions, withMention } from "./room-mentions";

const bots = ["Ada", "Release Rex", "에이다"].map(name => ({ id: name, name }) as Bot);
const names = (query: string, korean = false) => mentionOptions(query, bots, korean).map(option => option.name);

describe("a room's @ list", () => {
	it("opens on an @ that starts a word and closes past its line", () => {
		expect(mentionAt("@", 1)).toEqual({ start: 0, query: "" });
		expect(mentionAt("hi @re", 6)).toEqual({ start: 3, query: "re" });
		expect(mentionAt("(@re", 4)).toEqual({ start: 1, query: "re" });
		// An address, Korean text run into it, a new line and a caret in front of it are no mention.
		expect(mentionAt("a@b.c", 5)).toBeNull();
		expect(mentionAt("봇@re", 4)).toBeNull();
		expect(mentionAt("@re\nx", 5)).toBeNull();
		expect(mentionAt("@re", 0)).toBeNull();
	});

	it("lists every member and everyone, then what was typed", () => {
		expect(names("")).toEqual(["Ada", "Release Rex", "에이다", "all"]);
		expect(names("", true).at(-1)).toBe("전체");
		expect(names("REX")).toEqual(["Release Rex"]);
		expect(names("a")).toEqual(["Ada", "all"]);
		expect(names("전")).toEqual(["all"]);
		expect(names("에이")).toEqual(["에이다"]);
		expect(names("nobody")).toEqual([]);
	});

	it("offers no everyone for one member", () => {
		expect(mentionOptions("", bots.slice(0, 1), false).map(option => option.name)).toEqual(["Ada"]);
	});

	it("writes the name over what was typed, one space after it", () => {
		expect(withMention("hi @re now", { start: 3, query: "re" }, "Release Rex")).toEqual({
			text: "hi @Release Rex now",
			caret: 16,
		});
		expect(withMention("@", { start: 0, query: "" }, "all")).toEqual({ text: "@all ", caret: 5 });
	});
});
