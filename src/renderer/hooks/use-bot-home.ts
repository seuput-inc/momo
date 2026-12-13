/**
 * Host-authoritative bot Home read (`botHome`, #140): workers (with linked item metadata and live activity),
 * live item activity lines (including todo progress and model), ranked routines and identity summary,
 * served with one identical schema for both local and paired-remote bots.
 *
 * Falls back cleanly to `itemsLive` + `bot.workers` when paired with an older host that predates `botHome`.
 */
import { useEffect, useMemo, useState } from "react";
import type { Bot, BotWorker, BotWorkerLive } from "../../shared/bots";
import type { ItemsV2Reply } from "../../shared/items-v2";
import { queryItems } from "../stores/item-query";
import { LIVE_REVIEW_MS } from "./use-live-review";

/** A clock read again within this of the one shown keeps the one shown: the read's own trip does not move it. */
const CLOCK_SLACK_MS = 3_000;

/** One item's second line, as the host said it. */
export interface ItemLiveLine extends Omit<BotWorkerLive, "elapsed"> {
	/** When its worker's turn started, on this computer's clock. */
	since?: number;
}

type LiveRow = ItemsV2Reply<{ protocol: 2; action: "itemsLive"; bot: string }>["live"][number];

function itemLiveLines(rows: readonly LiveRow[], before: ReadonlyMap<string, ItemLiveLine>, now: number) {
	const lines = new Map<string, ItemLiveLine>();
	for (const { item, elapsed, ...activity } of rows) {
		const shown = before.get(item)?.since;
		const read = elapsed === undefined ? undefined : now - elapsed;
		const since = read !== undefined && shown !== undefined && Math.abs(read - shown) < CLOCK_SLACK_MS ? shown : read;
		lines.set(item, { ...activity, since });
	}
	return lines;
}

/** After a failed read (link down or transient host error), wait before retrying. */
const RETRY_MS = 30_000;
/** Refresh working sessions once a second. Keep quiet homes on the review clock. */
const METER_MS = 1_000;

export type BotHomeReply = ItemsV2Reply<{ protocol: 2; action: "botHome"; bot: string }>;
export type BotHomeRoutine = BotHomeReply["routines"][number];
export type BotHomeBackgroundTask = NonNullable<BotHomeReply["backgroundTasks"]>[number];
export type BotHomeIdentity = BotHomeReply["identity"];

export interface BotHomeModel {
	fresh: boolean;
	workers: readonly BotWorker[];
	liveByItem: ReadonlyMap<string, ItemLiveLine>;
	/** Null while not yet read from a current host (or on a legacy host), letting `Routines` use `useSchedulesOf`. */
	routines: readonly BotHomeRoutine[] | null;
	backgroundTasks: readonly BotHomeBackgroundTask[];
	identity: BotHomeIdentity | null;
	authoritative: boolean;
}

const NO_LIVE: ReadonlyMap<string, ItemLiveLine> = new Map();
const NO_BACKGROUND: readonly BotHomeBackgroundTask[] = [];

interface SnapshotState {
	fresh: boolean;
	key: string;
	workers: readonly BotWorker[] | null;
	liveByItem: ReadonlyMap<string, ItemLiveLine>;
	routines: readonly BotHomeRoutine[] | null;
	backgroundTasks: readonly BotHomeBackgroundTask[];
	identity: BotHomeIdentity | null;
	authoritative: boolean;
}

// Older hosts may omit the rate while a tool runs. Never carry it across
// an idle worker, a changed item, or a turn whose elapsed clock restarted.
function workingRates(workers: readonly BotWorker[], previous: readonly BotWorker[] | null | undefined) {
	if (!previous) return workers;
	const bySession = new Map(previous.map(worker => [worker.session, worker]));
	return workers.map(worker => {
		const live = worker.live;
		if (worker.state !== "working" || live?.phase !== "tool_running" || live.tokensPerSecond) return worker;
		const prior = bySession.get(worker.session);
		if (prior?.state !== "working" || prior.itemId !== worker.itemId || !prior.live?.tokensPerSecond) return worker;
		if (live.elapsed !== undefined && live.elapsed < (prior.live.elapsed ?? 0)) return worker;
		const { tokensPerSecond, estimatedRate } = prior.live;
		return { ...worker, live: { ...live, tokensPerSecond, estimatedRate } };
	});
}

