import type { StoreApi } from "zustand/vanilla";
import { codedError, ipcErrorCode } from "../../shared/ipc-error-codes";
import type { AgentMessage, RpcResponse, RpcResponseSuccess } from "../../shared/rpc-types";
import { confirmPromptDelivery, onPromptDelivery, optimisticUserWasCommitted } from "../stores/messages";
import { matchesQueuedPrompt, type PromptSettlement, type QueueLane, type QueueStore } from "../stores/queue";
import { READY_WAIT_CAP_MS, turnGate } from "../stores/tab-ready-gate";
import { trackPromptUpload } from "./prompt-images";

// A socket can keep answering pings after losing just one reply. Allow for the host's
// normal command deadline and link slack, and for a tab still waiting to start.
const RECEIPT_MS = 30_000;
const RESYNC_MS = 2_000;

// A retry can have a new tab runtime and a new optimistic object. Only the
// outbox delivery id survives both. Keep a receiver only while a send is live.
const outboxReceipts = new Map<string, (reply: RpcResponseSuccess) => void>();

/** A host delivery, a new queue id or the RPC reply can arrive first. Settle the send once.
 * On a lost reply, read the host's state before handing the draft back. Never repeat the RPC. */
export async function sendWithReceipt({
	request,
	queue,
	pending,
	lane,
	starting,
	onLateSuccess,
	recover,
}: {
	request: () => Promise<RpcResponse>;
	queue: StoreApi<QueueStore>;
	pending: AgentMessage;
	lane: QueueLane;
	starting?: boolean;
	onLateSuccess?: () => void;
	recover?: () => Promise<{ messages: AgentMessage[]; queue?: QueueStore } | undefined>;
}): Promise<RpcResponse> {
	const accepted: RpcResponseSuccess = { type: "response", command: "prompt", success: true };
	const id = typeof pending.id === "string" ? pending.id : undefined;
	// A reconnect may have replaced the outbox listener's store. Only a host
	// image carrying this delivery id can prove a pre-existing row is ours.
	if (
		id &&
		queue
			.getState()
			[lane].some(item => item.images?.[0]?.clientMessageId === id && matchesQueuedPrompt(pending, item))
	)
		return accepted;
	const received = Promise.withResolvers<RpcResponse>();
	let settlement: PromptSettlement = "refused";
	let timer: ReturnType<typeof setTimeout> | undefined;
	const deadline = Promise.withResolvers<never>();
	const startDeadline = (extra = 0) => {
		timer = setTimeout(
			() => deadline.reject(codedError("remote_timeout", "Prompt receipt timed out")),
			RECEIPT_MS + extra,
		);
	};
	// The ready gate may precede the web upload. While photos are posting
	// there is no RPC to time out. Give the socket its full budget at dispatch.
	let uploading = false;
	const settleQueue = queue.getState().expectPrompt(pending, lane, () => uploading);
	const stopUploads = trackPromptUpload(
		pending,
		() => {
			uploading = true;
			clearTimeout(timer);
		},
		() => {
			uploading = false;
			startDeadline();
		},
	);
	const accept = (reply = accepted) => {
		received.resolve(reply);
		// Stop a retry before its POST completion can dispatch another RPC.
		if (uploading) stopUploads?.();
	};
	const stopMessages = onPromptDelivery(pending, accept);
	if (id) outboxReceipts.set(id, accept);
	try {
		let failure: unknown;
		let refused: RpcResponse | undefined;
		try {
			// Losing the first race to the deadline does not cancel the host call.
			// Keep a successful answer eligible throughout the recovery read.
			const response = request();
			const rpc = response.then(reply => {
				if (reply.success && settlement !== "accepted") {
					const receive = id ? outboxReceipts.get(id) : accept;
					if (receive) receive(reply);
					else onLateSuccess?.();
				}
				return reply;
			});
			// A backend handoff can hold even a tab that looked ready at Enter.
			// A rejected gate is reported through the RPC promise itself.
			const gate = turnGate(response);
			if (gate) await gate.catch(() => {});
			if (!uploading) startDeadline(!gate && starting ? READY_WAIT_CAP_MS : 0);
			const reply = await Promise.race([received.promise, rpc, deadline.promise]);
			if (reply.success || (reply.code !== "rpc_delivery_unknown" && reply.code !== "remote_timeout")) {
				if (reply.success) settlement = "accepted";
				return reply;
			}
			refused = reply;
		} catch (error) {
			const code = ipcErrorCode(error);
			if (code && code !== "remote_timeout") throw error;
			failure = error;
		}
		// An outbox item keeps its identity while it waits to retry. Its queue
		// receipt can still arrive after this attempt stops listening.
		if (id) settlement = "waiting";
		if (recover) {
			clearTimeout(timer);
			const limit = new Promise<void>(resolve => {
				timer = setTimeout(resolve, RESYNC_MS);
			});
			// A process restart keeps the composer but replaces both stores we observed.
			const refreshed = recover().then(
				replacement => {
					if (replacement?.queue) queue.getState().recoverReceipts(replacement.queue);
					if (replacement && optimisticUserWasCommitted(pending, replacement.messages)) {
						confirmPromptDelivery(pending);
						return accepted;
					}
				},
				() => undefined,
			);
			const result = await Promise.race([received.promise, refreshed, limit]);
			if (result) {
				settlement = "accepted";
				return result;
			}
		}
		if (refused) return refused;
		throw failure;
	} finally {
		clearTimeout(timer);
		stopMessages();
		if (id && outboxReceipts.get(id) === accept) outboxReceipts.delete(id);
		settleQueue(settlement);
		stopUploads?.();
	}
}
