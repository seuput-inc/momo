/**
 * One item, in its list's place (Orca's `BotItemView.tsx:1-420`, `BotItemHeader.tsx:1-149`,
 * `BotItemActivityList.tsx:1-420`, `BotItemQuestionStep.tsx:1-428`, `BotItemStepper.tsx:1-273`,
 * `BotItemReplyJump.tsx:90-183`, `BotItemReplyingTo.tsx:1-163`, `BotItemLinks.tsx:197-215`, `BotItemCloseNote.tsx`,
 * `BotItemWaitCard.tsx`, `use-bot-item-chords.ts:1-87`, MIT, re-implemented on the kit; FK-B36–B40, C2-33–C2-38):
 *
 * - Top: Back to the list, "i / n" and the previous and next item in the list's order (keys `botItem.back`,
 *   `botItem.previous`, `botItem.next`, rebindable in Settings › Keyboard, only while focus is in the page).
 * - Header: `#n` and title, its status, its links (current session with its state, PRs with the newer of this page's read
 *   and the PR center's, CI only on open or draft ones, addresses, files) and, while the question is off screen,
 *   Reply ↑/↓. A snoozed item says until when. Then its description, close note, chat and Done means.
 * - Activity: comments as cards (the bot's as Markdown, the owner's as typed), one muted line for everything else
 *   (made, edited with before and after, status with its note, reopened, linked, snoozed, back early, a linked
 *   session's report), the open question as a card whose quick replies answer several questions at once, and a
 *   Waiting card last while it waits.
 * - The answer box, only while a question the host named (`id`) waits: it names the question ("Replying to: …"); sent at once with a request
 *   id, so a resend never posts twice (`item-store.ts`).
 *
 * The bot keeps the item: its owner answers the question and changes nothing else here.
 */
