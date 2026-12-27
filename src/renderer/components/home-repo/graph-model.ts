/** The knowledge graph as the canvas draws it: documents, links nobody has written the page for, and replacements. */
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { decoded, normalized } from "./wiki-links";

export interface GraphNode {
	/** The document's path; for a missing page `missing:<name>`. */
	id: string;
	path: string | null;
	title: string;
	kind: "document" | "missing";
	/** Archived or replaced documents are drawn dimmed. */
	status: string;
	degree: number;
}

export type GraphLinkKind = "link" | "missing" | "supersedes";

export interface GraphLink {
	source: number;
	target: number;
	kind: GraphLinkKind;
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

/** The page a link that leads nowhere names, without its heading. */
export const missingName = (raw: string): string => decoded(raw.split(/[#?]/, 1)[0] ?? "").trim();

export function graphModel(documents: readonly HomeNode[], edges: readonly HomeEdge[], show: GraphShow): GraphModel {
	const nodes: GraphNode[] = documents.map(({ path, title, status }) => ({
		id: path,
		path,
		title,
		kind: "document",
		status,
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
				target = nodes.push({ id, path: null, title, kind: "missing", status: "", degree: 0 }) - 1;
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
		return [{ ...link, source, target }];
	});
	return { nodes: kept, links: remapped, near };
}

export interface KnowledgeGaps {
	/** Pages that links name and nobody wrote, most wanted first, with the documents that ask for them. */
	missing: { name: string; sources: string[] }[];
	/** Documents without a link in either direction. */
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
		orphans: documents.filter(({ path }) => !linked.has(path) && path !== "AGENTS.md" && path !== "index.md"),
		unreadable: documents.filter(({ indexError }) => indexError !== undefined),
	};
}
