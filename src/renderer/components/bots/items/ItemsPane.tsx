/**
 * Items in their pane: the list, or one item in the list's place with Back to it (Orca's `BotItemPane.tsx`). The open
 * item and the list's order are kept per bot or group. An archive row remains addressable without being in the feed.
 */
import { memo, type ReactNode, useMemo, useRef, useState } from "react";
import { shallow } from "zustand/vanilla/shallow";
import type { Bot } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { itemEpoch, useBotsStore } from "../../../stores/bots";
import { botPageKey } from "../bot-page";
import { RoomItems } from "../rooms/RoomItems";
import { BotItems } from "./BotItems";
import { ItemInspector } from "./ItemInspector";
import { parseItemPlace, rowPlace } from "./item-place";
import { openItem, setOrder, useItemsUi } from "./item-store";

const GroupItems = memo(
	RoomItems,
	({ bots: prev, ...a }, { bots: next, ...b }) => shallow(a, b) && shallow(prev, next),
);

export function ItemsPane({
	owner,
	bots,
	group,
	beforeList,
	afterList,
}: {
	beforeList?: ReactNode;
	afterList?: ReactNode;
	owner: string;
	bots: readonly Bot[];
	group: boolean;
}) {
	const open = useItemsUi(s => s.open[owner] ?? null);
	const walked = useRef<readonly ListedItem[]>([]);
	const [visitedList, setVisitedList] = useState(!open);
	if (!open && !visitedList) setVisitedList(true);
	const [ownerKey, id] = open ? parseItemPlace(owner, open) : [owner, null];
	const bot = bots.find(entry => botPageKey(entry.id, entry.device) === ownerKey);
	const inspecting = !!bot && id != null;
	// Only the inspector consumes the walk. Publishing a new order must not render the list a second time.
	const order = useItemsUi(s => (inspecting ? s.order[owner] : undefined));
	const epoch = useBotsStore(() => (inspecting ? itemEpoch(bot.device ?? null) : undefined));
	const list = useMemo(
		() => ({
			active: !inspecting,
			onOpen: (picked: ListedItem) => openItem(owner, rowPlace(picked)),
			onOrder: inspecting
				? undefined
				: (next: readonly string[], rows: readonly ListedItem[]) => {
						walked.current = rows;
						setOrder(owner, next);
					},
		}),
		[inspecting, owner],
	);
	return (
		<>
			{(visitedList || !inspecting) && (
				<div hidden={inspecting} className="min-h-0 overflow-y-auto">
					{beforeList}
					{group ? <GroupItems bots={bots} owner={owner} {...list} /> : <BotItems bots={bots} {...list} />}
					{afterList}
				</div>
			)}
			{inspecting && (
				<ItemInspector
					key={`${epoch}:${open}`}
					bot={bot}
					id={id}
					order={order ?? []}
					summary={walked.current.find(row => row.id === id && row.bot === bot.id && row.device === bot.device)}
					onBack={() => openItem(owner, null)}
					onStep={place => openItem(owner, place)}
				/>
			)}
		</>
	);
}
