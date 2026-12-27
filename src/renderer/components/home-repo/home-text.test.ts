/** What the home repo page reads out of a document's text, by the native index's rules. */
import { describe, expect, it } from "vitest";
import type { HomeNode } from "../../../shared/home-repo";
import { readFrontmatter } from "./frontmatter";
import { filterDocuments, foldersOf, folderTree, newDocumentPath, rankDocuments } from "./home-tree";
import { merge3, mergedText } from "./merge3";
import { draftOutline, findHeading, savedOutline } from "./outline";
import { relatedDocuments } from "./related";
import { insideCode, linkIndex, linkTarget, linkText, resolveLink, wikiMatches, wikiQueryAt } from "./wiki-links";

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
const NODES = [
	node("index.md", "지식 목차"),
	node("decisions/search.md", "검색 순위", { tags: ["검색"] }),
	node("archive/old search.md", "날짜순 검색", { status: "superseded" }),
	node("a/notes.md", "A notes"),
	node("b/notes.md", "B notes"),
];
const INDEX = linkIndex(NODES);

describe("wiki links", () => {
	it("reads the name, the heading and the label", () => {
		expect(wikiMatches("[[검색 순위]] and [[a/notes.md#Top|that | one]] [[ ]]")).toMatchObject([
			{ raw: "검색 순위", label: "검색 순위" },
			{ raw: "a/notes.md#Top", label: "that | one" },
		]);
	});

	it("finds a page by title, file name or path, in either Unicode form and any case", () => {
		const path = (raw: string, source = "index.md") => resolveLink(source, raw, true, INDEX).path;
		expect(path("검색 순위")).toBe("decisions/search.md");
		expect(path("검색 순위".normalize("NFD"))).toBe("decisions/search.md");
		expect(path("SEARCH")).toBe("decisions/search.md");
		expect(path("decisions/search")).toBe("decisions/search.md");
		expect(path("../index.md", "decisions/search.md")).toBe("index.md");
		expect(resolveLink("index.md", "검색 순위#순서", true, INDEX)).toEqual({
			path: "decisions/search.md",
			heading: "순서",
		});
	});

	it("leads nowhere for a shared name, a missing page and a way out of the repository", () => {
		for (const raw of [
			"notes",
			"없는 문서",
			"../../secret.md",
			"/etc/hosts",
			"https://example.com/x.md",
			".git/config",
		])
			expect(resolveLink("decisions/search.md", raw, true, INDEX).path, raw).toBeNull();
	});

	it("takes a Markdown link relative to its document", () => {
		expect(resolveLink("decisions/search.md", "../archive/old%20search.md", false, INDEX).path).toBe(
			"archive/old search.md",
		);
		expect(resolveLink("decisions/search.md", "archive/old%20search.md", false, INDEX).path).toBeNull();
	});

	it("believes the index's own edge first", () => {
		const edge = { source: "index.md", target: "a/notes.md", rawTarget: "별칭", kind: "wiki" as const };
		expect(linkTarget("index.md", "별칭", true, [edge], INDEX).path).toBe("a/notes.md");
	});

	it("writes the short name only where it is unique", () => {
		expect(linkText("decisions/search.md", INDEX)).toBe("search");
		expect(linkText("a/notes.md", INDEX)).toBe("a/notes.md");
	});
});

describe("a link being typed", () => {
	const at = (text: string) => wikiQueryAt(text, text.length);

	it("asks for a page, then for its heading", () => {
		expect(at("see [[검")).toEqual({ from: 6, name: "검" });
		expect(at("[[검색 순위#순")).toMatchObject({ name: "검색 순위", heading: "순" });
	});

	it("asks for nothing after the link, in its label, escaped, or in code", () => {
		for (const text of ["[[a]] b", "[[a|b", "\\[[a", "`[[a", "```ts\n[[a", "~~~\n```\n[[a", "[[a\nb"])
			expect(at(text), text).toBeNull();
		expect(at("`code` [[a")).not.toBeNull();
		expect(at("```\ncode\n```\n[[a")).not.toBeNull();
	});

	it("knows a code span from a lone backtick on another line", () => {
		expect(insideCode("a ` b\nc", 7)).toBe(false);
		expect(insideCode("``a ` b`` c", 5)).toBe(true);
	});
});

describe("the YAML block", () => {
	it("gives each field its values and leaves dates as written", () => {
		const text = "---\ntitle: A\ntags: [x, y]\nupdated: 2026-12-20\nempty:\n---\n# A\n";
		const { fields, bodyStart, invalid } = readFrontmatter(text);
		expect(invalid).toBe(false);
		expect(fields).toEqual([
			{ key: "title", values: ["A"] },
			{ key: "tags", values: ["x", "y"] },
			{ key: "updated", values: ["2026-12-20"] },
		]);
		expect(text.slice(bodyStart)).toBe("# A\n");
	});

	it("says when the block cannot be read, and takes a rule for a rule", () => {
		expect(readFrontmatter("---\ntags: [a\n---\nx")).toMatchObject({ invalid: true, fields: [] });
		expect(readFrontmatter("---\nJust words\n---\n")).toMatchObject({ bodyStart: 0, invalid: false });
	});
});

