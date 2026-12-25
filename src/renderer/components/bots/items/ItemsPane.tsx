/**
 * Items in their pane: the list, or one item in the list's place with Back to it (Orca's `BotItemPane.tsx`). The open
 * item and the list's order are kept per bot or group. An archive row remains addressable without being in the feed.
 */
import { type ReactNode, useRef, useState } from "react";
import type { Bot } from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { itemEpoch, useBotsStore } from "../../../stores/bots";
import { botPageKey } from "../bot-page";
import { RoomItems } from "../rooms/RoomItems";
import { BotItems } from "./BotItems";
import { ItemInspector } from "./ItemInspector";
import { itemPlace, parseItemPlace } from "./item-place";
import { openItem, setOrder, useItemsUi } from "./item-store";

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
	const order = useItemsUi(s => s.order[owner]);
	const walked = useRef<readonly ListedItem[]>([]);
	const [visitedList, setVisitedList] = useState(!open);
	if (!open && !visitedList) setVisitedList(true);
	const [ownerKey, id] = open ? parseItemPlace(owner, open) : [owner, null];
	const bot = bots.find(entry => botPageKey(entry.id, entry.device) === ownerKey);
	const inspecting = !!bot && id != null;
	const epoch = useBotsStore(() => itemEpoch(bot?.device ?? null));
	const list = {
		bots,
		active: !inspecting,
		onOpen: (picked: ListedItem) => openItem(owner, itemPlace(picked.bot, picked.device, picked.id)),
		onOrder: inspecting
			? undefined
			: (next: readonly string[], rows: readonly ListedItem[]) => {
					walked.current = rows;
					setOrder(owner, next);
				},
	};
	return (
		<>
			{(visitedList || !inspecting) && (
				<div hidden={inspecting} className="min-h-0 overflow-y-auto">
					{beforeList}
					{group ? <RoomItems owner={owner} {...list} /> : <BotItems {...list} />}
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
