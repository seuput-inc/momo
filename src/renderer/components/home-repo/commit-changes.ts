/** Which documents a commit changed, read out of its diff: the history's list and the graph's recent learning use it. */
import { type RefObject, useEffect, useState } from "react";
import { readHome, useHomeRepoStore } from "../../stores/home-repo";

interface FileChange {
	path: string;
	diff: string;
}

/** A commit's diff by file: `diff --git a/x b/x` opens each one. */
export function filesOf(diff: string): FileChange[] {
	return diff
		.split(/^(?=diff --git )/m)
		.filter(part => part.startsWith("diff --git "))
		.map(part => {
			const named = /^\+\+\+ (?:b\/)?(.+?)\t?$/m.exec(part)?.[1];
			const before = /^--- (?:a\/)?(.+?)\t?$/m.exec(part)?.[1];
			const header = / b\/(.+)$/m.exec(part.split("\n", 1)[0] ?? "")?.[1];
			const path = [named, before, header].find(item => item && item !== "/dev/null") ?? "";
			return { path, diff: part };
		});
}

/** A commit never changes, so its documents are read once. */
const known = new Map<string, readonly string[]>();
const KNOWN_LIMIT = 500;
let last: Promise<unknown> = Promise.resolve();

/** One commit at a time: the service checks both sides of every diff. A caller that has gone (`wanted`) is skipped. */
export function changedPaths(
	oid: string,
	binding: string | undefined,
	wanted: () => boolean = () => true,
): Promise<readonly string[] | null> {
	const key = `${binding}:${oid}`;
	const answer = last.then(async () => {
		const found = known.get(key);
		if (found || !wanted()) return found ?? null;
		const { diff } = await readHome({ op: "diff", oid, binding });
		const paths = filesOf(diff).map(({ path }) => path);
		if (known.size >= KNOWN_LIMIT) known.clear();
		known.set(key, paths);
		return paths;
	});
	last = answer.catch(() => {});
	return answer;
}

/** The documents of the commit `row` stands for, asked for once the row is on screen. Null until then, or without one. */
export function useChangedPaths(oid: string | null, row: RefObject<Element | null>): readonly string[] | null {
	const binding = useHomeRepoStore(state => state.snapshot?.binding);
	const [paths, setPaths] = useState<readonly string[] | null>(() => known.get(`${binding}:${oid}`) ?? null);
	useEffect(() => {
		if (oid === null || paths || !row.current) return;
		let shown = false;
		let current = true;
		const observer = new IntersectionObserver(entries => {
			shown = entries.at(-1)?.isIntersecting ?? false;
			// A diff that cannot be read leaves the row with what the commit itself says.
			if (shown)
				changedPaths(oid, binding, () => current && shown).then(
					found => current && found && setPaths(found),
					() => {},
				);
		});
		observer.observe(row.current);
		return () => {
			current = false;
			observer.disconnect();
		};
	}, [oid, binding, paths, row]);
	return paths;
}
