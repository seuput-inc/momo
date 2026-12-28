import { useEffect, useMemo, useState } from "react";
import { useHomeRepoStore } from "../../stores/home-repo";
import { changedPaths } from "./commit-changes";
import { useHomeRead, useHomeRevision } from "./use-home-read";

/** The newest commits the curator made that are looked into. */
const COMMITS = 12;
const NONE: ReadonlySet<string> = new Set();

/** The documents the curator wrote lately; null until they are known. Reads nothing while `on` is false. */
export function useRecentLearning(on: boolean): ReadonlySet<string> | null {
	const revision = useHomeRevision();
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const learning = useHomeRead(on ? { op: "learning" as const, limit: 40 } : null, revision);
	const commits = useMemo(
		() =>
			learning.data &&
			[
				...new Set(
					[...learning.data.receipts]
						.sort((a, b) => b.created - a.created)
						.flatMap(({ state, commit }) => (state === "published" && commit ? [commit] : [])),
				),
			].slice(0, COMMITS),
		[learning.data],
	);
	const [paths, setPaths] = useState<ReadonlySet<string> | null>(null);
	useEffect(() => {
		if (!commits) return;
		let current = true;
		void Promise.all(commits.map(oid => changedPaths(oid, binding, () => current).catch(() => null))).then(
			found => current && setPaths(new Set(found.flatMap(item => item ?? []))),
		);
		return () => {
			current = false;
		};
	}, [commits, binding]);
	return on ? (learning.error !== null ? NONE : paths) : null;
}
