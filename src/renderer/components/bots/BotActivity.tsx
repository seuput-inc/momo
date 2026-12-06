/**
 * A bot's Activity (Orca's `BotActivityPanel.tsx:191-251`): the first screen while a new bot starts, then what needs
 * the person, what it suggests, its automations and its memory's last tidy-up.
 *
 * - First screen (`BotFirstScreen.tsx:100-214`, FK-B45): Create bot, Start omp, First message (the core's kickoff),
 *   each with its state; a first message whose turn ended without a word has Try again (`bot-kickoff-retry.ts`).
 * - Needs you (`BotNeedsYouSection.tsx:38-422`, FK-B16): its chats' own prompts (approvals first, then questions,
 *   as their rows read them), then its items set to Needs you; five rows, then Show more. A chat's row opens the
 *   chat, an item's row its item page. Above them, people asking through one of its connectors without being on
 *   its list (Orca's Request access, `bot-access-request.ts:95-107`), each with Allow (they join the list) and Decline.
 * - Suggestions (`BotUpNextSection.tsx:263-340`, Orca's `shared/bots/bot-look-around.ts:142-176`): what its looks
 *   suggested, apart from its items, with a New mark on what came since the owner last saw the list; Start puts its
 *   ask in the home chat's message box, Dismiss keeps it out for 30 days; Look now runs its Look around (or turns it
 *   on).
 * - Workers (`bot-work-store.ts`): the sessions its chats opened or were handed, what each does and its branch.
 * - Automations (`BotUpcomingSection.tsx`, FK-B19): its schedules ranked failed, running, soonest (`botAutomations`);
 *   pause or resume, Run now, open in Settings › Schedules, Delete (asks first); five rows plus its own routines;
 *   "+" opens its home chat with "Set up an automation that " to finish.
 * - Memory (`BotTidyUpReview.tsx:20-160`, FK-B20, FK-B22): the last memory upkeep's changes, one Undo that puts
 *   MEMORY.md back as it was before it, and an Undo per line it took out or put in (Orca's memory History rows); a
 *   notice with Turn on when the upkeep turned itself off after 3 failed runs. Its memory files open from Settings.
 */
