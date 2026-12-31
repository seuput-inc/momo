/**
 * The side panel beside a bot group's room (#1019, the owner's ask: a group's chat is laid out as a bot's chat is), in
 * the place a bot chat's Items and Settings have there:
 *
 * - Items: every member's items in one flat list, as a bot's Home draws its own (`RoomItems`).
 * - Members: each with what it does now, its work and its model (`MemberRow`).
 *   Under them who answers a post that names nobody, Edit group and Delete group.
 */
import { AtSign, ListFilter, Pencil, Settings2, Trash2 } from "lucide-react";
import { useMemo, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import type { Bot, Room, RoomReplyMode } from "../../../../shared/bots";
import { useInspectorRoom } from "../../../hooks/use-chat-inspector";
import { currentShellMode } from "../../../hooks/use-shell-mode";
import { useT } from "../../../lib/i18n";
import { roomBots, roomKey, roomMembers, toRoom } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import { pageTabId } from "../../../stores/page-tabs";
import { useUiStore } from "../../../stores/ui";
import { Button, IconButton, ListRow, PanelSection, Select, StatusDot, WorkingArc } from "../../common";
import { ProviderMark } from "../../settings/providers/ProviderMark";
import { BotAvatar } from "../BotAvatar";
import { BotOwner } from "../BotOwner";
import { BotWorkCounts, useBotWork } from "../BotWorkCounts";
import { openBotDialog, openBotHome, toastFailure } from "../bot-launch";
import { botPageKey, openBotPage } from "../bot-page";
import { ItemsPane } from "../items/ItemsPane";
import { openItem, showOnly } from "../items/item-store";
import { useWorkingBots } from "../use-working-bots";
import { runsOf, useRunsLabel } from "./bot-runs";
import { DeleteGroup } from "./DeleteGroup";
import { type MemberRun, memberDoing, memberRunning, useMemberRuns } from "./member-state";
import { shownReplyMode, useReplyModes } from "./reply-modes";
import { setRoomMention } from "./room-drafts";
import { openRoomTurns, roomAnswering, useRoomAway } from "./room-faces";
import { useLiveRoom } from "./room-live";
import type { OpenAsk } from "./room-opened";

/** A phone's panel is a sheet over the room: it goes away with the room it was opened from. */
function putSheetAway(): void {
	if (currentShellMode() === "phone") useUiStore.setState({ panelVisible: false });
}

/**
 * One member: what it does while it answers, what it has at hand and the model it runs on. A press opens its home chat;
 * at its end, calling it in the box, the group's items narrowed to its own, and its settings.
 */
function MemberRow({
	room,
	bot,
	busy,
	working,
	ask,
	run,
}: {
	room: Room;
	bot: Bot;
	/** A question of the room is with it. */
	busy: boolean;
	working: boolean;
	ask: OpenAsk | undefined;
	run: MemberRun["run"];
}) {
	const t = useT();
	const doing = useLiveRoom(room, live =>
		(busy && memberRunning(live[bot.id], run)) || run?.ask
			? memberDoing(t, live[bot.id], run, ask)
			: working
				? t("titlebar.status.working")
				: undefined,
	);
	const work = useBotWork(useMemo(() => [bot], [bot]));
	const model = useRunsLabel(runsOf(bot), t);
	return (
		<ListRow
			description={
				(doing || model) && (
					<span className="flex min-w-0 items-center gap-2">
						{doing && (
							<span className="flex min-w-0 items-center gap-1" data-room-member-doing>
								{run?.ask ? <StatusDot decorative tone="attention" /> : <WorkingArc state="turn" />}
								<span className="truncate">{doing}</span>
							</span>
						)}
						{model && (
							<span className="flex min-w-0 items-center gap-1 text-sc-xs" data-room-member-model>
								{model.mark.id && <ProviderMark className="size-3 shrink-0" provider={model.mark} />}
								<span className="truncate">
									{model.name}
									{model.effort && ` · ${model.effort}`}
								</span>
							</span>
						)}
					</span>
				)
			}
			leading={
				<BotAvatar
					bot={bot}
					mark={run?.ask ? "needsYou" : bot.paused ? "paused" : null}
					size={28}
					working={!!doing && !run?.ask}
				/>
			}
			onClick={() => {
				putSheetAway();
				void openBotHome(bot).catch(() => {});
			}}
			rowProps={{ "data-room-member": bot.id }}
			secondary={<span className="min-w-0">{work.active.length > 0 && <BotWorkCounts work={work} />}</span>}
			title={
				<span className="flex min-w-0 items-baseline gap-1.5">
					<span className="truncate">{bot.name}</span>
					<BotOwner device={bot.device} />
				</span>
			}
			// Under the name, so a narrow panel keeps it, what the bot does and its model whole.
			secondaryEnd={
				<span className="relative z-(--sc-z-raised) -mr-1.5 flex shrink-0 items-center">
					<IconButton
						data-room-member-mention
						icon={<AtSign />}
						label={t("bots.groups.mentionOne", { name: bot.name })}
						onClick={() => {
							putSheetAway();
							setRoomMention(room, bot.name);
						}}
						size="sm"
					/>
					<IconButton
						data-room-member-items
						icon={<ListFilter />}
						label={t("bots.groups.memberItems", { name: bot.name })}
						onClick={() => {
							const owner = roomKey(room);
							openItem(owner, null);
							showOnly(owner, [botPageKey(bot.id, bot.device)]);
							useUiStore.getState().setPanelTab("room-items");
						}}
						size="sm"
					/>
					<IconButton
						icon={<Settings2 />}
						label={t("bots.groups.memberSettings", { name: bot.name })}
						onClick={() => {
							putSheetAway();
							openBotPage(bot.id, "settings", bot.device);
						}}
						size="sm"
					/>
				</span>
			}
		/>
	);
}

function RoomMembers({ room, members }: { room: Room; members: readonly Bot[] }) {
	const t = useT();
	const [deleting, setDeleting] = useState(false);
	const answering = useMemo(() => roomAnswering(room), [room]);
	const open = useMemo(() => openRoomTurns(room), [room]);
	const runs = useMemberRuns(room, members, answering);
	const { working } = useWorkingBots(members, [room]);
	const everyone = useMemo(() => roomMembers(room, members), [room, members]);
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
				{runs.map(({ bot, run }) => (
					<MemberRow
						ask={open.get(bot.id)}
						bot={bot}
						busy={answering.has(bot.id)}
						working={working.has(bot)}
						key={botPageKey(bot.id, bot.device)}
						room={room}
						run={run}
					/>
				))}
				{everyone
					.filter(member => !member.bot)
					.map(({ id, name }) => (
						// On a computer this one is not paired with: there is no chat or page of it to open here.
						<ListRow
							disabled
							key={id}
							leading={<BotAvatar bot={{ id, name }} size={28} />}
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
	// Only the Members view needs posts and turns. Items follow the roster.
	const room = useBotsStore(
		useShallow(s => {
			const current = s.state.rooms?.find(known => pageTabId("room", roomKey(known)) === shown);
			if (!current) return undefined;
			const { id, device, members, roster } = current;
			return { id, device, members, roster, detail: view === "room-members" ? current : undefined };
		}),
	);
	const members = useBotsStore(useShallow(s => (room ? roomBots(room, s.state.bots) : [])));
	if (!room) return null;
	if (room.detail) return <RoomMembers key={roomKey(room)} members={members} room={room.detail} />;
	return (
		<div className="flex min-h-0 min-w-0 flex-1 flex-col" data-room-items={room.id}>
			<ItemsPane bots={members} group key={roomKey(room)} owner={roomKey(room)} />
		</div>
	);
}
