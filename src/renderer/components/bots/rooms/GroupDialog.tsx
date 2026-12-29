/**
 * New group, and a group's members and leader (Orca's `BotGroupMembersDialog.tsx:1-408`, `NewBotDialog`'s group path,
 * MIT, re-implemented; FK-B41): a name, the bots it holds (at least one, on whichever computers) and who answers a post
 * that names nobody (the first bot picked until another is chosen). The bots stand two to a row, one on a phone. Those picked are named under
 * the list, which scrolls: the leader can be out of sight in it. A bot is in one group at most, so those of other groups
 * are not offered, whichever computer keeps the group. A new group whose bots are all on one paired computer is made
 * there (the core decides). It opens its room. A chunk of its own, loaded when the dialog is first opened.
 */
import { useId, useState } from "react";
import { ROOM_NAME_MAX, type Room, type RoomReplyMode } from "../../../../shared/bots";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { holdsBot, roomByKey, roomKey, roomMembers, toRoom } from "../../../lib/rooms";
import { useBotsStore } from "../../../stores/bots";
import { Button, Checkbox, Input, Modal, Select } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { BotOwner } from "../BotOwner";
import { ChoiceLabel, FormDialog, useFormAction } from "../bot-kit";
import { openRoomPage } from "../bot-page";
import { GroupTransfer, type TransferEntry, useTransferEntry } from "./GroupTransfer";
import { shownReplyMode, useReplyModes } from "./reply-modes";
import { useRoomAway } from "./room-faces";

const GroupArchive = lazyChunk(() => import("./GroupArchive").then(module => ({ default: module.GroupArchive })));

export function GroupDialog({ edit, onClose }: { edit?: string; onClose: () => void }) {
	const t = useT();
	const room = useBotsStore(s => roomByKey(s.state.rooms, edit));
	const entry = useTransferEntry(edit, room);
	const [transfer, open] = useState<TransferEntry | "archive">();
	if (transfer === "archive" && entry && room)
		return <GroupArchive room={room} onBack={() => open(undefined)} onClose={onClose} />;
	if (transfer && transfer !== "archive")
		return <GroupTransfer entry={transfer} onBack={() => open(undefined)} onClose={onClose} />;
	// A move can remove the original key while this dialog is open. Never turn an edit into roomCreate.
	if (edit !== undefined && !room)
		return (
			<Modal open onClose={onClose} size="sm" title={t("bots.groups.section")}>
				<p role="alert" className="text-sc-sm">
					{t("bots.groups.gone")}
				</p>
			</Modal>
		);
	return <GroupForm transfer={entry} onMove={open} room={room} onClose={onClose} />;
}

