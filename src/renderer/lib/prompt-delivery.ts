import type { StoreApi } from "zustand/vanilla";
import { codedError, ipcErrorCode } from "../../shared/ipc-error-codes";
import type { AgentMessage, RpcResponse } from "../../shared/rpc-types";
import { confirmPromptDelivery, onPromptDelivery, optimisticUserWasCommitted } from "../stores/messages";
import { matchesQueuedPrompt, type QueueLane, type QueueStore } from "../stores/queue";
import { READY_WAIT_CAP_MS } from "../stores/tab-ready-gate";
import { trackPromptUpload } from "./prompt-images";

// A socket can keep answering pings after losing just one reply. Allow for the host's
// normal command deadline and link slack, and for a tab still waiting to start.
const RECEIPT_MS = 30_000;
const RESYNC_MS = 2_000;

/** A host delivery, a new queue id or the RPC reply can arrive first. Settle the send once.
 * On a lost reply, read the host's state before handing the draft back. Never repeat the RPC. */
export async function sendWithReceipt({
	request,
	queue,
	pending,
	lane,
	starting,
	recover,
}: {
	request: () => Promise<RpcResponse>;
	queue: StoreApi<QueueStore>;
	pending: AgentMessage;
	lane: QueueLane;
	starting?: boolean;
	recover?: () => Promise<{ messages: AgentMessage[]; queue?: QueueStore } | undefined>;
}): Promise<RpcResponse> {
	const accepted: RpcResponse = { type: "response", command: "prompt", success: true };
	// A reconnect may have replaced the outbox listener's store. Only a host
	// image carrying this delivery id can prove a pre-existing row is ours.
	if (
		pending.id &&
		queue
			.getState()
			[lane].some(item => item.images?.[0]?.clientMessageId === pending.id && matchesQueuedPrompt(pending, item))
	)
		return accepted;
	const received = Promise.withResolvers<RpcResponse>();
	const accept = () => received.resolve(accepted);
	const stopMessages = onPromptDelivery(pending, accept);
	const settleQueue = queue.getState().expectPrompt(pending, lane);
	let keepQueueSlot = false;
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
	const stopUploads = trackPromptUpload(
		pending,
		() => {
			uploading = true;
			clearTimeout(timer);
		},
		startDeadline,
	);
	try {
		let failure: unknown;
		let refused: RpcResponse | undefined;
		try {
			// Losing the first race to the deadline does not cancel the host call.
			// Keep a successful answer eligible throughout the recovery read.
			const rpc = request().then(reply => {
				if (reply.success) received.resolve(reply);
				return reply;
			});
			if (!uploading) startDeadline(starting ? READY_WAIT_CAP_MS : 0);
			const reply = await Promise.race([received.promise, rpc, deadline.promise]);
			if (reply.success || (reply.code !== "rpc_delivery_unknown" && reply.code !== "remote_timeout")) {
				keepQueueSlot = reply.success;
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
		keepQueueSlot = pending.id !== undefined;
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
				keepQueueSlot = true;
				return result;
			}
		}
		if (refused) return refused;
		throw failure;
	} finally {
		clearTimeout(timer);
		stopMessages();
		settleQueue(keepQueueSlot);
		stopUploads?.();
	}
}