describe("the outline", () => {
	const text = "---\na: 1\n---\n# 제목 😀\n\n```\n# not one\n```\n## 둘째 ##\n";

	it("skips the YAML block and code", () => {
		expect(draftOutline(text).map(({ heading, level }) => [heading, level])).toEqual([
			["제목 😀", 1],
			["둘째", 2],
		]);
	});

	it("turns the index's byte offsets into places in the text", () => {
		const byte = (at: number) => new TextEncoder().encode(text.slice(0, at)).length;
		const drafted = draftOutline(text);
		const saved = savedOutline(
			text,
			drafted.map(({ heading, level, offset }) => ({ heading, level, startByte: byte(offset), endByte: 0 })),
		);
		expect(saved).toEqual(drafted);
	});

	it("finds a heading by its words or its slug", () => {
		const items = draftOutline("# One\n## Two words\n");
		expect(findHeading(items, "two WORDS")).toBe(1);
		expect(findHeading(items, "two-words")).toBe(1);
		expect(findHeading(items, "three")).toBe(-1);
	});
});

describe("the document list", () => {
	it("filters by words, tag and status", () => {
		const paths = (query: string) => filterDocuments(NODES, query).map(item => item.path);
		expect(paths("검색")).toEqual(["decisions/search.md", "archive/old search.md"]);
		expect(paths("#검색")).toEqual(["decisions/search.md"]);
		expect(paths("status:super")).toEqual(["archive/old search.md"]);
	});

	it("ranks a title that starts with the words first", () => {
		expect(rankDocuments(NODES, "검색", 5).map(item => item.path)).toEqual([
			"decisions/search.md",
			"archive/old search.md",
		]);
		expect(rankDocuments(NODES, "notes", 1)).toHaveLength(1);
	});

	it("groups by folder and names the folders above a document", () => {
		expect(folderTree(NODES).folders.map(folder => folder.name)).toEqual(["decisions", "a", "archive", "b"]);
		const named = ["skills", "notes", "lessons", "projects", "decisions", "playbooks"];
		expect(folderTree(named.map(name => node(`${name}/a.md`, name))).folders.map(folder => folder.name)).toEqual([
			"projects",
			"decisions",
			"lessons",
			"playbooks",
			"skills",
			"notes",
		]);
		expect(foldersOf("a/b/c.md")).toEqual(["a", "a/b"]);
	});

	it("makes a free, safe path for a new document", () => {
		expect(newDocumentPath("", "decisions/Search", NODES)).toBe("decisions/Search 2.md");
		expect(newDocumentPath("", "../.git/con:fig", NODES)).toBe("git/config.md");
		expect(newDocumentPath("", " / ", NODES)).toBeNull();
	});
});

it("relates a document to the ones it links to, then to the ones that share its rarest marks", () => {
	const atlas = { appliesTo: ["project/atlas"] };
	const nodes = [
		node("own.md", "Own", { tags: ["rare", "common"], ...atlas }),
		node("linked.md", "Linked"),
		node("back.md", "Back", { tags: ["rare"] }),
		node("rare.md", "Rare", { tags: ["rare"] }),
		node("project.md", "Project", atlas),
		node("old.md", "Old", { tags: ["rare"], status: "superseded" }),
		node("other.md", "Other", { appliesTo: ["global"] }),
		...["a", "b", "c", "d"].map(name => node(`${name}.md`, name, { tags: ["common"] })),
	];
	const edge = (source: string, target: string) => ({ source, target, rawTarget: target, kind: "wiki" as const });
	const related = relatedDocuments("own.md", nodes, [edge("own.md", "linked.md")], [edge("back.md", "own.md")]);
	expect(related.map(({ node: { path }, shared }) => [path, shared])).toEqual([
		["linked.md", null],
		["project.md", "atlas"],
		["rare.md", "#rare"],
		...["a", "b", "c", "d"].map(name => [`${name}.md`, "#common"]),
	]);
	expect(relatedDocuments("gone.md", nodes, [], [])).toEqual([]);
});

describe("a three-way merge", () => {
	const base = "one\ntwo\nthree\nfour\n";

	it("takes changes in different places from both sides, and one change made twice once", () => {
		const parts = merge3(base, "ONE\ntwo\nthree\nfour\n", "one\ntwo\nthree\nFOUR\n");
		expect(mergedText(parts, [])).toBe("ONE\ntwo\nthree\nFOUR\n");
		expect(mergedText(merge3(base, "one\nthree\nfour\n", "one\nthree\nfour\n"), [])).toBe("one\nthree\nfour\n");
	});

	it("leaves a line both changed to the person", () => {
		const parts = merge3(base, "one\nmine\nthree\nfour\n", "one\ntheirs\nthree\nfour\nfive\n");
		expect(parts.filter(part => part.kind === "conflict")).toEqual([
			{ kind: "conflict", base: "two\n", local: "mine\n", remote: "theirs\n" },
		]);
		expect(mergedText(parts, [])).toBeNull();
		expect(mergedText(parts, ["local"])).toBe("one\nmine\nthree\nfour\nfive\n");
		expect(mergedText(parts, ["remote"])).toBe("one\ntheirs\nthree\nfour\nfive\n");
		expect(mergedText(parts, ["both"])).toBe("one\nmine\ntheirs\nthree\nfour\nfive\n");
	});

	it("keeps the lines apart when the last one has no line end", () => {
		const parts = merge3("a", "b", "c");
		expect(mergedText(parts, ["both"])).toBe("b\nc");
	});
});
