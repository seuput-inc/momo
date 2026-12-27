/** Documents near the open one that do not link to it: the ones it links to, then the ones that share its tags or projects. */
import type { HomeEdge, HomeNode } from "../../../shared/home-repo";
import { projectName } from "./graph-model";

export interface RelatedDocument {
	node: HomeNode;
	/** What they share; null for a link. */
	shared: string | null;
}

const LIMIT = 8;

export function relatedDocuments(
	path: string,
	nodes: readonly HomeNode[],
	links: readonly HomeEdge[],
	backlinks: readonly HomeEdge[],
): RelatedDocument[] {
	const own = nodes.find(node => node.path === path);
	if (!own) return [];
	const linked = new Set(links.map(edge => edge.target));
	const listed = new Set([path, ...backlinks.map(edge => edge.source)]);
	const marks = (node: HomeNode) => [
		...node.tags.map(tag => `#${tag}`),
		...node.appliesTo.filter(scope => scope.startsWith("project/")).map(projectName),
	];
	const mine = new Set(marks(own));
	const uses = new Map<string, number>();
	for (const node of nodes)
		for (const mark of marks(node)) if (mine.has(mark)) uses.set(mark, (uses.get(mark) ?? 0) + 1);
	return nodes
		.flatMap((node): (RelatedDocument & { score: number })[] => {
			if (listed.has(node.path)) return [];
			if (linked.has(node.path)) return [{ node, shared: null, score: Infinity }];
			if (node.status === "archived" || node.status === "superseded") return [];
			// A mark half the documents carry says little; a rare one says a lot.
			const common = marks(node)
				.filter(mark => mine.has(mark))
				.map(mark => ({ mark, weight: 1 / Math.log2(1 + (uses.get(mark) ?? 1)) }))
				.sort((a, b) => b.weight - a.weight);
			const [first] = common;
			return first ? [{ node, shared: first.mark, score: common.reduce((sum, { weight }) => sum + weight, 0) }] : [];
		})
		.sort((a, b) => (a.score === b.score ? a.node.title.localeCompare(b.node.title) : b.score - a.score))
		.slice(0, LIMIT)
		.map(({ node, shared }) => ({ node, shared }));
}
