/**
 * The Find bar itself (TranscriptFind.tsx loads it on the first ⌘F, so a phone's first screen never carries it): the
 * field, "n/m", previous, next and close; the count and steps over the loaded rows' text (`transcript-find.ts`), the
 * mounted rows' matches marked with CSS highlights (`::highlight(omp-find)`, `omp-find-active`).
 */
import { type RefObject, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useT } from "../../../lib/i18n";
import { FindBar } from "../../common";
import { clearBarMarks, setBarMarks } from "./find-marks";
import { foldQuery } from "./find-match";
import { setFindQuery } from "./find-query";
import { revealInNestedBoxes } from "./find-reveal";
import type { TranscriptFindProps } from "./TranscriptFind";
import {
	collectHits,
	type FindHit,
	findPrepared,
	findScrollDelta,
	type KeptHit,
	keptHitIndex,
	prepareFind,
	rowMatchCount,
	rowRanges,
	startingHit,
} from "./transcript-find";

/**
 * The main-thread budget find keeps: one slice of indexing and counting runs at most this long (a single row's drawing
 * is the only step that can run past it, once per message), then yields to input, scrolling and painting.
 */
export const SLICE_MS = 8;
/** How often a growing count is shown while rows are read. */
const SHOW_EVERY_MS = 100;

/** Row indexes ordered by distance from `anchor`: the rows nearest the reader are read first. */
export function nearestFirst(count: number, anchor: number): number[] {
	const order: number[] = [];
	const start = Math.min(Math.max(anchor, 0), Math.max(count - 1, 0));
	for (let distance = 0; order.length < count; distance++) {
		if (start + distance < count) order.push(start + distance);
		if (distance > 0 && start - distance >= 0) order.push(start - distance);
	}
	return order;
}

