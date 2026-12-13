/**
 * One bot's page (Orca's bot panel, `BotActivityPanel.tsx:52-100`, `BotPanelHeader.tsx:143-276`, `BotPausedBanner`):
 * its header (face with its exception mark, name renamed in place, its now line, Open home chat, the gear for its
 * settings and More: pause or resume, copy its folder) and three tabs: Items (its count of what needs the
 * person; FK-B35), Chats and Settings (FK-B12, B08).
 * A paused bot says so across the top with Resume (FK-B25).
 */
import { House, Settings2 } from "lucide-react";
import { useEffect, useState } from "react";
import { type Bot, itemsNeedingYou } from "../../../shared/bots";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { listedBotItems, refreshBots, useBotsStore } from "../../stores/bots";
import { toastError } from "../../stores/toast";
import { Banner, Button, IconButton, Input, LinkButton, Tabs } from "../common";
import { BotActionsMenu, setBotPaused } from "./BotActionsMenu";
import { BotAvatar } from "./BotAvatar";
import { BotChats } from "./BotChats";
import { BotOwner, useBotHostName, useOfflineBotHosts } from "./BotOwner";
import { BotFirstScreen, NeedsYou, Suggestions, Workers } from "./BotSections";
import { BotSettings } from "./BotSettings";
import { openBotHome } from "./bot-launch";
import { botPageKey, botPageTab, useBotPage } from "./bot-page";
import type { BotFacts } from "./bot-view";
import { ItemsPane } from "./items/ItemsPane";

export function BotPane({ bot, facts, onDeleted }: { bot: Bot; facts: BotFacts; onDeleted: () => void }) {
	const t = useT();
	const tab = useBotPage(s => botPageTab(s.tab));
	const command = useBotsStore(s => s.command);
	const [renaming, setRenaming] = useState(false);
	const [draft, setDraft] = useState(bot.name);
	// A bot may have edited its soul since its page last opened.
	// biome-ignore lint/correctness/useExhaustiveDependencies: the read is per bot shown
	useEffect(() => refreshBots(), [bot.id]);
	// At launch the last read may predate the end of the kickoff. The core checks the chat before retrying.
	// biome-ignore lint/correctness/useExhaustiveDependencies: check once per page open, not on every turn
	useEffect(() => {
		if (!bot.device && bot.firstRun && !bot.paused && bot.kickoffs?.length === 1)
			void command({ action: "kickoff", id: bot.id }).catch(() => {});
	}, [bot.id]);
	const rename = () => {
		setRenaming(false);
		const name = draft.trim();
		if (!name || name === bot.name) return;
		void command({ action: "update", id: bot.id, name }).catch((error: unknown) => {
			setDraft(bot.name);
			toastError({ title: t("bots.rename.failed"), error });
		});
	};
	const mark = bot.paused ? "paused" : facts.needsYou > 0 ? "needsYou" : facts.failed ? "failed" : null;
	const state = useBotsStore(s => s.state);
	const openItems = itemsNeedingYou(
		listedBotItems(state, bot.device, bot.id).filter(item => !item.stale),
		null,
		Date.now(),
	).length;
	// A paired host's bot lives there: while the host's link stays lost its page shows the last copy and says so.
	const hostName = useBotHostName(bot.device);
	const offline = useOfflineBotHosts().has(bot.device ?? "");
	return (
		<div className="flex min-h-0 min-w-0 flex-col" data-bot-pane={bot.id}>
			{bot.paused && (
				<Banner
					actions={
						<Button onClick={() => setBotPaused(bot, false)} size="sm" variant="secondary">
							{t("bots.settings.resume")}
						</Button>
					}
					className="m-4 mb-0"
					data-bot-paused-banner
					variant="warning"
				>
					{t("bots.paused.banner")}
				</Banner>
			)}
			{offline && (
				<Banner className="m-4 mb-0" data-bot-offline-banner variant="warning">
					{t("bots.remote.offlineBanner", { device: hostName })}
				</Banner>
			)}
			<div className="flex min-h-11 items-center gap-2 px-4 py-1" data-bot-pane-header>
				<BotAvatar bot={bot} mark={mark} size={36} working={facts.working} />
				<div className="flex min-w-0 flex-1 flex-col">
					{renaming ? (
						<Input
							aria-label={t("bots.rename.label", { name: bot.name })}
							autoFocus
							controlSize="sm"
							maxLength={80}
							onBlur={rename}
							onChange={event => setDraft(event.target.value)}
							onKeyDown={event => {
								if (isImeKeyEvent(event)) return;
								if (event.key === "Enter") rename();
								else if (event.key === "Escape") {
									setDraft(bot.name);
									setRenaming(false);
								}
							}}
							value={draft}
						/>
					) : (
						<LinkButton
							aria-label={t("bots.rename.label", { name: bot.name })}
							className="max-w-full self-start truncate text-sc-md font-semibold"
							onClick={() => {
								setDraft(bot.name);
								setRenaming(true);
							}}
							tone="inherit"
						>
							{bot.name}
						</LinkButton>
					)}
					<BotOwner device={bot.device} />
				</div>
				<Button data-bot-open-home icon={<House />} onClick={() => openBotHome(bot)} size="sm" variant="secondary">
					{t("bots.pane.openHome")}
				</Button>
				<IconButton
					data-bot-pane-gear
					icon={<Settings2 />}
					label={t("bots.menu.settings")}
					onClick={() => useBotPage.setState({ tab: "settings" })}
					size="sm"
				/>
				<BotActionsMenu bot={bot} />
			</div>
			<Tabs
				activeId={tab}
				ariaLabel={bot.name}
				className="border-b border-(--sc-line) px-4 pt-1"
				data-bot-pane-tabs
				onChange={id => useBotPage.setState({ tab: botPageTab(id) })}
				tabs={[
					{ id: "items", label: t("bots.pane.items"), badge: openItems > 0 ? openItems : undefined },
					{ id: "chats", label: t("bots.pane.chats") },
					{ id: "settings", label: t("bots.pane.settings") },
				]}
				variant="underline"
			/>
			<div className="flex min-h-0 flex-1 flex-col" role="tabpanel">
				{tab === "items" && (
					<ItemsPane
						bots={[bot]}
						group={false}
						owner={botPageKey(bot.id, bot.device)}
						beforeList={
							<div className="flex flex-col gap-4 px-4 pt-4 empty:hidden">
								<BotFirstScreen bot={bot} />
								<NeedsYou bot={bot} />
							</div>
						}
						afterList={
							!bot.device && (
								<div className="flex flex-col gap-4 p-4">
									<Suggestions bot={bot} />
									<Workers bot={bot} />
								</div>
							)
						}
					/>
				)}
				{tab === "chats" && <BotChats bot={bot} />}
				{tab === "settings" && <BotSettings bot={bot} onDeleted={onDeleted} />}
			</div>
		</div>
	);
}
