/** The extension-UI event is claimed synchronously from the live run mirror. The core decides each claimed card. */
import type { AutopilotShipPolicy } from "../../resources/gui-bridge/modes/autopilot-contracts";
import { AGENT_CARD_PREFIX } from "../shared/agent-control";
import type { ExtensionUIRequest, ExtensionUIResponse } from "../shared/rpc-types";
import { APPROVE_DENY, approvalChoices } from "../shared/tool-approval";
import { core } from "./core/process";

/** What the approver needs to know about an autopilot tab. */
export interface ApproverRun {
	role: "parent" | "child";
	root: string;
	ship: AutopilotShipPolicy;
	/** The release scope is open for the turn in progress (a due release or a verified user request). */
	oneShotRelease: boolean;
	defaultBranch: string;
}

export interface ApprovalDecision {
	/** Stock's "this call only" option ("Approve", or "Approve Once" beside remembering grants), or "Deny". */
	answer: string;
	reason?: string;
}

/** Stock and the renderer share the recognition of a tool approval and its one-call option. */
export async function decideApproval(request: ExtensionUIRequest, run: ApproverRun): Promise<ApprovalDecision> {
	try {
		return (
			await core().call<ApprovalDecision>("autopilot.decideApproval", {
				request,
				run,
				once: approvalChoices(request)?.once,
			})
		).result;
	} catch (error) {
		return { answer: APPROVE_DENY, reason: `Autopilot could not check the approval card: ${String(error)}` };
	}
}

export async function decideQuestion(request: ExtensionUIRequest): Promise<ExtensionUIResponse> {
	try {
		return (await core().call<ExtensionUIResponse>("autopilot.decideQuestion", { request })).result;
	} catch {
		return { type: "extension_ui_response", id: request.id, cancelled: true };
	}
}

export interface ApproverDeps {
	/** The autopilot run a tab belongs to (parent or child); undefined for any other tab. */
	runOf(tabId: string): ApproverRun | undefined;
	/** Send the answer to the tab's omp (`SidecarPool.routeSideChannel`). */
	answer(tabId: string, response: ExtensionUIResponse): Promise<void>;
	/** A card was Denied (the reason is for the log and the notification). */
	denied?(tabId: string, reason: string): void;
}

export class AutopilotApprover {
	readonly #deps: ApproverDeps;
	readonly #pending = new Set<Promise<void>>();
	// Core replies can arrive out of order. Start the side-channel sends in event order, even when an earlier send is still pending.
	#previousDecision: Promise<void> = Promise.resolve();

	constructor(deps: ApproverDeps) {
		this.#deps = deps;
	}

	/** Called for every extension-UI request of a tab; true when this approver took (answers) it. */
	handle(tabId: string, request: ExtensionUIRequest): boolean {
		const run = this.#deps.runOf(tabId);
		if (!run) return false;
		let response: Promise<ExtensionUIResponse>;
		if (approvalChoices(request)) {
			response = decideApproval(request, run).then(decision => {
				if (decision.reason) this.#deps.denied?.(tabId, decision.reason);
				return { type: "extension_ui_response", id: request.id, value: decision.answer };
			});
		} else if (run.role === "child") {
			return false;
		} else if (
			request.method === "ask" ||
			request.method === "confirm" ||
			request.method === "select" ||
			request.method === "editor"
		) {
			// The control tools' own cards (stop, close, delete, merge) are the person's to answer.
			if ("title" in request && request.title.startsWith(AGENT_CARD_PREFIX)) return false;
			response = decideQuestion(request);
		} else {
			return false;
		}
		const ordered = Promise.all([this.#previousDecision, response]).then(([, answer]) => answer);
		this.#previousDecision = ordered.then(
			() => undefined,
			() => undefined,
		);
		const sent = ordered
			.then(answer => this.#deps.answer(tabId, answer))
			.catch(() => undefined)
			.finally(() => this.#pending.delete(sent));
		this.#pending.add(sent);
		return true;
	}

	/** Resolves once every answer started so far has been sent (tests, shutdown). */
	async idle(): Promise<void> {
		await Promise.all([...this.#pending]);
	}
}
