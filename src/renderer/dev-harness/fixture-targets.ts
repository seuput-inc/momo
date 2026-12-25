/**
 * What the harness's sessions work in (`shared/session-target.ts`), as main's `sessions.targets` / `sessions.artwork`
 * would answer for this computer or a paired host: every kind of row the two-line session row draws. The momo
 * project has a picture and its sessions sit on `main` and on a long agent branch; the website project has none (its
 * letter mark) and sits on a detached HEAD; `?rows=N`'s saved sessions cycle through an unborn branch, a branch and a
 * folder in no repository, except the 2nd and 4th: `omp/agent/settings-panel-light` and `-dark`, two names that differ
 * only at their end, which a row must still tell apart.
 */
import type { SessionArtworks, SessionTarget, SessionTargetQuery, SessionTargets } from "../../shared/session-target";
import { FAMILY_DEMO, PROJECT } from "./fixture";

const WEBSITE = "/Users/dev/projects/website";

/** A small square picture standing in for a repository's logo (main sends a PNG; any image `data:` URL draws). */
const LOGO = `data:image/svg+xml;base64,${btoa(
	'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><defs><linearGradient id="p" x1="10" y1="8" x2="54" y2="56" gradientUnits="userSpaceOnUse"><stop offset="0" stop-color="#FFC285"/><stop offset="0.45" stop-color="#FF946E"/><stop offset="1" stop-color="#E24022"/></linearGradient></defs><rect width="64" height="64" rx="14" fill="#18181B"/><g transform="translate(32 32) scale(0.095)"><path d="M6 -168C46 -208 118 -212 174 -162C214 -126 226 -74 224 -22C221 54 174 132 102 174C64 196 28 204 0 204C-28 204 -66 196 -104 174C-176 132 -224 54 -224 -20C-224 -96 -186 -160 -124 -186C-90 -200 -48 -198 -10 -178C42 -150 96 -86 101 -8C104 46 86 102 52 142C98 100 118 42 116 -18C113 -94 68 -146 6 -168Z" fill="url(#p)"/></g></svg>',
)}`;

const repo = (root: string) => ({ root, name: root.split("/").pop() ?? root, owner: "seuput-inc" });

function targetOf({ sessionPath, cwd }: SessionTargetQuery): SessionTarget {
	// A project's own folder (an item's project mark), not a session in it.
	if (sessionPath === cwd) return { path: cwd, repository: repo(cwd), head: { kind: "branch", name: "main" } };
	if (!FAMILY_DEMO && sessionPath.includes("sess-1"))
		return { path: cwd, repository: repo(PROJECT), head: { kind: "branch", name: "main" } };
	if (!FAMILY_DEMO && sessionPath.includes("sess-live"))
		return { path: cwd, repository: repo(PROJECT), head: { kind: "branch", name: "release" } };
	if (FAMILY_DEMO || sessionPath.includes("sess-2"))
		return {
			path: cwd,
			repository: repo(PROJECT),
			head: { kind: "branch", name: "omp/agent/settings-dark-mode-follows-the-system-theme-20261119" },
		};
	if (sessionPath.includes("sess-3"))
		return {
			path: cwd,
			repository: repo(WEBSITE),
			head: { kind: "detached", commit: "9f3c2a1b7e5d4c3b2a1f0e9d8c7b6a5f4e3d2c1b" },
			artwork: null,
		};
	const index = Number(sessionPath.match(/sess-row-(\d+)/)?.[1] ?? 0);
	// Two agent branches that differ only at their end: a row must keep the tail that tells them apart.
	const twin = TWIN_BRANCHES[index];
	if (twin) return { path: cwd, repository: repo(PROJECT), head: { kind: "branch", name: twin } };
	switch (index % 3) {
		case 0:
			return { path: cwd, repository: null, head: null };
		case 1:
			return { path: cwd, repository: repo(PROJECT), head: { kind: "unborn", name: "main" } };
		default:
			return { path: cwd, repository: repo(PROJECT), head: { kind: "branch", name: `fix/row-${index}` } };
	}
}

const TWIN_BRANCHES: Readonly<Record<number, string>> = {
	2: "omp/agent/settings-panel-light",
	4: "omp/agent/settings-panel-dark",
};

export function targetsFixture(queries: readonly SessionTargetQuery[]): SessionTargets {
	return Object.fromEntries(queries.map(query => [query.sessionPath, targetOf(query)]));
}

export function artworkFixture(roots: readonly string[]): SessionArtworks {
	return Object.fromEntries(roots.map(root => [root, root === PROJECT ? { src: LOGO, source: "repository" } : null]));
}
