/** Transport adapter for exercising native Web Push delivery against a test service. */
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
					timeoutMs: (options.tag === undefined ? options.timeoutMs : 2 * options.timeoutMs + 2000) + 5_000,
				},
			);
			return answer.result;
		},
	};
}

export class PushSender {
	readonly #transport: PushTransport;
	readonly #log: ((message: string) => void) | undefined;

	constructor(transport: PushTransport, log?: (message: string) => void) {
		this.#transport = transport;
		this.#log = log;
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
				timeoutMs: 10_000,
			});
			if (result.outcome === "failed") this.#log?.(result.message);
			return result.outcome;
		} catch (error) {
			this.#log?.(`web push failed: ${error instanceof Error ? error.message : String(error)}`);
			return "failed";
		}
	}
}
