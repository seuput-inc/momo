/** The rules behind the document's tools: filters, unlinked mentions, tags being typed, the small graph and the reading place. */
import { describe, expect, it } from "vitest";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { filterSuggestions, matchesFilter, parseFilter, tagCounts, toggleToken } from "./document-filter";
import { excerptOf, sectionOf } from "./excerpt";
import { filterDocuments, folderTree } from "./home-tree";
import { findMentions, mentionTarget, withLink } from "./mentions";
import { miniGraph, NEIGHBOUR_LIMIT, neighboursOf } from "./mini-graph";
import { carried, headingAt } from "./reading-place";
import { tagQueryAt } from "./tag-query";
import { linkIndex } from "./wiki-links";

const node = (path: string, title: string, more: Partial<HomeNode> = {}): HomeNode => ({
	path,
	title,
	blob: path,
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: [],
	...more,
});
const TARGET = node("decisions/search-ranking.md", "검색 순위 결정", { tags: ["검색"], appliesTo: ["project/atlas"] });
const NODES = [
	TARGET,
	node("lessons/input.md", "한글 입력", { tags: ["한글", "검색 품질"] }),
	node("lessons/deep/old.md", "Old lesson", { status: "archived", tags: ["검색"] }),
	node("skills/deploy/SKILL.md", "Deploy", { appliesTo: ["project/orbit"] }),
	node("a/notes.md", "Notes"),
	node("b/notes.md", "Notes"),
];
const INDEX = linkIndex(NODES);
const paths = (nodes: readonly HomeNode[]) => nodes.map(({ path }) => path);

describe("filters", () => {
	it("reads tags, projects, types and status, and leaves the words", () => {
		const { tokens, text } = parseFilter('배포 #검색 project:Atlas type:lesson #"검색 품질" status: 순서');
		expect(tokens.map(({ field, value }) => `${field}:${value}`)).toEqual([
			"tag:검색",
			"project:atlas",
			"type:lesson",
			"tag:검색 품질",
		]);
		expect(text).toBe("배포 순서");
	});

	it("narrows the files list and combines with words", () => {
		const found = (query: string) => paths(filterDocuments(NODES, query));
		expect(found("type:lesson")).toEqual(["lessons/input.md", "lessons/deep/old.md"]);
		expect(found("type:교훈 type:skill")).toEqual([
			"lessons/input.md",
			"lessons/deep/old.md",
			"skills/deploy/SKILL.md",
		]);
		expect(found("project:atlas")).toEqual([TARGET.path]);
		expect(found("#검색 status:archived")).toEqual(["lessons/deep/old.md"]);
		expect(found("#검색 순위")).toEqual([TARGET.path]);
		expect(found("type:")).toHaveLength(NODES.length);
		expect(matchesFilter(node("index.md", "Index"), parseFilter("type:lesson").tokens)).toBe(false);
	});

	it("puts a chip's token in and takes the same one out", () => {
		expect(toggleToken("배포", "type:lesson")).toBe("배포 type:lesson ");
		expect(toggleToken("배포 type:lesson 순서", "type:lesson")).toBe("배포 순서");
	});

	it("offers only what the repository has, and completes the token being typed", () => {
		const offered = (query: string) => filterSuggestions(NODES, query).map(({ raw }) => raw);
		expect(offered("")).toContain("type:skill");
		expect(offered("")).not.toContain("type:playbook");
		expect(offered("#한")).toEqual(["#한글"]);
		expect(offered("project:o")).toEqual(["project:orbit"]);
		expect(offered("status:archived ")[0]).toBe("status:archived");
		expect(tagCounts(NODES)[0]).toEqual({ tag: "검색", count: 2 });
	});

	it("counts every document under a folder", () => {
		const { count, folders } = folderTree(NODES);
		expect(count).toBe(NODES.length);
		expect(folders.find(({ path }) => path === "lessons")?.count).toBe(2);
	});
});

