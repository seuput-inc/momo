/**
 * Find's one rule for comparing text (Orca's find, MIT, re-implemented; see find-text.ts for what text is compared):
 * the query and the text go through the same normalisation, {@link foldForFind}, and a match is a run of whole
 * characters the reader sees (grapheme clusters), located in the original text so it can be marked.
 *
 * The normalisation is deliberately lenient where two spellings look the same on screen, so a reader never gets
 * "No results" for text in front of them: compatibility forms and composed or decomposed letters compare equal
 * (NFKD: "é" and "e"+U+0301, "ﬁ" and "fi"), case is folded without the page's locale, a final "ς" is "σ", dotted and
 * dotless i are one letter ("İzmir", "I"+U+0307+"zmir", "izmir" and "ızmir" all match), and any run of white space
 * (a space, a line break, a block's edge) is one space. A match never starts or ends inside a character ("e" does not
 * match the "é" of "café", "가" does not match "강").
 */

/** Grapheme clusters: what a reader sees as one character. */
const graphemes =
	typeof Intl !== "undefined" && "Segmenter" in Intl ? new Intl.Segmenter("en", { granularity: "grapheme" }) : null;

const ASCII = /^[\x00-\x7f]*$/;

function* clusters(text: string): Generator<[string, number]> {
	// ASCII text needs no segmenter: each character is one cluster, but for a CRLF line break.
	if (ASCII.test(text)) {
		for (let at = 0; at < text.length; at++) {
			if (text[at] === "\r" && text[at + 1] === "\n") {
				yield ["\r\n", at++];
				continue;
			}
			yield [text[at] ?? "", at];
		}
		return;
	}
	if (graphemes) {
		for (const { segment, index } of graphemes.segment(text)) yield [segment, index];
		return;
	}
	// Without Intl.Segmenter: a code point and the combining marks after it.
	const pattern = /[\s\S]\p{M}*/gu;
	for (let match = pattern.exec(text); match; match = pattern.exec(text)) yield [match[0], match.index];
}

const WHITE = /^\s+$/u;

/** One cluster, normalised: the same function serves the query and the text. */
function foldCluster(cluster: string): string {
	if (WHITE.test(cluster)) return " ";
	return cluster.normalize("NFKD").toLowerCase().replace(/ς/g, "σ").replace(/ı/g, "i").replace(/i̇/g, "i");
}

/**
 * `text` normalised for find, with, for each unit of the result, the offsets in `text` of the cluster it came from
 * (`from`, `to`) and whether it is that cluster's first unit (`starts`). Runs of white space fold to one space.
 */
export function foldForFind(text: string): { folded: string; from: number[]; to: number[]; starts: boolean[] } {
	let folded = "";
	const from: number[] = [];
	const to: number[] = [];
	const starts: boolean[] = [];
	for (const [cluster, at] of clusters(text)) {
		const units = foldCluster(cluster);
		if (units === " " && folded.endsWith(" ")) continue;
		for (let unit = 0; unit < units.length; unit++) {
			from.push(at);
			to.push(at + cluster.length);
			starts.push(unit === 0);
		}
		folded += units;
	}
	return { folded, from, to, starts };
}

/** Text folded once by {@link foldForFind}, to search for many queries. */
export type FoldedText = ReturnType<typeof foldForFind> & { text: string; length: number };

export function foldText(text: string): FoldedText {
	return { ...foldForFind(text), text, length: text.length };
}

/** The folded form of a query, or "" for a query of white space only. */
export function foldQuery(query: string): string {
	const needle = foldForFind(query).folded;
	return needle.trim() ? needle : "";
}

/** Non-overlapping matches of a folded query in folded text, as [start, end) offsets of whole clusters of the text. */
export function matchFolded(text: FoldedText, needle: string): [number, number][] {
	if (!needle) return [];
	const { folded, from, to, starts } = text;
	const matches: [number, number][] = [];
	for (let at = folded.indexOf(needle); at !== -1; ) {
		const end = at + needle.length;
		// Whole clusters only: the match starts at a cluster's first unit and ends where the next cluster starts.
		if (starts[at] && (end === folded.length || starts[end])) {
			matches.push([from[at] ?? 0, to[end - 1] ?? text.length]);
			at = folded.indexOf(needle, end);
		} else at = folded.indexOf(needle, at + 1);
	}
	return matches;
}

/** Non-overlapping matches of `query` in `text`, as [start, end) offsets of whole clusters of `text`. */
export function findMatches(text: string, query: string): [number, number][] {
	return matchFolded(foldText(text), foldQuery(query));
}
