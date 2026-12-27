/** The knowledge graph: what it holds, what is missing from it, and a layout that settles the same way every time. */
import { describe, expect, it } from "vitest";
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { clustered, clusterPlaces, fitCamera, nodeAt, SCALE } from "./graph-canvas";
import { createGraphLayout } from "./graph-layout";
import { graphClusters, graphModel, knowledgeGaps } from "./graph-model";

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
		const { centres } = clusterPlaces({ model: three.model, of }, layout.positions);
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
