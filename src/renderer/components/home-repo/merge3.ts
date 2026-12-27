/** Three-way merge by lines: a change only one side made is taken, the same change on both is taken once. */
import { diffArrays } from "diff";

export type MergePart =
	{ kind: "merged"; text: string } | { kind: "conflict"; base: string; local: string; remote: string };

interface Hunk {
	baseStart: number;
	baseEnd: number;
	start: number;
	end: number;
}

const linesOf = (text: string): string[] => text.match(/[^\n]*\n|[^\n]+$/g) ?? [];

function hunks(base: string[], side: string[]): Hunk[] {
	const found: Hunk[] = [];
	let at = 0;
	let to = 0;
	let open: Hunk | null = null;
	for (const { added, removed, value } of diffArrays(base, side)) {
		if (!added && !removed) {
			at += value.length;
			to += value.length;
			open = null;
			continue;
		}
		if (!open) {
			open = { baseStart: at, baseEnd: at, start: to, end: to };
			found.push(open);
		}
		if (removed) at += value.length;
		else to += value.length;
		open.baseEnd = at;
		open.end = to;
	}
	return found;
}

export function merge3(baseText: string, localText: string, remoteText: string): MergePart[] {
	const base = linesOf(baseText);
	const sides = [linesOf(localText), linesOf(remoteText)] as const;
	const queues = [hunks(base, sides[0]), hunks(base, sides[1])] as const;
	const shift = [0, 0];
	const parts: MergePart[] = [];
	const merged = (text: string) => {
		if (!text) return;
		const last = parts.at(-1);
		if (last?.kind === "merged") last.text += text;
		else parts.push({ kind: "merged", text });
	};
	let at = 0;
	while (queues[0].length > 0 || queues[1].length > 0) {
		const start = Math.min(queues[0][0]?.baseStart ?? Infinity, queues[1][0]?.baseStart ?? Infinity);
		let end = start;
		const taken: [Hunk[], Hunk[]] = [[], []];
		// Hunks that touch belong to one decision: their order is not known.
		for (let grew = true; grew; ) {
			grew = false;
			for (const side of [0, 1] as const) {
				const next = queues[side][0];
				if (next && next.baseStart <= end) {
					queues[side].shift();
					taken[side].push(next);
					end = Math.max(end, next.baseEnd);
					grew = true;
				}
			}
		}
		merged(base.slice(at, start).join(""));
		const text = ([0, 1] as const).map(side => {
			const from = start + (shift[side] ?? 0);
			const last = taken[side].at(-1);
			if (last) shift[side] = last.end - last.baseEnd;
			return sides[side].slice(from, end + (shift[side] ?? 0)).join("");
		});
		const [local = "", remote = ""] = text;
		if (taken[1].length === 0 || local === remote) merged(local);
		else if (taken[0].length === 0) merged(remote);
		else parts.push({ kind: "conflict", base: base.slice(start, end).join(""), local, remote });
		at = end;
	}
	merged(base.slice(at).join(""));
	return parts;
}

export type MergeChoice = "local" | "remote" | "both";

/** The merged text; null while a conflict has no choice. */
export function mergedText(parts: readonly MergePart[], choices: readonly (MergeChoice | undefined)[]): string | null {
	let text = "";
	let conflict = 0;
	for (const part of parts) {
		if (part.kind === "merged") {
			text += part.text;
			continue;
		}
		const choice = choices[conflict++];
		if (!choice) return null;
		if (choice !== "remote") text += part.local;
		if (choice === "both" && part.local && !part.local.endsWith("\n")) text += "\n";
		if (choice !== "local") text += part.remote;
	}
	return text;
}
