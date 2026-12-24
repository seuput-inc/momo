/** `sessions.paceRows`: a session's pace folded page by page, as the core reads its journal (`sessions/pace.rs`). */
import { type PaceFold, paceFold } from "../session-pace-core";
import type { HelperMethods } from "./dispatch";

/** Folds kept for the lines a journal grows by, the least recently used dropped first; one of 60,000 entries is a few MB. */
const KEPT = 64;
const folds = new Map<string, PaceFold>();

export const methods: HelperMethods = {
	/**
	 * `{fold, reset, rows, last}`: `rows`, journal lines as the core cut them down, go into the fold named `fold`, a new
	 * one when `reset`. `{pace}` after the `last` page, `{}` before it, `{unknown: true}` when the fold is not here any
	 * more (this worker started again, or 64 others came since): the core then sends the journal from its start.
	 */
	"sessions.paceRows": async params => {
		const { fold: id, reset, rows, last } = (params ?? {}) as Record<string, unknown>;
		if (typeof id !== "string" || !id || typeof rows !== "string") throw new Error("Invalid pace page");
		const fold = reset === true ? paceFold() : folds.get(id);
		// Out while it is read: a fold a bad line left half-advanced is never used again.
		folds.delete(id);
		if (!fold) return { unknown: true };
		for (const row of rows.split("\n")) if (row) fold.add(row);
		folds.set(id, fold);
		for (const oldest of folds.keys()) {
			if (folds.size <= KEPT) break;
			folds.delete(oldest);
		}
		return last === true ? { pace: fold.result() } : {};
	},
};
