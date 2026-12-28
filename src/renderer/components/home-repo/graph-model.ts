/** The knowledge graph as the canvas draws it: documents, links nobody has written the page for, and replacements. */
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { decoded, normalized } from "./wiki-links";

/** What a document is, by the folder it is kept in; `other` for the rest and the pages at the top. */
export const DOCUMENT_TYPES = [
	"projects",
	"decisions",
	"lessons",
	"playbooks",
	"skills",
	"references",
	"archive",
	"other",
] as const;
export type DocumentType = (typeof DOCUMENT_TYPES)[number];

export function documentType(path: string): DocumentType {
	const folder = path.slice(0, Math.max(0, path.indexOf("/")));
	return DOCUMENT_TYPES.find(type => type === folder) ?? "other";
}

export interface GraphNode {
	/** The document's path; for a missing page `missing:<name>`. */
	id: string;
	path: string | null;
	title: string;
	kind: "document" | "missing" | "cluster";
	type: DocumentType;
	/** The project the document belongs to, "" for none; a missing page belongs to the first one that asks for it. */
	project: string;
	/** Documents in a cluster. */
	count?: number;
	/** Archived or replaced documents are drawn dimmed. */
	status: string;
	degree: number;
}

export type GraphLinkKind = "link" | "missing" | "supersedes";

export interface GraphLink {
	source: number;
	target: number;
	kind: GraphLinkKind;
	/** The other direction of a link already in the list: one line shows both. */
	twin?: true;
	/** Links between two clusters that this one stands for. */
	count?: number;
}

export interface GraphModel {
	nodes: GraphNode[];
	links: GraphLink[];
	/** Neighbours by node index. */
	near: number[][];
}

export interface GraphShow {
	/** Documents no link reaches or leaves. */
	orphans: boolean;
	/** Pages that links name and nobody wrote. */
	missing: boolean;
}

