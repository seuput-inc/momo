/**
 * The Bots page (Orca's bots, back by the owner's decision of 25 Nov 2026): the destination the sidebar's Bots row,
 * a bot row's menu, a chat's bot banner, the palette and Settings › Bots open. Its bots on the left (face, name, second
 * line), the chosen bot's page on the right (`BotPane`); one pane at a time on a phone. "New bot" offers a blank bot,
 * the templates or an import. With no bot yet: what a bot is, with New bot and Templates.
 */
import { Bot as BotIcon, ChevronRight, Download, LayoutTemplate, Plus, UsersRound } from "lucide-react";
import { useEffect } from "react";
import { lazyChunk } from "../../lib/chunk-load";
import { useT } from "../../lib/i18n";
import { ensureBots, useBotsStore } from "../../stores/bots";
import { useBotsView } from "../../stores/bots-view";
import { Button, EmptyState, IconButton, ListRow, MasterDetail, MenuButton, SectionLabel } from "../common";
import { PageBand } from "../common/PageLayout";
import { BotAvatar } from "./BotAvatar";
import { BotLineText } from "./BotLineText";
import { BotOwner, useOfflineBotHosts } from "./BotOwner";
import { BotPane } from "./BotPane";
import { openBotDialog, openBotHome } from "./bot-launch";
import { botPageKey, useBotPage } from "./bot-page";
import { sortBots } from "./bot-view";
import { GroupFaces, roomAnswering, roomBots, roomPreview } from "./rooms/room-faces";
import { useBotFacts } from "./use-bot-facts";

/** The room's view (its live answers, cards and box) loads when a group is first opened. */
const BotRoom = lazyChunk(() => import("./rooms/BotRoom").then(module => ({ default: module.BotRoom })));

export function BotsPage() {
	const t = useT();
	const bots = useBotsStore(s => s.state.bots);
	const rooms = useBotsStore(s => s.state.rooms);
	const botId = useBotPage(s => s.botId);
	const roomId = useBotPage(s => s.roomId);
	const view = useBotsView();
	const facts = useBotFacts(bots);
	useEffect(() => ensureBots(), []);
	const lost = useOfflineBotHosts();
	const sorted = sortBots(bots, view.sort, view.order, facts, false);
	const bot =
		bots.find(known => botPageKey(known.id, known.device) === botId) ?? bots.find(known => known.id === botId);
	const room = rooms?.find(known => known.id === roomId) ?? null;
	// Beside the list (a window, a tablet) the first bot shows until one is chosen; a phone shows the list first.
	const shown = bot ?? sorted[0] ?? null;
	const fact = shown ? facts.get(botPageKey(shown.id, shown.device)) : undefined;
	const addMenu = (
		<MenuButton
			icon={<Plus />}
			items={[
				{
					id: "new",
					label: t("bots.add.new"),
					icon: BotIcon,
					onSelect: () => openBotDialog({ kind: "new", draft: { device: bot?.device } }),
				},
				{
					id: "templates",
					label: t("bots.add.templates"),
					icon: LayoutTemplate,
					onSelect: () => openBotDialog({ kind: "templates", draft: { device: bot?.device } }),
				},
				{
					id: "import",
					label: t("bots.add.import"),
					icon: Download,
					onSelect: () => openBotDialog({ kind: "import" }),
				},
				{
					id: "group",
					label: t("bots.add.group"),
					icon: UsersRound,
					separatorBefore: true,
					disabled: bots.length === 0,
					disabledReason: t("bots.groups.needBots"),
					onSelect: () => openBotDialog({ kind: "group" }),
				},
			]}
			label={t("bots.add.label")}
			size="sm"
			variant="secondary"
		>
			{t("bots.add.new")}
		</MenuButton>
	);
	return (
		<div className="flex min-h-0 flex-1 flex-col">
			{bots.length === 0 ? (
				<div className="px-4" data-bots-page>
					<PageBand title={t("destination.bots")} count={0} actions={addMenu} />
					<EmptyState
						actions={
							<>
								<Button icon={<Plus />} onClick={() => openBotDialog({ kind: "new" })} variant="primary">
									{t("bots.add.new")}
								</Button>
								<Button
									icon={<LayoutTemplate />}
									onClick={() => openBotDialog({ kind: "templates" })}
									variant="secondary"
								>
									{t("bots.add.templatesShort")}
								</Button>
							</>
						}
						icon={<BotIcon />}
						title={t("bots.empty.title")}
					/>
				</div>
			) : (
				<div className="flex min-h-0 min-w-0 flex-1" data-bots-page>
					<MasterDetail
						backLabel={t("destination.bots")}
						className="min-h-0 min-w-0"
						detail={
							room ? (
								<BotRoom key={room.id} room={room} />
							) : shown && fact ? (
								<BotPane
									bot={shown}
									facts={fact}
									key={botPageKey(shown.id, shown.device)}
									onDeleted={() => useBotPage.setState({ botId: null })}
								/>
							) : (
								<EmptyState icon={<BotIcon />} title={t("bots.page.pickTitle")} />
							)
						}
						label={t("destination.bots")}
						list={[
							<PageBand key="heading" title={t("destination.bots")} count={bots.length} actions={addMenu} />,
							...(rooms?.length
								? [
										<SectionLabel className="mt-3 px-2.5" key="groups-label">
											{t("bots.groups.section")}
										</SectionLabel>,
										...rooms.map(entry => (
											<ListRow
												buttonProps={{ "data-bots-page-room": entry.id }}
												key={entry.id}
												leading={<GroupFaces bots={roomBots(entry, bots)} working={roomAnswering(entry)} />}
												onClick={() => useBotPage.setState({ roomId: entry.id })}
												secondary={<span className="truncate">{roomPreview(entry, bots, t)}</span>}
												selected={entry.id === room?.id}
												title={entry.name}
											/>
										)),
									]
								: []),
							...sorted.map(item => {
								const itemFacts = facts.get(botPageKey(item.id, item.device));
								return (
									<ListRow
										buttonProps={{ "data-bots-page-row": item.id }}
										className={
											item.paused || (item.device && lost.has(item.device)) ? "opacity-60" : undefined
										}
										key={botPageKey(item.id, item.device)}
										leading={
											<BotAvatar
												bot={item}
												mark={item.paused ? "paused" : (itemFacts?.needsYou ?? 0) > 0 ? "needsYou" : null}
												size={28}
												working={itemFacts?.working}
											/>
										}
										onClick={() => openBotHome(item)}
										trailing={
											<IconButton
												data-bots-page-detail={item.id}
												label={t("bots.banner.open", { name: item.name })}
												icon={<ChevronRight />}
												size="sm"
												onClick={() =>
													useBotPage.setState({
														botId: botPageKey(item.id, item.device),
														tab: "items",
														roomId: null,
													})
												}
											/>
										}
										secondary={itemFacts ? <BotLineText bot={item} line={itemFacts.line} /> : undefined}
										selected={room === null && item === shown}
										title={
											item.device ? (
												<span className="flex min-w-0 items-baseline gap-1.5">
													<span className="truncate">{item.name}</span>
													<BotOwner device={item.device} />
												</span>
											) : (
												item.name
											)
										}
									/>
								);
							}),
						]}
						onBack={() => useBotPage.setState({ botId: null, roomId: null })}
						open={Boolean(bot || room)}
					/>
				</div>
			)}
		</div>
	);
}
