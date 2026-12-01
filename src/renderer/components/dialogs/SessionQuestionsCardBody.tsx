import {
	ChevronDown,
	ChevronLeft,
	ChevronRight,
	ChevronUp,
	ExternalLink,
	Inbox,
	MessageCircleQuestion,
	ShieldQuestion,
} from "lucide-react";
import { useEffect, useId, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { ITEM_TEXT_MAX } from "../../../shared/bots";
import { useQuestionInbox } from "../../hooks/use-question-inbox";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { selectInlineQuestion, useInlineQuestionsUi } from "../../stores/inline-questions";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { ItemAnswerEditor } from "../bots/items/ItemAnswerEditor";
import { answersText, type DecisionAnswer, decisionsOf, questionLine } from "../bots/items/item-model";
import {
	discardComment,
	heldAnswers,
	holdAnswers,
	itemUiKey,
	retryComment,
	sendComment,
	useItemsUi,
} from "../bots/items/item-store";
import { Badge, Button, IconButton, InlineNotice, StatusDot, Tabs } from "../common";
import { PromptCard } from "./prompt/PromptCard";
import type { SessionInlineQuestionRow } from "./SessionQuestionsCard";

type ItemRow = Extract<SessionInlineQuestionRow, { source: "item" }>;
type AccessRow = Extract<SessionInlineQuestionRow, { source: "access" }>;

function InlineQuestionTabs({
	rows,
	activeKey,
	onSelect,
}: {
	rows: readonly SessionInlineQuestionRow[];
	activeKey: string;
	onSelect: (key: string) => void;
}) {
	const t = useT();
	const tabs = useMemo(
		() =>
			rows.map(row => {
				const label = row.title || questionLine(row.detail) || t("workBoard.question");
				return {
					id: row.key,
					label,
					tooltip: label,
					attrs: {
						"data-inline-question-tab": row.source === "item" ? row.item.id : row.key,
					},
				};
			}),
		[rows, t],
	);
	if (rows.length <= 1) return null;
	return (
		<div className="mb-2.5" data-inline-question-tabs>
			<Tabs
				activeId={activeKey}
				ariaLabel={t("inbox.inline.tabsLabel")}
				compact
				onChange={id => onSelect(id)}
				tabs={tabs}
				variant="segmented"
			/>
		</div>
	);
}

function InlineItemQuestion({
	tabId,
	row,
	rows,
	activeIndex,
	totalInboxCount,
	onSelect,
	onCollapse,
}: {
	tabId: string;
	row: ItemRow;
	rows: readonly SessionInlineQuestionRow[];
	activeIndex: number;
	totalInboxCount: number;
	onSelect: (key: string) => void;
	onCollapse: () => void;
}) {
	const t = useT();
	const titleId = useId();
	const { item } = row;
	const { question } = item;
	const decisions = useMemo(() => decisionsOf(question), [question]);
	const qid = question.id ?? 0;
	const key = itemUiKey(item);
	const [answers, setAnswers] = useState<DecisionAnswer[]>(() => heldAnswers(key, qid, decisions));
	const pendingList = useItemsUi(s => s.pending[key]);
	const pending = (pendingList ?? []).some(entry => !entry.failed && entry.question === qid);
	const failedEntry = (pendingList ?? []).find(entry => entry.failed && entry.question === qid);

	const hold = (next: DecisionAnswer[]) => {
		setAnswers(next);
		holdAnswers(key, qid, next);
	};

	const serialized = answersText(question, answers);
	const tooLong = serialized !== null && serialized.length > ITEM_TEXT_MAX;

	const send = (picked: readonly DecisionAnswer[] = answers) => {
		const text = answersText(question, picked);
		if (!text || text.length > ITEM_TEXT_MAX || question.id === undefined || pending) return;
		sendComment(item, text, question.id);
		hold(decisions.map(() => null));
	};

	const canSend = serialized !== null && !tooLong;
	const answeredCount = answers.filter(answer => (Array.isArray(answer) ? answer.length > 0 : Boolean(answer))).length;
	const singleDecision = decisions.length === 1 ? decisions[0] : undefined;
	const digitOptions = singleDecision?.options.length ? singleDecision.options : undefined;
	const title = row.title || questionLine(question.text) || t("workBoard.question");
	const otherChatsCount = Math.max(0, totalInboxCount - rows.length);

	const onDigit = digitOptions
		? (n: number) => {
				const option = digitOptions[n - 1];
				if (option === undefined || pending || question.id === undefined) return;
				if (singleDecision?.multi) {
					const prior = Array.isArray(answers[0]) ? answers[0] : [];
					const next = prior.includes(option) ? prior.filter(item => item !== option) : [...prior, option];
					hold([next.length ? next : null]);
				} else {
					send([[option]]);
				}
			}
		: undefined;

	const headerAside = (
		<div className="flex shrink-0 items-center gap-1">
			{row.asker && (
				<Badge size="xs" variant="muted">
					{row.asker}
				</Badge>
			)}
			{rows.length > 1 && (
				<span
					className="inline-flex items-center gap-0.5 text-sc-xs tabular-nums text-(--sc-text-muted)"
					data-inline-question-pager
				>
					<IconButton
						data-inline-question-prev
						disabled={activeIndex <= 0}
						icon={<ChevronLeft />}
						label={t("inbox.inline.previous")}
						onClick={() => {
							const prev = rows[activeIndex - 1];
							if (prev) onSelect(prev.key);
						}}
						size="sm"
					/>
					<span className="px-0.5">{t("inbox.inline.count", { index: activeIndex + 1, total: rows.length })}</span>
					<IconButton
						data-inline-question-next
						disabled={activeIndex >= rows.length - 1}
						icon={<ChevronRight />}
						label={t("inbox.inline.next")}
						onClick={() => {
							const next = rows[activeIndex + 1];
							if (next) onSelect(next.key);
						}}
						size="sm"
					/>
				</span>
			)}
			<IconButton
				data-inline-question-collapse
				icon={<ChevronDown />}
				label={t("inbox.inline.collapse")}
				onClick={onCollapse}
				size="sm"
			/>
		</div>
	);

	const sendLabel =
		decisions.length > 1
			? answeredCount > 0 && answeredCount < decisions.length
				? t("bots.items.ask.sendSome", { count: answeredCount, total: decisions.length })
				: t("bots.items.ask.send")
			: t("inbox.inline.send");

	return (
		<PromptCard
			autoFocus={false}
			cancelHint={t("inbox.inline.hintHide")}
			digitCount={digitOptions?.length}
			footer={
				<div className="ml-auto flex flex-wrap items-center gap-1.5">
					{otherChatsCount > 0 && (
						<Button
							data-inline-question-inbox
							icon={<Inbox />}
							onClick={() => useUiStore.getState().openDestination("questions")}
							size="sm"
							variant="ghost"
						>
							{t("inbox.inline.openInbox", { count: totalInboxCount })}
						</Button>
					)}
					<Button
						data-inline-question-send
						disabled={!canSend || question.id === undefined || pending}
						loading={pending}
						onClick={() => send()}
						size="sm"
						variant="primary"
					>
						{sendLabel}
					</Button>
				</div>
			}
			headerAside={headerAside}
			icon={MessageCircleQuestion}
			iconClassName="text-(--sc-attention)"
			label={title}
			labelId={titleId}
			onCancel={onCollapse}
			onConfirm={canSend ? () => send() : undefined}
			onDigit={onDigit}
			regionLabel={t("inbox.inline.region", { title })}
			sessionQuestion={item.id}
		>
			<div data-inline-question-tab-id={tabId} data-item-id={item.id}>
				<InlineQuestionTabs activeKey={row.key} onSelect={onSelect} rows={rows} />
				{question.id === undefined && (
					<p className="mb-2 text-sc-sm text-(--sc-attention)">{t("inbox.missingId")}</p>
				)}
				<ItemAnswerEditor
					answers={answers}
					disabled={pending || question.id === undefined}
					onChange={(next, quickPick) => {
						if (quickPick) send(next);
						else hold(next);
					}}
					onSubmit={() => send()}
					question={question}
				/>
				{tooLong && (
					<div className="mt-2" data-inline-question-too-long>
						<InlineNotice live title={t("inbox.result.tooLong", { limit: ITEM_TEXT_MAX })} tone="warning" />
					</div>
				)}
				{failedEntry && (
					<div className="mt-2">
						<InlineNotice
							action={
								<div className="flex items-center gap-1">
									<Button
										onClick={() => retryComment(item, failedEntry.requestId)}
										size="sm"
										variant="secondary"
									>
										{t("common.retry")}
									</Button>
									<Button
										onClick={() => discardComment(item, failedEntry.requestId)}
										size="sm"
										variant="ghost"
									>
										{t("bots.items.comment.discard")}
									</Button>
								</div>
							}
							live
							title={t("bots.items.comment.failed")}
							tone="danger"
						/>
					</div>
				)}
			</div>
		</PromptCard>
	);
}

function InlineAccessQuestion({
	row,
	rows,
	activeIndex,
	totalInboxCount,
	onSelect,
	onCollapse,
}: {
	row: AccessRow;
	rows: readonly SessionInlineQuestionRow[];
	activeIndex: number;
	totalInboxCount: number;
	onSelect: (key: string) => void;
	onCollapse: () => void;
}) {
	const t = useT();
	const [busy, setBusy] = useState(false);
	const service = t(`bots.connectors.service.${row.service}`);
	const otherChatsCount = Math.max(0, totalInboxCount - rows.length);

	const answer = (allow: boolean) => {
		setBusy(true);
		void window.omp.schedules
			.command({ action: "answerAsker", id: row.scheduleId, person: row.person.person, allow })
			.then(
				() => {
					setBusy(false);
					if (allow)
						toast({ variant: "success", message: t("bots.needs.accessAllowed", { name: row.person.name }) });
				},
				(error: unknown) => {
					setBusy(false);
					toastError({ title: t("bots.needs.accessFailed"), error });
				},
			);
	};

	const headerAside = (
		<div className="flex shrink-0 items-center gap-1">
			<Badge size="xs" variant="muted">
				{row.asker}
			</Badge>
			{rows.length > 1 && (
				<span
					className="inline-flex items-center gap-0.5 text-sc-xs tabular-nums text-(--sc-text-muted)"
					data-inline-question-pager
				>
					<IconButton
						data-inline-question-prev
						disabled={activeIndex <= 0}
						icon={<ChevronLeft />}
						label={t("inbox.inline.previous")}
						onClick={() => {
							const prev = rows[activeIndex - 1];
							if (prev) onSelect(prev.key);
						}}
						size="sm"
					/>
					<span className="px-0.5">{t("inbox.inline.count", { index: activeIndex + 1, total: rows.length })}</span>
					<IconButton
						data-inline-question-next
						disabled={activeIndex >= rows.length - 1}
						icon={<ChevronRight />}
						label={t("inbox.inline.next")}
						onClick={() => {
							const next = rows[activeIndex + 1];
							if (next) onSelect(next.key);
						}}
						size="sm"
					/>
				</span>
			)}
			<IconButton
				data-inline-question-collapse
				icon={<ChevronDown />}
				label={t("inbox.inline.collapse")}
				onClick={onCollapse}
				size="sm"
			/>
		</div>
	);

	return (
		<PromptCard
			autoFocus={false}
			cancelHint={t("inbox.inline.hintHide")}
			footer={
				<div className="ml-auto flex flex-wrap items-center gap-1.5">
					{otherChatsCount > 0 && (
						<Button
							data-inline-question-inbox
							icon={<Inbox />}
							onClick={() => useUiStore.getState().openDestination("questions")}
							size="sm"
							variant="ghost"
						>
							{t("inbox.inline.openInbox", { count: totalInboxCount })}
						</Button>
					)}
					{row.person.link && (
						<IconButton
							icon={<ExternalLink />}
							label={t("bots.needs.accessOpen", { service })}
							onClick={() => openExternal(row.person.link ?? "")}
							size="sm"
						/>
					)}
					<Button
						data-inline-access-decline
						disabled={busy}
						onClick={() => answer(false)}
						size="sm"
						variant="ghost"
					>
						{t("bots.needs.accessDecline")}
					</Button>
					<Button
						data-inline-access-allow
						disabled={busy}
						loading={busy}
						onClick={() => answer(true)}
						size="sm"
						variant="primary"
					>
						{t("bots.needs.accessAllow")}
					</Button>
				</div>
			}
			headerAside={headerAside}
			icon={ShieldQuestion}
			iconClassName="text-(--sc-attention)"
			label={row.title}
			onCancel={onCollapse}
			regionLabel={t("inbox.inline.region", { title: row.title })}
			sessionQuestion={row.key}
		>
			<InlineQuestionTabs activeKey={row.key} onSelect={onSelect} rows={rows} />
			{row.detail && <p className="whitespace-pre-wrap text-sc-sm text-(--sc-text-secondary)">{row.detail}</p>}
		</PromptCard>
	);
}

export function SessionQuestionsCardBody({
	tabId,
	dock,
	rows,
}: {
	tabId: string;
	dock: HTMLElement;
	rows: readonly SessionInlineQuestionRow[];
}) {
	const t = useT();
	const totalInboxCount = useQuestionInbox().length;
	const selectedKey = useInlineQuestionsUi(s => s.selectedByTab[tabId] ?? null);
	const collapsed = useInlineQuestionsUi(s => s.collapsedByTab[tabId] === true);
	const focusNonce = useInlineQuestionsUi(s => s.focusNonceByTab[tabId] ?? 0);

	const activeIndex = Math.max(0, selectedKey ? rows.findIndex(row => row.key === selectedKey) : 0);
	const active = rows[activeIndex] ?? rows[0];
	const activeKey = active?.key ?? null;

	useEffect(() => {
		if (focusNonce === 0 || collapsed || !activeKey) return;
		const frame = requestAnimationFrame(() => {
			const card = dock.querySelector<HTMLElement>("[data-prompt-card][data-session-question]");
			if (!card) return;
			card.scrollIntoView?.({ block: "nearest" });
			const target =
				card.querySelector<HTMLElement>("button[data-choice]:not(:disabled)") ??
				card.querySelector<HTMLElement>("textarea:not(:disabled), input:not(:disabled)") ??
				card.querySelector<HTMLElement>("button:not(:disabled)") ??
				card;
			target.focus?.();
			useInlineQuestionsUi.setState(s =>
				(s.focusNonceByTab[tabId] ?? 0) === 0 ? s : { focusNonceByTab: { ...s.focusNonceByTab, [tabId]: 0 } },
			);
		});
		return () => {
			if (typeof cancelAnimationFrame === "function") cancelAnimationFrame(frame);
		};
	}, [focusNonce, collapsed, dock, tabId, activeKey]);

	if (!active) return null;

	const setCollapsed = (next: boolean) =>
		useInlineQuestionsUi.setState(s => ({ collapsedByTab: { ...s.collapsedByTab, [tabId]: next } }));

	if (collapsed) {
		const summary =
			rows.length === 1 ? t("inbox.inline.collapsedOne") : t("inbox.inline.collapsedMany", { count: rows.length });
		return createPortal(
			<div
				className="mb-2 flex items-center justify-between gap-2 rounded-(--sc-radius-lg) border border-(--sc-border-subtle) bg-(--sc-elevated) px-3 py-1.5 shadow-(--sc-shadow-sm)"
				data-session-question-collapsed
			>
				<span className="flex min-w-0 items-center gap-2 text-sc-sm font-medium text-(--sc-text)">
					<StatusDot decorative tone="attention" />
					<span className="truncate">{summary}</span>
				</span>
				<Button
					data-inline-question-expand
					icon={<ChevronUp />}
					onClick={() => setCollapsed(false)}
					size="sm"
					variant="ghost"
				>
					{t("inbox.inline.expand")}
				</Button>
			</div>,
			dock,
		);
	}

	const onSelect = (key: string) => selectInlineQuestion(tabId, key);
	const onCollapse = () => setCollapsed(true);

	if (active.source === "access") {
		return (
			<InlineAccessQuestion
				activeIndex={activeIndex}
				key={active.key}
				onCollapse={onCollapse}
				onSelect={onSelect}
				row={active}
				rows={rows}
				totalInboxCount={totalInboxCount}
			/>
		);
	}

	return (
		<InlineItemQuestion
			activeIndex={activeIndex}
			key={`${active.key}:${active.item.question.id ?? 0}`}
			onCollapse={onCollapse}
			onSelect={onSelect}
			row={active}
			rows={rows}
			tabId={tabId}
			totalInboxCount={totalInboxCount}
		/>
	);
}
