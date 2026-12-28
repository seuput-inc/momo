/** What waits in the inbox: the menu's count and the inbox's rows come from the same answers. */
import { useMemo } from "react";
import type { HomeConflict, HomeEdge, HomeHealth, HomeNode } from "../../../shared/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { knowledgeGaps } from "./graph-model";
import { type HomeReading, useHomeRead, useHomeRevision } from "./use-home-read";

const GAP_NODES = 10_000;

export type DocumentFinding = "orphans" | "staleDocs" | "brokenLinks" | "unreadable";

/** What is wrong with the documents, one entry for each thing to settle. */
export interface DocumentWork {
	/** Pages that are named but not written, with the documents that name them. */
	missing: { name: string; sources: string[] }[];
	/** Each document once, with everything found in it. */
	documents: { path: string; findings: DocumentFinding[] }[];
	duplicates: [string, string][];
	/** Findings the health check counts without naming them. */
	unnamed: number;
	count: number;
}

export function documentWork(
	health: HomeHealth | null,
	graph: { nodes: HomeNode[]; edges: HomeEdge[] } | null,
	nodes: readonly HomeNode[],
): DocumentWork {
	const { missing, orphans } = knowledgeGaps(graph?.nodes ?? [], graph?.edges ?? []);
	const found = new Map<string, DocumentFinding[]>();
	const add = (finding: DocumentFinding, paths: readonly string[]) => {
		for (const path of new Set(paths)) found.set(path, [...(found.get(path) ?? []), finding]);
	};
	add(
		"unreadable",
		nodes.filter(({ indexError }) => indexError).map(({ path }) => path),
	);
	add(
		"orphans",
		orphans.map(({ path }) => path),
	);
	const samples = health?.samples;
	add("staleDocs", samples?.staleDocs ?? []);
	// A link to a heading that is gone has a document, so only the health check knows it.
	if (graph)
		add(
			"brokenLinks",
			samples?.brokenLinks.filter(path => !missing.some(({ sources }) => sources.includes(path))) ?? [],
		);
	const documents = [...found].map(([path, findings]) => ({ path, findings }));
	const duplicates = samples?.duplicateCandidates ?? [];
	const unnamed = health
		? health.staleDocs - health.samples.staleDocs.length + health.duplicateCandidates - duplicates.length
		: 0;
	return {
		missing,
		documents,
		duplicates,
		unnamed,
		count: missing.length + documents.length + duplicates.length + unnamed,
	};
}

export interface HomeWork {
	health: HomeReading<HomeHealth>;
	conflicts: HomeReading<{ conflicts: HomeConflict[] }>;
	/** Asked for only when the health check found something in the links. */
	graph: HomeReading<unknown> | null;
	documents: DocumentWork;
	/** The rows to settle: conflicts, waiting proposals and documents. */
	count: number;
}

export function useHomeWork(): HomeWork {
	const revision = useHomeRevision();
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals ?? 0);
	const sync = useHomeRepoStore(state => state.snapshot?.sync);
	const nodes = useHomeRepoStore(state => state.nodes);
	const health = useHomeRead({ op: "health" as const }, `${revision}:${pending}`);
	const conflicts = useHomeRead({ op: "conflicts" as const }, `${revision}:${sync}`);
	const linked = !!health.data && health.data.orphans + health.data.brokenLinks > 0;
	const graph = useHomeRead(linked ? { op: "graph" as const, limit: GAP_NODES } : null, revision);
	const documents = useMemo(
		() => documentWork(health.data, linked ? graph.data : null, nodes),
		[health.data, linked, graph.data, nodes],
	);
	return {
		health,
		conflicts,
		graph: linked ? graph : null,
		documents,
		count: pending + (conflicts.data?.conflicts.length ?? 0) + documents.count,
	};
}
