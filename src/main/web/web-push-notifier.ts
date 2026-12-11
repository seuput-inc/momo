/** Bridges live pool facts and the shell’s local presence to the core’s per-profile notification sink. */

import { fillText } from "../../shared/fill-text";
import type { IpcTabRunOutcome } from "../../shared/ipc-types";
import { notificationSummary } from "../../shared/notification-summary";
import type { UiLanguage } from "../../shared/ui-language";
import type { WebPushCategory, WebPushPayload } from "../../shared/web-push";
import { core } from "../core/process";
import { MAIN_TEXT } from "../i18n-text";
import type { TabActivity, TabFacts } from "../sidecar-pool";
import type { PushOptions } from "./push";

/** A settle is announced this long after it, unless the tab started running again (a retry, a queued follow-up). */
export const COMPLETION_DEBOUNCE_MS = 1500;

export interface WebPushNotifierDeps {
	userData: string;
	host?: number;
	fallback?: UiLanguage;
	log?: ((message: string) => void) | undefined;
	capture?: WebPushCapture | undefined;
	/** A live tab's facts (`SidecarPool.tabFacts`); null once the tab is gone. */
	tabFacts: (tabId: string) => TabFacts | null;
	language: () => UiLanguage;
	setTimer: (fn: () => void, ms: number) => unknown;
	clearTimer: (handle: unknown) => void;
	/** False while the person is at a desktop (presence.ts): nothing is pushed then. Absent or undefined: pushed. */
	desktopAway?: () => boolean | undefined;
	/** The tab's project has its notifications muted (its project menu): nothing about it is pushed. */
	muted?: (tabId: string) => boolean;
}

function clip(value: string, max: number): string {
	const flat = value.replace(/\s+/g, " ").trim();
	return flat.length <= max ? flat : `${flat.slice(0, max - 1)}…`;
}

function labels(lang: UiLanguage) {
	return {
		completion: MAIN_TEXT["push.hidden.completion"][lang],
		error: MAIN_TEXT["push.hidden.error"][lang],
		ask: MAIN_TEXT["push.hidden.ask"][lang],
		finishedOne: MAIN_TEXT["batch.finished.one"][lang],
		finishedOther: MAIN_TEXT["batch.finished.other"][lang],
		failed: MAIN_TEXT["batch.failed"][lang],
		needsYouOne: MAIN_TEXT["batch.needsYou.one"][lang],
		needsYouOther: MAIN_TEXT["batch.needsYou.other"][lang],
		more: MAIN_TEXT["batch.more"][lang],
	};
}

type Notice = { kind: "completion" | "error"; title: string; body: string };
type Action =
	| ({ type: "notice"; tabId: string } & Notice)
	| { type: "ask"; tabId: string; requestId: string; title: string; body: string }
	| { type: "askClosed"; requestId: string }
	| { type: "seen" | "released"; tabId: string }
	| { type: "dropDevice" | "flush"; deviceId: string }
	| { type: "dispose" };
interface Effects {
	sends: { deviceId: string; payload: WebPushPayload; options: PushOptions }[];
	start: string[];
	cancel: string[];
}

/** A fixture may capture deliveries and drive their deadlines at the same boundary as the core's sender. */
export interface WebPushCapture {
	devices(): { deviceId: string; categories: readonly WebPushCategory[]; hideContent: boolean; visible: boolean }[];
	apply(effects: Effects, flushDevice: (deviceId: string) => void): void;
	dispose(): void;
}

export class WebPushNotifier {
	#session: { generation: number } | undefined;
	readonly #deps: WebPushNotifierDeps;
	readonly #settling = new Map<string, unknown>();
	readonly #announced = new WeakSet<IpcTabRunOutcome>();
	#pending: Promise<void> = Promise.resolve();

	constructor(deps: WebPushNotifierDeps) {
		this.#deps = deps;
	}

