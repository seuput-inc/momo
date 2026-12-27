/** The knowledge graph: what it holds, what is missing from it, and a layout that settles the same way every time. */
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { contrastRatio, rgbToHex } from "../../lib/theme-color";
import { THEMES } from "../../lib/themes";
import { excerptOf } from "./GraphInspector";
import { bundledOf, DIMMED, shadesOf } from "./graph-canvas";
import {
	between,
	clusterAt,
	clusterCentres,
	clustered,
	clusterHulls,
	convexHull,
	fitCamera,
	hullDistance,
	LABEL_SLOTS,
	LabelSpace,
	labelBox,
	nodeAt,
	SCALE,
	softened,
} from "./graph-geometry";
import { createGraphLayout } from "./graph-layout";
import { DOCUMENT_TYPES, documentType, graphClusters, graphModel, hopsFrom, knowledgeGaps } from "./graph-model";
import { balanced, spreadAngles } from "./graph-rings";
import { GRAPH_DEFAULTS, readSettings, showsMinimap } from "./graph-settings";

const node = (path: string, more: Partial<HomeNode> = {}): HomeNode => ({
	path,
	title: path.replace(".md", ""),
	blob: path,
	status: "active",
	pinned: false,
	tags: [],
	appliesTo: [],
	...more,
});
const edge = (source: string, target: string | null, kind: HomeEdge["kind"] = "wiki", rawTarget = target ?? "") =>
	({ source, target, rawTarget, kind }) satisfies HomeEdge;

const NODES = [node("a.md"), node("b.md"), node("old.md", { status: "superseded" }), node("alone.md")];
const EDGES = [
	edge("a.md", "b.md"),
	edge("a.md", "b.md", "markdown"),
	edge("a.md", null, "wiki", "Plan#Later"),
	edge("b.md", null, "wiki", "plan"),
	edge("b.md", "old.md", "supersedes"),
	edge("old.md", "b.md", "superseded_by"),
	edge("a.md", "a.md"),
];

describe("graphModel", () => {
	it("draws a link once, a missing page once and a replacement from the new page to the old", () => {
		const model = graphModel(NODES, EDGES, { orphans: true, missing: true });
		expect(model.nodes.map(item => [item.id, item.degree])).toEqual([
			["a.md", 2],
			["b.md", 3],
			["old.md", 1],
			["alone.md", 0],
			["missing:plan", 2],
		]);
		expect(model.links).toEqual([
			{ source: 0, target: 1, kind: "link" },
			{ source: 0, target: 4, kind: "missing" },
			{ source: 1, target: 4, kind: "missing" },
			{ source: 1, target: 2, kind: "supersedes" },
		]);
	});

	it("draws two pages that link to each other with one line", () => {
		const model = graphModel(NODES, [edge("a.md", "b.md"), edge("b.md", "a.md")], { orphans: false, missing: true });
		expect(model.links).toEqual([
			{ source: 0, target: 1, kind: "link" },
			{ source: 1, target: 0, kind: "link", twin: true },
		]);
	});

	it("leaves out unlinked and missing pages on request, with the indexes still right", () => {
		const model = graphModel([node("alone.md"), ...NODES.slice(0, 2)], EDGES.slice(0, 3), {
			orphans: false,
			missing: false,
		});
		expect(model.nodes.map(item => item.id)).toEqual(["a.md", "b.md"]);
		expect(model.links).toEqual([{ source: 0, target: 1, kind: "link" }]);
		expect(model.near).toEqual([[1], [0]]);
	});
});

