import type { StoreApi } from "zustand/vanilla";
import { codedError, ipcErrorCode } from "../../shared/ipc-error-codes";
import type { AgentMessage, RpcResponse } from "../../shared/rpc-types";
import { onPromptDelivery, optimisticUserWasCommitted } from "../stores/messages";
import { matchesQueuedPrompt, type QueueLane, type QueueStore } from "../stores/queue";
import { READY_WAIT_CAP_MS } from "../stores/tab-ready-gate";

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
	const { steering, followUp } = queue.getState();
	const known = new Set([...steering, ...followUp].map(item => item.id));
	const queued = (state: QueueStore) =>
		state[lane].some(item => !known.has(item.id) && matchesQueuedPrompt(pending, item));
	const accepted: RpcResponse = { type: "response", command: "prompt", success: true };
	const received = Promise.withResolvers<RpcResponse>();
	const accept = () => received.resolve(accepted);
	const stopMessages = onPromptDelivery(pending, accept);
	const stopQueue = queue.subscribe(state => {
		if (queued(state)) accept();
	});
	let timer: ReturnType<typeof setTimeout> | undefined;
	try {
		const deadline = new Promise<never>((_, reject) => {
			timer = setTimeout(
				() => reject(codedError("remote_timeout", "Prompt receipt timed out")),
				RECEIPT_MS + (starting ? READY_WAIT_CAP_MS : 0),
			);
		});
		let failure: unknown;
		let refused: RpcResponse | undefined;
		try {
			const reply = await Promise.race([received.promise, request(), deadline]);
			if (reply.success || (reply.code !== "rpc_delivery_unknown" && reply.code !== "remote_timeout")) return reply;
			refused = reply;
		} catch (error) {
			const code = ipcErrorCode(error);
			if (code && code !== "remote_timeout") throw error;
			failure = error;
		}
		if (recover) {
			clearTimeout(timer);
			const limit = new Promise<void>(resolve => {
				timer = setTimeout(resolve, RESYNC_MS);
			});
			// A process restart keeps the composer but replaces both stores we observed.
			const refreshed = recover().then(
				replacement => {
					if (
						replacement &&
						(optimisticUserWasCommitted(pending, replacement.messages) ||
							(replacement.queue && queued(replacement.queue)))
					)
						return accepted;
				},
				() => undefined,
			);
			const result = await Promise.race([received.promise, refreshed, limit]);
			if (result) return result;
		}
		if (refused) return refused;
		throw failure;
	} finally {
		clearTimeout(timer);
		stopMessages();
		stopQueue();
	}
}
