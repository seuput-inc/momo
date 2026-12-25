/**
 * The side panel beside a bot group's room (#1019, the owner's ask: a group's chat is laid out as a bot's chat is), in
 * the place a bot chat's Items and Settings have there:
 *
 * - Items: every member's items in one list, each with its project (`ItemsPane`, a group's list).
 * - Members: each opens its home chat, or its settings from the row's end, and says what it does while it answers.
 *   Under them who answers a post that names nobody, Edit group and Delete group.
 */
import { Pencil, Settings2, Trash2 } from "lucide-react";
import { useMemo, useState } from "react";
import type { Bot, Room, RoomReplyMode } from "../../../../shared/bots";
import { useInspectorRoom } from "../../../hooks/use-chat-inspector";
import { currentShellMode } from "../../../hooks/use-shell-mode";
import { useT } from "../../../lib/i18n";
import { roomBots, roomKey, roomMembers, toRoom } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import { pageTabId } from "../../../stores/page-tabs";
import { useUiStore } from "../../../stores/ui";
import { Button, IconButton, ListRow, PanelSection, Select } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { BotOwner } from "../BotOwner";
import { openBotDialog, openBotHome, toastFailure } from "../bot-launch";
import { botPageKey, openBotPage } from "../bot-page";
import { ItemsPane } from "../items/ItemsPane";
import { DeleteGroup } from "./DeleteGroup";
import { memberDoing, useMemberRuns } from "./member-state";
import { shownReplyMode, useReplyModes } from "./reply-modes";
import { roomAnswering, useRoomAway } from "./room-faces";
import { useLiveRoom } from "./room-live";

/** A phone's panel is a sheet over the room: it goes away with the room it was opened from. */
function putSheetAway(): void {
	if (currentShellMode() === "phone") useUiStore.setState({ panelVisible: false });
}

function RoomMembers({ room, members }: { room: Room; members: readonly Bot[] }) {
	const t = useT();
	const [deleting, setDeleting] = useState(false);
	const runs = useMemberRuns(room, members);
	const live = useLiveRoom(room);
	const answering = roomAnswering(room);
	const bots = useBotsStore(s => s.state.bots);
	const everyone = useMemo(() => roomMembers(room, bots), [room, bots]);
	const modes = useReplyModes(everyone);
	const away = useRoomAway(room);
	const setMode = (replyMode: RoomReplyMode) =>
		void useBotsStore
			.getState()
			.command({ action: "roomUpdate", ...toRoom(room), replyMode })
			.catch(toastFailure(t("bots.groups.updateFailed")));
	return (
		<div className="min-h-0 min-w-0 flex-1 overflow-y-auto" data-room-members={room.id}>
			<PanelSection className="px-2" headless label={t("bots.groups.members")} name="room-members">
				{runs.map(({ bot, run }) => {
					const busy = answering.has(bot.id);
					return (
						<ListRow
							description={busy || run?.ask ? memberDoing(t, live[bot.id], run) : bot.specialty || undefined}
							key={botPageKey(bot.id, bot.device)}
							leading={
								<BotAvatar
									bot={bot}
									mark={run?.ask ? "needsYou" : bot.paused ? "paused" : null}
									size={28}
									working={busy && !run?.ask}
								/>
							}
							onClick={() => {
								putSheetAway();
								void openBotHome(bot).catch(() => {});
							}}
							rowProps={{ "data-room-member": bot.id }}
							title={
								<span className="flex min-w-0 items-baseline gap-1.5">
									<span className="truncate">{bot.name}</span>
									<BotOwner device={bot.device} />
								</span>
							}
							trailing={
								<IconButton
									icon={<Settings2 />}
									label={t("bots.groups.memberSettings", { name: bot.name })}
									onClick={() => {
										putSheetAway();
										openBotPage(bot.id, "settings", bot.device);
									}}
									size="sm"
								/>
							}
						/>
					);
				})}
				{everyone
					.filter(member => !member.bot)
					.map(({ id, name }) => (
						// On a computer this one is not paired with: there is no chat or page of it to open here.
						<ListRow
							disabled
							key={id}
							leading={<BotAvatar bot={{ id, name }} size={28} working={answering.has(id)} />}
							rowProps={{ "data-room-member": id }}
							title={name}
						/>
					))}
			</PanelSection>
			<PanelSection headless label={t("bots.groups.replies.label")} name="room-replies">
				<Select
					data-room-mode
					disabled={away !== undefined}
					hint={t("bots.groups.replies.hint")}
					label={t("bots.groups.replies.label")}
					onChange={event => setMode(event.target.value as RoomReplyMode)}
					options={modes}
					value={shownReplyMode(room.replyMode, everyone)}
				/>
			</PanelSection>
			<PanelSection headless label={t("bots.groups.menuLabel", { name: room.name })} name="room-manage">
				{away !== undefined && (
					<p className="pb-2 text-sc-sm text-(--sc-text-muted)">{t("bots.groups.away", { device: away })}</p>
				)}
				<div className="flex flex-wrap gap-2">
					<Button
						disabled={away !== undefined}
						icon={<Pencil />}
						onClick={() => openBotDialog({ kind: "group", room: roomKey(room) })}
						size="sm"
						variant="secondary"
					>
						{t("bots.groups.edit")}
					</Button>
					<Button
						disabled={away !== undefined}
						icon={<Trash2 />}
						onClick={() => setDeleting(true)}
						size="sm"
						variant="ghost"
					>
						{t("bots.groups.delete")}
					</Button>
				</div>
			</PanelSection>
			<DeleteGroup onClose={() => setDeleting(false)} open={deleting} room={room} />
		</div>
	);
}

export function RoomPanel({ view }: { view: "room-items" | "room-members" }) {
	const shown = useInspectorRoom();
	const room = useBotsStore(s => s.state.rooms?.find(known => pageTabId("room", roomKey(known)) === shown));
	const bots = useBotsStore(s => s.state.bots);
	const members = useMemo(() => (room ? roomBots(room, bots) : []), [room, bots]);
	if (!room) return null;
	if (view === "room-members") return <RoomMembers key={roomKey(room)} members={members} room={room} />;
	return (
		<div className="flex min-h-0 min-w-0 flex-1 flex-col" data-room-items={room.id}>
			<ItemsPane bots={members} group key={roomKey(room)} owner={roomKey(room)} />
		</div>
	);
}
