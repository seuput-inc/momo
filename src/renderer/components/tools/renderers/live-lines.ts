/**
 * A live command's output as numbered lines, carried from one streamed update to the next.
 *
 * Every update repeats the whole output so far (stock's `OutputSink.preview`, pi-coding-agent
 * tools/streaming-output.ts): it grows at its end, a progress line redrawn in place (`\r`) changes
 * only its last line, and past the inline cap (50 KB by default) the body becomes the first 20 KB, a
 * `[…Nln elided…]` marker whose count moves, and a tail whose oldest lines leave as new ones come.
 * Splitting the whole text on every update walked every line of a long log each frame and renumbered
 * every line once the tail began to slide, so each one drew again. These keep the complete lines
 * already split, split only what follows the part that still stands, and give each line a number it
 * keeps while it stays: a line the stage already drew is never drawn again.
 */
export interface LiveLines {
	/** The text these lines split. */
	readonly text: string;
	/**
	 * Complete lines (each ended by "\n" in `text`): this snapshot's are `[0, count)`. An append adds to
	 * the same array, so a newer snapshot may hold more; entries below `count` never change.
	 */
	readonly lines: readonly string[];
	/** Each complete line's number, rising, parallel to `lines`. */
	readonly ids: readonly number[];
	readonly count: number;
	/** The open last line after the last "\n" (empty when the text ends with one), and its number. */
	readonly tail: string;
	readonly tailId: number;
}

/** Lines that may be new between the part that stands and the old lines that follow (stock's marker is one). */
const MAX_INSERTED = 2;
/** Whole-run comparisons tried before the lines after a change are numbered by position. */
const MAX_TRIES = 8;
const NEWLINE = 10;

function snapshot(text: string, lines: string[], ids: number[], rest: string, nextId: number): LiveLines {
	const added = rest.split("\n");
	const tail = added.pop() ?? "";
	let id = nextId;
	for (const line of added) {
		lines.push(line);
		ids.push(id++);
	}
	return { text, lines, ids, count: lines.length, tail, tailId: id };
}

/** True when `line` followed by "\n" stands in `text` at `at`. */
function lineAt(text: string, line: string, at: number): boolean {
	return text.charCodeAt(at + line.length) === NEWLINE && text.startsWith(line, at);
}

/**
 * The lines of `text`, reusing `previous` (the same output one update earlier): its complete lines
 * that still stand are not split again, and every line keeps its number while it stays.
 */