import {
	AlarmClock,
	AlarmClockOff,
	ArrowDown,
	ArrowLeft,
	ArrowUp,
	ChevronDown,
	ChevronUp,
	CircleCheck,
	CircleX,
	FileText,
	GitMerge,
	GitPullRequest,
	GitPullRequestClosed,
	GitPullRequestDraft,
	House,
	Link,
	MessageSquare,
	Pencil,
	Play,
	Plus,
	Send,
} from "lucide-react";
import {
	type KeyboardEvent,
	lazy,
	type ReactNode,
	Suspense,
	useCallback,
	useEffect,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import {
	type Bot,
	type Item,
	type ItemEvent,
	type ItemLink,
	type ItemQuestion,
	linkedWorkerIndex,
} from "../../../../shared/bots";
import type { ListedItem } from "../../../../shared/items-v2";
import { sameSessionPath } from "../../../../shared/session-path-match";
import { cx, formatClock, formatTimeAgo } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { actionKbd, chordFromEvent, compileKeymap, KEYMAP_ACTIONS } from "../../../lib/keymap";
import { MarkdownRenderer } from "../../../lib/markdown";
import { useMinuteTick } from "../../../lib/now-tick";
import { openExternal } from "../../../lib/open-external";
import { sessionPathOptionsForDevice } from "../../../stores/remote";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { Button, Card, IconButton, LinkButton, PathText, StatusDot, TextArea } from "../../common";
import { openBotChat } from "../bot-launch";
import { botChatHome, itemWorkerIndex } from "../bot-view";
import { heldAnswers, holdAnswers } from "./held-answers";
import { AnswerSendButton, ItemAnswerEditor } from "./ItemAnswerEditor";
import { ItemStatusIcon, ItemWorkBadge, itemIndicator, statusName, WorkerStoppedBadge } from "./ItemStatusIcon";
import {
	answersText,
	type DecisionAnswer,
	decisionsOf,
	formatSnooze,
	isClosed,
	isCommentEvent,
	isReopen,
	isSnoozed,
	questionLine,
} from "./item-model";
import { itemPlace } from "./item-place";
import { isBoardStatus } from "./item-status";
import {
	discardComment,
	itemUiKey,
	type PendingComment,
	retryComment,
	sendComment,
	setDraft,
	useItemsUi,
} from "./item-store";
import { useItemPr } from "./use-item-pr";

type T = (key: string, params?: Record<string, string | number>) => string;

/** The item page's own keys, as the person bound them. */
function itemKey(event: KeyboardEvent): "back" | "previous" | "next" | null {
	const chord = chordFromEvent(event.nativeEvent);
	if (!chord) return null;
	const action = compileKeymap(KEYMAP_ACTIONS, useUiStore.getState().keymapOverrides).get(chord);
	return action === "botItem.back"
		? "back"
		: action === "botItem.previous"
			? "previous"
			: action === "botItem.next"
				? "next"
				: null;
}

/** Opens a session an item links: the tab holding it, else a tab of its own. */
function openLinkedSession(path: string, device?: string): void {
	const tabs = useTabsStore.getState();
	const pathOptions = sessionPathOptionsForDevice(device);
	const held = tabs.tabs.find(
		tab =>
			!tab.ghost &&
			(sameSessionPath(tab.sessionPath, path, pathOptions) || tab.id === path) &&
			tab.device === device,
	);
	useUiStore.getState().closeDestination();
	if (held) void tabs.switchTab(held.id);
	else void tabs.openTab({ sessionPath: path, device }).catch(() => {});
}

/** Results fetched from a paired computer: its own chunk, drawn once loaded (nothing in its place meanwhile). */
const ItemArtifacts = lazy(() => import("./ItemArtifacts"));
export function BotItemPage({
	bot,
	item,
	evidenceCurrent = true,
	asks,
	earlier,
	paging,
	failure,
	order,
	onBack,
	onStep,
}: {
	bot: Bot;
	item: ListedItem;
	evidenceCurrent?: boolean;
	asks?: ReadonlyMap<number, ItemEvent>;
	earlier?: () => void;
	paging?: boolean;
	failure?: ReactNode;
	/** The list's order, for previous and next. */
	order: readonly string[];
	onBack: () => void;
	onStep: (id: string) => void;
}) {
	const t = useT();
	const overrides = useUiStore(s => s.keymapOverrides);
	const root = useRef<HTMLDivElement>(null);
	const questionRef = useRef<HTMLDivElement | null>(null);
	// The card the open question draws in: watched as mounted, since it moves (and remounts) from the listed row's place
	// to its asked event's once the item's history arrives, and an observer kept on the first one would watch a
	// detached node that never shows (Reply ↓ stuck on beside a question in view).
	const [questionCard, setQuestionCard] = useState<HTMLDivElement | null>(null);
	const questionCardRef = useCallback((node: HTMLDivElement | null) => {
		questionRef.current = node;
		setQuestionCard(node);
	}, []);
	const boxRef = useRef<HTMLTextAreaElement>(null);
	const viewport = useRef<HTMLDivElement>(null);
	const anchor = useRef<{ node: Element; offset: number } | null>(null);
	useLayoutEffect(() => {
		const held = anchor.current;
		const scroller = viewport.current;
		if (paging || !held || !scroller) return;
		if (held.node.isConnected)
			scroller.scrollTop += held.node.getBoundingClientRect().top + scroller.scrollTop - held.offset;
		scroller.style.overflowAnchor = "";
		anchor.current = null;
	});
	const [questionPlace, setQuestionPlace] = useState<"visible" | "above" | "below">("visible");
	const at = order.indexOf(itemPlace(item.bot, item.device, item.id));
	const previous = at > 0 ? order[at - 1] : undefined;
	const next = at >= 0 ? order[at + 1] : undefined;
	const now = Date.now();
	useMinuteTick(isSnoozed(item, now));
	const open = !isClosed(item.status);
	const workers = open && bot.workers?.length ? itemWorkerIndex(bot.workers)(item) : undefined;
	const indicator = itemIndicator(item, workers, t, now, bot.paused);
	const question = item.status === "needs_you" ? item.question : undefined;

	// Reply ↑/↓ shows only while the question's card is off screen.
	useEffect(() => {
		const card = questionCard;
		if (!card || typeof IntersectionObserver === "undefined") {
			setQuestionPlace("visible");
			return;
		}
		const observer = new IntersectionObserver(([entry]) => {
			if (!entry) return;
			if (entry.isIntersecting) setQuestionPlace("visible");
			else setQuestionPlace(entry.boundingClientRect.top < (entry.rootBounds?.top ?? 0) ? "above" : "below");
		});
		observer.observe(card);
		return () => observer.disconnect();
	}, [questionCard]);

	const jumpToQuestion = () => {
		const card = questionRef.current;
		if (!card) return;
		card.scrollIntoView({ block: "center", behavior: "smooth" });
		card.animate?.([{ outlineColor: "var(--sc-attention)" }, { outlineColor: "transparent" }], {
			duration: 1400,
			easing: "ease",
		});
		boxRef.current?.focus();
	};

	return (
		<div
			className="flex min-h-0 flex-1 flex-col"
			data-bot-item-page={item.id}
			onKeyDown={event => {
				if (event.defaultPrevented || isImeKeyEvent(event)) return;
				const key = itemKey(event);
				if (!key) return;
				event.preventDefault();
				event.stopPropagation();
				if (event.repeat) return;
				if (key === "back") onBack();
				else if (key === "previous" && previous) onStep(previous);
				else if (key === "next" && next) onStep(next);
			}}
			ref={root}
			tabIndex={-1}
		>
			<div className="flex items-center gap-1 border-b border-(--sc-line) px-3 py-1.5" data-bot-item-nav>
				<Button data-bot-item-back icon={<ArrowLeft />} onClick={onBack} size="sm" variant="ghost">
					{t("bots.items.view.back")}
				</Button>
				<span className="flex-1" />
				{at >= 0 && (
					<span className="text-sc-xs tabular-nums text-(--sc-text-muted)">
						{t("bots.items.view.place", { index: at + 1, total: order.length })}
					</span>
				)}
				{(["previous", "next"] as const).map(step => {
					const to = step === "previous" ? previous : next;
					return (
						<IconButton
							data-bot-item-step={step}
							disabled={!to}
							icon={step === "previous" ? <ChevronUp /> : <ChevronDown />}
							key={step}
							label={t(`bots.items.view.${step}`)}
							onClick={() => to && onStep(to)}
							shortcut={actionKbd(`botItem.${step}`, overrides)}
							size="sm"
						/>
					);
				})}
			</div>
			<div className="min-h-0 flex-1 overflow-y-auto" ref={viewport}>
				<div className="flex flex-col gap-2 px-4 pt-2">
					<h2 className="text-sc-md font-semibold" title={item.title}>
						<span className="tabular-nums text-(--sc-text-subtle)">#{item.number}</span> {item.title}
					</h2>
					<div className="flex min-w-0 flex-wrap items-center gap-1">
						{item.status !== "canceled" && (
							<span className="mr-1 flex items-center gap-1.5 text-sc-sm" data-bot-item-status={item.status}>
								<ItemStatusIcon live={indicator.live} status={indicator.status} />
								{indicator.badge ? (
									<ItemWorkBadge label={indicator.badge} status={indicator.status} />
								) : (
									indicator.label
								)}
								{indicator.stopped ? (
									<WorkerStoppedBadge device={bot.device} />
								) : (
									indicator.reason && (
										<span className="text-sc-xs text-(--sc-text-secondary)">{indicator.reason}</span>
									)
								)}
							</span>
						)}
						{"events" in item &&
							detailLinks(item, bot).map(link => (
								<LinkChip key={`${link.kind}:${link.ref}`} link={link} device={item.device} />
							))}
						{question && questionPlace !== "visible" && (
							<Button
								className="ml-auto"
								data-bot-item-reply-jump={questionPlace}
								icon={questionPlace === "above" ? <ArrowUp /> : <ArrowDown />}
								onClick={jumpToQuestion}
								size="sm"
								variant="secondary"
							>
								{t("bots.items.view.reply")}
							</Button>
						)}
					</div>
					{item.snoozedUntil && isSnoozed(item, now) && (
						<Notice alarm hook="snoozed">
							{t("bots.items.snooze.until", { when: formatSnooze(Date.parse(item.snoozedUntil), now) })}
						</Notice>
					)}
					{item.after && (
						<Notice hook="after">
							{item.afterNumber !== undefined
								? t("bots.items.after", { number: item.afterNumber })
								: t("bots.items.afterGone")}
						</Notice>
					)}
					{item.limitUntil && (
						<Notice alarm hook="limit">
							{t("bots.items.limitUntil", { when: formatSnooze(Date.parse(item.limitUntil), now) })}
						</Notice>
					)}
					{"description" in item && item.description && (
						<div className="text-sc-sm" data-bot-item-description>
							<MarkdownRenderer content={item.description} />
						</div>
					)}
					{!open && "closeNote" in item && item.closeNote && (
						<p className="text-sc-sm text-(--sc-text-muted)">
							{item.status === "canceled" ? t("bots.items.view.canceledNote") : t("bots.items.view.doneNote")}{" "}
							<span className="text-(--sc-text)">{item.closeNote}</span>
						</p>
					)}
					<dl className="grid grid-cols-[auto_minmax(0,1fr)] items-baseline gap-x-4 gap-y-1 text-sc-xs">
						<dt className="text-(--sc-text-muted)">{t("bots.items.field.chat")}</dt>
						<dd>
							<LinkButton onClick={() => void openBotChat(bot, item.session).catch(() => {})} tone="inherit">
								<span className="inline-flex items-center gap-1">
									{item.session === botChatHome(bot) ? (
										<House aria-hidden className="size-(--sc-icon-sm)" />
									) : (
										<MessageSquare aria-hidden className="size-(--sc-icon-sm)" />
									)}
									{item.session === botChatHome(bot)
										? t("bots.chats.homeOf", { name: bot.name })
										: t("bots.items.chatFallback")}
								</span>
							</LinkButton>
						</dd>
						{"doneMeans" in item && item.doneMeans && (
							<>
								<dt className="text-(--sc-text-muted)">{t("bots.items.field.doneMeans")}</dt>
								<dd className="whitespace-pre-wrap [overflow-wrap:anywhere]">{item.doneMeans}</dd>
							</>
						)}
						{"events" in item && <ItemChecks current={evidenceCurrent} item={item} />}
					</dl>
				</div>
				{!item.device && (
					<Suspense fallback={null}>
						<ItemArtifacts item={item} />
					</Suspense>
				)}
				<section aria-label={t("bots.items.view.activity")} className="mt-3 px-4 pb-3" data-bot-item-activity>
					<h3 className="mb-1 text-sc-sm font-medium text-(--sc-text-muted)">{t("bots.items.view.activity")}</h3>
					{failure}
					{earlier && (
						<Button
							onClick={() => {
								const scroller = viewport.current;
								const node = scroller?.querySelector("[data-item-events]")?.firstElementChild;
								if (node && scroller) {
									anchor.current = { node, offset: node.getBoundingClientRect().top + scroller.scrollTop };
									scroller.style.overflowAnchor = "none";
								}
								earlier();
							}}
							disabled={paging}
							size="sm"
							variant="ghost"
						>
							{t("fileViewer.loadMore")}
						</Button>
					)}
					<Activity
						bot={bot}
						item={item}
						waiting={indicator.status === "waiting"}
						asks={asks}
						questionRef={questionCardRef}
						t={t}
					/>
				</section>
			</div>
			{question?.id !== undefined && (
				<AnswerBox bot={bot} boxRef={boxRef} item={item} question={question} questionId={question.id} t={t} />
			)}
		</div>
	);
}

const EVIDENCE_TONE = { passed: "success", failed: "danger", unknown: "neutral", stale: "warning" } as const;

function ItemChecks({ item, current }: { item: Item; current: boolean }) {
	const t = useT();
	if (!item.doneMeans && !item.evidence?.length) return null;
	return (
		<>
			<dt className="text-(--sc-text-muted)">{t("bots.items.field.checks")}</dt>
			<dd data-bot-item-checks>
				{item.evidence?.length ? (
					<ul className="grid grid-cols-[auto_minmax(0,1fr)_auto] gap-x-2 gap-y-1">
						{item.evidence.map((check, index) => {
							const status = current && check.doneMeans === item.doneMeans ? check.status : "stale";
							return (
								<li
									className="col-span-full grid grid-cols-subgrid items-baseline"
									key={`${check.report}-${index}`}
								>
									<StatusDot label={t(`bots.items.check.${status}`)} tone={EVIDENCE_TONE[status]} />
									<span className="[overflow-wrap:anywhere]">{check.command}</span>
									<span className="text-(--sc-text-muted)">{t(`bots.items.check.${check.source}`)}</span>
								</li>
							);
						})}
					</ul>
				) : (
					<StatusDot label={t("bots.items.check.unknown")} tone="neutral" />
				)}
			</dd>
		</>
	);
}

/** A line under the header saying when the item comes back or what it waits for (`alarm`: a clock before it). */
function Notice({ hook, alarm = false, children }: { hook: string; alarm?: boolean; children: ReactNode }) {
	return (
		<div
			className="flex items-center gap-2 text-sc-xs text-(--sc-text-muted)"
			{...{ [`data-bot-item-${hook}`]: true }}
		>
			{alarm && <AlarmClock aria-hidden className="size-(--sc-icon-sm)" />}
			<span className="flex-1">{children}</span>
		</div>
	);
}

/** The holder keeps its chip while a linked reviewer works. Older peers send the full link history. */
function detailLinks(item: Item, bot: Bot): ItemLink[] {
	const roster = bot.workers ?? [];
	const holders = roster.filter(worker => worker.holdsItem && worker.itemId === item.id);
	const holder = holders.length === 1 ? holders[0] : undefined;
	const ref = item.holderSession === undefined ? holder?.session : item.holderSession;
	if (isClosed(item.status) || !ref) return item.links.filter(link => link.kind !== "session");
	const worker = holder && (holder.session === ref || holder.tabId === ref) ? holder : undefined;
	const resolve = linkedWorkerIndex(roster);
	const namesHolder = (link: ItemLink) =>
		link.kind === "session" && (link.ref === ref || link.ref === worker?.tabId || link.ref === worker?.session);
	const assignment = item.links.findIndex(namesHolder);
	const seen = new Set<string>();
	const visible = item.links.filter((link, index) => {
		if (link.kind !== "session" || index === assignment) return true;
		if (namesHolder(link) || (link.state !== "working" && link.state !== "waiting")) return false;
		const reviewer = resolve(link.ref, item.id).at(-1);
		if (reviewer?.holdsItem || (reviewer?.itemId && reviewer.itemId !== item.id)) return false;
		// New hosts already scoped the links. On older ones use the board's branchless
		// follow-up rule, never an earlier implementation or an unrelated live worker.
		if (item.holderSession === undefined) {
			if (!reviewer || !worker || reviewer.branch || reviewer.state === "closed") return false;
			if (assignment >= 0 ? index < assignment : roster.indexOf(reviewer) < roster.indexOf(worker)) return false;
		}
		const session = reviewer?.session ?? link.ref;
		if (seen.has(session)) return false;
		seen.add(session);
		return true;
	});
	if (assignment < 0)
		visible.unshift({
			kind: "session",
			ref,
			title: worker?.title,
			state: worker?.state === "working" ? "working" : "done",
		});
	return visible;
}

/** One link of the item: a session with its state, a PR with its live state, an address, a file. */
function LinkChip({ link, device }: { link: ItemLink; device?: string }) {
	if (link.kind === "pr") return <PrChip link={link} />;
	if (link.kind === "session") return <SessionChip link={link} device={device} />;
	if (link.kind === "url")
		return (
			<Button icon={<Link />} onClick={() => openExternal(link.ref)} size="sm" variant="ghost">
				<span className="max-w-48 truncate">{link.title ?? link.ref.replace(/^https?:\/\//, "")}</span>
			</Button>
		);
	if (link.kind === "file")
		return (
			<Button
				icon={<FileText />}
				onClick={() => void window.omp.system.openPath(link.ref).catch(() => {})}
				size="sm"
				variant="ghost"
			>
				<PathText className="max-w-48" path={link.ref} />
			</Button>
		);
	return null;
}

function SessionChip({ link, device }: { link: ItemLink; device?: string }) {
	const t = useT();
	const tab = useTabsStore(s =>
		s.tabs.find(entry => entry.device === device && (entry.sessionPath === link.ref || entry.id === link.ref)),
	);
	const state = link.state ?? "done";
	// A finished session can still belong to an open item. Reserve the emerald seal for the item itself.
	const glyph = (
		<ItemStatusIcon
			live
			muted={state === "done"}
			status={state === "stopped" || state === "gone" ? "canceled" : state}
		/>
	);
	const name = link.title ?? tab?.title ?? t("bots.items.link.session");
	return (
		<Button
			data-bot-item-link="session"
			icon={glyph}
			onClick={() => openLinkedSession(link.ref, device)}
			size="sm"
			title={`${name} · ${t(`bots.items.link.state.${state}`)}`}
			variant="ghost"
		>
			<span className="max-w-40 truncate">{name}</span>
		</Button>
	);
}

const PR_ICONS = { open: GitPullRequest, draft: GitPullRequestDraft, merged: GitMerge, closed: GitPullRequestClosed };
const PR_TONES = {
	open: "text-(--sc-success)",
	draft: "text-(--sc-text-muted)",
	merged: "text-(--sc-info)",
	closed: "text-(--sc-danger)",
};

function PrChip({ link }: { link: ItemLink }) {
	const t = useT();
	const pr = useItemPr(link.ref);
	if (!pr)
		return (
			<Button icon={<GitPullRequest />} onClick={() => openExternal(link.ref)} size="sm" variant="ghost">
				{link.ref}
			</Button>
		);
	const Icon = pr.state ? PR_ICONS[pr.state] : GitPullRequest;
	// CI only where it can still change, once it has an outcome.
	const ci = (pr.state === "open" || pr.state === "draft") && (pr.checks === "success" || pr.checks === "failure");
	const tip = [
		pr.state ? t(`bots.items.link.pr.${pr.state}`) : t("bots.items.link.notRead"),
		ci ? t(`bots.items.link.checks.${pr.checks}`) : null,
		pr.repo,
	]
		.filter(Boolean)
		.join(" · ");
	return (
		<Button
			data-bot-item-link="pr"
			data-pr-state={pr.state ?? "unknown"}
			icon={<Icon className={pr.state ? PR_TONES[pr.state] : "text-(--sc-text-muted)"} />}
			onClick={() => openExternal(pr.url)}
			size="sm"
			title={tip}
			variant="ghost"
		>
			<span className="max-w-48 truncate">{pr.title ?? t("bots.items.link.prNumber", { number: pr.number })}</span>
			{pr.title && <span className="text-(--sc-text-subtle)">#{pr.number}</span>}
			{ci &&
				(pr.checks === "success" ? (
					<CircleCheck
						aria-label={t("bots.items.link.checks.success")}
						className="size-(--sc-icon-sm) text-(--sc-success)"
					/>
				) : (
					<CircleX
						aria-label={t("bots.items.link.checks.failure")}
						className="size-(--sc-icon-sm) text-(--sc-danger)"
					/>
				))}
		</Button>
	);
}

/** The item's events: comments as cards, the rest as muted lines; the open question as its card; Waiting last. */
function Activity({
	waiting,
	bot,
	item,
	asks,
	questionRef,
	t,
}: {
	bot: Bot;
	item: ListedItem;
	waiting: boolean;
	asks?: ReadonlyMap<number, ItemEvent>;
	questionRef: React.Ref<HTMLDivElement>;
	t: T;
}) {
	const pending = useItemsUi(s => s.pending[itemUiKey(item)]);
	const question = item.status === "needs_you" ? item.question : undefined;
	const events = "events" in item ? item.events : undefined;
	return (
		<div className="flex flex-col gap-1.5" data-item-events>
			{events?.map(event =>
				event.kind === "asked" && question && event.id === question.id ? (
					<QuestionCard
						bot={bot}
						event={event}
						item={item}
						key={event.id}
						question={question}
						questionRef={questionRef}
					/>
				) : isCommentEvent(event) ? (
					<CommentCard
						bot={bot}
						event={event}
						asked={
							event.question === undefined
								? undefined
								: (asks?.get(event.question) ?? events.find(e => e.kind === "asked" && e.id === event.question))
						}
						key={event.id}
						t={t}
					/>
				) : (
					<EventLine device={item.device} event={event} key={event.id} t={t} />
				),
			)}
			{question && !events?.some(e => e.kind === "asked" && e.id === question.id) && (
				<QuestionCard
					bot={bot}
					item={item}
					event={question.id === undefined ? undefined : asks?.get(question.id)}
					key={question.id ?? "legacy-question"}
					question={question}
					questionRef={questionRef}
				/>
			)}
			{waiting && item.wait && (
				<Card data-bot-item-wait-card padding="row" surface="elevated">
					<p className="flex items-center gap-1.5 text-sc-md font-medium">
						<ItemStatusIcon status="waiting" />
						{t("bots.items.activity.waitingOn")}
						{item.wait.at && (
							<span className="ml-auto font-normal text-(--sc-text-subtle)">{formatTimeAgo(item.wait.at)}</span>
						)}
					</p>
					<p className="mt-1 text-sc-sm">{item.wait.text}</p>
				</Card>
			)}
			{pending?.map(entry => (
				<PendingCard entry={entry} item={item} key={entry.requestId} t={t} />
			))}
		</div>
	);
}

function CommentCard({ bot, asked, event, t }: { bot: Bot; asked?: ItemEvent; event: ItemEvent; t: T }) {
	const who = event.actor === "owner" ? t("bots.items.activity.you") : bot.name;
	return (
		<Card data-bot-item-comment={event.id} padding="row">
			<p className="flex items-center gap-1.5 text-sc-md">
				<span className="font-medium">{who}</span>
				{(event.kind === "asked" || event.kind === "withdrawn" || event.kind === "self_decided") && (
					<span className="text-(--sc-text-muted)">{t(`bots.items.activity.${event.kind}`)}</span>
				)}
				<span className="ml-auto text-(--sc-text-subtle)" title={formatClock(event.at)}>
					{formatTimeAgo(event.at)}
				</span>
			</p>
			{asked?.text && (
				<p className="mt-1 truncate border-l-2 border-(--sc-line) pl-2 text-sc-xs text-(--sc-text-muted)">
					{questionLine(asked.text)}
				</p>
			)}
			<div className="mt-1 text-sc-sm">
				<MarkdownRenderer content={event.text ?? ""} userText={event.actor === "owner"} />
			</div>
		</Card>
	);
}

function PendingCard({ item, entry, t }: { item: ListedItem; entry: PendingComment; t: T }) {
	return (
		<Card data-bot-item-pending={entry.failed ? "failed" : "sending"} padding="row">
			<p className="flex items-center gap-1.5 text-sc-md">
				<span className="font-medium">{t("bots.items.activity.you")}</span>
				<span className={cx("ml-auto", entry.failed ? "text-(--sc-danger)" : "text-(--sc-text-subtle)")}>
					{entry.failed ? t("bots.items.comment.notSent") : t("bots.items.comment.sending")}
				</span>
			</p>
			<div className="mt-1 text-sc-sm">
				<MarkdownRenderer content={entry.text} userText />
			</div>
			{entry.failed && (
				<div className="mt-1 flex gap-1">
					<Button onClick={() => retryComment(item, entry.requestId)} size="sm" variant="secondary">
						{t("common.retry")}
					</Button>
					<Button onClick={() => discardComment(item, entry.requestId)} size="sm" variant="ghost">
						{t("bots.items.comment.discard")}
					</Button>
				</div>
			)}
		</Card>
	);
}

/** One muted line: who did what, and when. */
function EventLine({ event, device, t }: { event: ItemEvent; device?: string; t: T }) {
	const workerTitle = useTabsStore(s =>
		event.kind === "worker"
			? s.tabs.find(tab => tab.device === device && tab.sessionPath === event.link)?.title
			: undefined,
	);
	const [open, setOpen] = useState(false);
	const by = event.actor === "owner" ? t("bots.items.activity.you") : t("bots.items.activity.bot");
	let icon: ReactNode = null;
	let body: ReactNode = null;
	switch (event.kind) {
		case "made":
			icon = <Plus className="size-(--sc-icon-sm)" />;
			body =
				event.text === "needs_you"
					? t("bots.items.activity.madeNeedsYou", { by })
					: t("bots.items.activity.made", { by });
			break;
		case "edited": {
			icon = <Pencil className="size-(--sc-icon-sm)" />;
			const field = t(`bots.items.field.${event.field ?? "title"}Lower`);
			body = (
				<span className="flex flex-col">
					<LinkButton onClick={() => setOpen(!open)} tone="inherit">
						{t("bots.items.activity.changed", { by, field })} {open ? "▾" : "›"}
					</LinkButton>
					{open && (
						<span className="mt-0.5 flex flex-col gap-px border-l-2 border-(--sc-line) pl-2">
							{event.before && <del className="text-(--sc-text-muted)">{event.before}</del>}
							{event.after && <span className="text-(--sc-text)">{event.after}</span>}
						</span>
					)}
				</span>
			);
			break;
		}
		case "status": {
			const to = event.text ?? "";
			const known = isBoardStatus(to);
			icon = known ? <ItemStatusIcon status={to} /> : null;
			const said =
				to === "done"
					? t("bots.items.activity.closed", { by })
					: to === "canceled"
						? t("bots.items.activity.canceled", { by })
						: isReopen(event)
							? t("bots.items.activity.reopened", { by })
							: event.from === to
								? t("bots.items.activity.waitEdited", { by })
								: t("bots.items.activity.moved", { by, status: known ? statusName(to, t) : to });
			body = event.note ? `${said}: ${event.note}` : said;
			break;
		}
		case "linked":
			icon = <Play className="size-(--sc-icon-sm)" />;
			body = t("bots.items.activity.linked", { by, link: event.text ?? "" });
			break;
		case "snoozed":
			icon = <AlarmClock className="size-(--sc-icon-sm)" />;
			body = event.text
				? t("bots.items.activity.snoozed", { by, when: formatSnooze(Date.parse(event.text), Date.parse(event.at)) })
				: t("bots.items.activity.snoozedBare", { by });
			break;
		case "unsnoozed":
			icon = <AlarmClockOff className="size-(--sc-icon-sm)" />;
			body = event.early ? t("bots.items.activity.snoozeEnded") : t("bots.items.activity.unsnoozed", { by });
			break;
		case "worker": {
			const stopped = event.state === "blocked";
			icon = stopped ? <CircleX className="size-(--sc-icon-sm)" /> : <CircleCheck className="size-(--sc-icon-sm)" />;
			body = (
				<>
					{stopped ? t("bots.items.activity.workerStopped") : t("bots.items.activity.workerFinished")}{" "}
					<span className="font-medium">{workerTitle ?? t("bots.items.link.session")}</span>
					{event.text && <span className="block">{event.text}</span>}
				</>
			);
			break;
		}
		default:
			return null;
	}
	return (
		<div
			className="flex items-start gap-2 py-0.5 text-sc-xs leading-5 text-(--sc-text-muted)"
			data-bot-item-event={event.kind}
		>
			<span aria-hidden className="flex h-5 w-4 shrink-0 items-center justify-center">
				{icon}
			</span>
			<span className="min-w-0 flex-1 [overflow-wrap:anywhere]">{body}</span>
			<span className="shrink-0 text-(--sc-text-subtle)" title={formatClock(event.at)}>
				{formatTimeAgo(event.at)}
			</span>
		</div>
	);
}

/**
 * The open question (Orca's `BotItemQuestionStep.tsx`): the bot's words, then each question with its quick replies
 * (several picks where it allows them, the recommended one marked), several questions one at a time with a box each.
 * Picks are held on this device until sent; Send answers every picked question in one comment.
 */
function QuestionCard({
	bot,
	item,
	event,
	question,
	questionRef,
}: {
	bot: Bot;
	item: ListedItem;
	event?: ItemEvent;
	question: ItemQuestion;
	questionRef: React.Ref<HTMLDivElement>;
}) {
	const t = useT();
	const decisions = decisionsOf(question);
	const qid = question.id ?? 0;
	const key = itemUiKey(item);
	const [answers, setAnswers] = useState<DecisionAnswer[]>(() => heldAnswers(key, qid, decisions));
	const pending = useItemsUi(s => (s.pending[key] ?? []).some(entry => !entry.failed && entry.question === qid));
	const hold = (next: DecisionAnswer[]) => {
		setAnswers(next);
		holdAnswers(key, qid, next);
	};
	const send = (picked = answers) => {
		const text = answersText(question, picked);
		if (!text || question.id === undefined || pending) return;
		sendComment(item, text, question.id);
		hold(decisions.map(() => null));
	};
	return (
		<div
			className="rounded-(--sc-radius-md) outline-2 outline-transparent"
			data-bot-item-question={qid}
			ref={questionRef}
		>
			<Card padding="row" surface="elevated">
				<p className="flex items-center gap-1.5 text-sc-md">
					<span className="font-medium">{bot.name}</span>
					<span className="text-(--sc-attention)">{t("bots.items.ask.needsYou")}</span>
					{event && (
						<span className="ml-auto text-(--sc-text-subtle)" title={formatClock(event.at)}>
							{formatTimeAgo(event.at)}
						</span>
					)}
				</p>
				<ItemAnswerEditor
					answers={answers}
					asker={item}
					commentBox
					disabled={pending || question.id === undefined}
					onChange={(next, quickPick) => {
						if (quickPick) send(next);
						else hold(next);
					}}
					question={question}
					submit={
						decisions.length > 1 || decisions.some(decision => decision.multi) ? (
							<AnswerSendButton answers={answers} busy={pending} onSend={() => send()} question={question} />
						) : undefined
					}
				/>
			</Card>
		</div>
	);
}

/** The owner's own words as the answer to the open question, which it names above the text. */
function AnswerBox({
	bot,
	item,
	question,
	questionId,
	boxRef,
	t,
}: {
	bot: Bot;
	item: ListedItem;
	question: ItemQuestion;
	questionId: number;
	boxRef: React.RefObject<HTMLTextAreaElement | null>;
	t: T;
}) {
	const key = itemUiKey(item);
	const draft = useItemsUi(s => s.drafts[key] ?? "");
	const send = () => {
		const text = draft.trim();
		if (!text) return;
		sendComment(item, text, questionId);
		setDraft(key, "");
	};
	const line = questionLine(question.decisions?.[0]?.question ?? question.text);
	return (
		<div className="border-t border-(--sc-line) px-3 py-2" data-bot-item-answer-box>
			{line && (
				<div
					className="mb-1 flex min-w-0 items-center gap-1 text-sc-xs text-(--sc-text-muted)"
					data-bot-item-replying
				>
					<span aria-hidden className="size-1.5 shrink-0 rounded-full bg-(--sc-attention)" />
					<span className="min-w-0 flex-1 truncate">
						{t("bots.items.comment.replyingTo")} <span className="text-(--sc-text)">{line}</span>
					</span>
				</div>
			)}
			<div className="flex items-end gap-2">
				<div className="min-w-0 flex-1">
					<TextArea
						aria-label={t("inbox.writeAnswer")}
						autoGrow
						className="w-full"
						maxLength={8000}
						onChange={event => setDraft(key, event.target.value)}
						onKeyDown={event => {
							if (isImeKeyEvent(event)) return;
							if (event.key === "Enter" && (event.metaKey || event.ctrlKey)) {
								event.preventDefault();
								send();
							}
						}}
						placeholder={
							question.options.length > 0 || question.decisions?.length
								? t("bots.items.comment.replyOrPick")
								: t("bots.items.comment.replyTo", { name: bot.name })
						}
						ref={boxRef}
						rows={1}
						value={draft}
					/>
				</div>
				<IconButton
					disabled={!draft.trim()}
					icon={<Send />}
					label={t("bots.items.comment.send")}
					onClick={send}
					shortcut="⌘↵"
					variant="primary"
				/>
			</div>
		</div>
	);
}
