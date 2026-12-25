/**
 * The question inbox's history, under the questions still open: one folded line per question that ended on this
 * computer or a paired one, newest first. Its badge says who ended it: the owner, a bot, or nobody. A line opens to the
 * whole question, its choices with the picked one marked, the answer or reason, and the way to its chat, kept dense so
 * several stay readable open at once. Every line starts folded.
 */
import { Bot as BotIcon, Check, CircleSlash, Clock, MessageSquare, Undo2 } from "lucide-react";
import { useState } from "react";
import { useQuestionHistory } from "../../hooks/use-question-history";
import { cx, formatClock, formatClockFull } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { MarkdownRenderer } from "../../lib/markdown";
import { type HistoryRow, historyAnswer, historyLine, historyQuestion, readEnded } from "../../lib/question-history";
import { openQuestionInChat, type QuestionPlace } from "../../lib/question-inbox-view";
import { useBotsStore } from "../../stores/bots";
import { Badge, Button, Collapse, DisclosureButton } from "../common";
import { toastFailure } from "./bot-kit";

const OUTCOMES = {
	answered: { Icon: Check, variant: "success" },
	self_decided: { Icon: BotIcon, variant: "info" },
	withdrawn: { Icon: Undo2, variant: "warning" },
	canceled: { Icon: CircleSlash, variant: "default" },
	expired: { Icon: Clock, variant: "default" },
} as const;

function OutcomeBadge({ row }: { row: HistoryRow }) {
	const t = useT();
	const { Icon, variant } = OUTCOMES[row.outcome];
	return (
		<Badge data-history-by={row.outcome} size="xs" variant={variant}>
			<Icon aria-hidden />
			{t(`inbox.history.${row.outcome}`)}
		</Badge>
	);
}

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

/** Markdown at the row's own size, without a reply's room between blocks. */
const DENSE =
	"min-w-0 [&_.markdown-body]:[font:inherit]! [&_.markdown-body_:is(p,ul,ol,li)]:my-0! [&_.markdown-body>*+*]:mt-1!";

function HistoryDetails({ row }: { row: HistoryRow }) {
	const t = useT();
	const place = usePlace(row);
	const question = historyQuestion(row, t);
	const { decisions, words } = readEnded(row, t);
	return (
		<div className="flex items-end gap-2 px-2 pb-1.5 text-sc-sm [overflow-wrap:anywhere]" data-history-details>
			<div className="min-w-0 flex-1 space-y-1">
				{question && (
					<div className={DENSE}>
						<MarkdownRenderer content={question} />
					</div>
				)}
				{decisions.map(
					(decision, index) =>
						(decision.question || decision.options.length > 0 || decision.words) && (
							<div className="flex flex-wrap items-center gap-x-1.5 gap-y-1" key={index}>
								{decision.question && (
									<div className={DENSE}>
										<MarkdownRenderer content={decision.question} />
									</div>
								)}
								{decision.options.length > 0 && (
									<ul className="contents">
										{decision.options.map(({ label, picked }) => (
											<li
												aria-current={picked || undefined}
												className={cx(
													"flex max-w-full items-center gap-1 rounded-(--sc-radius-sm) border px-1.5 text-sc-xs",
													picked
														? "border-(--sc-accent) bg-(--sc-selected) font-medium text-(--sc-text)"
														: "border-(--sc-line) text-(--sc-text-muted)",
												)}
												data-history-option={picked ? "picked" : "open"}
												key={label}
											>
												{picked && (
													<Check aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
												)}
												<span className="min-w-0">{label}</span>
											</li>
										))}
									</ul>
								)}
								{decision.words && <span className="whitespace-pre-wrap font-medium">{decision.words}</span>}
							</div>
						),
				)}
				{(row.decidedBy || words) && (
					<p className="whitespace-pre-wrap" data-history-words>
						{row.decidedBy && <span className="mr-1.5 text-(--sc-text-muted)">{row.decidedBy}</span>}
						<span className="font-medium">{words}</span>
					</p>
				)}
			</div>
			{place && (
				<Button
					className="-mr-1 shrink-0"
					data-history-open
					icon={<MessageSquare />}
					onClick={() => void openQuestionInChat(place).catch(toastFailure(t("inbox.openFailed")))}
					size="sm"
					variant="ghost"
				>
					<span className="max-sm:sr-only">{t("inbox.openInChat")}</span>
				</Button>
			)}
		</div>
	);
}

function HistoryLine({ row }: { row: HistoryRow }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	const answer = historyAnswer(row, t);
	return (
		<li data-history-outcome={row.outcome} data-history-row={row.key}>
			<DisclosureButton
				chevron="end"
				chevronClassName="size-(--sc-icon-sm) text-(--sc-text-muted) max-sm:hidden"
				className="h-(--sc-control-md) max-sm:h-9 max-sm:gap-1.5 rounded-(--sc-radius-md) px-2 text-sc-sm hover:bg-(--sc-hover)"
				onToggle={() => setOpen(!open)}
				open={open}
			>
				<OutcomeBadge row={row} />
				{/* Open, the question and answer stand whole below: the line gives its room to where it was asked and when. */}
				<span
					className={cx(
						"truncate text-(--sc-text-muted)",
						open ? "min-w-0 flex-1" : "max-w-[24%] shrink-0 max-sm:max-w-[20%]",
					)}
				>
					{historyFrom(row, t)}
				</span>
				{!open && <span className="min-w-0 flex-1 truncate text-(--sc-text)">{historyLine(row, t)}</span>}
				{!open && answer && (
					<span className="max-w-[28%] shrink-0 truncate font-medium text-(--sc-text) max-sm:max-w-[20%]">
						{answer}
					</span>
				)}
				<time
					className="shrink-0 text-sc-xs tabular-nums text-(--sc-text-subtle)"
					dateTime={new Date(row.at).toISOString()}
					title={formatClockFull(row.at)}
				>
					{open && row.askedAt !== undefined && `${formatClock(row.askedAt)} → `}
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