export function useBotHome(
	bot: Bot,
	options: {
		online: boolean;
		active: boolean;
		hasRunningWork: boolean;
		refreshKey?: string;
	},
): BotHomeModel {
	const { online, active, hasRunningWork, refreshKey = "" } = options;
	const [snap, setSnap] = useState<SnapshotState>();
	const key = JSON.stringify([bot.device ?? null, bot.id]);
	const enabled = online && active;

	// A pending poll does not end a working turn. Expire unconfirmed item
	// readings when no working session backs the snapshot.
	useEffect(() => {
		if (!snap?.fresh) return;
		const expire = () => setSnap(prev => (prev === snap ? { ...snap, fresh: false } : prev));
		if (!enabled) {
			expire();
			return;
		}
		if (snap.workers?.some(worker => worker.state === "working")) return;
		if (!Array.from(snap.liveByItem.values()).some(line => line.tokensPerSecond)) return;
		const timer = setTimeout(expire, 2 * METER_MS);
		return () => clearTimeout(timer);
	}, [enabled, snap]);

	useEffect(() => {
		if (!enabled) return;
		void refreshKey;
		let alive = true;
		let timer: ReturnType<typeof setTimeout> | undefined;
		let reading = false;
		const schedule = (ms: number) => {
			clearTimeout(timer);
			timer = setTimeout(ask, ms);
		};
		async function ask() {
			if (!alive || reading) return;
			if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
			if (typeof window === "undefined" || !window.omp?.bots?.itemsV2) return;
			reading = true;
			try {
				const reply = await queryItems(bot.device ?? null, { protocol: 2, action: "botHome", bot: bot.id });
				if (!alive) return;
				const now = Date.now();
				setSnap(prev => ({
					key,
					fresh: true,
					workers: workingRates(reply.workers, prev?.key === key && prev.fresh ? prev.workers : null),
					liveByItem: itemLiveLines(reply.live, prev?.key === key ? prev.liveByItem : NO_LIVE, now),
					routines: reply.legacy ? null : reply.routines,
					backgroundTasks: reply.backgroundTasks ?? NO_BACKGROUND,
					identity: reply.identity,
					authoritative: !reply.legacy,
				}));
				const working = reply.live.length > 0 || reply.workers.some(w => w.state === "working");
				const runningNow = hasRunningWork || working || (reply.backgroundTasks?.length ?? 0) > 0;
				if (!reply.legacy && runningNow) schedule(working ? METER_MS : LIVE_REVIEW_MS);
			} catch {
				// Older paired host (or test mock) without `botHome`: fall back to `itemsLive` when work is running.
				if (!alive) return;
				if (hasRunningWork) {
					try {
						const liveReply = await queryItems(bot.device ?? null, {
							protocol: 2,
							action: "itemsLive",
							bot: bot.id,
						});
						if (!alive) return;
						const now = Date.now();
						setSnap(prev => ({
							key,
							fresh: true,
							workers: null,
							liveByItem: itemLiveLines(liveReply.live, prev?.key === key ? prev.liveByItem : NO_LIVE, now),
							routines: null,
							backgroundTasks: NO_BACKGROUND,
							identity: null,
							authoritative: false,
						}));
						if (!liveReply.legacy) schedule(liveReply.live.length ? METER_MS : LIVE_REVIEW_MS);
						return;
					} catch {
						// Fall through to retry timer.
					}
				}
				if (alive) {
					// Keep the last known activity and counters, but a past rate is no longer live.
					setSnap(prev => (prev?.key === key ? { ...prev, fresh: false } : prev));
					schedule(RETRY_MS);
				}
			} finally {
				reading = false;
			}
		}
		const shown = () => {
			if (typeof document !== "undefined" && document.visibilityState !== "hidden") schedule(0);
		};
		if (typeof document !== "undefined") document.addEventListener("visibilitychange", shown);
		void ask();
		return () => {
			alive = false;
			clearTimeout(timer);
			if (typeof document !== "undefined") document.removeEventListener("visibilitychange", shown);
		};
	}, [bot.device, bot.id, enabled, hasRunningWork, key, refreshKey]);

	return useMemo(() => {
		const current = snap?.key === key ? snap : undefined;
		return {
			fresh: enabled && Boolean(current?.fresh),
			workers: current?.workers ?? bot.workers ?? [],
			liveByItem: current?.liveByItem ?? NO_LIVE,
			routines: current?.routines ?? null,
			backgroundTasks: current?.backgroundTasks ?? NO_BACKGROUND,
			identity: current?.identity ?? null,
			authoritative: current?.authoritative ?? false,
		};
	}, [bot.workers, enabled, key, snap]);
}
