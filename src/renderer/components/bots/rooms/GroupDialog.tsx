/**
 * New group, and a group's members and rules (Orca's `BotGroupMembersDialog.tsx:1-408`, `NewBotDialog`'s group path, MIT,
 * re-implemented; FK-B41): a name, the bots it holds (at least one), who answers a post that names nobody (the first bot
 * picked until another is chosen), and how far the bots may call each other. A new group opens its room. A chunk of its
 * own, loaded when the dialog is first opened.
 */
import { useId, useState } from "react";
import {
	ROOM_DEPTH_DEFAULT,
	ROOM_DEPTH_MAX,
	ROOM_HANDOFFS_DEFAULT,
	ROOM_HANDOFFS_MAX,
	ROOM_NAME_MAX,
	type Room,
	type RoomReplyMode,
} from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { Checkbox, Input, Select } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { BotOwner } from "../BotOwner";
import { ChoiceLabel, FormDialog, useFormAction } from "../bot-kit";
import { openRoomPage } from "../bot-page";

const numbers = (from: number, to: number) => Array.from({ length: to - from + 1 }, (_, index) => from + index);

export function GroupDialog({ room, onClose }: { room?: Room; onClose: () => void }) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const command = useBotsStore(s => s.command);
	const [name, setName] = useState(room?.name ?? "");
	const [members, setMembers] = useState<readonly string[]>(room?.members ?? []);
	const [picked, setPicked] = useState<RoomReplyMode | null>(room?.replyMode ?? null);
	const [depth, setDepth] = useState(room?.maxHandoffDepth ?? ROOM_DEPTH_DEFAULT);
	const [handoffs, setHandoffs] = useState(room?.maxHandoffsPerTurn ?? ROOM_HANDOFFS_DEFAULT);
	const legend = useId();
	const { busy, error, run } = useFormAction();
	const ready = name.trim().length > 0 && members.length > 0;
	const known = members.flatMap(id => bots.find(bot => bot.id === id) ?? []);
	// A leader taken out of the group hands the lead to the first bot left.
	const replyMode: RoomReplyMode =
		picked && (!picked.startsWith("bot:") || members.includes(picked.slice(4))) ? picked : `bot:${members[0] ?? ""}`;
	const submit = () => {
		if (!ready) return;
		const rules = { replyMode, maxHandoffDepth: depth, maxHandoffsPerTurn: handoffs };
		void run(async () => {
			if (room) {
				await command({ action: "roomUpdate", id: room.id, name: name.trim(), bots: [...members], ...rules });
			} else {
				const state = await command({ action: "roomCreate", name: name.trim(), bots: [...members], ...rules });
				const made = state.rooms?.find(entry => entry.name === name.trim());
				if (made) openRoomPage(made.id);
			}
			onClose();
		});
	};
	return (
		<FormDialog
			busy={busy}
			className="flex flex-col gap-4"
			disabled={!ready}
			disabledReason={members.length === 0 ? t("bots.groups.pickOne") : undefined}
			error={error}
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
				<div className="-mx-1 flex max-h-64 flex-col gap-2 overflow-y-auto p-1">
					{bots.map(bot => (
						<ChoiceLabel
							control={
								<Checkbox
									checked={members.includes(bot.id)}
									onChange={event =>
										setMembers(
											event.target.checked
												? [...members, bot.id]
												: members.filter(member => member !== bot.id),
										)
									}
								/>
							}
							data-bot-group-member={bot.id}
							detail={bot.specialty || undefined}
							key={`${bot.device ?? ""}:${bot.id}`}
							leading={<BotAvatar bot={bot} mark={bot.paused ? "paused" : null} size={28} />}
							title={
								<span className="flex min-w-0 items-baseline gap-1.5">
									<span className="truncate">{bot.name}</span>
									<BotOwner device={bot.device} />
								</span>
							}
						/>
					))}
				</div>
			</fieldset>
			<Select
				data-bot-group-mode
				disabled={members.length === 0}
				label={t("bots.groups.replies.label")}
				onChange={event => setPicked(event.target.value as RoomReplyMode)}
				options={[
					...known.map(bot => ({
						value: `bot:${bot.id}`,
						label: t("bots.groups.replies.bot", { name: bot.name }),
					})),
					{ value: "all", label: t("bots.groups.replies.all") },
					{ value: "mentions", label: t("bots.groups.replies.mentions") },
				]}
				value={replyMode}
			/>
			<div className="grid grid-cols-2 gap-3">
				<Select
					data-bot-group-depth
					label={t("bots.groups.depth")}
					onChange={event => setDepth(Number(event.target.value))}
					options={numbers(0, ROOM_DEPTH_MAX).map(value => ({
						value: String(value),
						label: value === 0 ? t("bots.groups.depthNone") : t("bots.groups.depthValue", { count: value }),
					}))}
					value={depth}
				/>
				<Select
					data-bot-group-handoffs
					disabled={depth === 0}
					label={t("bots.groups.handoffs")}
					onChange={event => setHandoffs(Number(event.target.value))}
					options={numbers(1, ROOM_HANDOFFS_MAX).map(value => ({
						value: String(value),
						label: t("bots.groups.handoffsValue", { count: value }),
					}))}
					value={handoffs}
				/>
			</div>
		</FormDialog>
	);
}