describe("unlinked mentions", () => {
	const target = mentionTarget(TARGET, "---\naliases: [검색 순위 규칙, Rank rule]\n---\n# 검색 순위 결정\n", INDEX);
	const linked = (text: string, source = "a/notes.md") => {
		const [mention] = findMentions(text, source, target, INDEX);
		return mention ? withLink(text, mention) : null;
	};

	it("goes by the title and the aliases that no other document has, longest first", () => {
		expect(target.names).toEqual(["Rank rule", "검색 순위 결정", "검색 순위 규칙"]);
		expect(mentionTarget(NODES[4] as HomeNode, "", INDEX).names).toEqual([]);
	});

	it("links the title as it stands and gives an alias its label", () => {
		expect(linked("오늘 검색 순위 결정을 바꿨다.")).toBe("오늘 [[검색 순위 결정]]을 바꿨다.");
		expect(linked("rank rule applies")).toBe("[[search-ranking|rank rule]] applies");
	});

	it("finds a name written in decomposed Hangul", () => {
		const text = "오늘 검색 순위 결정을".normalize("NFD");
		expect(linked(text)?.normalize("NFC")).toBe("오늘 [[검색 순위 결정]]을");
	});

	it.each([
		["a fence", "```\n검색 순위 결정\n```\n"],
		["an indented block", "a\n\n    검색 순위 결정\n"],
		["inline code", "`검색 순위 결정`"],
		["inline code over two backticks", "``a ` 검색 순위 결정``"],
		["a wiki link", "[[검색 순위 결정]] [[x|검색 순위 결정]] ![[검색 순위 결정]]"],
		["a wiki link being written", "[[검색 순위 결정"],
		["a Markdown link", "[검색 순위 결정](x.md)"],
		["a reference link", "[검색 순위 결정][a]\n\n[a]: x.md\n"],
		["an image", "![검색 순위 결정](x.png)"],
		["raw HTML", '<a href="x">검색 순위 결정</a> <code>검색 순위 결정</code>'],
		["a heading, which other links may name", "## 검색 순위 결정\n"],
		["the YAML block", "---\ntitle: 검색 순위 결정\n---\n"],
		["a formula", "$$\n검색 순위 결정\n$$\n"],
		["a longer word", "재검색 순위 결정 검색 순위 결정권"],
		["a tag", "#검색 순위 결정"],
		["an identifier", "my-Rank rule and Rank rule-set, Rank rules"],
		["an address", "https://example.com/Rank rule.md"],
		["an alias in a table, where the label's bar ends the cell", "| a |\n| --- |\n| Rank rule |\n"],
	])("leaves %s alone", (_name, text) => {
		expect(findMentions(text, "a/notes.md", target, INDEX)).toEqual([]);
	});

	it("skips what is linked and takes the plain one after it, also in quotes, lists, emphasis and tables", () => {
		expect(linked("`검색 순위 결정` 다음 **검색 순위 결정**")).toBe("`검색 순위 결정` 다음 **[[검색 순위 결정]]**");
		expect(linked("> - 검색 순위 결정은\r\n> - b")).toBe("> - [[검색 순위 결정]]은\r\n> - b");
		expect(linked("| a |\n| --- |\n| 검색 순위 결정 |\n")).toBe("| a |\n| --- |\n| [[검색 순위 결정]] |\n");
	});

	it("shows the words around it without their marks", () => {
		const [mention] = findMentions("- `a` [[x|링크]] 뒤 검색 순위 결정, 끝", "a/notes.md", target, INDEX);
		expect(mention).toMatchObject({ before: "a 링크 뒤 ", text: "검색 순위 결정", after: ", 끝" });
	});

	it("never links a document to itself", () => {
		expect(findMentions("검색 순위 결정", TARGET.path, target, INDEX)).toEqual([]);
	});
});

