/**
 * The work board's rows for the sessions an agent opened: status only (working, waiting, failed), no buttons. The
 * opener's agent reviews and lands its children with its tools; a click on a row focuses the child. The ones that
 * wait for an answer are rows of Needs you, the others of Now, where the finished ones fold into one "n done" row like
 * the plan's. Loaded on demand by `WorkBoard.tsx` (the phone's first screen never needs them).
 */
import { Check, GitFork, GitMerge } from "lucide-react";
import { useState } from "react";
import { useLiveReview } from "../../../hooks/use-live-review";
import { useSessionSpend } from "../../../hooks/use-session-spend";
import { useT } from "../../../lib/i18n";
import { useProjectNames } from "../../../lib/project-origin";
import { costKinds, costWords } from "../../../lib/spend";
import { useAgentReviewStore } from "../../../stores/agent-review";
import { useClosedChildrenStore } from "../../../stores/closed-children";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { CostAmount, hasCost } from "../../common";
import { BoardRow, CappedRows, elapsedLabel, KindMark, type RowTag, SECTION_CAP } from "./board-parts";
import { openedChildOpener } from "./open-peer";
import { childActivity, type OpenedChildRow } from "./opened-children";

/** A session this one's agent opened, as a child like a subagent: status, what it does now, how long, its branch. */
function OpenedRow({ row, now, tag }: { row: OpenedChildRow; now: number; tag?: RowTag }) {
	const t = useT();
	// What it runs on and has cost: main's push for an open one, else what main recorded when it closed it.
	const live = useAgentReviewStore(state => state.usage[row.sessionPath ?? row.tabId ?? ""]);
	const closed = useClosedChildrenStore(state => state.rows.find(entry => entry.path === row.sessionPath));
	const usage = live ?? closed;
	// Its own host's split (a mixed journal: the judge, a model switch), else its cost by its model's billing.
	const kinds = costKinds(usage, useSessionSpend()?.billing);
	const title = row.title || t("workBoard.review.untitled");
	const status = row.status;
	const statusLabel = status ? t(`workBoard.opened.status.${status}`) : t("workBoard.opened.status.open");
	const branch = row.branch ? t("workBoard.review.branch", { branch: row.branch, base: row.base ?? "—" }) : null;
	const mergeNote = row.merge && status !== "unmerged" ? t(`workBoard.opened.merge.${row.merge}`) : null;
	const report = row.report
		? t("workBoard.opened.report", { kind: t(`chat.custom.mail.kind.${row.report.kind}`), text: row.report.text })
		: null;
	const stopping = row.stopping ? t("workBoard.opened.stopping") : null;
	const note =
		stopping ??
		(status === "running" && row.step && !row.report
			? row.step
			: report && status !== "done"
				? report
				: [status === "running" ? null : statusLabel, mergeNote].filter(Boolean).join(" · "));
	// A closed child whose folder is gone says so before the click (the open then offers Restore when it was saved).
	const storedCwd = !row.tabId && !row.deviceId && row.sessionPath ? row.cwd : undefined;
	const projectName = useProjectNames(storedCwd ? [storedCwd] : []);
	const gone = storedCwd !== undefined && projectName(storedCwd).gone;
	const activity = stopping ?? childActivity(row);
	return (
		<BoardRow
			data={{
				"data-board-opened": row.key,
				"data-status": status ?? "open",
				...(row.report ? { "data-board-report": row.report.kind } : {}),
			}}
			flipKey={`opened:${row.key}`}
			tag={tag}
			label={
				<>
					{title}
					{row.device ? (
						<span className="text-(--sc-text-subtle)">
							{" · "}
							<span data-board-device>{row.device}</span>
						</span>
					) : null}
					{gone ? (
						<span className="text-(--sc-warning)">
							{" · "}
							<span data-session-folder-gone>{t("sessionFolder.gone")}</span>
						</span>
					) : null}
				</>
			}
			lead={
				status === "done" ? (
					<Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-success)" />
				) : status === "unmerged" ? (
					<KindMark icon={GitMerge} tone="info" />
				) : (
					<KindMark
						icon={GitFork}
						tone={
							status === "failed"
								? "danger"
								: status === "waiting"
									? "attention"
									: status === "running"
										? "info"
										: "muted"
						}
					/>
				)
			}
			// Title first (and the device it runs on), then how long it has run or what it cost; under it, muted, what it
			// does now (its step), the question it waits on or its last report. Branch, model and cost in words are the
			// tooltip.
			meta={
				status === "running" && row.since ? (
					elapsedLabel(Math.max(0, now - row.since))
				) : hasCost(kinds) ? (
					<CostAmount className="tabular-nums" data={{ "data-board-opened-cost": true }} kinds={kinds} />
				) : undefined
			}
			onClick={openedChildOpener(row)}
			sub={
				activity ? (
					<span className="min-w-0 truncate" data-board-child-activity>
						{activity}
					</span>
				) : undefined
			}
			title={[
				`${title}${row.device ? ` · ${row.device}` : ""}`,
				note || statusLabel,
				gone ? t("sessionFolder.goneTip") : null,
				branch,
				[usage?.model, costWords(t, kinds)].filter(Boolean).join(" · "),
			]
				.filter(Boolean)
				.join("\n")}
		/>
	);
}

/** Children that wait for an answer: rows of Needs you, each saying it is a child session. */
export function WaitingChildren({ rows, now, tag }: { rows: readonly OpenedChildRow[]; now: number; tag: RowTag }) {
	return (
		<CappedRows cap={SECTION_CAP.children} items={rows}>
			{row => <OpenedRow key={row.key} now={now} row={row} tag={tag} />}
		</CappedRows>
	);
}

/**
 * The children still at work or worth a look as rows of Now; every finished one (a done tab, a session main closed
 * after its work landed) folds into one "n done" row worded as the plan's, which lists them in place on a tap.
 */
export function NowChildren({ rows, now }: { rows: readonly OpenedChildRow[]; now: number }) {
	const t = useT();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const [doneOpen, setDoneOpen] = useState(false);
	useLiveReview(
		runtimeTabId ?? activeTabId,
		rows.some(row => row.status === "running"),
	);
	const open = rows.filter(row => row.status !== "done");
	const done = rows.filter(row => row.status === "done");
	return (
		<>
			<CappedRows cap={SECTION_CAP.children} items={open}>
				{row => <OpenedRow key={row.key} now={now} row={row} />}
			</CappedRows>
			{done.length > 0 && (
				<BoardRow
					// It expands in place, so the phone's strip stays open for it.
					data={{ "data-board-opened-done": "", "data-board-expands": "", "data-open": String(doneOpen) }}
					flipKey="opened-done"
					label={
						<span className="text-(--sc-text-subtle)">{t("workBoard.doneFolded", { count: done.length })}</span>
					}
					lead={<Check aria-hidden className="size-(--sc-icon-sm) text-(--sc-success)" />}
					onClick={() => setDoneOpen(!doneOpen)}
				/>
			)}
			{doneOpen && done.map(row => <OpenedRow key={row.key} now={now} row={row} />)}
		</>
	);
}