	handle(activity: TabActivity): void {
		switch (activity.type) {
			case "busy":
				this.#cancelSettle(activity.tabId);
				return;
			case "idle":
				this.#settled(activity.tabId, activity.outcome);
				return;
			case "ask":
				this.#step({
					type: "ask",
					tabId: activity.tabId,
					requestId: activity.requestId,
					title: this.#deps.tabFacts(activity.tabId)?.title ?? "",
					body: activity.text || MAIN_TEXT["push.ask"][this.#deps.language()],
				});
				return;
			case "askClosed":
				this.#step({ type: "askClosed", requestId: activity.requestId });
				return;
			case "released":
				this.#cancelSettle(activity.tabId);
				this.#step(activity);
				return;
		}
	}

	notice(tabId: string, notice: Notice): void {
		this.#step({ type: "notice", tabId, ...notice });
	}
	seen(tabId: string): void {
		this.#step({ type: "seen", tabId });
	}
	dropDevice(deviceId: string): void {
		this.#step({ type: "dropDevice", deviceId });
	}
	flush(): Promise<void> {
		return this.#pending;
	}

	dispose(): void {
		for (const timer of this.#settling.values()) this.#deps.clearTimer(timer);
		this.#settling.clear();
		if (this.#session?.generation === core().generation) this.#step({ type: "dispose" });
		this.#session = undefined;
		this.#deps.capture?.dispose();
	}

	#step(action: Action): void {
		const deps = this.#deps;
		const client = core();
		const configure = this.#session?.generation !== client.generation;
		const feed = action.type === "notice" || action.type === "ask";
		if (configure) {
			if (this.#session) deps.capture?.dispose();
			this.#session = undefined;
			// Viewing, closing or revoking can only remove a notice in an already-open sink.
			if (!feed) return;
		}
		const language = deps.language();
		// The call writes immediately. Peer report/forget and notice frames retain their arrival order even if
		// an earlier delivery is waiting on the network.
		const request = client.call<Effects>("push.notice", {
			userData: deps.userData,
			action,
			language,
			...(configure
				? { config: { host: deps.host, en: labels("en"), ko: labels("ko"), fallback: deps.fallback ?? language } }
				: {}),
			...(feed ? { localAway: deps.desktopAway?.(), muted: deps.muted?.(action.tabId) } : {}),
			...(deps.capture ? { devices: deps.capture.devices() } : {}),
		});
		if (configure && client.generation) this.#session = { generation: client.generation };
		const session = this.#session;
		this.#pending = Promise.all([this.#pending, request])
			.then(([, reply]) => {
				if (session === this.#session && reply.generation === client.generation) {
					deps.capture?.apply(reply.result, deviceId => this.#step({ type: "flush", deviceId }));
				}
			})
			.catch((error: unknown) => deps.log?.(String(error)));
	}

	#cancelSettle(tabId: string): void {
		const timer = this.#settling.get(tabId);
		if (timer === undefined) return;
		this.#deps.clearTimer(timer);
		this.#settling.delete(tabId);
	}

	#settled(tabId: string, outcome: IpcTabRunOutcome | undefined): void {
		// No run ended (a compaction finished), one already announced, or Stop: nothing to tell.
		if (!outcome || this.#announced.has(outcome) || outcome.stopReason === "aborted") return;
		this.#cancelSettle(tabId);
		this.#settling.set(
			tabId,
			this.#deps.setTimer(() => {
				this.#settling.delete(tabId);
				this.#announceRun(tabId, outcome);
			}, COMPLETION_DEBOUNCE_MS),
		);
	}

	#announceRun(tabId: string, outcome: IpcTabRunOutcome): void {
		const facts = this.#deps.tabFacts(tabId);
		// Gone, running again, waiting for the connection or for stock's retry: the run is not over for the user.
		if (!facts || facts.busy || facts.awaitingConnection || facts.retrying) return;
		this.#announced.add(outcome);
		const language = this.#deps.language();
		if (outcome.stopReason === "error") {
			const detail = outcome.errorMessage ? clip(outcome.errorMessage, 120) : "";
			const body = detail
				? fillText(MAIN_TEXT["push.errorDetail"][language], { error: detail })
				: MAIN_TEXT["push.error"][language];
			this.notice(tabId, { kind: "error", title: facts.title, body });
			return;
		}
		const summary = outcome.reply ? notificationSummary(outcome.reply) : "";
		this.notice(tabId, {
			kind: "completion",
			title: facts.title,
			body: summary || MAIN_TEXT["push.complete"][language],
		});
	}
}