import {
	Check,
	ChevronRight,
	CircleAlert,
	CircleDashed,
	Clock,
	ExternalLink,
	Eye,
	GitBranch,
	ListChecks,
	Moon,
	Play,
	Plus,
	RotateCcw,
	Settings,
	Trash2,
	X,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { AGENT_SCHEDULE_PREFIX } from "../../../shared/agent-control";
import {
	type Bot,
	type BotFile,
	type BotMemoryRow,
	type BotSuggestion,
	type BotWorker,
	itemsNeedingYou,
} from "../../../shared/bots";
import type { ItemsV2Request } from "../../../shared/items-v2";
import { useQuestionInbox } from "../../hooks/use-question-inbox";
import { handToTab } from "../../lib/composer-handoff";
import { formatClock } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import type { QuestionRow } from "../../lib/question-inbox";
import { openInboxRow } from "../../lib/question-inbox-view";
import { itemCounts, itemEpoch, listedBotItems, useBotsStore } from "../../stores/bots";
import { cachedItemQuery, queryItems } from "../../stores/item-query";
import { useRemoteStore } from "../../stores/remote";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import {
	Badge,
	Banner,
	Button,
	ConfirmDialog,
	EmptyState,
	IconButton,
	ListRow,
	Modal,
	SectionLabel,
	Spinner,
	StatusDot,
} from "../common";
import { BotActionsMenu } from "./BotActionsMenu";
import { BotAvatar } from "./BotAvatar";
import { BotLineText } from "./BotLineText";
import { useBotHostName } from "./BotOwner";
import { type BotAutomation, botAutomations, turnedOffAfterFailures, useSchedulesOf } from "./bot-automations";
import { type LaunchStep, openBotHome, retryKickoff, useBotLaunch } from "./bot-launch";
import { botPageKey, openBotPage } from "./bot-page";
import { ItemInspector } from "./items/ItemInspector";
import { ItemStatusIcon, itemLive } from "./items/ItemStatusIcon";
import { isClosed, questionLine } from "./items/item-model";
import { itemPlace, panelItemsOwner, parseItemPlace, showBotItem } from "./items/item-place";
import { openItem, useItemsUi } from "./items/item-store";
import {
	lastTidy,
	legacyRun,
	legacyTidy,
	type MemoryLineChange,
	rowLineChanges,
	undoMemoryLine,
	undoMemoryRow,
	withUndone,
} from "./memory-lines";
import { useBotFacts } from "./use-bot-facts";

const ROWS = 5;

export function BotActivity({ bot }: { bot: Bot }) {
	return (
		<div className="flex flex-col gap-4 p-4" data-bot-activity={bot.id}>
			<BotFirstScreen bot={bot} />
			<NeedsYou bot={bot} />
			{!bot.device && <Suggestions bot={bot} />}
			{!bot.device && <Workers bot={bot} />}
			<Automations bot={bot} />
			<TidyUp bot={bot} />
		</div>
	);
}

/** The open feed groups done and canceled in closedTotal. Count only done rows in its versioned archive. */
function ArchivedDoneCount({ bot, online }: { bot: Bot; online: boolean }) {
	const [count, setCount] = useState<number>();
	const { id, device } = bot;
	useEffect(() => {
		let active = true;
		async function read() {
			let total = 0;
			let request: Extract<ItemsV2Request, { action: "itemsPage" }> = { protocol: 2, action: "itemsPage", id };
			while (active) {
				const page =
					cachedItemQuery(device ?? null, request) ?? (online && (await queryItems(device ?? null, request)));
				if (!page) return;
				const before = request.before;
				if (
					page.next &&
					before &&
					(page.next.at > before.at || (page.next.at === before.at && page.next.number >= before.number))
				)
					return;
				total += page.closed.filter(item => item.status === "done").length;
				if (!page.next) {
					if (active) setCount(total);
					return;
				}
				request = { ...request, before: page.next };
			}
		}
		void read().catch(() => {});
		return () => {
			active = false;
		};
	}, [device, id, online]);
	return count ?? "—";
}

/**
 * The side panel's Home for a bot chat (Orca's right sidebar `BotActivityPanel` with `BotItemsSection` and
 * `BotItemPane`): the bot's header, its items waiting on the owner's answer under Needs you, then its other open
 * items and its automations. A row, an item chip in the chat, the question inbox's Open in chat and a board row open
 * the item here in the list's place (`showBotItemInPanel`), with its question, quick replies and reply box; Back
 * returns to the list. The rows and the item come from the core's items read, the one source every view reads.
 */
export function BotInspectorHome({ bot }: { bot: Bot }) {
	const t = useT();
	const state = useBotsStore(s => s.state);
	const owner = panelItemsOwner(bot);
	const opened = useItemsUi(s => s.open[owner] ?? null);
	const epoch = useBotsStore(() => itemEpoch(bot.device ?? null));
	const items = listedBotItems(state, bot.device, bot.id);
	const counts = useBotsStore(() => itemCounts(bot.device, bot.id));
	const online = useBotsStore(s => s.hostLive(bot.device));
	const open = items.filter(item => !item.closedAt && !isClosed(item.status));
	const needs = itemsNeedingYou(open, null, Date.now());
	const rest = open.filter(item => !needs.includes(item));
	const order = [...needs, ...rest].map(item => itemPlace(bot.id, bot.device, item.id));
	const selected = useMemo(() => [bot], [bot]);
	const facts = useBotFacts(selected).get(botPageKey(bot.id, bot.device));
	const mark = bot.paused ? "paused" : facts?.needsYou ? "needsYou" : facts?.failed ? "failed" : null;
	const [openedBot, openedId] = opened ? parseItemPlace(botPageKey(bot.id, bot.device), opened) : ["", null];
	if (openedId != null && openedBot === botPageKey(bot.id, bot.device))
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
	const row = (item: (typeof open)[number], asking: boolean) => (
		<ListRow
			description={asking && item.question ? questionLine(item.question.text) : undefined}
			key={item.id}
			leading={<ItemStatusIcon live={itemLive(item)} status={item.status} />}
			onClick={() => openItem(owner, itemPlace(bot.id, bot.device, item.id))}
			rowProps={{ [asking ? "data-inspector-needs-you" : "data-inspector-open-item"]: item.id }}
			size="sm"
			title={`#${item.number} ${item.title}`}
		/>
	);
	return (
		<div className="flex min-w-0 flex-col gap-3.5 overflow-auto py-3 pr-2 pl-3.5" data-inspector-bot={bot.id}>
			<header className="flex items-center gap-1.5 px-2 py-1">
				<BotAvatar bot={bot} mark={mark} size={36} working={facts?.working} />
				<div className="min-w-0 flex-1">
					<div className="truncate text-sc-md leading-5 font-semibold">{bot.name}</div>
					<BotLineText
						bot={bot}
						className="text-sc-xs leading-4 text-(--sc-text-muted)"
						line={facts?.line ?? { kind: "idle" }}
					/>
				</div>
				<IconButton
					icon={<Settings />}
					label={t("bots.menu.settings")}
					onClick={() => openBotPage(bot.id, "settings", bot.device)}
					size="md"
				/>
				<BotActionsMenu bot={bot} />
			</header>
			<div role="group" aria-label={t("bots.pane.items")} className="flex flex-wrap gap-1 px-2 tabular-nums">
				<Badge variant="accent">
					{t("bots.items.status.working")} {open.filter(item => item.status === "working").length}
				</Badge>
				<Badge variant="muted">
					{t("bots.items.status.waiting")}{" "}
					{open.filter(item => item.status === "planned" || item.status === "waiting").length}
				</Badge>
				<Badge variant="muted">
					{t("bots.items.status.done")}{" "}
					{counts?.closedTotal ? (
						<ArchivedDoneCount
							key={JSON.stringify([bot.device, bot.id, epoch, counts.archiveRevision])}
							bot={bot}
							online={online}
						/>
					) : (
						items.filter(item => item.status === "done").length
					)}
				</Badge>
			</div>
			{needs.length > 0 && (
				<section aria-label={t("bots.needs.title")} className="flex flex-col gap-0.5" data-inspector-needs>
					<SectionLabel count={needs.length}>{t("bots.needs.title")}</SectionLabel>
					<ul className="flex flex-col">
						{needs.map(item => (
							<li key={item.id}>{row(item, true)}</li>
						))}
					</ul>
				</section>
			)}
			{rest.length > 0 && (
				<section aria-label={t("bots.pane.items")} className="flex flex-col gap-0.5" data-inspector-items>
					{needs.length > 0 && <SectionLabel count={rest.length}>{t("bots.pane.items")}</SectionLabel>}
					<ul className="flex flex-col">
						{rest.map(item => (
							<li key={item.id}>{row(item, false)}</li>
						))}
					</ul>
				</section>
			)}
			{open.length === 0 && (
				<EmptyState
					className="mt-2 gap-2 px-6 py-8 [&>span]:size-5 [&>span]:bg-transparent [&>span>svg]:size-5"
					size="sm"
					description={t("panel.inspector.emptyItems", { name: bot.name })}
					icon={<ListChecks />}
					title={t("bots.items.empty.title")}
				/>
			)}
			<Automations bot={bot} inspector />
		</div>
	);
}

function StepMark({ step }: { step: LaunchStep }) {
	if (step === "done") return <Check aria-hidden className="size-(--sc-icon-md) text-(--sc-success)" />;
	if (step === "failed") return <CircleAlert aria-hidden className="size-(--sc-icon-md) text-(--sc-danger)" />;
	if (step === "running") return <Spinner size="sm" />;
	return <CircleDashed aria-hidden className="size-(--sc-icon-md) text-(--sc-text-subtle)" />;
}

/**
 * While a new bot's first run starts: its steps, until its home chat exists and its first message (the core's kickoff)
 * went out; and whenever that first message got no word, with Try again.
 */
function BotFirstScreen({ bot }: { bot: Bot }) {
	const t = useT();
	const launch = useBotLaunch(s => (bot.device ? undefined : s.launches[bot.id]));
	const [retrying, setRetrying] = useState(false);
	const sent = (bot.kickoffs?.length ?? 0) > 0;
	const silent = bot.kickoffSilent === true;
	if (bot.peerPending)
		return (
			<Banner compact data-bot-pending={bot.peerPending} variant="neutral">
				{t(`bots.new.pending.${bot.peerPending}`)}
			</Banner>
		);
	if (!bot.firstRun || (!silent && (!launch || (bot.home && sent)))) return null;
	const steps: { label: string; step: LaunchStep }[] = [
		{ label: t("bots.first.create"), step: "done" },
		{ label: t("bots.first.start"), step: launch?.start ?? "done" },
		{
			label: t("bots.first.message"),
			step: silent ? "failed" : sent ? "done" : bot.home ? "running" : "pending",
		},
	];
	return (
		<section aria-label={t("bots.first.title")} className="flex flex-col gap-2" data-bot-first-screen>
			<SectionLabel>{t("bots.first.title")}</SectionLabel>
			<ol className="flex flex-col gap-1.5">
				{steps.map(({ label, step }) => (
					<li className="flex items-center gap-2 text-sc-sm" data-step={step} key={label}>
						<StepMark step={step} />
						<span>{label}</span>
					</li>
				))}
			</ol>
			{launch?.error && <p className="text-sc-md text-(--sc-danger)">{launch.error}</p>}
			{silent && <p className="text-sc-md text-(--sc-text-muted)">{t("bots.first.silent")}</p>}
			{silent && !bot.device && (
				<Button
					className="self-start"
					data-bot-kickoff-retry
					icon={<RotateCcw />}
					loading={retrying}
					onClick={() => {
						setRetrying(true);
						void retryKickoff(bot.id).finally(() => setRetrying(false));
					}}
					size="sm"
					variant="secondary"
				>
					{t("bots.first.retry")}
				</Button>
			)}
		</section>
	);
}

interface NeedRow {
	key: string;
	kind: QuestionRow["source"];
	title: string;
	detail: string;
	open: () => void;
}

function NeedsYou({ bot }: { bot: Bot }) {
	const t = useT();
	const state = useBotsStore(s => s.state);
	const inbox = useQuestionInbox().filter(row => row.bot?.id === bot.id && row.device === bot.device);
	const [all, setAll] = useState(false);
	const askers = inbox.filter(row => row.source === "access");
	const rows: NeedRow[] = inbox
		.filter(row => row.source !== "access")
		.map(row => ({
			key: row.key,
			kind: row.source,
			title: row.title,
			detail: row.detail,
			open: () => void openInboxRow(row),
		}));
	// An item can be marked Needs you without a question. Keep it here, not in the question inbox.
	for (const item of itemsNeedingYou(listedBotItems(state, bot.device, bot.id), null, Date.now())) {
		if (!item.question && !item.closedAt)
			rows.push({
				key: item.id,
				kind: "item",
				title: item.title,
				detail: t("bots.needs.item"),
				open: () => showBotItem(bot, item.id),
			});
	}
	rows.sort(
		(a, b) =>
			Number(b.kind === "approval") - Number(a.kind === "approval") ||
			Number(a.kind === "item") - Number(b.kind === "item"),
	);
	// Approvals never fold away (Orca's BotNeedsYouSection).
	const approvals = rows.filter(row => row.kind === "approval").length;
	const shown = all ? rows : rows.slice(0, Math.max(ROWS, approvals));
	return (
		<section aria-label={t("bots.needs.title")} className="flex flex-col gap-1" data-bot-needs-you>
			<SectionLabel count={rows.length + askers.length}>{t("bots.needs.title")}</SectionLabel>
			{askers.map(row => (
				<AccessAsk key={row.key} row={row} />
			))}
			{rows.length === 0 ? (
				askers.length === 0 && <EmptyState size="row" title={t("bots.needs.none")} />
			) : (
				<>
					{shown.map(row => (
						<ListRow
							actions={
								<Button onClick={row.open} size="sm" variant="ghost">
									{t("bots.needs.open")}
								</Button>
							}
							actionsOnHover
							description={row.detail}
							key={row.key}
							leading={<StatusDot decorative tone="attention" />}
							meta={
								<Badge size="xs" variant={row.kind === "approval" ? "attention" : "default"}>
									{t(
										row.kind === "approval"
											? "attention.approval"
											: row.kind === "ask"
												? "attention.question"
												: "bots.needs.title",
									)}
								</Badge>
							}
							onClick={row.open}
							size="sm"
							title={row.title}
						/>
					))}
					{rows.length > shown.length && (
						<Button className="self-start" onClick={() => setAll(true)} size="sm" variant="ghost">
							{t("bots.showMore", { count: rows.length - shown.length })}
						</Button>
					)}
				</>
			)}
		</section>
	);
}

/** Suggestions shown before "Show N more" (Orca's `SUGGESTION_LIMITS.shown`). */
const SUGGESTIONS_SHOWN = 3;

/** Someone who asked the bot through a connector without being on its list: Allow adds them, Decline stops asking. */
function AccessAsk({ row }: { row: Extract<QuestionRow, { source: "access" }> }) {
	const t = useT();
	const [busy, setBusy] = useState(false);
	const { person: asker, scheduleId } = row;
	const service = t(`bots.connectors.service.${row.service}`);
	const answer = (allow: boolean) => {
		setBusy(true);
		window.omp.schedules
			.command({ action: "answerAsker", id: scheduleId, person: asker.person, allow })
			.then(() => {
				setBusy(false);
				if (allow) toast({ variant: "success", message: t("bots.needs.accessAllowed", { name: asker.name }) });
			})
			.catch((error: unknown) => {
				setBusy(false);
				toastError({ title: t("bots.needs.accessFailed"), error });
			});
	};
	return (
		<ListRow
			actions={
				<>
					{asker.link && (
						<IconButton
							icon={<ExternalLink />}
							label={t("bots.needs.accessOpen", { service })}
							onClick={() => openExternal(asker.link ?? "")}
							size="sm"
						/>
					)}
					<Button disabled={busy} onClick={() => answer(false)} size="sm" variant="ghost">
						{t("bots.needs.accessDecline")}
					</Button>
					<Button disabled={busy} onClick={() => answer(true)} size="sm" variant="primary">
						{t("bots.needs.accessAllow")}
					</Button>
				</>
			}
			description={row.detail}
			leading={<StatusDot decorative tone="attention" />}
			rowProps={{ "data-bot-access-ask": row.service }}
			size="sm"
			title={row.title}
		/>
	);
}

function Suggestions({ bot }: { bot: Bot }) {
	const t = useT();
	const looks = useBotsStore(s => s.state.looks?.find(look => look.bot === bot.id));
	const command = useBotsStore(s => s.command);
	const [all, setAll] = useState(false);
	const items = looks?.items ?? [];
	const seenAt = looks?.seenAt ?? 0;
	// What was new when the list came into view keeps its mark while it stays in view.
	const [newSince] = useState(seenAt);
	const unseen = items.filter(item => item.createdAt > seenAt).length;
	useEffect(() => {
		if (unseen > 0) void command({ action: "looksSeen", id: bot.id }).catch(() => {});
	}, [bot.id, command, unseen]);
	const on = bot.lookSetting?.on ?? bot.lookAround !== null;
	const act = (item: BotSuggestion, how: "start" | "dismiss") =>
		void command({ action: "suggestion", id: bot.id, suggestion: item.id, act: how })
			.then(() => (how === "start" ? openBotHome(bot, item.ask) : undefined))
			.catch((error: unknown) => toastError({ title: t("bots.suggestions.failed"), error }));
	const lookNow = () => {
		if (bot.lookAround)
			void window.omp.schedules
				.command({ action: "runNow", id: bot.lookAround }, bot.device)
				.then(() => toast({ variant: "success", message: t("bots.suggestions.looking") }))
				.catch((error: unknown) => toastError({ title: t("bots.suggestions.lookFailed"), error }));
		else
			void command({ action: "update", id: bot.id, lookAround: { on: true } }).catch((error: unknown) =>
				toastError({ title: t("bots.suggestions.lookFailed"), error }),
			);
	};
	const shown = all ? items : items.slice(0, SUGGESTIONS_SHOWN);
	return (
		<section aria-label={t("bots.suggestions.title")} className="flex flex-col gap-1" data-bot-suggestions>
			<SectionLabel
				action={
					<Button disabled={!bot.home || bot.paused} onClick={lookNow} size="sm" variant="ghost">
						{on ? t("bots.suggestions.lookNow") : t("bots.suggestions.turnOn")}
					</Button>
				}
				count={items.length}
			>
				{t("bots.suggestions.title")}
			</SectionLabel>
			{looks?.lastLookedAt ? (
				<p className="text-sc-md text-(--sc-text-muted)" data-bot-looked>
					{t("bots.suggestions.looked", { when: formatClock(looks.lastLookedAt) })}
				</p>
			) : null}
			{shown.map(item => (
				<ListRow
					actions={
						<>
							{item.link && (
								<IconButton
									icon={<ExternalLink />}
									label={t("bots.suggestions.openLink")}
									onClick={() => openExternal(item.link ?? "")}
									size="sm"
								/>
							)}
							<IconButton
								icon={<Play />}
								label={t("bots.suggestions.start")}
								onClick={() => act(item, "start")}
								size="sm"
							/>
							<IconButton
								icon={<X />}
								label={t("bots.suggestions.dismiss")}
								onClick={() => act(item, "dismiss")}
								size="sm"
							/>
						</>
					}
					actionCount={item.link ? 3 : 2}
					actionsOnHover
					rowProps={{ "data-bot-suggestion": item.id }}
					description={item.why}
					key={item.id}
					meta={
						item.createdAt > newSince ? (
							<Badge data-bot-suggestion-new size="xs" variant="info">
								{t("bots.suggestions.new")}
							</Badge>
						) : undefined
					}
					onClick={() => act(item, "start")}
					size="sm"
					title={item.title}
					tooltip={t("bots.suggestions.startHint")}
				/>
			))}
			{items.length > shown.length && (
				<Button className="self-start" onClick={() => setAll(true)} size="sm" variant="ghost">
					{t("bots.showMore", { count: items.length - shown.length })}
				</Button>
			)}
		</section>
	);
}

/** The sessions its chats opened or were handed (Orca's `bot-work-store.ts` rows): what each does, and its branch. */
function Workers({ bot }: { bot: Bot }) {
	const t = useT();
	const [all, setAll] = useState(false);
	const workers = [...(bot.workers ?? [])].reverse();
	if (workers.length === 0) return null;
	const shown = all ? workers : workers.slice(0, ROWS);
	const open = (worker: BotWorker) => {
		useUiStore.getState().closeDestination();
		const tabs = useTabsStore.getState();
		if (worker.tabId) void tabs.switchTab(worker.tabId).catch(() => {});
		else if (worker.session.includes("/") || worker.session.includes("\\"))
			void tabs.openTab({ cwd: worker.cwd, sessionPath: worker.session, kind: "agent" }).catch(() => {});
	};
	return (
		<section aria-label={t("bots.workers.title")} className="flex flex-col gap-1" data-bot-workers>
			<SectionLabel count={workers.length}>{t("bots.workers.title")}</SectionLabel>
			{shown.map(worker => (
				<ListRow
					rowProps={{ "data-bot-worker": worker.state }}
					description={
						<span className="flex min-w-0 items-center gap-1">
							{worker.branch && <GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
							<span className="truncate">{worker.branch ?? worker.cwd}</span>
						</span>
					}
					key={worker.session}
					leading={
						<StatusDot
							decorative
							tone={worker.state === "working" ? "working" : worker.state === "idle" ? "success" : "neutral"}
						/>
					}
					meta={
						<Badge size="xs" variant={worker.state === "closed" ? "muted" : "default"}>
							{t(`bots.workers.state.${worker.state}`)}
						</Badge>
					}
					onClick={
						worker.tabId || worker.session.includes("/") || worker.session.includes("\\")
							? () => open(worker)
							: undefined
					}
					size="sm"
					title={worker.title || t("bots.chats.untitled")}
				/>
			))}
			{workers.length > shown.length && (
				<Button className="self-start" onClick={() => setAll(true)} size="sm" variant="ghost">
					{t("bots.showMore", { count: workers.length - shown.length })}
				</Button>
			)}
		</section>
	);
}

function automationName(name: string, bot: string) {
	for (const prefix of [AGENT_SCHEDULE_PREFIX, `${bot}: `]) {
		if (name.startsWith(prefix)) name = name.slice(prefix.length);
	}
	return name;
}

function Automations({ bot, inspector = false }: { bot: Bot; inspector?: boolean }) {
	const t = useT();
	const schedules = useSchedulesOf(bot.device);
	const remoteName = useBotHostName(bot.device);
	const localName = useRemoteStore(s => s.state?.host.name);
	const hostWindow = !bot.device && !webRuntime();
	const hostName = remoteName || localName || t("bots.new.local");
	const activateAtHost = t("bots.new.activateRoutines", { host: hostName });
	const [all, setAll] = useState(false);
	const [deleting, setDeleting] = useState<BotAutomation | null>(null);
	const rows = botAutomations(bot, schedules);
	const own = rows.filter(row => row.own);
	const others = rows.filter(row => !row.own);
	const shown = [...own, ...(all ? others : others.slice(0, ROWS))];
	const run = (request: Parameters<typeof window.omp.schedules.command>[0], done?: string) =>
		void window.omp.schedules
			.command(request, bot.device)
			.then(() => (done ? toast({ variant: "success", message: done }) : undefined))
			.catch((error: unknown) => toastError({ title: t("bots.automations.failed"), error }));
	const label = (row: BotAutomation) =>
		row.own === "lookAround"
			? t("bots.automations.lookAround")
			: row.own === "tidy"
				? t("bots.automations.tidy")
				: automationName(row.schedule.name, bot.name);
	const tabId = useRuntimeTabId();
	const startDraft = () => {
		const text = t("bots.automations.draft");
		if (inspector && tabId) handToTab(tabId, { text, mode: "append" });
		else void openBotHome(bot, text).catch(error => toastError({ title: t("bots.automations.failed"), error }));
	};
	const add = <IconButton icon={<Plus />} label={t("bots.automations.new")} onClick={startDraft} size="sm" />;
	const Section = inspector ? "details" : "section";
	return (
		<div className={inspector ? "group/automation-header relative" : undefined}>
			<Section
				aria-label={t("bots.automations.title")}
				className={inspector ? "group/automation" : "flex flex-col gap-1"}
				data-bot-automations
				open={inspector || undefined}
			>
				{inspector ? (
					<summary className="flex min-h-7 cursor-pointer list-none items-center gap-2 rounded-(--sc-radius-md) pr-8 pl-2 text-sc-xs leading-4 font-semibold text-(--sc-text-muted)">
						<ChevronRight aria-hidden className="size-(--sc-icon-sm) group-open/automation:rotate-90" />
						{t("bots.automations.title")}
					</summary>
				) : (
					<SectionLabel action={add} count={rows.length}>
						{t("bots.automations.title")}
					</SectionLabel>
				)}
				{inspector &&
					(["tidy", "lookAround"] as const)
						.filter(kind => !own.some(row => row.own === kind))
						.map(kind => (
							<Button
								key={kind}
								className="w-full justify-start gap-2 border-0 px-2 text-sc-sm leading-5 font-normal"
								icon={kind === "tidy" ? <Moon /> : <Eye />}
								onClick={() => openBotPage(bot.id, "settings", bot.device)}
								size="sm"
								variant="ghost"
							>
								{t(kind === "tidy" ? "bots.automations.tidy" : "bots.automations.lookAround")}
							</Button>
						))}
				{shown.map(row => {
					const needsHost = !hostWindow && row.schedule.needsHostActivation;
					return (
						<ListRow
							actionsAtRest
							actions={
								<>
									{!needsHost && (
										<IconButton
											icon={<Play />}
											label={t("bots.automations.runNow")}
											onClick={() =>
												run({ action: "runNow", id: row.schedule.id }, t("bots.automations.queued"))
											}
											size="sm"
										/>
									)}
									{/* Settings › Schedules is this computer's: a paired host's bot's schedules are listed here only. */}
									{!bot.device && (
										<IconButton
											icon={<ExternalLink />}
											label={t("bots.automations.open")}
											onClick={() => useUiStore.getState().openSettings("schedules")}
											size="sm"
										/>
									)}
									<IconButton
										icon={<Trash2 />}
										label={t("bots.automations.delete")}
										onClick={() => setDeleting(row)}
										size="sm"
									/>
								</>
							}
							rowProps={{ "data-bot-automation": row.state }}
							description={
								needsHost ? (
									<>
										<span aria-hidden>{t("bots.automations.turnOnAt", { host: hostName })}</span>
										<span className="sr-only">{activateAtHost}</span>
									</>
								) : row.state === "failed" ? (
									(row.last?.error ?? t("bots.automations.lastFailed"))
								) : row.next ? (
									t("bots.automations.next", { when: formatClock(row.next) })
								) : undefined
							}
							descriptionLines={needsHost ? 2 : 1}
							key={row.schedule.id}
							leading={
								row.state === "failed" ? (
									<CircleAlert aria-hidden className="size-(--sc-icon-md) text-(--sc-danger)" />
								) : row.state === "running" ? (
									<Spinner size="sm" />
								) : (
									<Clock aria-hidden className="size-(--sc-icon-md) text-(--sc-text-muted)" />
								)
							}
							meta={
								<Badge
									size="xs"
									variant={row.state === "paused" ? "muted" : row.state === "failed" ? "error" : "default"}
								>
									{t(`bots.automations.state.${row.state}`)}
								</Badge>
							}
							onClick={
								needsHost
									? undefined
									: () => run({ action: "setEnabled", id: row.schedule.id, enabled: !row.schedule.enabled })
							}
							size="sm"
							title={label(row)}
							tooltip={
								needsHost
									? activateAtHost
									: row.schedule.enabled
										? t("bots.automations.pause")
										: t("bots.automations.resume")
							}
						/>
					);
				})}
				{!all && others.length > ROWS && (
					<Button className="self-start" onClick={() => setAll(true)} size="sm" variant="ghost">
						{t("bots.automations.all", { count: rows.length })}
					</Button>
				)}
				<ConfirmDialog
					confirmLabel={t("bots.automations.delete")}
					consequence={t("bots.automations.deleteMessage", { name: deleting ? label(deleting) : "" })}
					onCancel={() => setDeleting(null)}
					onConfirm={() => {
						if (deleting) run({ action: "delete", id: deleting.schedule.id });
						setDeleting(null);
					}}
					open={deleting !== null}
					title={t("bots.automations.deleteTitle")}
				/>
			</Section>
			{inspector && (
				<div className="absolute top-0 right-1 opacity-0 group-hover/automation-header:opacity-100 focus-within:opacity-100 [@media(hover:none)]:opacity-100">
					{add}
				</div>
			)}
		</div>
	);
}

/** What the review shows of the newest upkeep: its history row, or an older version's copy and change list. */
interface TidyRun {
	stamp: string;
	lines: string[];
	changes: MemoryLineChange[];
	/** The history row and the rows after it; absent for an older version's upkeep. */
	row?: BotMemoryRow;
	later: BotMemoryRow[];
	undoable: boolean;
}

function TidyUp({ bot }: { bot: Bot }) {
	const t = useT();
	const schedules = useSchedulesOf(bot.device);
	const [memory, setMemory] = useState<BotFile | null>(null);
	const [run, setRun] = useState<TidyRun | null>(null);
	const [reviewing, setReviewing] = useState(false);
	const [undone, setUndone] = useState(false);
	const turnedOff = bot.tidy ? turnedOffAfterFailures(schedules, bot.tidy) : null;
	useEffect(() => {
		let live = true;
		const load = async () => {
			const read = await window.omp.bots.file({ id: bot.id, file: "MEMORY.md" });
			if (!live) return;
			setMemory(read);
			// What the newest upkeep changed is its row of the bot's memory history; no copy of MEMORY.md is kept.
			const { history } = await window.omp.bots.memoryHistory(bot.id);
			const found = lastTidy(history);
			if (found) {
				if (live)
					setRun({
						stamp: found.row.by.stamp ?? "",
						lines: found.row.notes ?? [],
						changes: rowLineChanges(found.row),
						row: found.row,
						later: found.later,
						undoable: found.row.undoable !== false,
					});
				return;
			}
			// An upkeep an older version ran left its copy and change list in memory/history/.
			const legacy = legacyTidy(read.history);
			if (!legacy) return;
			const [changes, copy] = await Promise.all([
				window.omp.bots.file({ id: bot.id, file: `memory/history/${legacy.changes}` }),
				window.omp.bots.file({ id: bot.id, file: `memory/history/${legacy.copy}` }),
			]);
			if (live)
				setRun({
					stamp: legacy.stamp,
					...legacyRun(copy.exists ? copy.content : read.content, read.content, changes.content),
					later: [],
				});
		};
		load().catch(() => {});
		return () => {
			live = false;
		};
	}, [bot.id]);
	const lines = run?.lines ?? null;
	const canUndo = run?.undoable === true;
	const write = async (content: string) => {
		if (!memory) return;
		const written = await window.omp.bots.file({
			id: bot.id,
			file: "MEMORY.md",
			content,
			expectedMtimeMs: memory.mtimeMs,
		});
		setMemory(written);
		if (written.changed) toast({ variant: "warning", message: t("bots.tidy.changedMeanwhile") });
		return written.changed !== true;
	};
	// One change undone: MEMORY.md as it is now, with that line put back or taken out; a file changed meanwhile is kept.
	const undoLine = async (change: MemoryLineChange) => {
		if (!memory || !run) return;
		try {
			const next = undoMemoryLine(memory.content, change, run.row, run.later);
			// What this Undo wrote counts for the next one: a line comes back once.
			if (await write(next)) setRun({ ...run, later: withUndone(run.later, memory.content, next) });
		} catch (error) {
			toastError({ title: t("bots.tidy.undoFailed"), error });
		}
	};
	const lineChanges = run?.changes ?? [];
	const undo = async () => {
		if (!run || !memory) return;
		try {
			const next = run.row
				? undoMemoryRow(memory.content, run.row, run.later)
				: run.changes.reduce((text, change) => undoMemoryLine(text, change), memory.content);
			if (await write(next)) {
				setUndone(true);
				setRun({ ...run, later: withUndone(run.later, memory.content, next) });
			}
		} catch (error) {
			toastError({ title: t("bots.tidy.undoFailed"), error });
		}
	};
	const groups = ["Learned", "Merged", "Replaced", "Filed", "Archived"] as const;
	return (
		<section aria-label={t("bots.tidy.title")} className="flex flex-col gap-1" data-bot-tidy>
			<SectionLabel
				action={
					<Button onClick={() => openBotPage(bot.id, "settings", bot.device)} size="sm" variant="ghost">
						{t("bots.tidy.memory")}
					</Button>
				}
			>
				{t("bots.tidy.section")}
			</SectionLabel>
			{turnedOff !== null && (
				<Banner
					actions={
						<Button
							onClick={() =>
								void window.omp.schedules
									.command({ action: "setEnabled", id: bot.tidy ?? "", enabled: true })
									.catch((error: unknown) => toastError({ title: t("bots.automations.failed"), error }))
							}
							size="sm"
							variant="secondary"
						>
							{t("bots.tidy.turnOn")}
						</Button>
					}
					data-bot-tidy-off
					variant="warning"
				>
					{t("bots.tidy.turnedOff", { error: turnedOff || t("bots.tidy.noReason") })}
				</Banner>
			)}
			{run && lines ? (
				<ListRow
					description={t("bots.tidy.changes", { count: lines.length })}
					onClick={() => setReviewing(true)}
					size="sm"
					title={t("bots.tidy.tidied", { stamp: run.stamp })}
				/>
			) : null}
			{reviewing && run && lines && (
				<Modal
					footer={
						<>
							<Button
								disabled={undone || !canUndo}
								icon={<RotateCcw />}
								onClick={() => void undo()}
								variant="ghost"
							>
								{t("bots.tidy.undo")}
							</Button>
							<Button data-dialog-autofocus onClick={() => setReviewing(false)} variant="primary">
								{t("common.done")}
							</Button>
						</>
					}
					onClose={() => setReviewing(false)}
					open
					size="md"
					title={t("bots.tidy.reviewTitle")}
				>
					<div className="flex flex-col gap-3 text-sc-sm" data-bot-tidy-review>
						<p className="text-sc-md text-(--sc-text-muted)">
							{run.stamp} · {t("bots.tidy.changes", { count: lines.length })}
						</p>
						{groups.map(group => {
							const of = lines.filter(line => line.replace(/^[-*]\s*/, "").startsWith(`${group}:`));
							if (of.length === 0) return null;
							return (
								<div key={group}>
									<SectionLabel as="h4">{t(`bots.tidy.group.${group.toLowerCase()}`)}</SectionLabel>
									<ul className="mt-1 flex list-disc flex-col gap-0.5 pl-5">
										{of.map(line => (
											<li key={line}>
												{line
													.replace(/^[-*]\s*/, "")
													.slice(group.length + 1)
													.trim()}
											</li>
										))}
									</ul>
								</div>
							);
						})}
						{lineChanges.length > 0 && (
							<div data-bot-tidy-lines>
								<SectionLabel as="h4">{t("bots.tidy.lines")}</SectionLabel>
								<ul className="mt-1 flex flex-col gap-0.5">
									{lineChanges.map(change => (
										<li className="flex min-w-0 items-center gap-2" key={`${change.kind}:${change.line}`}>
											<Badge size="xs" variant={change.kind === "added" ? "success" : "muted"}>
												{t(`bots.tidy.line.${change.kind}`)}
											</Badge>
											<span className="min-w-0 flex-1 truncate" title={change.line}>
												{change.line}
											</span>
											<IconButton
												disabled={!canUndo}
												icon={<RotateCcw />}
												label={t("bots.tidy.undoLine")}
												onClick={() => void undoLine(change)}
												size="sm"
											/>
										</li>
									))}
								</ul>
							</div>
						)}
						<p className="text-sc-md text-(--sc-text-muted)">
							{undone ? t("bots.tidy.undone") : t("bots.tidy.undoNote")}
						</p>
					</div>
				</Modal>
			)}
		</section>
	);
}
