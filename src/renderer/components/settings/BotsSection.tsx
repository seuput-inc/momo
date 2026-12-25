/**
 * Settings › Bots (Orca's `settings/bots/BotsSettingsPane.tsx` and `BotSettingsGroups.tsx:184-277`, FK-B49, FS70):
 * whether this device's sidebar shows the Bots section (the Bots nav row's own "hide", device-local: no second pref),
 * then this computer's bots and its paired hosts', each Active or Paused; a bot opens its settings in place
 * (`BotSettings`, the same view as the bot page's Settings tab) with "Back to Bots", whichever tab is focused.
 */
import { ChevronLeft, Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { type Bot, canChooseLegacyPeers } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { ensureBots, useBotsStore } from "../../stores/bots";
import { useSidebarFolds } from "../../stores/sidebar-folds";
import { toastError } from "../../stores/toast";
import { webRuntime } from "../../web/runtime";
import { BotAvatar } from "../bots/BotAvatar";
import { BotOwner } from "../bots/BotOwner";
import { BotSettings } from "../bots/BotSettings";
import { openBotDialog } from "../bots/bot-launch";
import { botPageKey } from "../bots/bot-page";
import { ensureHiddenCards, setCardHidden, useHiddenCards } from "../chat/bots/hidden-cards";
import { Badge, Button, EmptyState, ListRow, Modal, SectionLabel, SwitchField } from "../common";
import { SettingsSection } from "./SettingsLayout";
import { CheckRow, useAsyncAction } from "./shared";

export function BotsSection() {
	const t = useT();
	// A paired host's bots come after this computer's, with its name; their settings send each change to the host.
	const bots = useBotsStore(s => s.state.bots);
	const shown = useSidebarFolds(s => s.navHidden.bots !== true);
	const [open, setOpen] = useState<string | null>(null);
	useEffect(() => ensureBots(), []);
	const bot = bots.find(known => botPageKey(known.id, known.device) === open);
	if (bot)
		return (
			<SettingsSection id="settings-bots-bot" scope="app" title={bot.name}>
				<Button
					className="self-start"
					icon={<ChevronLeft />}
					onClick={() => setOpen(null)}
					size="sm"
					variant="ghost"
				>
					{t("bots.settings.backToBots")}
				</Button>
				<BotSettings bot={bot} onDeleted={() => setOpen(null)} />
			</SettingsSection>
		);
	return (
		<SettingsSection
			actions={
				<Button
					data-settings-bots-new
					icon={<Plus />}
					onClick={() => openBotDialog({ kind: "new" })}
					size="sm"
					variant="secondary"
				>
					{t("bots.add.new")}
				</Button>
			}
			id="settings-bots"
			scope="app"
			title={t("bots.settings.listTitle")}
		>
			<SwitchField
				checked={shown}
				id="setting-bots-sidebar"
				label={t("bots.settings.showInSidebar")}
				onCheckedChange={on => useSidebarFolds.getState().setNavHidden("bots", !on)}
			/>
			{!webRuntime() && <LegacyPeerAccess bots={bots.filter(bot => !bot.device)} />}
			<HiddenCards />
			{bots.length === 0 ? (
				<EmptyState size="row" title={t("bots.empty.title")} />
			) : (
				<div className="flex flex-col gap-px" data-settings-bots>
					{bots.map(item => (
						<ListRow
							buttonProps={{ "data-settings-bot": item.id }}
							secondary={item.specialty}
							key={botPageKey(item.id, item.device)}
							leading={<BotAvatar bot={item} size={28} />}
							meta={
								<>
									<BotOwner device={item.device} />
									<Badge size="xs" variant={item.paused ? "muted" : "success"}>
										{item.paused ? t("bots.row.paused") : t("bots.settings.activeState")}
									</Badge>
								</>
							}
							onClick={() => setOpen(botPageKey(item.id, item.device))}
							title={item.name}
						/>
					))}
				</div>
			)}
		</SettingsSection>
	);
}

function LegacyPeerAccess({ bots }: { bots: readonly Bot[] }) {
	const t = useT();
	const [picked, setPicked] = useState<string[] | null>(null);
	const saveAction = useAsyncAction();
	const eligible = bots.filter(canChooseLegacyPeers);
	if (eligible.length === 0 && !picked) return null;
	const title = t("bots.access.legacyTitle");
	if (!picked)
		return (
			<Button className="self-start" onClick={() => setPicked([])} variant="secondary">
				{title}
			</Button>
		);
	const apply = async () => {
		const ok = await saveAction.run(
			() => useBotsStore.getState().command({ action: "allowLegacyPeers", ids: picked }),
			title,
		);
		setPicked(ok ? null : []);
	};
	return (
		<Modal
			open
			title={title}
			onClose={() => setPicked(null)}
			footer={
				<>
					<Button variant="secondary" onClick={() => setPicked(null)}>
						{t("common.cancel")}
					</Button>
					<Button
						variant="primary"
						disabled={
							saveAction.busy || !picked.length || picked.some(id => !eligible.some(bot => bot.id === id))
						}
						onClick={() => void apply()}
					>
						{t("common.apply")}
					</Button>
				</>
			}
		>
			<div className="mb-2 text-sc-sm text-(--sc-text-muted)">{t("bots.access.legacyHint")}</div>
			{eligible.map(bot => (
				<CheckRow
					checked={picked.includes(bot.id)}
					className="py-1"
					key={bot.id}
					label={`${bot.name} · ${bot.id}`}
					onChange={event =>
						setPicked(event.target.checked ? [...picked, bot.id] : picked.filter(id => id !== bot.id))
					}
				/>
			))}
		</Modal>
	);
}

/** Bot cards hidden from chats (a card's Hide, FC20), each with Show again; nothing while none is hidden. */
function HiddenCards() {
	const t = useT();
	const hidden = useHiddenCards(s => s.hidden);
	useEffect(() => {
		void ensureHiddenCards().catch(() => {});
	}, []);
	if (hidden.length === 0) return null;
	return (
		<div className="flex flex-col gap-px" data-settings-hidden-cards>
			<SectionLabel>{t("chat.botCards.hiddenTitle")}</SectionLabel>
			{hidden.map(kind => (
				<ListRow
					actions={
						<Button
							onClick={() =>
								void setCardHidden(kind, false).catch((error: unknown) =>
									toastError({ title: t("chat.botCards.hideFailed"), error }),
								)
							}
							size="sm"
							variant="ghost"
						>
							{t("chat.botCards.showAgain")}
						</Button>
					}
					key={kind}
					title={t(`chat.botCards.kind.${kind}`)}
				/>
			))}
		</div>
	);
}
