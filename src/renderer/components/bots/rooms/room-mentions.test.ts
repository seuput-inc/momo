import { describe, expect, it } from "vitest";
import type { Bot } from "../../../../shared/bots";
import { mentionAt, mentionOptions, mentionsIn, putMention, spokenText, withMention } from "./room-mentions";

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

describe("the names in a room's words", () => {
	const members = ["Ada", "Ada Two", "에이다"];
	const called = (text: string) => mentionsIn(text, members).map(({ start, end }) => text.slice(start, end));

	it("are the members and the everyone address, the longest name first", () => {
		expect(called("@Ada Two, @ada and @ALL")).toEqual(["@Ada Two", "@ada", "@ALL"]);
		expect(called("@에이다가 보고 @전체에게 알려요")).toEqual(["@에이다", "@전체"]);
		expect(mentionsIn("@ada", members)).toEqual([{ start: 0, end: 4, name: "Ada", everyone: false }]);
	});

	it("are no address, longer word or stranger", () => {
		expect(called("me@Ada.dev, @Adam, @allow, @에이다움, @Rex")).toEqual([]);
	});

	it("are none in code, which a run of as many ticks closes (the core's cases)", () => {
		for (const text of ["`@Ada`", "```\n@Ada @all\n```", "``a ` @Ada``", "~~~md\n@Ada @all"])
			expect(called(spokenText(text))).toEqual([]);
		expect(called(spokenText("a ` stray tick @Ada"))).toEqual(["@Ada"]);
		expect(called(spokenText("`x` @Ada `y`"))).toEqual(["@Ada"]);
	});

	it.each([
		"   ~~~md\r\n@전체\r\n  ~~~~ \r\n@Ada",
		"```md\n@all\n````\n@Ada",
		"  ````md\n```\n~~~\n```` text\n@all\n````\n@Ada",
		"```inline``` @Ada",
		"    ~~~\n@Ada",
		"\t~~~\n@Ada",
		"stray ` @Ada\n~~~\n@all\n~~~\n`",
	])("honour the core's fence boundaries in %j", text => {
		expect(called(spokenText(text))).toEqual(["@Ada"]);
	});

	it("keeps code from joining the words of a longer member name", () => {
		const text = "@Ada`x`Two\n~~~\n@전체\n~~~\n@에이다";
		const prose = spokenText(text);
		expect(called(prose)).toEqual(["@Ada", "@에이다"]);
		expect(prose.indexOf("@에이다")).toBe(text.indexOf("@에이다"));
	});

	it("keeps the real everyone call between examples, even while the last span is being typed", () => {
		const text = "~~~\n@all\n~~~\n@전체\n```\n@Ada\n````\nsee `@Ada";
		expect(called(spokenText(text, true))).toEqual(["@전체"]);
		expect(called(spokenText(text))).toEqual(["@전체", "@Ada"]);
	});

	it("go in the box apart from the words around them", () => {
		expect(putMention("hi", 2, "Ada")).toEqual({ text: "hi @Ada ", caret: 8 });
		expect(putMention("hi there", 3, "Ada")).toEqual({ text: "hi @Ada there", caret: 8 });
	});
});
