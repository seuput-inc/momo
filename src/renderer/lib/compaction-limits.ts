/**
 * Per-model compaction limits (`compaction.modelThresholds`, omp 18.8.5+).
 *
 * Stock parses, validates and formats committed limits through the bridge.
 * Text drafts stay synchronous; no persisted compaction grammar lives here.
 * Where each model compacts is never computed here: `useCompactionPoints`
 * reads it from stock's own resolver through the bridge (`get_compaction_points`).
 */

import { useEffect, useState } from "react";
import type { CompactionPoint, CompactionPointsResult } from "../../shared/rpc-types";
import { useSessionStore } from "../stores/session";
import { formatTokens } from "./format";
import { useTabRpc } from "./tab-rpc";

export const MODEL_THRESHOLDS_PATH = "compaction.modelThresholds";

/** A persisted entry: a positive token count, or a percentage string like `"80%"`. */
export type CompactionLimit = number | string;

/** "Compacts at" text: `160.0k · 80%`, `90.0k`, or null when auto-compaction is off for the model. */
export function compactionPointValue(point: CompactionPoint, options?: { trimZero?: boolean }): string | null {
	if (point.tokens === undefined) return null;
	return point.percent !== undefined
		? `${formatTokens(point.tokens, options)} · ${point.percent}%`
		: formatTokens(point.tokens, options);
}

// By hand: the composer's context popover reads this on the first screen, which carries no zod.
const isPoint = (value: CompactionPoint | undefined): boolean =>
	typeof value?.source === "string" &&
	[value.tokens, value.percent].every(part => part === undefined || Number.isFinite(part)) &&
	(value.draft === undefined || typeof value.draft === "string");
function pointsOf(data: unknown): CompactionPointsResult | undefined {
	const result = data as Partial<CompactionPointsResult> | null;
	const known =
		Array.isArray(result?.models) &&
		Array.isArray(result.roles) &&
		result.models.every(entry => typeof entry?.selector === "string" && isPoint(entry.point)) &&
		result.roles.every(
			entry =>
				typeof entry?.role === "string" &&
				typeof entry.selector === "string" &&
				typeof entry.autoSelected === "boolean" &&
				isPoint(entry.point),
		);
	return known ? (result as CompactionPointsResult) : undefined;
}

export interface CompactionPoints {
	bySelector: ReadonlyMap<string, CompactionPoint>;
	byRole: ReadonlyMap<string, CompactionPointsResult["roles"][number]>;
}

/**
 * Where each available model and each role's model compacts, from stock's
 * resolver; re-read on config_update. Null while unknown, and always on an omp
 * whose live settings lack `compaction.modelThresholds` (before 18.8.5):
 * callers then show nothing. `selector` (`provider/id`) asks that model's point
 * alone and no roles, for a caller that shows only the session model's.
 */
export function useCompactionPoints(active = true, selector?: string | null): CompactionPoints | null {
	const tabRpc = useTabRpc();
	const sidecarReady = useSessionStore(state => state.status) === "ready";
	const [points, setPoints] = useState<CompactionPoints | null>(null);

	useEffect(() => {
		if (!active || !sidecarReady || selector === null) return undefined;
		let version = 0;
		const load = async () => {
			const current = ++version;
			try {
				const settings = await tabRpc.getSettings([MODEL_THRESHOLDS_PATH]);
				const values = settings.success ? (settings.data as { values?: object } | null)?.values : undefined;
				if (current !== version) return;
				if (!values || !Object.hasOwn(values, MODEL_THRESHOLDS_PATH)) {
					setPoints(null);
					return;
				}
				const res = await tabRpc.getCompactionPoints(selector);
				if (current !== version) return;
				const known = res.success ? pointsOf(res.data) : undefined;
				if (!known) return;
				setPoints({
					bySelector: new Map(known.models.map(entry => [entry.selector, entry.point])),
					byRole: new Map(known.roles.map(entry => [entry.role, entry])),
				});
			} catch {
				// Display-only: the last points (or none) stay; the next config_update retries.
			}
		};
		void load();
		const unsubscribe = window.omp.events.onConfigUpdate(() => void load());
		return () => {
			version++;
			unsubscribe();
		};
	}, [active, sidecarReady, selector, tabRpc]);

	// Points read while active belong to stock's own compaction: a tab on another backend (or none) names none.
	return active ? points : null;
}
