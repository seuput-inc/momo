/**
 * The side panel's Home for a bot chat (#47, the 5.2 work surface, sheet A1; host-authoritative #140; unified #158):
 * the bot's operations, in body type and two-line rows, under four sections parted by one hairline each
 * (`PanelSection`):
 *
 * - Waiting (N): questions always come first, one line each (attention mark, number, the question's first line);
 *   the section appears when the bot needs a reply. A question opens its card over the chat's composer (`BotQuestionsDock`, one question
 *   at a time, its quick replies in full and Reply yourself); an item without one opens in place.
 * - Items (`할일목록` in Korean): open items by display state, then by number (`homeItemOrder`), any active unlinked worker
 *   sessions that are not tied to an item (linked workers live solely inside their item row and are never duplicated;
 *   so does a session that reviews an item's branch, #762: the row says In review and what the reviewer does),
 *   followed by done items in descending number order, with all but the first three folded into a scrollable list (#76).
 *   In-progress
 *   items render in two lines (#79) from the single host-authoritative live snapshot (`useBotHome`: tool/detail, plan
 *   progress or model, elapsed clock, tokens and output rate) with integrated Open (↗) and Stop (■) actions.
 * - Routines (N): host-authoritative routines (`botHome.routines`, falling back to `useSchedulesOf` on legacy hosts),
 *   with Schedules ↗ when local.
 *   Left out while the bot has none (#164).
 * - Identity: one line, SOUL.md and MEMORY side by side, each opened in the bot's Settings (#164).
 *
 * In the phone's work sheet (`sheet`, sheet C2) Items and Routines are one 44 px line each (its name, its
 * summary, a chevron) that opens its rows in place, so Needs you stays in the first screen.
 *
 * An item opened from any of them (a row, the chat's item chip, the question inbox's Open in chat) takes the list's
 * place (`ItemInspector`, Back returns).
 */
import {
	ArrowUpRight,
	Brain,
	ChevronDown,
	ChevronRight,
	CircleAlert,
	FileText,
	ListChecks,
	ListTodo,
	Repeat,
} from "lucide-react";
import { type ReactNode, useMemo, useState } from "react";
import { type Bot, workerKey } from "../../../shared/bots";
import type { ListedItem } from "../../../shared/items-v2";
import type { BotHomeBackgroundTask, BotHomeIdentity, BotHomeRoutine } from "../../hooks/use-bot-home";
import { formatClock, formatElapsed } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { openSettingsOf } from "../../lib/settings-device";
import { openBotQuestion } from "../../stores/bot-questions";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { Button, EmptyState, LinkButton, ListRow, PanelSection, WorkingArc } from "../common";
import { automationName, botAutomations, useSchedulesOf } from "./bot-automations";
import { homeItemOrder } from "./bot-home-order";
import { botPageKey, openBotFile, openBotFileInPanel } from "./bot-page";
import { HomeItemRow, RECENT_DONE, useHomeItems, WorkerRow } from "./home-items";
import { ItemInspector } from "./items/ItemInspector";
import { ItemStatusIcon, statusName } from "./items/ItemStatusIcon";
import { questionLine } from "./items/item-model";
import { itemPlace, panelItemsOwner, parseItemPlace } from "./items/item-place";
import { itemUiKey, openItem, useItemsUi } from "./items/item-store";

/** How many items at work the phone sheet's closed Items line keeps in view (#242); the rest is one "+N" line. */
const SHEET_AT_WORK = 4;

/**
 * One item waiting on the owner, one line (the owner's ask, 9 Dec 2026: questions fold): the attention mark, its number
 * and its question's first line. A question opens its card over the chat's composer (`BotQuestionsDock`), one at a
 * time; an item marked Needs you without a question opens in place.
 */