function GroupForm({
	room,
	onClose,
	transfer,
	onMove,
}: {
	room?: Room;
	onClose: () => void;
	transfer?: TransferEntry;
	onMove: (entry: TransferEntry | "archive") => void;
}) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const rooms = useBotsStore(s => s.state.rooms);
	const command = useBotsStore(s => s.command);
	const [name, setName] = useState(room?.name ?? "");
	const [members, setMembers] = useState<readonly string[]>(room?.members ?? []);
	const [picked, setPicked] = useState<RoomReplyMode | null>(room?.replyMode ?? null);
	const away = useRoomAway(room);
	const legend = useId();
	const { busy, error, run } = useFormAction();
	const others = rooms?.filter(other => !room || roomKey(other) !== roomKey(room)) ?? [];
	const own = room ? roomMembers(room, bots) : [];
	const offered: typeof own = [
		...bots
			.filter(bot => own.some(member => member.bot === bot) || !others.some(other => holdsBot(other, bot)))
			.map(bot => ({ id: bot.id, name: bot.name, device: bot.device, bot })),
		// A member on a computer this one is not paired with stays, or goes, like any other.
		...own.filter(member => !member.bot),
	];
	const known = members.flatMap(id => offered.find(member => member.id === id) ?? []);
	// A member no computer lists any more does not count: the core drops it with the next change.
	const ready = name.trim().length > 0 && known.length > 0;
	const replyMode = shownReplyMode(picked, known);
	const modes = useReplyModes(known);
	const dirty = room
		? name !== room.name ||
			picked !== room.replyMode ||
			members.length !== room.members.length ||
			members.some((id, index) => room.members[index] !== id)
		: name !== "" || members.length > 0;
	const submit = () => {
		if (!ready || away !== undefined) return;
		void run(async () => {
			if (room) {
				await command({ action: "roomUpdate", ...toRoom(room), name: name.trim(), bots: [...members], replyMode });
			} else {
				const { madeRoom } = await command({
					action: "roomCreate",
					name: name.trim(),
					bots: [...members],
					replyMode,
				});
				if (madeRoom) openRoomPage(madeRoom);
			}
			onClose();
		});
	};
	return (
		<FormDialog
			busy={busy}
			className="flex flex-col gap-4"
			disabled={!ready || away !== undefined}
			disabledReason={
				away !== undefined
					? t("bots.groups.away", { device: away })
					: known.length === 0
						? t("bots.groups.pickOne")
						: undefined
			}
			error={error}
			footerStart={
				transfer && (
					<div className="mr-auto flex flex-wrap gap-2">
						{room && (
							<Button variant="ghost" type="button" disabled={busy || dirty} onClick={() => onMove("archive")}>
								{t("bots.move.archive")}
							</Button>
						)}
						<Button
							type="button"
							disabled={busy || dirty}
							disabledReason={dirty ? t("bots.move.dirty") : undefined}
							onClick={() => onMove(transfer)}
						>
							{t(transfer.kind === "pending" ? "bots.move.recover" : "bots.move.open")}
						</Button>
					</div>
				)
			}
			formProps={{ "data-bot-group-dialog": true }}
			onClose={onClose}
			onSubmit={submit}
			submitLabel={room ? t("common.save") : t("bots.groups.create")}
			title={room ? t("bots.groups.editTitle", { name: room.name }) : t("bots.groups.newTitle")}
		>
			<Input
				label={t("bots.groups.name")}
				maxLength={ROOM_NAME_MAX}
				onChange={event => setName(event.target.value)}
				placeholder={t("bots.groups.namePlaceholder")}
				value={name}
			/>
			<fieldset aria-labelledby={legend} className="flex min-w-0 flex-col gap-1.5">
				<legend className="mb-1.5 text-sc-sm font-medium" id={legend}>
					{t("bots.groups.members")}
				</legend>
				<div className="-mx-1 grid max-h-64 grid-cols-1 gap-2 overflow-y-auto p-1 sm:grid-cols-2">
					{offered.length === 0 && (
						<p className="text-sc-sm text-(--sc-text-muted) sm:col-span-2" data-bot-group-none>
							{t("bots.groups.noneFree")}
						</p>
					)}
					{offered.map(({ id, name, device, bot }) => (
						<ChoiceLabel
							className="flex min-w-0 items-center gap-2"
							control={
								<Checkbox
									checked={members.includes(id)}
									onChange={event =>
										setMembers(
											event.target.checked ? [...members, id] : members.filter(member => member !== id),
										)
									}
								/>
							}
							data-bot-group-member={id}
							detail={bot?.specialty || undefined}
							key={`${device ?? ""}:${id}`}
							leading={<BotAvatar bot={bot ?? { id, name }} mark={bot?.paused ? "paused" : null} size={28} />}
							title={
								<span className="flex min-w-0 items-baseline gap-1.5">
									<span className="truncate">{name}</span>
									<BotOwner device={device} />
								</span>
							}
						/>
					))}
				</div>
				{known.length > 0 && (
					<p className="text-sc-sm text-(--sc-text-muted)" data-bot-group-picked>
						{t("bots.groups.picked", { count: known.length, names: known.map(bot => bot.name).join(", ") })}
					</p>
				)}
			</fieldset>
			<Select
				data-bot-group-mode
				disabled={known.length === 0}
				hint={t("bots.groups.replies.hint")}
				label={t("bots.groups.replies.label")}
				onChange={event => setPicked(event.target.value as RoomReplyMode)}
				options={modes}
				value={replyMode}
			/>
		</FormDialog>
	);
}
