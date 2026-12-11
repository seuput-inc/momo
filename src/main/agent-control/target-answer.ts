/**
 * An answer that carries attachments (`momo_session_answer`) is ONE step on the computer that runs the answered
 * session (`agent_control_answer`): a stock answer (an extension-UI response) carries text only, so what the answer
 * attaches goes into the session first, as a quiet note, and then the question is answered. The step is made where the
 * question lives, so a paired device's session is answered by its own host's main (the command crosses the link like
 * any other), never by two steps over a link that may drop between them.
 *
 * - The question must still be open: when it is gone, nothing is appended and the answer is refused.
 * - The note is appended before the answer and is idempotent by its own id (the receiver's bridge refuses a repeat).
 * - The step is idempotent by `requestId`: a resend after a lost reply finds it done and appends and answers nothing.
 * - The question is claimed in the tick that finds it open (`SidecarPool.claimRequest`): the person's card, another
 *   agent and a paired device are refused (`being_answered`) until this answer lands or the claim is released. If the
 *   note cannot be appended the claim is released and nothing was delivered. The only partial case left is omp itself
 *   cancelling the question while the note goes in (a turn aborted), outside main's control: it is said explicitly.
 */
import type { ExtensionUIResponse, RpcCommand } from "../../shared/rpc-types";
import { hub } from "../core/hub";
import type { SidecarLike } from "../sidecar-types";

/** Only the core's answer callbacks tag a frame. A renderer, paired device or serialized frame cannot carry this tag. */
export const answeringBot = new WeakMap<object, string>();

/** A local HostedTabView hands a frame to its actual host without putting this principal on the wire. */
export const hostedAnswerActor = new WeakMap<object, string>();

export function recordWorkAnswer(
	sidecar: SidecarLike | undefined,
	target: string,
	requestId: string,
	actor: string,
): void {
	if (!sidecar?.processAlive) return;
	void sidecar
		.bridgeRequest?.("agent_control.workAnswer", { target, requestId, actor, at: Date.now() })
		.catch(() => console.warn("Could not journal a submitted work answer."));
}

export interface AnswerCompanion {
	content: string | { type: string; [key: string]: unknown }[];
	details: Record<string, unknown>;
	delivery: { triggerTurn: boolean; deliverAs?: "aside" };
}

export interface AnswerStep {
	requestId: string;
	companion: AnswerCompanion;
	askId: string;
	response: ExtensionUIResponse;
}

export interface TargetAnswerDeps {
	/** Whether the question `id` is still open on `tabId`. */
	askOpen(tabId: string, id: string): boolean;
	/** Take the question so no other answer lands; null when it is not open or already taken. */
	claim(tabId: string, id: string): number | null;
	/** Give a claimed question back unanswered. */
	release(id: string, claim: number): void;
	/** Put the claimed answer to the question to its omp (which also ends the claim). */
	route(tabId: string, id: string, response: ExtensionUIResponse, claim: number): Promise<boolean>;
}

/** A command to the answered session's omp, through the dispatcher of the call. */
export type SendCommand = (command: RpcCommand) => Promise<{ success: boolean; error?: string }>;

/** Keep only the host's live callback handles and the last Rust receipt checkpoint between batches. */
export class TargetAnswer {
	readonly #deps: TargetAnswerDeps;
	readonly #callbacks = new Map<number, { append(): ReturnType<SendCommand>; route(): Promise<boolean> | false }>();
	#receipts: [string, string][] = [];
	readonly #confirmed = new Map<number, [string, string]>();
	#instance: number | undefined;
	#serial = 0;

	constructor(deps: TargetAnswerDeps) {
		this.#deps = deps;
	}

	#open(): number {
		if (this.#instance !== undefined) return this.#instance;
		const id = hub().nextId();
		hub().open(id, "targetAnswer", this.#receipts, {
			item: item => {
				this.#receipts = item.done as [string, string][];
				for (const token of item.confirmed as number[]) this.#confirmed.delete(token);
			},
			ask: (method, item) => {
				const effects = this.#callbacks.get(item.token as number);
				if (!effects) throw new Error("The answer receiver closed");
				if (method === "append") return effects.append();
				if (method === "route") return effects.route();
				throw new Error(`Unknown answer operation ${method}`);
			},
			lost: () => {
				this.#instance = undefined;
			},
		});
		this.#instance = id;
		return id;
	}

	async run(tabId: string, step: AnswerStep, send: SendCommand): Promise<void> {
		const { askId, requestId, response, companion } = step;
		// Before any hub call or await. A paired host's claim still lives in its own tab.
		const claim = this.#deps.claim(tabId, askId);
		const token = ++this.#serial;
		let routed: Promise<boolean> | undefined;
		let given = false;
		try {
			this.#callbacks.set(token, {
				append: async () => {
					const { success, error } = await send({
						type: "agent_control_mail",
						content: companion.content,
						details: companion.details,
						triggerTurn: companion.delivery.triggerTurn,
						...(companion.delivery.deliverAs ? { deliverAs: companion.delivery.deliverAs } : {}),
					} as RpcCommand);
					return { success, error };
				},
				route: () => {
					if (claim === null || !this.#deps.askOpen(tabId, askId)) return false;
					routed = this.#deps.route(tabId, askId, response, claim).then(ok => {
						given = ok;
						if (ok) this.#confirmed.set(token, [tabId, requestId]);
						return ok;
					});
					return routed;
				},
			});
			await hub().callLater(this.#open(), "run", {
				key: [tabId, requestId],
				claimed: claim !== null,
				token,
				confirmed: [...this.#confirmed],
			});
		} catch (error) {
			// The host may still be routing when the hub goes away. Its positive receipt is conclusive.
			if (!routed || !(await routed.catch(() => false))) throw error;
		} finally {
			this.#callbacks.delete(token);
			if (claim !== null && !given) this.#deps.release(askId, claim);
			if (!this.#callbacks.size && this.#instance !== undefined) {
				const id = this.#instance;
				this.#instance = undefined;
				hub().close(id);
			}
		}
	}
}