describe("a tag being typed", () => {
	const at = (text: string) => tagQueryAt(text, text.length);
	it("opens after a space or at a line's first letter, not for a heading", () => {
		expect(at("본문 #검")).toEqual({ from: 3, tag: "검", plain: false });
		expect(at("본문 #")).toMatchObject({ tag: "" });
		expect(at("#검")).toMatchObject({ from: 0, tag: "검" });
		for (const text of ["#", "##", "# 제목", "a#b", "[[문서#제", "`#검", "```\n#검", "[a](#제"])
			expect(at(text), text).toBeNull();
	});

	it("writes a plain tag in the YAML block, on its tags alone", () => {
		const yaml = (line: string) => tagQueryAt(`---\n${line}\ntitle: a\n---\nbody`, 4 + line.length);
		expect(yaml("tags: [a, #검")).toMatchObject({ tag: "검", plain: true });
		expect(yaml("tags:\n  - #검")).toMatchObject({ tag: "검", plain: true });
		expect(yaml("title: #검")).toBeNull();
	});
});

describe("the small graph", () => {
	const edge = (source: string, target: string | null, rawTarget = "", kind: HomeEdge["kind"] = "wiki"): HomeEdge => ({
		source,
		target,
		rawTarget,
		kind,
	});

	it("holds each neighbour once, with its direction, and the pages nobody wrote", () => {
		const found = neighboursOf(
			"a.md",
			[node("b.md", "B"), node("c.md", "C")],
			[
				edge("a.md", "b.md"),
				edge("a.md", "b.md"),
				edge("a.md", "a.md"),
				edge("a.md", null, "없음#x"),
				edge("a.md", null, "없음"),
			],
			[edge("b.md", "a.md"), edge("c.md", "a.md", "", "superseded_by")],
		);
		expect(found).toMatchObject([
			{ path: "b.md", title: "B", in: true, out: true, replaced: false },
			{ path: "c.md", in: true, out: false, replaced: true },
			{ path: null, title: "없음", out: true },
		]);
	});

	it("draws at most its limit inside the frame and says how many are left", () => {
		const many = neighboursOf(
			"a.md",
			[],
			Array.from({ length: 11 }, (_, at) => edge("a.md", `${at}.md`)),
			[],
		);
		const { neighbours, more, total, height } = miniGraph(many);
		expect([neighbours.length, more, total]).toEqual([NEIGHBOUR_LIMIT, 3, 11]);
		for (const { x, y } of neighbours) {
			expect(x).toBeGreaterThan(0.1);
			expect(x).toBeLessThan(0.9);
			expect(y).toBeGreaterThan(16);
			expect(y).toBeLessThan(height - 16);
		}
	});
});

describe("the reading place", () => {
	it("carries a place between the text and its picture", () => {
		const [offsets, tops] = [
			[0, 100, 200, 400],
			[0, 50, 500, 600],
		];
		expect(carried(150, offsets, tops)).toBe(275);
		expect(carried(275, tops, offsets)).toBe(150);
		expect(carried(0, offsets, tops)).toBe(0);
		expect(carried(9999, offsets, tops)).toBe(600);
		expect(carried(5, [0, 0], [0, 10])).toBe(0);
	});

	it("names the last heading above an offset", () => {
		const outline = [10, 50].map(offset => ({ heading: "a", level: 1, offset }));
		expect([0, 10, 49, 50].map(offset => headingAt(outline, offset))).toEqual([-1, 0, 0, 1]);
	});
});

describe("excerpts", () => {
	const TEXT =
		"---\ntitle: T\n---\n# T\n\n첫 [[x|문장]]이다.\n\n```\ncode\n```\n\n## 둘\n\n- 항목 **하나**\n\n### 안\n\n속\n\n## 셋\n\n끝\n";
	it("keeps reading text alone, cut to its limit", () => {
		expect(excerptOf(TEXT)).toBe("첫 문장이다. 항목 하나 속 끝");
		expect(excerptOf("가".repeat(40), 10)).toBe(`${"가".repeat(10)}…`);
	});

	it("takes one section with what is under it", () => {
		expect(excerptOf(sectionOf(TEXT, "둘") ?? "")).toBe("항목 하나 속");
		expect(sectionOf(TEXT, "없음")).toBeNull();
	});
});
