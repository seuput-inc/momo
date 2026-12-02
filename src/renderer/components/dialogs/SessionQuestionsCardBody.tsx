/** The connector access requests of one chat, above its composer (`SessionQuestionsCard`): one card, paged. */
import { ChevronDown, ChevronLeft, ChevronRight, ChevronUp, ExternalLink, Inbox, ShieldQuestion } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { createPortal } from "react-dom";
import { useQuestionInbox } from "../../hooks/use-question-inbox";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { selectInlineQuestion, useInlineQuestionsUi } from "../../stores/inline-questions";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { Badge, Button, IconButton, StatusDot, Tabs } from "../common";
import { PromptCard } from "./prompt/PromptCard";
import type { SessionInlineQuestionRow } from "./SessionQuestionsCard";

type AccessRow = SessionInlineQuestionRow;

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
				const label = row.title || t("workBoard.question");
				return {
					id: row.key,
					label,
					tooltip: label,
					attrs: { "data-inline-question-tab": row.key },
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
