/**
 * A group's work sheet (#1049), what its rail's line opens: a bot's work sheet (`layout/work-rail/WorkRailSheet.tsx`)
 * with the usage line on top and every member's items under it, the same list the side panel's Items keeps. An opened
 * item takes the sheet's place, without the usage line.
 */
import type { Bot, Room } from "../../../../shared/bots";
import { roomKey } from "../../../lib/rooms";
import { Sheet } from "../../common";
import { SheetMeters } from "../../layout/work-board/SheetMeters";
import { ItemsPane } from "../items/ItemsPane";

export default function RoomRailSheet({
	room,
	bots,
	open,
	onClose,
}: {
	room: Room;
	bots: readonly Bot[];
	open: boolean;
	onClose: () => void;
}) {
	return (
		<Sheet
			bodyClassName="flex min-h-0 flex-col overflow-auto"
			kind="work-rail"
			onClose={onClose}
			open={open}
			placement="bottom"
			title={room.name}
		>
			<div className="flex min-h-0 flex-col" data-dialog-nofocus="">
				<ItemsPane beforeList={<SheetMeters />} bots={bots} group owner={roomKey(room)} />
			</div>
		</Sheet>
	);
}
