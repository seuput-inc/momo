/**
 * Host-authoritative bot Home read (`botHome`, #140): workers (with linked item metadata and live activity),
 * live item activity lines (including todo progress and model), ranked routines and identity summary,
 * served with one identical schema for both local and paired-remote bots.
 *
 * Falls back cleanly to `itemsLive` + `bot.workers` when paired with an older host that predates `botHome`.
 */
import { useEffect, useMemo, useState } from "react";
import { type Bot, type BotWorker, type BotWorkerLive, workerKey } from "../../shared/bots";
import { ipcErrorCode } from "../../shared/ipc-error-codes";
import type { ItemsV2Reply, RateWorker } from "../../shared/items-v2";
import { errorDetail } from "../lib/error-detail";
import { pageKey } from "../lib/page-tab-memory";
import { queryItems } from "../stores/item-query";
import { LIVE_REVIEW_MS } from "./use-live-review";

/** A clock read again within this of the one shown keeps the one shown: the read's own trip does not move it. */
const CLOCK_SLACK_MS = 3_000;

/** One item's second line, as the host said it. */
export interface ItemLiveLine extends Omit<BotWorkerLive, "elapsed"> {
	/** The session it speaks for (its file, else its tab); an older host may leave it out. */
	session?: string;
	/** When its worker's turn started, on this computer's clock. */
	since?: number;
}

/** A worker with its own turn's clock on this computer. */
export interface HomeWorker extends BotWorker {
	live?: BotWorkerLive & { since?: number };
}

type LiveRow = ItemsV2Reply<{ protocol: 2; action: "itemsLive"; bot: string }>["live"][number];

/** When a turn read as `elapsed` long started, by this computer's clock; the one shown (`shown`) while it agrees. */
function turnStart(elapsed: number | undefined, shown: number | undefined, now: number): number | undefined {
	const read = elapsed === undefined ? undefined : now - elapsed;
	return read !== undefined && shown !== undefined && Math.abs(read - shown) < CLOCK_SLACK_MS ? shown : read;
}

function itemLiveLines(rows: readonly LiveRow[], before: ReadonlyMap<string, ItemLiveLine>, now: number) {
	const lines = new Map<string, ItemLiveLine>();
	for (const { item, elapsed, ...activity } of rows) {
		lines.set(item, { ...activity, since: turnStart(elapsed, before.get(item)?.since, now) });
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
	/** The host counts all active workers before trimming the roster for display. */
	activeWorkers?: number;
	fresh: boolean;
	workers: readonly HomeWorker[];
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
	activeWorkers?: number;
	fresh: boolean;
	key: string;
	workers: readonly HomeWorker[] | null;
	liveByItem: ReadonlyMap<string, ItemLiveLine>;
	routines: readonly BotHomeRoutine[] | null;
	backgroundTasks: readonly BotHomeBackgroundTask[];
	identity: BotHomeIdentity | null;
	authoritative: boolean;
}

function workerClocks(
	workers: readonly BotWorker[],
	previous: readonly HomeWorker[] | null | undefined,
	now: number,
): readonly HomeWorker[] {
	const before = new Map(previous?.map(worker => [workerKey(worker), worker.live?.since]));
	return workers.map(worker => {
		const since = turnStart(worker.live?.elapsed, before.get(workerKey(worker)), now);
		return since === undefined ? worker : { ...worker, live: { ...worker.live, since } };
	});
}

// Older hosts may omit the rate while a tool runs. Never carry it across
// an idle worker, a changed item, or a turn whose elapsed clock restarted.
function workingRates<T extends RateWorker>(workers: readonly T[], previous: readonly T[] | null | undefined) {
	if (!previous) return workers;
	const before = new Map(previous.map(worker => [workerKey(worker), worker]));
	return workers.map(worker => {
		const live = worker.live;
		if (worker.state !== "working" || live?.phase !== "tool_running" || live.tokensPerSecond) return worker;
		const prior = before.get(workerKey(worker));
		if (prior?.state !== "working" || prior.itemId !== worker.itemId || !prior.live?.tokensPerSecond) return worker;
		if (live.elapsed !== undefined && live.elapsed < (prior.live.elapsed ?? 0)) return worker;
		const { tokensPerSecond, estimatedRate } = prior.live;
		return { ...worker, live: { ...live, tokensPerSecond, estimatedRate } };
	});
}

/** One visible read at a time. Its result determines the next delay, or stops the clock until shown again. */
function pollBot(read: (current: () => boolean) => Promise<number | undefined>, failed: () => void) {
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
			const delay = await read(() => alive);
			if (alive && delay !== undefined) schedule(delay);
		} catch {
			if (alive) {
				failed();
				schedule(RETRY_MS);
			}
		} finally {
			reading = false;
		}
	}
	const shown = () => {
		if (document.visibilityState !== "hidden") schedule(0);
	};
	if (typeof document !== "undefined") document.addEventListener("visibilitychange", shown);
	void ask();
	return () => {
		alive = false;
		clearTimeout(timer);
		if (typeof document !== "undefined") document.removeEventListener("visibilitychange", shown);
	};
}