function NeedRow({ bot, item, onQuestion }: { bot: Bot; item: ListedItem; onQuestion?: () => void }) {
	const t = useT();
	const tabId = useBotChatTab();
	const question = item.question;
	const line = (question && questionLine(question.text)) || item.title;
	const open = () => {
		if (question && tabId) {
			openBotQuestion(tabId, itemUiKey(item));
			onQuestion?.();
		} else openItem(panelItemsOwner(bot), itemPlace(bot.id, bot.device, item.id));
	};
	return (
		<li data-inspector-needs-you={item.id}>
			<ListRow
				className="min-h-8"
				buttonProps={{ "aria-description": statusName("needs_you", t) }}
				rowProps={{ "data-item-tone": "needs_you" }}
				leading={<ItemStatusIcon status="needs_you" live />}
				meta={<ChevronRight aria-hidden className="size-(--sc-icon-sm) text-(--sc-text-subtle)" />}
				onClick={open}
				size="sm"
				title={
					<>
						<span className="tabular-nums text-(--sc-text-muted)">#{item.number}</span>{" "}
						<span className="font-medium">{line}</span>
					</>
				}
				titleText={`#${item.number} ${line}`}
				tooltip={t("bots.inspector.asked", { number: item.number, title: item.title })}
			/>
		</li>
	);
}

/**
 * A section of the phone's sheet folded to one line (C2): its mark, its name, what it holds in a word or two, and a
 * chevron; a tap opens its rows under it.
 */
function SheetFold({
	name,
	icon,
	label,
	summary,
	preview,
	children,
}: {
	name: string;
	icon: ReactNode;
	label: string;
	summary: ReactNode;
	/** What stays in view under the closed line (Items' rows at work); `more` opens the fold. */
	preview?: (more: () => void) => ReactNode;
	children: ReactNode;
}) {
	const [open, setOpen] = useState(false);
	return (
		<section
			aria-label={label}
			className="border-t border-(--sc-line) px-2 first:border-t-0"
			data-panel-section={name}
			data-sheet-fold={open ? "open" : "closed"}
		>
			<ListRow
				buttonProps={{ "aria-expanded": open }}
				className="min-h-11"
				leading={icon}
				meta={<span className="text-sc-xs text-(--sc-text-subtle) tabular-nums">{summary}</span>}
				onClick={() => setOpen(value => !value)}
				size="sm"
				title={label}
				trailing={
					open ? (
						<ChevronDown aria-hidden className="pointer-events-none size-3.5 text-(--sc-text-subtle)" />
					) : (
						<ChevronRight aria-hidden className="pointer-events-none size-3.5 text-(--sc-text-subtle)" />
					)
				}
			/>
			{open ? <div className="px-2 pb-2">{children}</div> : preview?.(() => setOpen(true))}
		</section>
	);
}

/**
 * A Home section: on a wide window a `PanelSection`, in the phone's sheet folded to one line (`SheetFold`) whose
 * `summary` says what it holds.
 */
function HomeSection({
	sheet,
	name,
	icon,
	label,
	summary,
	figure,
	end,
	headless,
	preview,
	children,
}: {
	sheet: boolean;
	/** On a wide window the panel's tab already names it. */
	headless?: boolean;
	name: string;
	icon: ReactNode;
	label: string;
	summary: ReactNode;
	figure?: number;
	end?: ReactNode;
	preview?: (more: () => void) => ReactNode;
	children: ReactNode;
}) {
	if (headless && !children) return null;
	return sheet ? (
		<SheetFold icon={icon} label={label} name={name} preview={preview} summary={summary}>
			{children}
		</SheetFold>
	) : (
		<PanelSection end={end} figure={figure} headless={headless} label={label} name={name}>
			{children}
		</PanelSection>
	);
}

/** The bot's chat the panel follows for questions. */
function useBotChatTab(): string | null {
	const runtimeTab = useRuntimeTabId();
	const activeTab = useTabsStore(state => state.activeTabId);
	return runtimeTab ?? activeTab;
}

function BackgroundElapsed({ since }: { since: number }) {
	const now = useNowTick(true);
	return <span data-inspector-background-elapsed>{formatElapsed(Math.max(0, now - since))}</span>;
}

/**
 * Live background tasks (async terminals, background tasks, running/watching schedules) from `botHome` (#159).
 * Hidden completely when nothing is running in the background.
 */
