/**
 * Hand a session to a bot (Orca's `hand-to-bot/HandToBotFlow.tsx:250-343`, FK-B43): the bot's home chat becomes the
 * session's opener (it works for the bot now, nested under it) and gets what to do with it as a message. "New bot…"
 * makes one for it first, the hand-over its first message. A paused bot, or one with no home chat yet, cannot take it.
 */
import { Plus } from "lucide-react";
import { useId, useState } from "react";
import { useT } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { Radio, TextArea } from "../common";
import { BotAvatar } from "./BotAvatar";
import { ChoiceLabel, FormDialog, useFormAction } from "./bot-kit";
import { openBotDialog } from "./bot-launch";

const NEW = "new";

export function HandToBotDialog({
	tabId,
	title,
	device,
	onClose,
}: {
	/** The session's tab here; on a paired computer (`device`), its file there. */
	tabId: string;
	title: string;
	device?: string;
	onClose: () => void;
}) {
	const t = useT();
	const group = useId();
	// The session's own computer's bots: a bot opens and reads its sessions where it lives.
	const bots = useBotsStore(s => s.state.bots).filter(bot => bot.device === device);
	const command = useBotsStore(s => s.command);
	const ready = bots.filter(bot => !bot.paused && bot.home);
	const [picked, setPicked] = useState<string>(ready[0]?.id ?? NEW);
	const [text, setText] = useState("");
	const { busy, error, run } = useFormAction();
	const message = text.trim() || t("bots.hand.defaultText", { title });
	const submit = () => {
		if (busy) return;
		if (picked === NEW)
			openBotDialog({
				kind: "new",
				draft: { handOver: { tabId, title, text: message, ...(device ? { device } : {}) } },
			});
		else
			void run(async () => {
				await command({ action: "handTo", id: picked, session: tabId, text: message });
				onClose();
			});
	};
	return (
		<FormDialog
			busy={busy}
			error={error}
			formProps={{ "data-hand-to-bot": true }}
			onClose={onClose}
			onSubmit={submit}
			submitLabel={picked === NEW ? t("bots.hand.newBot") : t("bots.hand.submit")}
			title={t("bots.hand.title", { title })}
		>
			<p className="text-sc-sm text-(--sc-text-muted)">{t("bots.hand.description")}</p>
			<fieldset className="flex flex-col gap-1.5">
				<legend className="sr-only">{t("destination.bots")}</legend>
				<ChoiceLabel
					control={<Radio checked={picked === NEW} name={group} onChange={() => setPicked(NEW)} />}
					detail={t("bots.hand.newHint")}
					leading={
						<span className="inline-flex size-8 items-center justify-center rounded-(--sc-radius-md) border border-dashed border-(--sc-line-strong)">
							<Plus aria-hidden className="size-(--sc-icon-md)" />
						</span>
					}
					title={t("bots.hand.new")}
					wrap
				/>
				{bots.map(bot => {
					const reason = bot.paused ? t("bots.row.paused") : !bot.home ? t("bots.hand.noHome") : null;
					return (
						<ChoiceLabel
							className={reason ? "flex items-center gap-2 opacity-60" : "flex items-center gap-2"}
							control={
								<Radio
									checked={picked === bot.id}
									disabled={reason !== null}
									name={group}
									onChange={() => setPicked(bot.id)}
								/>
							}
							detail={reason ?? bot.specialty ?? ""}
							key={bot.id}
							leading={<BotAvatar bot={bot} size={32} />}
							title={bot.name}
						/>
					);
				})}
			</fieldset>
			<TextArea
				autoGrow
				label={t("bots.hand.what")}
				onChange={event => setText(event.target.value)}
				placeholder={t("bots.hand.whatPlaceholder")}
				rows={2}
				value={text}
			/>
		</FormDialog>
	);
}
