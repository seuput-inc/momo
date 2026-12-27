import { useCallback, useEffect, useRef, useState } from "react";
import type { HomeRead } from "../../../shared/home-repo";
import { type HomeReadOf, readHome, useHomeRepoStore } from "../../stores/home-repo";

export interface HomeReading<Result> {
	/** The last answer for this request; it stays while a newer one is read. */
	data: Result | null;
	error: unknown;
	retry: () => void;
}

/** Changes when what a read answers may have changed: a local edit (generation), the pushed commit or the index. */
export function useHomeRevision(): string {
	return useHomeRepoStore(
		({ snapshot }) => `${snapshot?.binding}:${snapshot?.generation}:${snapshot?.head}:${snapshot?.indexReady}`,
	);
}

/** Reads `request` now and again whenever `revision` changes. Null reads nothing. */
export function useHomeRead<Request extends HomeRead>(
	request: Request | null,
	revision: string,
): HomeReading<HomeReadOf<Request["op"]>> {
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const target = request && { binding, ...request };
	const key = target && JSON.stringify(target);
	const [answer, setAnswer] = useState<{ key: string; data: HomeReadOf<Request["op"]> | null; error: unknown } | null>(
		null,
	);
	const [attempt, setAttempt] = useState(0);
	const requestRef = useRef(target);
	requestRef.current = target;
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new revision or attempt asks the same request again.
	useEffect(() => {
		const asked = requestRef.current;
		if (key === null || !asked) return;
		let current = true;
		readHome(asked).then(
			data =>
				current &&
				setAnswer(last => {
					// The same answer again stays the same object: a graph keeps its place when only a push went by.
					const same = last?.key === key && JSON.stringify(last.data) === JSON.stringify(data);
					return { key, data: same ? last.data : data, error: null };
				}),
			(error: unknown) => current && setAnswer(last => ({ key, data: last?.key === key ? last.data : null, error })),
		);
		return () => {
			current = false;
		};
	}, [key, revision, attempt]);
	const retry = useCallback(() => setAttempt(count => count + 1), []);
	const mine = answer?.key === key ? answer : null;
	return { data: mine?.data ?? null, error: mine?.error ?? null, retry };
}