function BackgroundTasks({ tasks }: { tasks: readonly BotHomeBackgroundTask[] }) {
	const t = useT();
	if (tasks.length === 0) return null;
	return (
		<PanelSection figure={tasks.length} label={t("bots.inspector.background")} name="background">
			<ul className="-mx-2 flex flex-col" data-inspector-background>
				{tasks.map(task => (
					<li
						className="flex min-h-7 min-w-0 items-center gap-2 rounded-(--sc-radius-sm) px-2 py-1"
						data-inspector-background-kind={task.kind}
						data-inspector-background-task={task.id}
						key={task.id}
					>
						<span className="flex w-3.5 shrink-0 items-center justify-center text-sc-sm">
							<WorkingArc state="background" />
						</span>
						<span className="min-w-0 flex-1 truncate text-sc-sm text-(--sc-text)" title={task.title}>
							{task.title}
						</span>
						{task.startedAtMs !== undefined && (
							<span className="shrink-0 text-sc-xs text-(--sc-text-subtle) tabular-nums">
								<BackgroundElapsed since={task.startedAtMs} />
							</span>
						)}
					</li>
				))}
			</ul>
		</PanelSection>
	);
}
function Routines({ bot, routines, sheet }: { bot: Bot; routines: readonly BotHomeRoutine[] | null; sheet: boolean }) {
	const t = useT();
	// Fall back to `useSchedulesOf` only when host-authoritative `botHome.routines` is not yet available (legacy hosts).
	const schedules = useSchedulesOf(bot.device, routines === null);
	const rows: readonly BotHomeRoutine[] = useMemo(() => {
		if (routines !== null) return routines;
		return botAutomations(bot, schedules).map(row => ({
			id: row.schedule.id,
			name: row.schedule.name,
			state: row.state,
			next: row.next,
		}));
	}, [bot, routines, schedules]);
	const label = (row: BotHomeRoutine) => automationName(row.name, bot.name);
	const openSchedules = () => void openSettingsOf(bot.device, "schedules").catch(() => {});
	const list = rows.length > 0 && (
		<ul className="-mx-2 flex flex-col" data-bot-automations>
			{rows.map(row => (
				<li key={row.id}>
					<ListRow
						leading={
							row.state === "failed" ? (
								<CircleAlert aria-hidden className="text-(--sc-danger)" />
							) : row.state === "running" ? (
								<WorkingArc state="background" />
							) : (
								<Repeat aria-hidden />
							)
						}
						meta={
							<span className="text-sc-xs text-(--sc-text-subtle) tabular-nums">
								{row.state === "scheduled" && row.next
									? formatClock(row.next)
									: t(`bots.automations.state.${row.state}`)}
							</span>
						}
						onClick={openSchedules}
						rowProps={{ "data-bot-automation": row.state }}
						size="sm"
						title={label(row)}
					/>
				</li>
			))}
		</ul>
	);
	// Like Workers, the section is left out while the bot has no routines (#164).
	if (!list) return null;
	const next = rows.find(row => row.state === "scheduled" && row.next)?.next;
	return (
		<HomeSection
			end={
				openSchedules && (
					<LinkButton onClick={openSchedules} tone="muted">
						{t("bots.inspector.schedules")}
						<ArrowUpRight aria-hidden className="ms-0.5 inline size-3 align-[-0.125em]" />
					</LinkButton>
				)
			}
			figure={rows.length}
			icon={<Repeat aria-hidden />}
			label={t("bots.inspector.routines")}
			name="routines"
			sheet={sheet}
			summary={next ? formatClock(next) : rows.length}
		>
			{list}
		</HomeSection>
	);
}

/**
 * Identity in one line (#164): the section's name, then SOUL.md and MEMORY side by side, each opening its file in the
 * bot's Settings (the panel's own Settings tab; from the phone's sheet, the bot's page). The same line on a wide window
 * and in the phone's sheet: there is nothing more to fold away.
 */
function Identity({ bot, identity, sheet }: { bot: Bot; identity: BotHomeIdentity | null; sheet: boolean }) {
	const t = useT();
	const specialty = identity?.specialty ?? bot.specialty ?? undefined;
	const files = [
		{ file: "soul" as const, name: "SOUL.md", tooltip: specialty ?? t("bots.inspector.soul"), icon: <FileText /> },
		{ file: "memory" as const, name: "MEMORY", tooltip: t("bots.inspector.memory"), icon: <Brain /> },
	];
	return (
		<PanelSection
			className="pb-2"
			end={
				<span className="-me-2 flex items-center gap-0.5">
					{files.map(entry => (
						<span className="flex" data-bot-identity={entry.file} key={entry.file}>
							<Button
								icon={entry.icon}
								// The panel has the bot's Settings beside its chat; the phone's sheet has no tabs, so it opens the page.
								onClick={() =>
									sheet ? openBotFile(bot.id, entry.file, bot.device) : openBotFileInPanel(entry.file)
								}
								size="sm"
								title={entry.tooltip}
								variant="ghost"
							>
								<span className="font-mono">{entry.name}</span>
							</Button>
						</span>
					))}
				</span>
			}
			label={t("bots.inspector.identity")}
			name="identity"
		>
			{null}
		</PanelSection>
	);
}

