/** Synchronous client of the core's notification windows, shared by desktop banners and Web Push. */
import { fillText } from "../shared/fill-text";
import type { IpcNotifyKind } from "../shared/ipc-types";
import type { UiLanguage } from "../shared/ui-language";
import { hub } from "./core/hub";
import { CoreError } from "./core/process";
import { MAIN_TEXT } from "./i18n-text";

export type NoticeKind = IpcNotifyKind;

/** Tab titles named in a summary's body before "+N more". */
const BODY_TITLES = 3;

export interface BatchNotice {
	title: string;
	body?: string;
	tabId?: string;
	kind?: NoticeKind;
}

export interface ShownNotice {
	title: string;
	body: string;
	/** The tab a click switches to; null for a notification about no tab. */
	tabId: string | null;
}

export interface BatchCounts {
	finished: number;
	failed: number;
	asks: number;
}

/** What a shown notice is, for a sink that needs more than its text (Web Push filters and ranks by kind). */
export interface ShownInfo {
	/** A lone event's kind; a summary's is its strongest member's. */
	kind: NoticeKind;
	/** The tally a summary banner reports; null for a lone event. */
	summary: BatchCounts | null;
}

interface Banner {
	close(): void;
}

export interface BatcherDeps {
	/** Show one notification for a window; `close` withdraws it. `info` is null for a notice with no `kind`. */
	show: (windowId: number, notice: ShownNotice, info: ShownInfo | null) => Banner;
	language: () => UiLanguage;
}

interface Summary {
	tabId: string;
	kind: NoticeKind;
	counts: BatchCounts;
	titles: string[];
}

function text(key: keyof typeof MAIN_TEXT, language: UiLanguage, params: Record<string, string | number>): string {
	return fillText(MAIN_TEXT[key][language], params);
}

/** Title and body of the summary banner; `titles` are the tab titles, most important first. */
export function formatBatchSummary(
	counts: BatchCounts,
	titles: readonly string[],
	language: UiLanguage,
): { title: string; body: string } {
	const parts: string[] = [];
	if (counts.finished > 0) {
		const key = counts.finished === 1 ? "batch.finished.one" : "batch.finished.other";
		parts.push(text(key, language, { count: counts.finished }));
	}
	if (counts.failed > 0) parts.push(text("batch.failed", language, { count: counts.failed }));
	if (counts.asks > 0) {
		const key = counts.asks === 1 ? "batch.needsYou.one" : "batch.needsYou.other";
		parts.push(text(key, language, { count: counts.asks }));
	}
	const list = titles.slice(0, BODY_TITLES).join(", ");
	const rest = titles.length - BODY_TITLES;
	return {
		title: parts.join(" · "),
		body: rest > 0 ? text("batch.more", language, { list, count: rest }) : list,
	};
}

export class NotificationBatcher {
	readonly #deps: BatcherDeps;
	/** Live sink handles only. The core owns the entries, deadlines, and decisions to replace them. */
	readonly #first = new Map<number, { banner?: Banner }>();
	#id: number | null = null;

	constructor(deps: BatcherDeps) {
		this.#deps = deps;
	}

	notify(windowId: number, notice: BatchNotice): void {
		const { kind, tabId, title } = notice;
		const action = hub().callOnce<"single" | "first" | null>(() => this.#instance(), "step", {
			op: "notify",
			windowId,
			kind,
			tabId,
			title,
		});
		if (action === null) return;
		const show = () =>
			this.#deps.show(
				windowId,
				{ title, body: notice.body ?? "", tabId: tabId ?? null },
				kind ? { kind, summary: null } : null,
			);
		if (action === "single") {
			show();
			return;
		}
		// A sink may make a nested hub call or close its window during show.
		const first: { banner?: Banner } = {};
		this.#first.set(windowId, first);
		try {
			first.banner = show();
		} catch (error) {
			if (this.#first.get(windowId) === first) this.dropWindow(windowId);
			throw error;
		}
	}

	retract(windowId: number, tabId: string): void {
		this.#cancel("retract", windowId, tabId);
	}

	forget(windowId: number, tabId: string): void {
		this.#cancel("forget", windowId, tabId);
	}

	dropWindow(windowId: number): void {
		this.#cancel("dropWindow", windowId);
	}

	#cancel(op: "retract" | "forget" | "dropWindow", windowId: number, tabId?: string): void {
		if (this.#id === null || !this.#first.has(windowId)) return;
		if (op === "dropWindow") this.#first.delete(windowId);
		try {
			hub().call(this.#id, "step", { op, windowId, tabId });
		} catch (error) {
			// A lost instance took its timer with it. The hub has already logged an unacknowledged call.
			if (!(error instanceof CoreError && (error.code === "hub_lost" || error.code === "hub_unknown"))) throw error;
		}
	}

	dispose(): void {
		this.#first.clear();
		if (this.#id !== null) hub().close(this.#id);
		this.#id = null;
	}

	#instance(): number {
		if (this.#id !== null) return this.#id;
		const id = hub().nextId();
		hub().open(
			id,
			"notificationBatch",
			{},
			{
				item: item => {
					const windowId = item.windowId as number;
					const first = this.#first.get(windowId);
					this.#first.delete(windowId);
					const summary = item.summary as Summary | null;
					if (!first?.banner || !summary) return;
					const notice = formatBatchSummary(summary.counts, summary.titles, this.#deps.language());
					first.banner.close();
					this.#deps.show(
						windowId,
						{ ...notice, tabId: summary.tabId },
						{ kind: summary.kind, summary: summary.counts },
					);
				},
				ask: question => {
					throw new Error(`Unexpected notification batch question: ${question}`);
				},
				lost: () => {
					this.#first.clear();
					this.#id = null;
				},
			},
		);
		this.#id = id;
		return id;
	}
}