/** A group with no open list only needs to follow tasks that do not appear in session summaries. */
export function watchBotBackground({ id, device }: Bot, publish: (count: number) => void) {
	return pollBot(
		async current => {
			const reply = await queryItems(device ?? null, { protocol: 2, action: "botHome", bot: id });
			if (!current()) return;
			const count = reply.backgroundTasks?.length ?? 0;
			publish(count);
			if (count && !reply.legacy) return LIVE_REVIEW_MS;
		},
		() => publish(0),
	);
}

/** The meter never needs Home's activity lines, background jobs, schedules or identity. */
export function useBotRates({ id, device }: Bot, online: boolean): readonly RateWorker[] | null {
	const [snap, setSnap] = useState<{ key: string; workers: readonly RateWorker[] }>();
	const key = pageKey(id, device);
	useEffect(() => {
		if (!online) {
			setSnap(undefined);
			return;
		}
		let action: "botRates" | "botHome" = "botRates";
		return pollBot(
			async current => {
				const reply = await queryItems(device ?? null, { protocol: 2, action, bot: id }).catch(error => {
					// An older core refuses the new action. Remember it only for this poll's lifetime.
					if (
						!current() ||
						action !== "botRates" ||
						ipcErrorCode(error) ||
						errorDetail(error) !== "Invalid protocol 2 item query."
					)
						throw error;
					action = "botHome";
					return queryItems(device ?? null, { protocol: 2, action, bot: id });
				});
				if (!current()) return;
				if (reply.bot !== id || !Array.isArray(reply.workers)) throw new Error("Invalid bot rates reply");
				setSnap(prev => ({
					key,
					workers: workingRates(reply.workers, prev?.key === key ? prev.workers : undefined),
				}));
				if (!reply.legacy) return reply.workers.some(w => w.state === "working") ? METER_MS : LIVE_REVIEW_MS;
			},
			() => setSnap(undefined),
		);
	}, [device, id, key, online]);
	return online && snap?.key === key ? snap.workers : null;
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
	const key = pageKey(bot.id, bot.device);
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
		async function read(current: () => boolean) {
			try {
				const reply = await queryItems(bot.device ?? null, { protocol: 2, action: "botHome", bot: bot.id });
				if (!current()) return;
				const now = Date.now();
				setSnap(prev => {
					const shown = prev?.key === key ? prev : undefined;
					const workers = workerClocks(reply.workers, shown?.workers, now);
					return {
						key,
						fresh: true,
						activeWorkers: reply.activeWorkers,
						workers: workingRates(workers, shown?.fresh ? shown.workers : null),
						liveByItem: itemLiveLines(reply.live, shown?.liveByItem ?? NO_LIVE, now),
						routines: reply.legacy ? null : reply.routines,
						backgroundTasks: reply.backgroundTasks ?? NO_BACKGROUND,
						identity: reply.identity,
						authoritative: !reply.legacy,
					};
				});
				const working =
					(reply.activeWorkers ?? 0) > 0 ||
					reply.live.length > 0 ||
					reply.workers.some(w => w.state === "working");
				const runningNow = hasRunningWork || working || (reply.backgroundTasks?.length ?? 0) > 0;
				if (!reply.legacy && runningNow) return working ? METER_MS : LIVE_REVIEW_MS;
			} catch (error) {
				// Older paired host (or test mock) without `botHome`: fall back to `itemsLive` when work is running.
				if (!current() || !hasRunningWork) throw error;
				const liveReply = await queryItems(bot.device ?? null, { protocol: 2, action: "itemsLive", bot: bot.id });
				if (!current()) return;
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
				if (!liveReply.legacy) return liveReply.live.length ? METER_MS : LIVE_REVIEW_MS;
			}
		}
		return pollBot(read, () => {
			// Keep the last known activity and counters, but a past rate is no longer live.
			setSnap(prev => (prev?.key === key ? { ...prev, fresh: false } : prev));
		});
	}, [bot.device, bot.id, enabled, hasRunningWork, key, refreshKey]);

	return useMemo(() => {
		const current = snap?.key === key ? snap : undefined;
		return {
			fresh: enabled && Boolean(current?.fresh),
			activeWorkers: current?.activeWorkers,
			workers: current?.workers ?? bot.workers ?? [],
			liveByItem: current?.liveByItem ?? NO_LIVE,
			routines: current?.routines ?? null,
			backgroundTasks: current?.backgroundTasks ?? NO_BACKGROUND,
			identity: current?.identity ?? null,
			authoritative: current?.authoritative ?? false,
		};
	}, [bot.workers, enabled, key, snap]);
}
