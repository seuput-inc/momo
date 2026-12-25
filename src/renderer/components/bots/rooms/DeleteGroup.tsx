/** "Delete this group?": its room and posts go, its answers stop, the bots and their chats stay. */
import type { Room } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { roomKey, toRoom } from "../../../lib/rooms";
import { closePageTab } from "../../../lib/strip-tabs";
import { useBotsStore } from "../../../stores/bots";
import { pageTabId } from "../../../stores/page-tabs";
import { ConfirmDialog } from "../../common";
import { toastFailure } from "../bot-launch";

export function DeleteGroup({ room, open, onClose }: { room: Room; open: boolean; onClose: () => void }) {
	const t = useT();
	return (
		<ConfirmDialog
			confirmLabel={t("bots.groups.deleteConfirm")}
			consequence={t("bots.groups.deleteMessage")}
			onCancel={onClose}
			onConfirm={() => {
				onClose();
				void useBotsStore
					.getState()
					.command({ action: "roomDelete", ...toRoom(room) })
					.then(() => closePageTab(pageTabId("room", roomKey(room))))
					.catch(toastFailure(t("bots.groups.deleteFailed")));
			}}
			open={open}
			title={t("bots.groups.deleteTitle", { name: room.name })}
		/>
	);
}
