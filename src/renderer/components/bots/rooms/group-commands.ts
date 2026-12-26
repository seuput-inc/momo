/** What a group's menus do to it, in its sidebar row and in the bar over its room: edit, stop every answer, delete. */
import { Pencil, Square, Trash2 } from "lucide-react";
import type { Room } from "../../../../shared/bots";
import { roomKey, toRoom } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import type { ContextMenuItem } from "../../common";
import { openBotDialog, toastFailure } from "../bot-launch";
import { roomAnswering } from "./room-faces";

export function groupCommands(
	room: Room,
	/** The name of the paired computer that keeps it, while that is away (`roomAway`): nothing can be changed then. */
	away: string | undefined,
	t: (key: string, params?: Record<string, string | number>) => string,
	/** Asks first (`DeleteGroup`). */
	onDelete: () => void,
): Record<"edit" | "stop" | "remove", ContextMenuItem> {
	const disabledReason = away && t("bots.groups.away", { device: away });
	return {
		edit: {
			id: "edit",
			label: t("bots.groups.edit"),
			icon: Pencil,
			disabled: away !== undefined,
			disabledReason,
			onSelect: () => openBotDialog({ kind: "group", room: roomKey(room) }),
		},
		stop: {
			id: "stop",
			label: t("bots.groups.stop"),
			icon: Square,
			disabled: roomAnswering(room).size === 0 || away !== undefined,
			disabledReason,
			onSelect: () =>
				void useBotsStore
					.getState()
					.command({ action: "roomStop", ...toRoom(room) })
					.catch(toastFailure(t("bots.groups.stopFailed"))),
		},
		remove: {
			id: "delete",
			label: t("bots.groups.delete"),
			icon: Trash2,
			disabled: away !== undefined,
			disabledReason,
			danger: true,
			separatorBefore: true,
			onSelect: onDelete,
		},
	};
}