describe("the clusters", () => {
	const scoped = [
		node("a.md", { appliesTo: ["global", "project/atlas", "project/orbit"] }),
		node("b.md", { appliesTo: ["project/atlas"] }),
		node("projects/orbit/map.md"),
		node("alone.md"),
	];
	const model = graphModel(
		scoped,
		[
			edge("a.md", "b.md"),
			edge("a.md", "projects/orbit/map.md"),
			edge("projects/orbit/map.md", "b.md"),
			edge("a.md", null, "wiki", "Plan"),
		],
		{ orphans: true, missing: true },
	);

	it("groups pages by project and adds up the links between them", () => {
		const clusters = graphClusters(model, "none");
		expect(clusters?.model.nodes.map(({ title, count }) => [title, count])).toEqual([
			["atlas", 2],
			["orbit", 1],
			["none", 1],
		]);
		expect(clusters?.model.links).toEqual([{ source: 0, target: 1, kind: "link", count: 2 }]);
		expect(clusters?.model.near).toEqual([[1], [0], []]);
		// The missing page stands with the document that asks for it.
		expect([...(clusters?.of ?? [])]).toEqual([0, 0, 1, 2, 0]);
	});

	it("groups nothing in a graph of one project", () => {
		expect(graphClusters(graphModel(scoped.slice(0, 2), [], { orphans: true, missing: true }), "none")).toBeNull();
	});

	it("stands for its pages from afar in a large graph only", () => {
		expect(clustered(1000, 0.2, 0.2)).toBe(true);
		expect(clustered(1000, 0.4, 0.2)).toBe(false);
		expect(clustered(20, 0.2, 0.2)).toBe(false);
	});

	it("lie apart in the layout, their pages together, however the pages are listed", () => {
		const count = 90;
		const of = Uint32Array.from({ length: count }, (_, index) => index % 3);
		const chain = Array.from({ length: count - 3 }, (_, index) => [index, index + 3]);
		const across = [0, 1, 1, 2, 30, 31, 61, 62];
		const layout = createGraphLayout({ count, links: Uint32Array.from([...chain.flat(), ...across]), groups: of });
		while (layout.tick());
		const names = [0, 1, 2].map(at => node(`${at}.md`, { appliesTo: [`project/${at}`] }));
		const three = graphClusters(graphModel(names, [], { orphans: true, missing: true }), "none");
		if (!three) throw new Error("no clusters");
		const centres = clusterCentres({ model: three.model, of }, layout.positions);
		const away = (index: number, group: number) =>
			Math.hypot(
				(layout.positions[index * 2] ?? 0) - (centres[group * 2] ?? 0),
				(layout.positions[index * 2 + 1] ?? 0) - (centres[group * 2 + 1] ?? 0),
			);
		for (let index = 0; index < count; index++)
			expect([0, 1, 2].sort((a, b) => away(index, a) - away(index, b))[0], `${index}`).toBe(index % 3);
	});
});

it("names the gaps: pages that are asked for, pages nobody links, YAML nobody can read", () => {
	const gaps = knowledgeGaps(
		[...NODES, node("index.md"), node("bad.md", { indexError: "frontmatter" })],
		[...EDGES, edge("a.md", "bad.md")],
	);
	expect(gaps.missing).toEqual([{ name: "Plan", sources: ["a.md", "b.md"] }]);
	expect(gaps.orphans.map(item => item.path)).toEqual(["alone.md"]);
	expect(gaps.unreadable.map(item => item.path)).toEqual(["bad.md"]);
});

describe("the layout", () => {
	const ring = (count: number) =>
		Uint32Array.from({ length: count * 2 }, (_, at) => (at % 2 ? ((at + 1) / 2) % count : at / 2));
	const settle = (input: Parameters<typeof createGraphLayout>[0]) => {
		const layout = createGraphLayout(input);
		let steps = 0;
		while (layout.tick() && steps < 2000) steps++;
		return { layout, steps };
	};

	it("comes to rest, the same way each time, with every page apart from the others", () => {
		const { layout, steps } = settle({ count: 30, links: ring(30) });
		expect(steps).toBeLessThan(400);
		expect(settle({ count: 30, links: ring(30) }).layout.positions).toEqual(layout.positions);
		const { positions } = layout;
		for (let a = 0; a < 30; a++)
			for (let b = 0; b < a; b++) {
				const x = (positions[a * 2] ?? 0) - (positions[b * 2] ?? 0);
				const y = (positions[a * 2 + 1] ?? 0) - (positions[b * 2 + 1] ?? 0);
				expect(Math.hypot(x, y), `${a}-${b}`).toBeGreaterThan(20);
			}
	});

	it("keeps a page under the pointer and goes on once it is let go", () => {
		const { layout } = settle({ count: 4, links: ring(4) });
		layout.hold(2, { x: 500, y: -40 });
		expect(layout.tick()).toBe(true);
		expect([layout.positions[4], layout.positions[5]]).toEqual([500, -40]);
		layout.hold(2, null);
		for (let step = 0; step < 100; step++) layout.tick();
		expect(layout.positions[4]).toBeLessThan(400);
	});

	it("survives pages in one place and none at all", () => {
		const { layout } = settle({ count: 3, links: new Uint32Array(), positions: new Float32Array(6) });
		expect([...layout.positions].every(Number.isFinite)).toBe(true);
		expect(new Set(layout.positions).size).toBeGreaterThan(2);
		expect(settle({ count: 0, links: new Uint32Array() }).steps).toBe(0);
	});
});