export default function TranscriptFindBar({
	tabId,
	rows,
	rowKeys,
	scrollerRef,
	firstRowInView,
	showRow,
	scrollBy,
	mountedKey,
	focusField,
	onClose,
}: TranscriptFindProps & { focusField: RefObject<(() => void) | null>; onClose: () => void }) {
	const t = useT();
	// This bar's own marks among every open bar's (find-marks.ts).
	const barId = useId();
	const [query, setQuery] = useState("");
	const [active, setActive] = useState(-1);
	const inputRef = useRef<HTMLInputElement>(null);
	const barRef = useRef<HTMLDivElement>(null);
	const needle = useMemo(() => foldQuery(query), [query]);
	// This query's count per message: filled in slices below, never in a keystroke's render.
	const counts = useMemo(() => (needle ? new WeakMap<object, number>() : null), [needle]);
	const [counted, setCounted] = useState(0);
	// biome-ignore lint/correctness/useExhaustiveDependencies: `counted` says the counts grew
	const { hits, pending } = useMemo(
		() =>
			counts
				? collectHits(rows, row => (row.kind === "message" ? counts.get(row.message) : 0))
				: { hits: [] as FindHit[], pending: 0 },
		[rows, counts, counted],
	);
	const searching = counts !== null && pending > 0;
	const hitsRef = useRef<readonly FindHit[]>(hits);
	hitsRef.current = hits;
	/** A step asked for its match to be brought mid-view once its row is mounted. */
	const placeRef = useRef(false);
	const firstRowRef = useRef(firstRowInView);
	firstRowRef.current = firstRowInView;

	// What drawing a row off screen needs loads when the bar opens (transcript-find.ts `prepareFind`).
	const [prepared, setPrepared] = useState(findPrepared);
	useEffect(() => {
		if (prepared) return;
		let live = true;
		prepareFind().then(
			() => live && setPrepared(true),
			error => console.warn("[find] could not load what drawing rows off screen needs", error),
		);
		return () => {
			live = false;
		};
	}, [prepared]);

	// The index and this query's counts are built in slices of at most SLICE_MS between which input, scrolling and
	// painting run: rows nearest the reader first, a row already drawn costs only its matching, and a new query or a
	// new row list drops the work in flight (the drawn rows stay indexed). The count shown grows as slices finish.
	useEffect(() => {
		if (!counts || !prepared) return;
		const order = nearestFirst(rows.length, firstRowRef.current());
		let at = 0;
		let changed = false;
		let shown = performance.now();
		let timer: ReturnType<typeof setTimeout> | undefined;
		const slice = () => {
			const until = performance.now() + SLICE_MS;
			while (at < order.length) {
				const row = rows[order[at++] ?? -1];
				if (!row || row.kind !== "message" || counts.has(row.message)) continue;
				counts.set(row.message, rowMatchCount(row, needle) ?? 0);
				changed = true;
				if (performance.now() >= until) break;
			}
			const done = at >= order.length;
			if (changed && (done || performance.now() - shown >= SHOW_EVERY_MS)) {
				changed = false;
				shown = performance.now();
				setCounted(value => value + 1);
			}
			if (!done) timer = setTimeout(slice, 0);
		};
		timer = setTimeout(slice, 0);
		return () => clearTimeout(timer);
	}, [rows, counts, needle, prepared]);

	useEffect(() => {
		const focus = () => {
			inputRef.current?.focus();
			inputRef.current?.select();
		};
		focus();
		focusField.current = focus;
		return () => {
			focusField.current = null;
			clearBarMarks(barId);
		};
	}, [focusField, barId]);

	// The current match as its row's key and place (Orca's kept match), so rows that arrive keep it the same match.
	const keptRef = useRef<KeptHit | null>(null);
	const rowKeysRef = useRef(rowKeys);
	rowKeysRef.current = rowKeys;
	const go = useCallback(
		(index: number) => {
			const hit = hitsRef.current[index];
			setActive(index);
			keptRef.current = hit ? { key: rowKeysRef.current[hit.row] ?? "", nth: hit.nth } : null;
			if (!hit) return;
			takeArrivalRef.current = false;
			placeRef.current = true;
			showRow(hit.row);
		},
		[showRow],
	);

	// A new query starts from the reader's place; the same query keeps its match while rows come and go. Its first
	// match is taken to as it arrives (the count grows in slices).
	const takeArrivalRef = useRef(false);
	// biome-ignore lint/correctness/useExhaustiveDependencies: only a new query restarts the search
	useEffect(() => {
		takeArrivalRef.current = true;
		go(startingHit(hitsRef.current, firstRowInView()));
	}, [query]);
	// Rows came or went: the kept match is found again by its key; a search that had none takes the first match that
	// arrives as its current one (marked, not scrolled to).
	// biome-ignore lint/correctness/useExhaustiveDependencies: a new hit list is what moves the kept match
	useLayoutEffect(() => {
		const kept = keptRef.current;
		if (kept) {
			const index = keptHitIndex(hits, rowKeys, kept);
			if (index >= 0) {
				if (index !== active) setActive(index);
				return;
			}
		}
		if (hits.length === 0) {
			if (active !== -1) setActive(-1);
			return;
		}
		const next = active < 0 || active >= hits.length ? startingHit(hits, firstRowInView()) : active;
		// The new query's first match to arrive: taken to, as a query whose matches were all counted at once was.
		if (takeArrivalRef.current) {
			go(next);
			return;
		}
		const hit = hits[next];
		keptRef.current = hit ? { key: rowKeys[hit.row] ?? "", nth: hit.nth } : null;
		if (next !== active) setActive(next);
	}, [hits]);

	const step = (direction: 1 | -1) => {
		const count = hitsRef.current.length;
		if (count === 0) return;
		go(active < 0 ? (direction > 0 ? 0 : count - 1) : (active + direction + count) % count);
	};

	// Mark the mounted rows' matches after every commit that moved rows; bring a stepped-to match mid-view.
	// biome-ignore lint/correctness/useExhaustiveDependencies: mountedKey stands for the mounted rows
	useLayoutEffect(() => {
		const scroller = scrollerRef.current;
		if (!scroller || !query.trim()) {
			clearBarMarks(barId);
			return;
		}
		const all: Range[] = [];
		let activeRange: Range | null = null;
		const hit = hits[active];
		for (const element of scroller.querySelectorAll<HTMLElement>("[data-index]")) {
			const ranges = rowRanges(element, query);
			all.push(...ranges);
			if (hit && Number(element.dataset.index) === hit.row && ranges.length > 0)
				activeRange = ranges[Math.min(hit.nth, ranges.length - 1)] ?? null;
		}
		setBarMarks(barId, all, activeRange);
		if (placeRef.current && activeRange) {
			placeRef.current = false;
			// A counted match is one the reader is taken to and sees: a closed <details> around it opens, as a folded
			// prompt does (find-text.ts counts what such a box holds).
			for (let box = activeRange.startContainer.parentElement; box && box !== scroller; box = box.parentElement)
				if (box.tagName === "DETAILS" && !(box as HTMLDetailsElement).open) (box as HTMLDetailsElement).open = true;
			revealInNestedBoxes(activeRange, scroller);
			const delta = findScrollDelta(
				activeRange.getBoundingClientRect(),
				scroller.getBoundingClientRect(),
				barRef.current?.getBoundingClientRect() ?? null,
			);
			if (Math.abs(delta) > 1) scrollBy(delta);
		}
	}, [active, hits, mountedKey, query, scrollBy, scrollerRef]);

	// Rows that fold text away (a long prompt) open while the bar finds a match in them.
	useEffect(() => {
		setFindQuery(tabId, query);
		return () => setFindQuery(tabId, "");
	}, [tabId, query]);

	// While rows are still being read the count grows and says so; "No results" only once every row was read.
	const status = !query.trim()
		? ""
		: hits.length === 0
			? searching
				? t("chat.find.searching")
				: t("chat.find.none")
			: `${active + 1}/${hits.length}${searching ? "…" : ""}`;
	return (
		<FindBar
			canStep={hits.length > 0}
			className="omp-floating absolute top-2 right-4 z-20 flex w-80 max-w-[calc(100%-2rem)] items-center gap-1 rounded-(--sc-radius-lg) border border-(--sc-border-subtle) p-1 shadow-(--sc-shadow-md)"
			closeLabel={t("chat.find.close")}
			data-transcript-find
			inputRef={inputRef}
			label={t("chat.find.label")}
			nextLabel={t("chat.find.next")}
			onClose={onClose}
			onQuery={setQuery}
			onStep={step}
			previousLabel={t("chat.find.previous")}
			query={query}
			ref={barRef}
			status={status}
		/>
	);
}
