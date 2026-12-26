import type { RoomMessage } from "../../../../shared/bots";
import { envelopeTarget } from "../../../lib/a2ui/envelope";

type Part = { at: number; text: string; cards?: unknown[] };

/** Keep every edit of a surface in one replay at its last call, as in the chat. A deleted
 * surface leaves neither a card nor a break in the prose. Old posts have no positions. */
export function roomParts({ text, uiMessages, uiOffsets }: RoomMessage): Part[] {
	if (!Array.isArray(uiMessages) || !uiMessages.length) return [{ at: 0, text }];
	const legacy = [{ at: 0, text, cards: uiMessages }];
	if (!Array.isArray(uiOffsets) || uiOffsets.length !== uiMessages.length) return legacy;
	const active = new Map<string, { at: number; messages: unknown[] }>();
	let previous = 0;
	for (const [index, message] of uiMessages.entries()) {
		const at = uiOffsets[index];
		const unit = text.charCodeAt(at);
		if (!Number.isSafeInteger(at) || at < previous || at > text.length || (unit >= 0xdc00 && unit <= 0xdfff))
			return legacy;
		previous = at;
		const target = envelopeTarget(message);
		if (typeof target === "string") return legacy;
		const { surfaceId, kind } = target;
		const messages = active.get(surfaceId)?.messages ?? [];
		active.delete(surfaceId);
		if (kind === "deleteSurface") continue;
		messages.push(message);
		active.set(surfaceId, { at, messages });
	}
	const parts: Part[] = [];
	let from = 0;
	for (const { at, messages } of active.values()) {
		const last = parts.at(-1);
		if (last?.at === at && last.cards) last.cards.push(...messages);
		else parts.push({ at, text: text.slice(from, at), cards: messages });
		from = at;
	}
	if (from < text.length) parts.push({ at: text.length, text: text.slice(from) });
	return parts;
}
