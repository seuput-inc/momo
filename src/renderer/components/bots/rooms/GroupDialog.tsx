/**
 * New group, and a group's members (Orca's `BotGroupMembersDialog.tsx:1-408`, `NewBotDialog`'s group path, MIT,
 * re-implemented; FK-B41): a name and the bots it holds, at least one. A bot with no home chat yet joins all the same;
 * the room says so when it asks it. Saving a new group opens its room.
 */
import { useState } from "react";
import { ROOM_NAME_MAX, type Room } from "../../../../shared/bots";
import { useT } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { Checkbox, Input } from "../../common";
import { BotAvatar } from "../BotAvatar";
import { BotOwner } from "../BotOwner";
import { ChoiceLabel, FormDialog, useFormAction } from "../bot-form";
import { openRoomPage } from "../bot-page";

export function GroupDialog({ room, onClose }: { room?: Room; onClose: () => void }) {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const command = useBotsStore(s => s.command);
	const [name, setName] = useState(room?.name ?? "");
	const [members, setMembers] = useState<readonly string[]>(room?.members ?? []);
	const { busy, error, run } = useFormAction();
	const ready = name.trim().length > 0 && members.length > 0;
	const submit = () => {
		if (!ready) return;
		void run(async () => {
			if (room) {
				await command({ action: "roomUpdate", id: room.id, name: name.trim(), bots: [...members] });
			} else {
				const state = await command({ action: "roomCreate", name: name.trim(), bots: [...members] });
				const made = state.rooms?.find(entry => entry.name === name.trim());
				if (made) openRoomPage(made.id);
			}
			onClose();
		});
	};
	return (
		<FormDialog
			busy={busy}
			disabled={!ready}
			disabledReason={members.length === 0 ? t("bots.groups.pickOne") : undefined}
			error={error}
			formProps={{ "data-bot-group-dialog": true }}
			onClose={onClose}
			onSubmit={submit}
			submitLabel={room ? t("common.save") : t("bots.groups.create")}
			title={room ? t("bots.groups.membersTitle", { name: room.name }) : t("bots.groups.newTitle")}
		>
			<p className="text-sc-sm text-(--sc-text-muted)">{t("bots.groups.description")}</p>
			<Input
				label={t("bots.groups.name")}
				maxLength={ROOM_NAME_MAX}
				onChange={event => setName(event.target.value)}
				placeholder={t("bots.groups.namePlaceholder")}
				value={name}
			/>
			<fieldset className="flex flex-col gap-1.5">
				<legend className="mb-1 text-sc-sm font-medium">{t("bots.groups.members")}</legend>
				{bots.map(bot => (
					<ChoiceLabel
						control={
							<Checkbox
								checked={members.includes(bot.id)}
								onChange={event =>
									setMembers(
										event.target.checked ? [...members, bot.id] : members.filter(member => member !== bot.id),
									)
								}
							/>
						}
						data-bot-group-member={bot.id}
						detail={!bot.home ? t("bots.groups.noHome") : (bot.specialty ?? "")}
						key={bot.id}
						leading={<BotAvatar bot={bot} size={28} />}
						title={
							<span className="flex min-w-0 items-baseline gap-1.5">
								<span className="truncate">{bot.name}</span>
								<BotOwner device={bot.device} />
							</span>
						}
					/>
				))}
			</fieldset>
		</FormDialog>
	);
}
