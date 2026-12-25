/**
 * The question inbox's history, under the questions still open: one folded line per question that ended on this
 * computer or a paired one, newest first. A line opens to the whole question, its choices with the picked one marked,
 * the answer or reason, and the way to its chat. Every line starts folded.
 */
import { Bot as BotIcon, Check, CircleSlash, Clock, MessageSquare, Undo2 } from "lucide-react";
import { useState } from "react";
import { useQuestionHistory } from "../../hooks/use-question-history";
import { cx, formatClock, formatClockFull } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import {
	decisionsOfRow,
	type HistoryRow,
	historyAnswer,
	historyLine,
	historyQuestion,
} from "../../lib/question-history";
import { openQuestionInChat, type QuestionPlace } from "../../lib/question-inbox-view";
import { useBotsStore } from "../../stores/bots";
import { Button, Collapse, DisclosureButton } from "../common";
import { toastFailure } from "./bot-kit";

const OUTCOME_ICONS = {
	answered: { Icon: Check, tone: "text-(--sc-success)" },
	self_decided: { Icon: BotIcon, tone: "text-(--sc-info)" },
	withdrawn: { Icon: Undo2, tone: "text-(--sc-text-subtle)" },
	canceled: { Icon: CircleSlash, tone: "text-(--sc-text-subtle)" },
	expired: { Icon: Clock, tone: "text-(--sc-text-subtle)" },
} as const;

/** Where the question was asked, while that place is still there to open. */
function usePlace(row: HistoryRow): QuestionPlace | null {
	const botId = "bot" in row ? row.bot : undefined;
	const bot = useBotsStore(s =>
		botId === undefined ? undefined : s.state.bots.find(known => known.id === botId && known.device === row.device),
	);
	const { device } = row;
	if (row.source === "item")
		return { source: "item", device, bot, item: { id: row.item, bot: row.bot, session: row.session ?? "" } };
	if (row.source === "access") return bot ? { source: "access", device, bot } : null;
	if (!row.session) return null;
	return { source: row.source, device, session: { sessionPath: row.session, cwd: row.cwd ?? "", kind: "agent" } };
}

/** Who asked, and the paired computer it was asked on. */
function historyFrom(row: HistoryRow, t: ReturnType<typeof useT>): string {
	const asker =
		row.source === "item"
			? `${row.botName ?? row.title} #${row.number}`
			: ("botName" in row && row.botName) || row.title || t("sidebar.untitled");
	return row.device ? `${asker} · ${row.deviceName ?? row.device}` : asker;
}

function HistoryDetails({ row }: { row: HistoryRow }) {
	const t = useT();
	const place = usePlace(row);
	const question = historyQuestion(row, t);
	return (
		<div className="space-y-2 pt-1 pr-2 pb-3 pl-7 text-sc-sm [overflow-wrap:anywhere]" data-history-details>
			{/* A phone's line cuts the name short. */}
			<p className="text-sc-xs text-(--sc-text-muted) sm:hidden">{historyFrom(row, t)}</p>
			{question && <MarkdownRenderer content={question} />}
			{decisionsOfRow(row, t).map((decision, index) => (
				<div className="space-y-1.5" key={index}>
					{decision.question && (
						<div className="font-medium">
							<MarkdownRenderer content={decision.question} />
						</div>
					)}
					{decision.options.length > 0 && (
						<ul className="flex flex-wrap gap-1.5">
							{decision.options.map(({ label, picked }) => (
								<li
									aria-current={picked || undefined}
									className={cx(
										"flex max-w-full items-center gap-1 rounded-(--sc-radius-md) border px-2 py-0.5",
										picked
											? "border-(--sc-accent) bg-(--sc-selected) font-medium text-(--sc-text)"
											: "border-(--sc-line) text-(--sc-text-muted)",
									)}
									data-history-option={picked ? "picked" : "open"}
									key={label}
								>
									{picked && <Check aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />}
									<span className="min-w-0">{label}</span>
								</li>
							))}
						</ul>
					)}
					{decision.words && <p className="whitespace-pre-wrap font-medium">{decision.words}</p>}
				</div>
			))}
			{row.outcome !== "answered" && row.outcome !== "self_decided" && row.answer && (
				<p className="whitespace-pre-wrap text-(--sc-text-muted)">{row.answer}</p>
			)}
			<div className="flex flex-wrap items-center justify-between gap-2">
				<span className="text-sc-xs tabular-nums text-(--sc-text-subtle)">
					{t(`inbox.history.${row.outcome}`)}
					{" · "}
					{row.askedAt !== undefined && `${formatClock(row.askedAt)} → `}
					{formatClock(row.at)}
				</span>
				{place && (
					<Button
						data-history-open
						icon={<MessageSquare />}
						onClick={() => void openQuestionInChat(place).catch(toastFailure(t("inbox.openFailed")))}
						size="sm"
						variant="ghost"
					>
						{t("inbox.openInChat")}
					</Button>
				)}
			</div>
		</div>
	);
}

function HistoryLine({ row }: { row: HistoryRow }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const { Icon, tone } = OUTCOME_ICONS[row.outcome];
	const outcome = t(`inbox.history.${row.outcome}`);
	const answer = historyAnswer(row, t);
	return (
		<li data-history-outcome={row.outcome} data-history-row={row.key}>
			<DisclosureButton
				chevron="end"
				className="h-(--sc-control-md) max-sm:h-9 rounded-(--sc-radius-md) px-2 text-sc-sm hover:bg-(--sc-hover)"
				onToggle={() => setOpen(!open)}
				open={open}
			>
				<Icon aria-hidden className={cx("size-(--sc-icon-sm) shrink-0", tone)} />
				{answer && <span className="sr-only">{outcome}</span>}
				<span className="max-w-[28%] shrink-0 truncate text-(--sc-text-muted) max-sm:max-w-[25%]">
					{historyFrom(row, t)}
				</span>
				<span className="min-w-0 flex-1 truncate text-(--sc-text)">{historyLine(row, t)}</span>
				<span
					className={cx(
						"max-w-[28%] shrink-0 truncate max-sm:max-w-[20%]",
						answer ? "font-medium text-(--sc-text)" : "text-(--sc-text-subtle)",
					)}
				>
					{answer || outcome}
				</span>
				<time
					className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-subtle)"
					dateTime={new Date(row.at).toISOString()}
					title={formatClockFull(row.at)}
				>
					{formatClock(row.at)}
				</time>
			</DisclosureButton>
			<Collapse open={open}>
				<HistoryDetails row={row} />
			</Collapse>
		</li>
	);
}

export function QuestionHistory() {
	const t = useT();
	const { rows, more, showMore } = useQuestionHistory();
	if (rows.length === 0) return null;
	return (
		<section aria-labelledby="inbox-history" data-question-history>
			<h2
				className="mb-1 border-b border-(--sc-line) pb-1.5 text-sc-md font-semibold text-(--sc-text)"
				id="inbox-history"
			>
				{t("inbox.history.title")}
			</h2>
			<ul>
				{rows.map(row => (
					<HistoryLine key={row.key} row={row} />
				))}
			</ul>
			{more && (
				<Button className="mt-1" data-history-more onClick={showMore} size="sm" variant="ghost">
					{t("inbox.history.more")}
				</Button>
			)}
		</section>
	);
}
