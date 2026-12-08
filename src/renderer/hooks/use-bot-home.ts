/**
 * Host-authoritative bot Home read (`botHome`, #140): workers (with linked item metadata and live activity),
 * live item activity lines (including todo progress and model), ranked routines and identity summary,
 * served with one identical schema for both local and paired-remote bots.
 *
 * Falls back cleanly to `itemsLive` + `bot.workers` when paired with an older host that predates `botHome`.
 */
import { useEffect, useMemo, useState } from "react";
import type { Bot, BotWorker } from "../../shared/bots";
import type { ItemsV2Reply } from "../../shared/items-v2";
import { queryItems } from "../stores/item-query";
import type { ItemLiveLine } from "./use-items-live";
import { LIVE_REVIEW_MS } from "./use-live-review";

/** After a failed read (link down or transient host error), wait before retrying. */
const RETRY_MS = 30_000;
/** Keep the shown turn start clock stable within network/poll jitter. */
const CLOCK_SLACK_MS = 3_000;

export type BotHomeReply = ItemsV2Reply<{ protocol: 2; action: "botHome"; bot: string }>;
export type BotHomeRoutine = BotHomeReply["routines"][number];
export type BotHomeBackgroundTask = NonNullable<BotHomeReply["backgroundTasks"]>[number];
export type BotHomeIdentity = BotHomeReply["identity"];

export interface BotHomeModel {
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

function stabilizeSince(previous: number | undefined, elapsed: number | undefined, now: number): number | undefined {
	if (elapsed === undefined) return undefined;
	const read = now - elapsed;
	return previous !== undefined && Math.abs(read - previous) < CLOCK_SLACK_MS ? previous : read;
}

function buildLiveMap(
	rows: readonly {
		item: string;
		tool?: string;
		detail?: string;
		phase?: string;
		model?: string;
		progress?: string;
		elapsed?: number;
	}[],
	before: ReadonlyMap<string, ItemLiveLine>,
	now: number,
): ReadonlyMap<string, ItemLiveLine> {
	const lines = new Map<string, ItemLiveLine>();
	for (const { item, tool, detail, phase, model, progress, elapsed } of rows) {
		const since = stabilizeSince(before.get(item)?.since, elapsed, now);
		lines.set(item, { tool, detail, phase, model, progress, since });
	}
	return lines;
}

interface SnapshotState {
	key: string;
	workers: readonly BotWorker[] | null;
	liveByItem: ReadonlyMap<string, ItemLiveLine>;
	routines: readonly BotHomeRoutine[] | null;
	backgroundTasks: readonly BotHomeBackgroundTask[];
	identity: BotHomeIdentity | null;
	authoritative: boolean;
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
					workers: reply.workers,
					liveByItem: buildLiveMap(reply.live, prev?.key === key ? prev.liveByItem : NO_LIVE, now),
					routines: reply.legacy ? null : reply.routines,
					backgroundTasks: reply.backgroundTasks ?? NO_BACKGROUND,
					identity: reply.identity,
					authoritative: !reply.legacy,
				}));
				const runningNow =
					hasRunningWork ||
					reply.workers.some(w => w.state === "working") ||
					reply.live.length > 0 ||
					(reply.backgroundTasks?.length ?? 0) > 0;
				if (!reply.legacy && runningNow) schedule(LIVE_REVIEW_MS);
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
							workers: null,
							liveByItem: buildLiveMap(liveReply.live, prev?.key === key ? prev.liveByItem : NO_LIVE, now),
							routines: null,
							backgroundTasks: NO_BACKGROUND,
							identity: null,
							authoritative: false,
						}));
						if (!liveReply.legacy) schedule(LIVE_REVIEW_MS);
						return;
					} catch {
						// Fall through to retry timer.
					}
				}
				if (alive) schedule(RETRY_MS);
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
			workers: current?.workers ?? bot.workers ?? [],
			liveByItem: current?.liveByItem ?? NO_LIVE,
			routines: current?.routines ?? null,
			backgroundTasks: current?.backgroundTasks ?? NO_BACKGROUND,
			identity: current?.identity ?? null,
			authoritative: current?.authoritative ?? false,
		};
	}, [bot.workers, key, snap]);
}