describe("the view", () => {
	it("fits the whole graph and never zooms past its limits", () => {
		const camera = fitCamera(Float32Array.from([-1000, 0, 1000, 200]), 520, 400);
		expect(camera).toMatchObject({ x: 0, y: 100, scale: 0.2 });
		expect(fitCamera(Float32Array.from([0, 0, 1e9, 0]), 500, 400).scale).toBe(SCALE.min);
		expect(fitCamera(new Float32Array(), 500, 400).scale).toBe(1);
	});

	it("finds the nearest page within reach of the pointer", () => {
		const model = graphModel(NODES, [], { orphans: true, missing: true });
		const positions = Float32Array.from([0, 0, 30, 0, 100, 0, 200, 0]);
		const camera = { x: 0, y: 0, scale: 1 };
		expect(nodeAt(model, positions, camera, { x: 26, y: 0 }, 5)).toBe(1);
		expect(nodeAt(model, positions, camera, { x: 65, y: 0 }, 5)).toBe(-1);
	});
});

describe("what a page looks like", () => {
	it("takes its type from its folder, and nothing from one that is no type", () => {
		expect(["decisions/a.md", "skills/deep/b.md", "notes/c.md", "index.md"].map(documentType)).toEqual([
			"decisions",
			"skills",
			"other",
			"other",
		]);
	});

	/** `oklch(L C H)` as the screen paints it. */
	const painted = (lightness: number, chroma: number, hue: number) => {
		const [a, b] = [chroma * Math.cos((hue * Math.PI) / 180), chroma * Math.sin((hue * Math.PI) / 180)];
		const l = (lightness + 0.3963377774 * a + 0.2158037573 * b) ** 3;
		const m = (lightness - 0.1055613458 * a - 0.0638541728 * b) ** 3;
		const s = (lightness - 0.0894841775 * a - 1.291485548 * b) ** 3;
		const shown = (value: number) =>
			255 * (value <= 0.0031308 ? 12.92 * value : 1.055 * Math.max(0, value) ** (1 / 2.4) - 0.055);
		return rgbToHex([
			shown(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
			shown(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
			shown(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
		]);
	};
	const css = fs.readFileSync(path.resolve("src/renderer/styles/home-repo.css"), "utf8");
	const colors = [...css.matchAll(/--graph-(\w+): oklch\(([\d.]+) ([\d.]+) ([\d.]+)\)/g)].map(
		([, type, l, c, h]) => [type, painted(Number(l), Number(c), Number(h))] as const,
	);
	const palettes = { light: colors.slice(0, DOCUMENT_TYPES.length), dark: colors.slice(DOCUMENT_TYPES.length) };

	it.each(Object.entries(THEMES))("holds 3:1 on the page of %s in every type's colour", (_, theme) => {
		const palette = palettes[theme.scheme];
		expect(palette.map(([type]) => type)).toEqual([...DOCUMENT_TYPES]);
		for (const [type, color] of palette)
			expect(contrastRatio(color, theme.tokens["--sc-surface-canvas"]), type).toBeGreaterThanOrEqual(3);
	});

	it("starts the inspector with the first words that are text, links by their names", () => {
		expect(
			excerptOf(
				"---\ntags: [a]\n---\n# Title\n\n```sh\nrun\n```\n- [ ] See [[plans/later|the **plan**]] and [docs](https://a.b).\n",
			),
		).toBe("See the plan and docs.");
		expect(excerptOf("# Only a title")).toBe("");
	});
});

describe("the spotlight", () => {
	// 0 — 1 — 2 — 3, and 4 alone.
	const near = [[1], [0, 2], [1, 3], [2], []];

	it("counts the steps from a page as far as it is asked to", () => {
		expect([...hopsFrom(near, 0)]).toEqual([0, 1, 2, 3, -1]);
		expect([...hopsFrom(near, 0, 2)]).toEqual([0, 1, 2, -1, -1]);
		expect([...hopsFrom(near, 9)]).toEqual([-1, -1, -1, -1, -1]);
	});

	it("lights the page and its neighbours, half lights theirs and dims the rest", () => {
		const shades = shadesOf(5, hopsFrom(near, 0, 2), null);
		expect([...shades].map(shade => Number(shade.toFixed(2)))).toEqual([1, 1, 0.5, DIMMED, DIMMED]);
		expect([...shadesOf(5, null, null)]).toEqual([1, 1, 1, 1, 1]);
	});

	it("keeps a found page's neighbours clear although the search leaves them out", () => {
		const shades = shadesOf(5, hopsFrom(near, 0, 2), new Set([0, 4]));
		expect([shades[0], shades[1]]).toEqual([1, 1]);
		expect(shades[2]).toBeLessThan(0.2);
	});
});

describe("the names", () => {
	it("never lie on each other or on another page, but may stand on any side of their own", () => {
		const space = new LabelSpace();
		const page = { left: 95, right: 105, top: 95, bottom: 105 };
		space.take(page);
		space.take({ left: 60, right: 140, top: 108, bottom: 126 });
		const free = Array.from({ length: LABEL_SLOTS }, (_, slot) =>
			space.free(labelBox(slot, 100, 100, 5, 40, 15), page),
		);
		expect(free).toEqual([false, true, true, true]);
		expect(space.free({ left: 96, right: 99, top: 96, bottom: 99 })).toBe(false);
		expect(space.free({ left: -500, right: -400, top: -500, bottom: -480 })).toBe(true);
	});
});

describe("the outlines", () => {
	const corners = [
		{ x: 0, y: 0 },
		{ x: 200, y: 0 },
		{ x: 200, y: 30 },
		{ x: 0, y: 30 },
	];

	it("are soft and still hold every page", () => {
		const outline = softened(convexHull([...corners, { x: 90, y: 12 }]));
		expect(outline.length).toBeGreaterThan(12);
		for (const corner of corners) expect(hullDistance(outline, corner)).toBeLessThan(1e-6);
		expect(softened(convexHull(corners.slice(0, 1)))).toEqual([corners[0]]);
	});

	it("say which project a point is in", () => {
		const hulls = [corners, corners.map(({ x, y }) => ({ x: x + 400, y }))];
		const camera = { x: 0, y: 0, scale: 1 };
		expect(clusterAt(hulls, camera, { x: 100, y: 15 })).toBe(0);
		expect(clusterAt(hulls, camera, { x: 500, y: 15 })).toBe(1);
		expect(clusterAt(hulls, camera, { x: 300, y: 15 })).toBe(-1);
	});

	it("keep hundreds of links between projects in one line until the pages can be read", () => {
		const [a, b] = [node("a.md", { appliesTo: ["project/a"] }), node("b.md", { appliesTo: ["project/b"] })];
		const two = graphClusters(graphModel([a, b], [edge("a.md", "b.md")], { orphans: true, missing: true }), "none");
		if (!two?.model.links[0]) throw new Error("no link");
		expect(bundledOf(two, 0, 0.3)).toBe(0);
		two.model.links[0].count = 1000;
		expect([bundledOf(two, 0, 0.3), bundledOf(two, 0, 1.2), bundledOf(two, 1, 1.2)]).toEqual([1, 0, 1]);
	});
});

describe("the rings", () => {
	const settle = (input: Parameters<typeof createGraphLayout>[0]) => {
		const layout = createGraphLayout(input);
		for (let step = 0; step < 2000 && layout.tick(); step++);
		return layout.positions;
	};
	const away = (positions: Float32Array, a: number, b: number) =>
		Math.hypot(
			(positions[a * 2] ?? 0) - (positions[b * 2] ?? 0),
			(positions[a * 2 + 1] ?? 0) - (positions[b * 2 + 1] ?? 0),
		);

	it("spread what would meet, evenly where there is no room left", () => {
		expect(spreadAngles([0, 1, 3], 0.5)).toEqual([0, 1, 3]);
		const [a = 0, b = 0, c = 0] = spreadAngles([1, 1, 1], 0.2);
		expect([b - a, c - b, b].map(value => Number(value.toFixed(6)))).toEqual([0.2, 0.2, 1]);
		const full = spreadAngles([0, 0, 0, 0], 2);
		expect((full[1] ?? 0) - (full[0] ?? 0)).toBeCloseTo(Math.PI / 2);
	});

	it("start from the middle of a long chain", () => {
		expect(balanced(0, [[1], [0, 2], [1, 3], [2, 4], [3]])).toBe(2);
		expect(balanced(0, [[]])).toBe(0);
	});

	it("stand around the chosen page by the steps to it, what nothing leads to outermost", () => {
		// 0 has 1 and 2, 1 has 3 and 4; 5 is alone.
		const positions = settle({
			count: 6,
			links: Uint32Array.from([0, 1, 0, 2, 1, 3, 1, 4]),
			mode: "radial",
			centre: 0,
		});
		const from = [1, 2, 3, 4, 5].map(index => away(positions, 0, index));
		expect(from[0]).toBeCloseTo(from[1] ?? 0, -1);
		expect(from[2]).toBeCloseTo(from[3] ?? 0, -1);
		expect(from[2]).toBeGreaterThan((from[0] ?? 0) + 40);
		expect(from[4]).toBeGreaterThan((from[2] ?? 0) + 40);
	});

	it("keep the pages of a project together and the projects apart", () => {
		const count = 120;
		const groups = Uint32Array.from({ length: count }, (_, index) => index % 4);
		const links = Uint32Array.from(Array.from({ length: count - 4 }, (_, index) => [index, index + 4]).flat());
		const positions = settle({ count, links, groups, mode: "cluster" });
		for (let a = 0; a < count; a++)
			for (let b = 0; b < a; b++) expect(away(positions, a, b), `${a}-${b}`).toBeGreaterThan(12);
		const pages = Array.from({ length: count }, (_, index) =>
			node(`${index}.md`, { appliesTo: [`project/${index % 4}`] }),
		);
		const clusters = graphClusters(graphModel(pages, [], { orphans: true, missing: true }), "none");
		if (!clusters) throw new Error("no clusters");
		const hulls = clusterHulls(clusters, positions);
		for (let index = 0; index < count; index++) {
			const at = { x: positions[index * 2] ?? 0, y: positions[index * 2 + 1] ?? 0 };
			expect(hulls.map(hull => hullDistance(hull, at) < 1)).toEqual([0, 1, 2, 3].map(group => group === index % 4));
		}
	});
});

describe("the camera's way", () => {
	it("ends where it was sent, and keeps the point a zoom is about still", () => {
		const from = { x: 0, y: 0, scale: 0.5 };
		const to = { x: 60, y: 30, scale: 2 };
		expect(between(from, to, 1)).toEqual(to);
		expect(between(from, to, 0)).toEqual(from);
		// The graph point both cameras show at one place of the screen.
		const still = (60 * 2) / (2 - 0.5);
		const half = between(from, to, 0.5);
		expect(half.scale).toBeCloseTo(1);
		expect((still - half.x) * half.scale).toBeCloseTo((still - from.x) * from.scale);
	});
});

describe("the settings", () => {
	it("take what was saved, within their ranges, and nothing that is no setting", () => {
		expect(readSettings(null)).toEqual(GRAPH_DEFAULTS);
		expect(readSettings({ layout: "spiral", repulsion: 99, distance: "far", orphans: false, minimap: 1 })).toEqual({
			...GRAPH_DEFAULTS,
			repulsion: 2,
			orphans: false,
		});
	});

	it("show the minimap of a large graph unless the person chose, never by itself on a phone", () => {
		expect(showsMinimap(GRAPH_DEFAULTS, 1000, false)).toBe(true);
		expect(showsMinimap(GRAPH_DEFAULTS, 1000, true)).toBe(false);
		expect(showsMinimap(GRAPH_DEFAULTS, 20, false)).toBe(false);
		expect(showsMinimap({ ...GRAPH_DEFAULTS, minimap: false }, 1000, false)).toBe(false);
	});
});
