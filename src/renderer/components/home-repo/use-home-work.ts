/** What waits in the inbox: the menu's count and the inbox's sections come from the same answers. */
import type { HomeConflict, HomeHealth } from "../../../shared/home-repo";
import { useHomeRepoStore } from "../../stores/home-repo";
import { type HomeReading, useHomeRead, useHomeRevision } from "./use-home-read";

export interface HomeWork {
	health: HomeReading<HomeHealth>;
	conflicts: HomeReading<{ conflicts: HomeConflict[] }>;
	/** Conflicts, waiting proposals and gaps together. */
	count: number;
}

export function useHomeWork(): HomeWork {
	const revision = useHomeRevision();
	const pending = useHomeRepoStore(state => state.snapshot?.pendingProposals ?? 0);
	const sync = useHomeRepoStore(state => state.snapshot?.sync);
	const unreadable = useHomeRepoStore(state => state.nodes.reduce((sum, node) => sum + (node.indexError ? 1 : 0), 0));
	const health = useHomeRead({ op: "health" as const }, `${revision}:${pending}`);
	const conflicts = useHomeRead({ op: "conflicts" as const }, `${revision}:${sync}`);
	const found = health.data;
	return {
		health,
		conflicts,
		count:
			pending +
			unreadable +
			(conflicts.data?.conflicts.length ?? 0) +
			(found ? found.orphans + found.brokenLinks + found.staleDocs + found.duplicateCandidates : 0),
	};
}
