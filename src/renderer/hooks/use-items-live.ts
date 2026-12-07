/**
 * What the workers of a bot's items in progress do now, read from the bot's host (#109, the core's `itemsLive`): the
 * tool each one's running turn calls, what on, the model it runs on and its turn's clock. The core reads each worker's
 * own session, so this holds for a worker whichever chat opened it, on any backend, and on a paired host's bot alike
 * (main's review list, which the row reads too, holds only the children of the chat the panel follows, and a paired
 * host's bot carries no workers here). Asked while a row shows one in progress and the window is in view.
 */
import { useEffect, useState } from "react";
import type { ItemsV2Reply } from "../../shared/items-v2";
import { queryItems } from "../stores/item-query";
import { LIVE_REVIEW_MS } from "./use-live-review";

/** After a read that failed (a host whose version has no such read, a link down), the next ask waits this long. */
const LIVE_RETRY_MS = 30_000;
/** A clock read again within this of the one shown keeps the one shown: the read's own trip does not move it. */
const CLOCK_SLACK_MS = 3_000;

/** One item's second line, as the host said it. */
export interface ItemLiveLine {
	tool?: string;
	detail?: string;
	/** Current turn phase (`thinking`, `responding`, `compacting`, `awaiting_approval`, etc.). */
	phase?: string;
	/** `provider/id`. */
	model?: string;
	/** Plan progress (`"done/total"`) from the worker's `todoPhases`. */
	progress?: string;
	/** When its worker's turn started, on this computer's clock. */
	since?: number;
}

const NONE: ReadonlyMap<string, ItemLiveLine> = new Map();

type LiveRow = ItemsV2Reply<{ protocol: 2; action: "itemsLive"; bot: string }>["live"][number];

function linesOf(rows: readonly LiveRow[], before: ReadonlyMap<string, ItemLiveLine>, now: number) {
	const lines = new Map<string, ItemLiveLine>();
	for (const { item, tool, detail, model, elapsed } of rows) {
		const shown = before.get(item)?.since;
		const read = elapsed === undefined ? undefined : now - elapsed;
		const since = read !== undefined && shown !== undefined && Math.abs(read - shown) < CLOCK_SLACK_MS ? shown : read;
		lines.set(item, { tool, detail, model, since });
	}
	return lines;
}

/** Item id → its live line, for `bot` on `device` (undefined: this computer); asked only while `asks`. */
export function useItemsLive(
	bot: string,
	device: string | undefined,
	asks: boolean,
): ReadonlyMap<string, ItemLiveLine> {
	const [lines, setLines] = useState<{ key: string; lines: ReadonlyMap<string, ItemLiveLine> }>();
	const key = JSON.stringify([device ?? null, bot]);
	useEffect(() => {
		if (!asks) return;
		let alive = true;
		let timer: ReturnType<typeof setTimeout> | undefined;
		let reading = false;
		const schedule = (ms: number) => {
			clearTimeout(timer);
			timer = setTimeout(ask, ms);
		};
		async function ask() {
			if (!alive || reading) return;
			if (document.visibilityState === "hidden") return;
			reading = true;
			try {
				const reply = await queryItems(device ?? null, { protocol: 2, action: "itemsLive", bot });
				if (!alive) return;
				const now = Date.now();
				setLines(last => ({ key, lines: linesOf(reply.live, last?.key === key ? last.lines : NONE, now) }));
				if (!reply.legacy) schedule(LIVE_REVIEW_MS);
			} catch {
				if (alive) {
					setLines(undefined);
					schedule(LIVE_RETRY_MS);
				}
			} finally {
				reading = false;
			}
		}
		const shown = () => {
			if (document.visibilityState !== "hidden") schedule(0);
		};
		document.addEventListener("visibilitychange", shown);
		void ask();
		return () => {
			alive = false;
			clearTimeout(timer);
			document.removeEventListener("visibilitychange", shown);
		};
	}, [asks, bot, device, key]);
	return asks && lines?.key === key ? lines.lines : NONE;
}
