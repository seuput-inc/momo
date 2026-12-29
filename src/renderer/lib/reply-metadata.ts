import { concreteModelId } from "../../shared/model-restore";
import type { AgentMessage } from "../../shared/rpc-types";
import { messageIdentity, sameDelivery } from "./message-identity";

/** Read only the reply's own recorded effort. A configured "auto" is not a result. */
export function replyEffort(message: {
	thinkingLevel?: string;
	thinkingAutoResolved?: unknown;
	reasoningEffort?: unknown;
}): string {
	for (const value of [message.thinkingLevel, message.thinkingAutoResolved, message.reasoningEffort]) {
		if (typeof value === "string" && value && value !== "auto") return value;
	}
	return "";
}

/** A commit or page may omit fields already delivered with the same answer. Never borrow
 * from a different entry, a repeated answer with ambiguous identity or the active settings. */
export function retainReplyMetadata(incoming: AgentMessage[], ...sources: (readonly AgentMessage[])[]): AgentMessage[] {
	if (!incoming.some(row => row.role === "assistant" && (!concreteModelId(row.model) || !replyEffort(row))))
		return incoming;
	// A timestamp can be shared. Only a one-to-one delivery can supply missing fields.
	const wanted = new Map<string, AgentMessage | null | undefined>();
	for (const row of incoming) {
		if (row.role !== "assistant") continue;
		const id = messageIdentity(row);
		if (id) wanted.set(id, wanted.has(id) ? null : undefined);
	}
	if (!wanted.size) return incoming;
	for (const source of sources) {
		for (const row of source) {
			if (row.role !== "assistant") continue;
			const id = messageIdentity(row);
			if (!id || !wanted.has(id)) continue;
			wanted.set(id, wanted.get(id) === undefined ? row : null);
		}
	}
	return incoming.map(row => {
		const old = wanted.get(messageIdentity(row) ?? "");
		return old ? retainReplyFields(row, old) : row;
	});
}

export function retainReplyFields(row: AgentMessage, old: AgentMessage): AgentMessage {
	if (row.role !== "assistant" || old === row || (old.entryId && row.entryId && old.entryId !== row.entryId))
		return row;
	const model = concreteModelId(row.model);
	const previous = concreteModelId(old.model);
	if ((model && previous && model !== previous) || (row.provider && old.provider && row.provider !== old.provider))
		return row;
	const effort = !replyEffort(row) && replyEffort(old);
	const restore = !model && previous;
	if ((!restore && !effort) || !sameDelivery(old, row)) return row;
	return {
		...row,
		...(restore && { model: previous, provider: row.provider ?? old.provider }),
		...(effort && { thinkingLevel: effort }),
	};
}