export function splitLiveLines(text: string, previous?: LiveLines | null): LiveLines {
	if (!previous) return snapshot(text, [], [], text, 0);
	if (text === previous.text) return previous;
	const standing = previous.text.length - previous.tail.length;
	// Grown at its end or its last line redrawn: every complete line stands, only what follows is split.
	if (text.length >= standing && text.startsWith(previous.text.slice(0, standing))) {
		if (previous.lines.length === previous.count) {
			// Still the newest snapshot of these arrays: extend them in place.
			return snapshot(
				text,
				previous.lines as string[],
				previous.ids as number[],
				text.slice(standing),
				previous.tailId,
			);
		}
		return snapshot(
			text,
			previous.lines.slice(0, previous.count),
			previous.ids.slice(0, previous.count),
			text.slice(standing),
			previous.tailId,
		);
	}
	// The complete lines the text still starts with (stock's kept head).
	let kept = 0;
	let offset = 0;
	while (kept < previous.count && lineAt(text, previous.lines[kept] ?? "", offset)) {
		offset += (previous.lines[kept] ?? "").length + 1;
		kept++;
	}
	// Where each of the next few lines starts: up to MAX_INSERTED of them may be new (the marker).
	const starts = [offset];
	for (let index = 0; index < MAX_INSERTED; index++) {
		const end = text.indexOf("\n", starts[index]);
		if (end < 0) break;
		starts.push(end + 1);
	}
	// The old lines from `j` on, whole and in order, after `inserted` new lines: the tail that slid.
	let tries = 0;
	let oldOffset = offset;
	for (let j = kept; j < previous.count && tries < MAX_TRIES; j++) {
		const line = previous.lines[j] ?? "";
		// A new line takes the number of a line that left, so numbers keep rising: no more new lines than left.
		for (let inserted = 0; inserted < starts.length && inserted <= j - kept && tries < MAX_TRIES; inserted++) {
			if (inserted === 0 && j === kept) continue;
			const at = starts[inserted] ?? offset;
			if (!lineAt(text, line, at)) continue;
			tries++;
			const run = standing - oldOffset;
			if (!text.startsWith(previous.text.slice(oldOffset, standing), at)) continue;
			const lines = previous.lines.slice(0, kept);
			const ids = previous.ids.slice(0, kept);
			for (let index = 0; index < inserted; index++) {
				lines.push(text.slice(starts[index], (starts[index + 1] ?? 0) - 1));
				ids.push(previous.ids[kept + index] ?? 0);
			}
			for (let index = j; index < previous.count; index++) {
				lines.push(previous.lines[index] ?? "");
				ids.push(previous.ids[index] ?? 0);
			}
			// What follows continues the old open line, under its number.
			return snapshot(text, lines, ids, text.slice(at + run), previous.tailId);
		}
		oldOffset += line.length + 1;
	}
	// Anything else: the lines after the change take the numbers their positions had, as a fresh split would.
	const lines = previous.lines.slice(0, kept);
	const ids = previous.ids.slice(0, kept);
	const added = text.slice(offset).split("\n");
	const tail = added.pop() ?? "";
	const numberAt = (index: number) =>
		index < previous.count ? (previous.ids[index] ?? 0) : previous.tailId + (index - previous.count);
	for (const line of added) {
		ids.push(numberAt(lines.length));
		lines.push(line);
	}
	return { text, lines, ids, count: lines.length, tail, tailId: numberAt(lines.length) };
}

/** Every line, the open last one included, as `text.split("\n")` gives them. */
export function liveLineTexts(lines: LiveLines): string[] {
	return [...lines.lines.slice(0, lines.count), lines.tail];
}

/** Lines per block of a live terminal: a block whose lines all stand is drawn once and skipped after. */
export const LIVE_BLOCK_LINES = 64;

/** A run of lines whose numbers share one `LIVE_BLOCK_LINES`-wide range: `[from, to)` of `lines`, plus the open line. */
export interface LiveBlock {
	readonly key: number;
	readonly from: number;
	readonly to: number;
	readonly holdsTail: boolean;
}

/** The first index in `[from, to)` whose number is at least `id` (numbers rise). */
function firstAtLeast(ids: readonly number[], id: number, from: number, to: number): number {
	let low = from;
	let high = to;
	while (low < high) {
		const middle = (low + high) >>> 1;
		if ((ids[middle] ?? 0) < id) low = middle + 1;
		else high = middle;
	}
	return low;
}

/**
 * The blocks `lines` draws in, by line number, so a line never moves between blocks. Found by binary
 * search over the rising numbers: the cost grows with the number of blocks, not of lines.
 */
export function liveBlocks(lines: LiveLines, size = LIVE_BLOCK_LINES): LiveBlock[] {
	const blocks: LiveBlock[] = [];
	let from = 0;
	while (from < lines.count) {
		const key = Math.floor((lines.ids[from] ?? 0) / size);
		const to = firstAtLeast(lines.ids, (key + 1) * size, from + 1, lines.count);
		blocks.push({ key, from, to, holdsTail: false });
		from = to;
	}
	const tailKey = Math.floor(lines.tailId / size);
	const last = blocks.at(-1);
	if (last?.key === tailKey) blocks[blocks.length - 1] = { ...last, holdsTail: true };
	else blocks.push({ key: tailKey, from: lines.count, to: lines.count, holdsTail: true });
	return blocks;
}

/**
 * The last line of `text` with anything but whitespace on it, trimmed; "" when there is none. Read
 * from the end, so a long output costs its last lines, not a split of all of them.
 */
export function lastNonBlankLine(text: string): string {
	let end = text.length;
	while (end > 0) {
		const start = text.lastIndexOf("\n", end - 1) + 1;
		const line = text.slice(start, end).trim();
		if (line) return line;
		end = start - 1;
	}
	return "";
}
