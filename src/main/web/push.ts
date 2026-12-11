/**
 * One Web Push message to one subscription: the core signs it with the host's VAPID key, encrypts it for the
 * subscription (RFC 8291) and POSTs it (`crates/remote/src/web/push.rs`), behind an injectable transport so tests put a
 * fake push service where the network would be. A send that got no answer, or a push service fault or rate limit
 * (5xx, 429; the core marks it `retry`), is tried once more after 2 s unless a newer push with the same tag went out
 * meanwhile; a 404/410 means the browser dropped the subscription (the caller forgets it); any other failure is logged
 * and the notice is lost (a push is a courtesy; the page shows the state when opened).
 */
import type { WebPushPayload, WebPushSubscriptionJson } from "../../shared/web-push";
import { core } from "../core/process";

export type PushUrgency = "very-low" | "low" | "normal" | "high";

export interface PushOptions {
	/** Seconds the push service keeps the message for an offline device. */
	ttl: number;
	urgency: PushUrgency;
}

/** What one attempt came to: the core's classification, or this side's when the core gave no answer. */
export type PushDelivery = { outcome: "sent" | "gone" } | { outcome: "failed"; message: string; retry?: boolean };
export type PushResult = PushDelivery["outcome"];

/** The wire: delivers `body` (UTF-8 JSON) to the push service behind `subscription`, encrypted and VAPID signed. */
export interface PushTransport {
	send(
		subscription: WebPushSubscriptionJson,
		body: string,
		options: PushOptions & { timeoutMs: number; tag?: string },
	): Promise<PushDelivery>;
}

/** The core waits `timeoutMs` for the push service; this side waits a little longer for the core's answer. */
const CORE_SLACK_MS = 5_000;

/** The core classifies HTTP replies and oversized payloads. An attempt without an HTTP reply rejects. */
export function coreTransport(userData: string): PushTransport {
	return {
		async send(subscription, body, options) {
			const answer = await core().call<PushDelivery>(
				"push.send",
				{
					userData,
					subscription,
					payload: body,
					...options,
				},
				{
					timeoutMs:
						(options.tag === undefined ? options.timeoutMs : 2 * options.timeoutMs + 2000) + CORE_SLACK_MS,
				},
			);
			return answer.result;
		},
	};
}

const SEND_TIMEOUT_MS = 10_000;

export interface PushSenderDeps {
	/** The folder the core keeps the VAPID keypair in (`web-push.json`). */
	userData: string;
	transport?: PushTransport | undefined;
	log?: ((message: string) => void) | undefined;
}

export class PushSender {
	readonly #deps: PushSenderDeps;
	readonly #transport: PushTransport;
	constructor(deps: PushSenderDeps) {
		this.#deps = deps;
		this.#transport = deps.transport ?? coreTransport(deps.userData);
	}

	/** Never throws: `gone` (404/410) tells the caller to forget the subscription. */
	async send(
		subscription: WebPushSubscriptionJson,
		payload: WebPushPayload,
		options: PushOptions,
	): Promise<PushResult> {
		try {
			const result = await this.#transport.send(subscription, JSON.stringify(payload), {
				...options,
				tag: payload.tag,
				timeoutMs: SEND_TIMEOUT_MS,
			});
			if (result.outcome === "failed") this.#deps.log?.(result.message);
			return result.outcome;
		} catch (error) {
			this.#deps.log?.(`web push failed: ${error instanceof Error ? error.message : String(error)}`);
			return "failed";
		}
	}
}
