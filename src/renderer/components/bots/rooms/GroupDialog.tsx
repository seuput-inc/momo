/**
 * New group, and a group's members and leader (Orca's `BotGroupMembersDialog.tsx:1-408`, `NewBotDialog`'s group path,
 * MIT, re-implemented; FK-B41): a name, the bots it holds (at least one) and who answers a post that names nobody (the
 * first bot picked until another is chosen). The bots picked are named under the list, which scrolls: the leader can be
 * out of sight in it. A bot is in one group at most, so those of other groups are not offered. A new group opens its
 * room. A chunk of its own, loaded when the dialog is first opened.
 */
import { useId, useState } from "react";
import { ROOM_NAME_MAX, type Room, type RoomReplyMode } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { Checkbox, Input, Select } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { BotOwner } from "../BotOwner";
import { ChoiceLabel, FormDialog, useFormAction } from "../bot-kit";
import { openRoomPage } from "../bot-page";

export function GroupDialog({ room, onClose }: { room?: Room; onClose: () => void }) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const remote = useBotsStore(s => s.state.remote);
	const rooms = useBotsStore(s => s.state.rooms);
	const command = useBotsStore(s => s.command);
	const [name, setName] = useState(room?.name ?? "");
	const [members, setMembers] = useState<readonly string[]>(room?.members ?? []);
	const [picked, setPicked] = useState<RoomReplyMode | null>(room?.replyMode ?? null);
	const legend = useId();
	const { busy, error, run } = useFormAction();
	const ready = name.trim().length > 0 && members.length > 0;
	const elsewhere = new Set(rooms?.flatMap(other => (other.id === room?.id ? [] : other.members)));
	const offered = bots.filter(bot => room?.members.includes(bot.id) || !elsewhere.has(bot.id));
	const known = members.flatMap(id => bots.find(bot => bot.id === id) ?? []);
	// A leader taken out of the group, or one no list names, hands the lead to the first bot left: the choice shown is
	// the one saved.
	const replyMode: RoomReplyMode =
		picked && (!picked.startsWith("bot:") || known.some(bot => bot.id === picked.slice(4)))
			? picked
			: `bot:${known[0]?.id ?? members[0] ?? ""}`;
	const leads = (bot: (typeof known)[number]) => {
		const device = bot.device && remote?.find(host => host.device === bot.device)?.name;
		return device
			? t("bots.groups.replies.botOn", { name: bot.name, device })
			: t("bots.groups.replies.bot", { name: bot.name });
	};
	const submit = () => {
		if (!ready) return;
		void run(async () => {
			if (room) {
				await command({ action: "roomUpdate", id: room.id, name: name.trim(), bots: [...members], replyMode });
			} else {
				const state = await command({ action: "roomCreate", name: name.trim(), bots: [...members], replyMode });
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
					{offered.length === 0 && (
						<p className="text-sc-sm text-(--sc-text-muted)" data-bot-group-none>
							{t("bots.groups.noneFree")}
						</p>
					)}
					{offered.map(bot => (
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
				{known.length > 0 && (
					<p className="text-sc-sm text-(--sc-text-muted)" data-bot-group-picked>
						{t("bots.groups.picked", { count: known.length, names: known.map(bot => bot.name).join(", ") })}
					</p>
				)}
			</fieldset>
			<Select
				data-bot-group-mode
				disabled={members.length === 0}
				hint={t("bots.groups.replies.hint")}
				label={t("bots.groups.replies.label")}
				onChange={event => setPicked(event.target.value as RoomReplyMode)}
				options={[
					...known.map(bot => ({
						value: `bot:${bot.id}`,
						label: leads(bot),
					})),
					{ value: "all", label: t("bots.groups.replies.all") },
					{ value: "mentions", label: t("bots.groups.replies.mentions") },
				]}
				value={replyMode}
			/>
		</FormDialog>
	);
}