const openHomeItem = (bot: Bot, item: ListedItem) =>
	openItem(panelItemsOwner(bot), itemPlace(bot.id, bot.device, item.id));

export function BotInspectorHome({
	bot,
	sheet = false,
	sheetHead,
	sheetWork,
	onQuestion,
}: {
	bot: Bot;
	sheet?: boolean;
	/** After a Needs you row opened its question over the composer (the phone's sheet steps aside). */
	onQuestion?: () => void;
	/** The phone sheet's first line over the sections (the usage meters); an opened item's page draws none. */
	sheetHead?: ReactNode;
	/** The phone sheet's own rows of the chat's work (the board's zones), under Workers and over the folded lines. */
	sheetWork?: ReactNode;
}) {
	const t = useT();
	const owner = panelItemsOwner(bot);
	const opened = useItemsUi(s => s.open[owner] ?? null);
	const [earlier, setEarlier] = useState(false);
	const list = useHomeItems(bot, { active: !opened, earlier });
	const { epoch, home, needs, done, unlinkedWorkers, unlinkedTitle, online, atWork: workingRow } = list;
	// Keep the entire Waiting group together when questions pin it above the phone's fold.
	const firstOther = list.rest.findIndex(item => list.groupOf(item) !== "waiting");
	const pinned =
		needs.length > 0 || list.rest[0]?.status === "needs_you" || (sheet && list.rest.length > 0 && firstOther < 0);
	const boundary = pinned ? (firstOther < 0 ? list.rest.length : firstOther) : 0;
	const waiting = list.rest.slice(0, boundary);
	const rest = boundary ? list.rest.slice(boundary) : list.rest;

	// Show the three highest done numbers before the fold (#76, #899).
	const doneRows = useMemo(() => homeItemOrder(done.rows), [done.rows]);
	const recentDone = useMemo(() => doneRows.slice(0, RECENT_DONE), [doneRows]);
	const earlierCount = (done.total ?? doneRows.length) - RECENT_DONE;
	const earlierDone = useMemo(() => doneRows.slice(RECENT_DONE), [doneRows]);
	const [openedBot, openedId] = opened ? parseItemPlace(botPageKey(bot.id, bot.device), opened) : ["", null];
	if (openedId != null && openedBot === botPageKey(bot.id, bot.device)) {
		const order = [...needs, ...list.rest, ...recentDone, ...(earlier ? earlierDone : [])].map(item =>
			itemPlace(bot.id, bot.device, item.id),
		);
		return (
			<div
				className="flex min-h-0 min-w-0 flex-1 flex-col"
				data-inspector-bot={bot.id}
				data-inspector-item={openedId}
			>
				<ItemInspector
					key={`${epoch}:${opened}`}
					bot={bot}
					id={openedId}
					order={order}
					onBack={() => openItem(owner, null)}
					onStep={place => openItem(owner, place)}
				/>
			</div>
		);
	}
	const itemRow = (item: ListedItem) => (
		<HomeItemRow actions={!sheet} item={item} key={item.id} list={list} onOpen={openHomeItem} />
	);
	const hasRows = rest.length > 0 || unlinkedWorkers.length > 0 || recentDone.length > 0;
	// Open items and active unlinked workers sit above the done rows.
	const itemRows = hasRows ? (
		<>
			{(rest.length > 0 || unlinkedWorkers.length > 0) && (
				<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-items>
					{rest.map(itemRow)}
					{unlinkedWorkers.map(worker => (
						<WorkerRow
							bot={bot}
							itemTitle={unlinkedTitle(worker)}
							key={workerKey(worker)}
							online={online}
							worker={worker}
						/>
					))}
				</ul>
			)}
			{recentDone.length > 0 && (
				<ul
					className="-mx-2 mt-1 flex flex-col border-t border-(--sc-line) pt-1 first:mt-0 first:border-t-0 first:pt-0"
					data-inspector-done-items
				>
					{recentDone.map(itemRow)}
				</ul>
			)}
			{earlierCount > 0 && (
				<>
					<Button
						aria-expanded={earlier}
						className="-ml-2"
						data-inspector-done-more=""
						icon={earlier ? <ChevronDown /> : <ChevronRight />}
						onClick={() => setEarlier(value => !value)}
						size="sm"
						variant="ghost"
					>
						{t(earlier ? "bots.inspector.doneLess" : "bots.inspector.doneMore", { count: earlierCount })}
					</Button>
					{earlier && (
						// However many there are, they scroll in here: the sections under them keep their place.
						<ul
							className="-mx-2 mt-1 flex max-h-64 flex-col overflow-y-auto overscroll-contain"
							data-inspector-done-earlier
						>
							{earlierDone.map(itemRow)}
						</ul>
					)}
				</>
			)}
		</>
	) : null;
	const doneCount = done.total ?? "—";
	// The phone sheet keeps what is at work in view under its closed Items line (#242), in Home's order; with nothing
	// at work the line stands alone.
	const atWork = sheet ? rest.filter(workingRow) : [];
	const workersAtWork = sheet ? unlinkedWorkers.filter(worker => worker.state === "working") : [];
	const shownItems = atWork.slice(0, SHEET_AT_WORK);
	const shownWorkers = workersAtWork.slice(0, SHEET_AT_WORK - shownItems.length);
	const moreOpen = rest.length + unlinkedWorkers.length - shownItems.length - shownWorkers.length;
	const atWorkPreview =
		shownItems.length + shownWorkers.length > 0
			? (more: () => void) => (
					<div className="px-2 pb-2">
						<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-at-work>
							{shownItems.map(itemRow)}
							{shownWorkers.map(worker => (
								<WorkerRow
									bot={bot}
									itemTitle={unlinkedTitle(worker)}
									key={workerKey(worker)}
									online={online}
									worker={worker}
								/>
							))}
						</ul>
						{moreOpen > 0 && (
							<Button
								className="-ml-2"
								data-inspector-at-work-more=""
								icon={<ChevronRight />}
								onClick={more}
								size="sm"
								variant="ghost"
							>
								{t("bots.inspector.itemsMore", { count: moreOpen })}
							</Button>
						)}
					</div>
				)
			: undefined;
	return (
		<div
			className="flex min-w-0 flex-col overflow-auto pb-3"
			data-inspector-bot={bot.id}
			data-inspector-sheet={sheet || undefined}
		>
			{sheetHead}
			{pinned && (
				<PanelSection figure={needs.length + waiting.length} label={statusName("waiting", t)} name="needs">
					{needs.length > 0 && (
						<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-needs>
							{needs.map(item => (
								<NeedRow bot={bot} item={item} key={item.id} onQuestion={onQuestion} />
							))}
						</ul>
					)}
					{waiting.length > 0 && (
						<ul className="-mx-2 flex flex-col gap-0.5" data-inspector-waiting>
							{waiting.map(itemRow)}
						</ul>
					)}
				</PanelSection>
			)}
			{sheetWork}
			<HomeSection
				headless
				icon={<ListTodo aria-hidden />}
				label={t("bots.pane.items")}
				name="items"
				preview={atWorkPreview}
				sheet={sheet && hasRows}
				summary={
					<span data-inspector-done>
						{rest.length + unlinkedWorkers.length} · {statusName("done", t)} {doneCount}
					</span>
				}
			>
				{itemRows ??
					(!pinned && (
						<EmptyState
							description={t("panel.inspector.emptyItems", { name: bot.name })}
							icon={<ListChecks />}
							size="row"
							title={t("bots.items.empty.title")}
						/>
					))}
			</HomeSection>
			<BackgroundTasks tasks={home.backgroundTasks} />
			<Routines bot={bot} routines={home.routines} sheet={sheet} />
			<Identity bot={bot} identity={home.identity} sheet={sheet} />
		</div>
	);
}
