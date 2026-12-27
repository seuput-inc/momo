import { useEffect, useMemo, useState } from "react";
import { readHome, useHomeRepoStore } from "../../stores/home-repo";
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
		if (commits.length === 0) return setPaths(NONE);
		let current = true;
		void (async () => {
			// The diff's reader comes with the inbox: neither is needed before this is asked for.
			const [{ filesOf }, ...diffs] = await Promise.all([
				import("./InboxView"),
				...commits.map(oid => readHome({ op: "diff", oid, binding }).catch(() => null)),
			]);
			if (current) setPaths(new Set(diffs.flatMap(reply => filesOf(reply?.diff ?? "").map(({ path }) => path))));
		})().catch(() => current && setPaths(NONE));
		return () => {
			current = false;
		};
	}, [commits, binding]);
	return on ? (learning.error !== null ? NONE : paths) : null;
}
