/** A group's faces, who of it answers and its one-line preview: what the sidebar's group rows draw, kept apart from the room's view. */
import type { Bot, Room } from "../../../../shared/bots";
import { cx } from "../../../lib/format";
import { BotAvatar } from "../BotAvatar";

/** Up to three members' faces, overlapped (Orca's `BotGroupFaces.tsx:1-79`), those at work first; more as a count. */
export function GroupFaces({
	bots,
	size = 20,
	working,
}: {
	bots: readonly Bot[];
	size?: number;
	working?: ReadonlySet<string>;
}) {
	const shown = [...bots]
		.sort((a, b) => Number(working?.has(b.id) ?? false) - Number(working?.has(a.id) ?? false))
		.slice(0, 3);
	return (
		<span className="flex shrink-0 items-center" data-bot-group-faces>
			{shown.map((bot, index) => (
				<span className={cx(index > 0 && "-ml-1.5")} key={bot.id}>
					<BotAvatar bot={bot} size={size} working={working?.has(bot.id)} />
				</span>
			))}
			{bots.length > shown.length && (
				<span className="ml-0.5 text-sc-2xs text-(--sc-text-muted) tabular-nums">
					+{bots.length - shown.length}
				</span>
			)}
		</span>
	);
}

/** A room's members as bots, in member order. */
export function roomBots(room: Room, bots: readonly Bot[]): Bot[] {
	return room.members.flatMap(id => bots.find(bot => bot.id === id) ?? []);
}

/** The members with a question still open. */
export function roomAnswering(room: Room): Set<string> {
	const answering = new Set<string>();
	for (const message of room.messages)
		for (const turn of message.turns) if (turn.state === "asked") answering.add(turn.bot);
	return answering;
}

/** A group row's second line: its newest post, who wrote it (Orca's `BotGroupLatestSchema`), or that it has none. */
export function roomPreview(room: Room, bots: readonly Bot[], t: (key: string) => string): string {
	const latest = room.messages.at(-1);
	if (!latest) return t("bots.groups.noPosts");
	const who =
		latest.author === "owner"
			? t("bots.items.activity.you")
			: (bots.find(bot => bot.id === latest.author)?.name ?? latest.name);
	return `${who}: ${latest.text.replace(/\s+/g, " ").slice(0, 120)}`;
}