/** `project/atlas` as people name it. */
export const projectName = (scope: string): string => scope.replace(/^project\//, "");

/** The first project a document states, else the folder under `projects/` it is in. */
export const projectOf = ({ appliesTo, path }: Pick<HomeNode, "appliesTo" | "path">): string =>
	projectName(appliesTo.find(scope => scope.startsWith("project/")) ?? /^projects\/([^/]+)\//.exec(path)?.[1] ?? "");

/** The page a link that leads nowhere names, without its heading. */
export const missingName = (raw: string): string => decoded(raw.split(/[#?]/, 1)[0] ?? "").trim();

export function graphModel(documents: readonly HomeNode[], edges: readonly HomeEdge[], show: GraphShow): GraphModel {
	const nodes: GraphNode[] = documents.map(document => ({
		id: document.path,
		path: document.path,
		title: document.title,
		kind: "document",
		type: documentType(document.path),
		project: projectOf(document),
		status: document.status,
		degree: 0,
	}));
	const at = new Map(nodes.map((node, index) => [node.id, index]));
	const links = new Map<string, GraphLink>();
	for (const edge of edges) {
		let source = at.get(edge.source);
		if (source === undefined) continue;
		let target: number | undefined;
		let kind: GraphLinkKind = "link";
		if (edge.target !== null) target = at.get(edge.target);
		else {
			const title = missingName(edge.rawTarget);
			if (!title || !show.missing) continue;
			kind = "missing";
			const id = `missing:${normalized(title)}`;
			target = at.get(id);
			if (target === undefined) {
				const project = nodes[source]?.project ?? "";
				target =
					nodes.push({ id, path: null, title, kind: "missing", type: "other", project, status: "", degree: 0 }) -
					1;
				at.set(id, target);
			}
		}
		if (target === undefined || target === source) continue;
		if (edge.kind === "supersedes" || edge.kind === "superseded_by") {
			kind = "supersedes";
			// Both documents may state the one replacement: it points from the new one to the old one.
			if (edge.kind === "superseded_by") [source, target] = [target, source];
		}
		const key = `${source}>${target}`;
		if (links.get(key)?.kind !== "supersedes") links.set(key, { source, target, kind });
	}
	for (const { source, target } of links.values()) {
		(nodes[source] as GraphNode).degree++;
		(nodes[target] as GraphNode).degree++;
	}
	const kept = show.orphans ? nodes : nodes.filter(node => node.degree > 0);
	const moved = new Map(kept.map((node, index) => [node.id, index]));
	const near: number[][] = kept.map(() => []);
	const remapped = [...links.values()].flatMap(link => {
		const source = moved.get((nodes[link.source] as GraphNode).id);
		const target = moved.get((nodes[link.target] as GraphNode).id);
		if (source === undefined || target === undefined) return [];
		near[source]?.push(target);
		near[target]?.push(source);
		const twin = link.kind !== "supersedes" && links.get(`${link.target}>${link.source}`);
		const drawn = twin && twin.kind === link.kind && link.source > link.target;
		return [{ ...link, source, target, ...(drawn ? { twin: true as const } : {}) }];
	});
	return { nodes: kept, links: remapped, near };
}

/** Steps from `centre` to every node, up to `most`; -1 for what is further or not linked at all. */
export function hopsFrom(near: readonly (readonly number[])[], centre: number, most = Infinity): Int32Array {
	const hops = new Int32Array(near.length).fill(-1);
	if (!near[centre]) return hops;
	hops[centre] = 0;
	const queue = [centre];
	for (let at = 0; at < queue.length; at++) {
		const node = queue[at] ?? 0;
		const next = (hops[node] ?? 0) + 1;
		if (next > most) break;
		for (const other of near[node] ?? []) {
			if (hops[other] !== -1) continue;
			hops[other] = next;
			queue.push(other);
		}
	}
	return hops;
}

/** A graph's projects as a graph of their own, for the view from afar. */
export interface GraphClusters {
	model: GraphModel;
	/** Each page's cluster, by node index. */
	of: Uint32Array;
}

/** Null when there is nothing to group: every page is of one project, or of none. */
export function graphClusters(model: GraphModel, unnamed: string): GraphClusters | null {
	const names = [...new Set(model.nodes.map(node => node.project))];
	if (names.length < 2) return null;
	const at = new Map(names.map((name, index) => [name, index]));
	const of = Uint32Array.from(model.nodes, node => at.get(node.project) ?? 0);
	const nodes = names.map(
		(name): GraphNode => ({
			id: `project:${name}`,
			path: null,
			title: name || unnamed,
			kind: "cluster",
			type: "other",
			project: name,
			status: "",
			degree: 0,
			count: 0,
		}),
	);
	model.nodes.forEach((node, index) => {
		const cluster = nodes[of[index] ?? 0] as GraphNode;
		if (node.kind === "document") cluster.count = (cluster.count ?? 0) + 1;
	});
	const links = new Map<string, GraphLink>();
	const near: number[][] = nodes.map(() => []);
	for (const link of model.links) {
		const ends = [of[link.source] ?? 0, of[link.target] ?? 0].sort((a, b) => a - b);
		const [source = 0, target = 0] = ends;
		if (source === target) continue;
		const key = ends.join(">");
		const known = links.get(key);
		if (known) known.count = (known.count ?? 0) + 1;
		else {
			links.set(key, { source, target, kind: "link", count: 1 });
			near[source]?.push(target);
			near[target]?.push(source);
		}
		(nodes[source] as GraphNode).degree++;
		(nodes[target] as GraphNode).degree++;
	}
	return { model: { nodes, links: [...links.values()], near }, of };
}

export interface KnowledgeGaps {
	/** Pages that links name and nobody wrote, most wanted first, with the documents that ask for them. */
	missing: { name: string; sources: string[] }[];
	/** Documents in use without a link in either direction, as the service's health check counts them. */
	orphans: HomeNode[];
	/** Documents whose YAML block the index could not read. */
	unreadable: HomeNode[];
}

export function knowledgeGaps(documents: readonly HomeNode[], edges: readonly HomeEdge[]): KnowledgeGaps {
	const linked = new Set<string>();
	const missing = new Map<string, { name: string; sources: Set<string> }>();
	for (const { source, target, rawTarget } of edges) {
		if (target !== null) {
			if (target !== source) linked.add(source).add(target);
			continue;
		}
		const name = missingName(rawTarget);
		if (!name) continue;
		linked.add(source);
		const key = normalized(name);
		const known = missing.get(key) ?? { name, sources: new Set<string>() };
		known.sources.add(source);
		missing.set(key, known);
	}
	return {
		missing: [...missing.values()]
			.map(({ name, sources }) => ({ name, sources: [...sources] }))
			.sort((a, b) => b.sources.length - a.sources.length || a.name.localeCompare(b.name)),
		orphans: documents.filter(
			({ path, status, indexError }) =>
				!linked.has(path) && status === "active" && !indexError && !/^(?:agents|index|readme)\.md$/i.test(path),
		),
		unreadable: documents.filter(({ indexError }) => indexError !== undefined),
	};
}
