/**
 * The Find bar itself (TranscriptFind.tsx loads it on the first ⌘F, so a phone's first screen never carries it): the
 * field, "n/m", previous, next and close; the count and steps over the loaded rows' text (`transcript-find.ts`), the
 * mounted rows' matches marked with CSS highlights (`::highlight(omp-find)`, `omp-find-active`).
 */
import { type RefObject, useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useT } from "../../../lib/i18n";
import { whenIdle } from "../../../lib/idle";
import { FindBar } from "../../common";
import { clearBarMarks, setBarMarks } from "./find-marks";
import { setFindQuery } from "./find-query";
import { revealInNestedBoxes } from "./find-reveal";
import type { TranscriptFindProps } from "./TranscriptFind";
import {
	type FindHit,
	findHits,
	findScrollDelta,
	type KeptHit,
	keptHitIndex,
	prepareRow,
	rowRanges,
	startingHit,
} from "./transcript-find";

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
	const hits = useMemo(() => findHits(rows, query), [rows, query]);
	const hitsRef = useRef<readonly FindHit[]>(hits);
	hitsRef.current = hits;
	/** A step asked for its match to be brought mid-view once its row is mounted. */
	const placeRef = useRef(false);

	// Rows the virtualizer has not mounted are read drawn off screen, once each (transcript-find.ts): draw them in idle
	// moments while the bar is open, newest first, so the first query rarely waits for them.
	useEffect(() => {
		let next = rows.length - 1;
		let cancel = () => {};
		const step = () => {
			const until = performance.now() + 8;
			while (next >= 0 && performance.now() < until) {
				const row = rows[next--];
				if (row) prepareRow(row);
			}
			if (next >= 0) cancel = whenIdle(step, 500);
		};
		cancel = whenIdle(step, 500);
		return () => cancel();
	}, [rows]);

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
			placeRef.current = true;
			showRow(hit.row);
		},
		[showRow],
	);

	// A new query starts from the reader's place; the same query keeps its match while rows come and go.
	// biome-ignore lint/correctness/useExhaustiveDependencies: only a new query restarts the search
	useEffect(() => {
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

	const status = !query.trim() ? "" : hits.length === 0 ? t("chat.find.none") : `${active + 1}/${hits.length}`;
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
