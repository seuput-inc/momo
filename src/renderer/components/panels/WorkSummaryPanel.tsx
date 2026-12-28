/**
 * The side panel's Work view for a project session: worktree, todos, changes, checks, and running dev servers
 * in dense one-line monospace rows separated by hairlines.
 */
import { Check, Circle, GitBranch, Globe, Minus, Square, SquareTerminal, X } from "lucide-react";
import { useMemo, useState } from "react";
import { useBackgroundJobs, useJobsRead } from "../../hooks/use-background-jobs";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { cx, formatAgo, formatDuration } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useMinuteTick, useNowTick } from "../../lib/now-tick";
import { useTabRpc } from "../../lib/tab-rpc";
import { useFocusedTabDevice } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { toastError } from "../../stores/toast";
import { useTodoStore } from "../../stores/todo";
import { useUiStore } from "../../stores/ui";
import { EmptyState, IconButton, ListRow, PanelSection, PathText, ProgressBar, WorkingArc } from "../common";
import { elapsedLabel } from "../layout/work-board/board-parts";
import { type DevServer, devServers, type LastCheck } from "../layout/work-board/session-board";
import { checkWords, useRecentChecks } from "../layout/work-board/use-turn-check";
import { ChangeCounts, ChangeStatus } from "./PanelChrome";
import { unwrapRpc } from "./panel-hooks";
import { statusName } from "./scm/scm-ui";
import { type Repository, repositoryDiff, useRepository } from "./use-repository";

export const WORK_CHANGES_ROWS = 8;
export const WORK_TODO_ROWS = 10;

type TodoRow = { content: string; status: "done" | "active" | "open" };
const TODO_ROW_TONE: Record<TodoRow["status"], string> = {
	done: "text-(--sc-text-subtle)",
	active: "font-medium text-(--sc-text)",
	open: "text-(--sc-text-secondary)",
};

function WorktreeSection({ repository: { changes, compare }, cwd }: { repository: Repository; cwd: string }) {
	const t = useT();
	const botFolderName = useBotFolderName();
	const device = useFocusedTabDevice();
	const folderLabel = botFolderName(cwd, device) ?? cwd;
	if (changes && !changes.isRepo)
		return (
			<PanelSection label={t("work.summary.worktree")} name="worktree">
				<p className="text-sc-xs text-(--sc-text-muted)">{t("work.summary.worktree.none")}</p>
				{cwd && <PathText className="mt-1 text-sc-2xs text-(--sc-text-subtle)" path={folderLabel} />}
			</PanelSection>
		);
	const facts = [
		compare &&
			t("work.summary.worktree.range", { base: compare.baseRef, ahead: compare.ahead, behind: compare.behind }),
		changes && t("work.summary.worktree.uncommitted", { count: changes.files.length }),
	].filter(Boolean);
	return (
		<PanelSection label={t("work.summary.worktree")} name="worktree">
			<div className="flex min-h-5.5 min-w-0 items-center gap-2 font-mono text-sc-sm text-(--sc-text)">
				<GitBranch aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
				<span className="truncate" data-work-branch>
					{changes ? (changes.head?.branch ?? t("work.summary.worktree.detached")) : "—"}
				</span>
			</div>
			<div className="ms-[calc(var(--sc-icon-sm)+0.5rem)] min-w-0">
				{facts.length > 0 && (
					<p className="mt-0.5 text-sc-xs text-pretty text-(--sc-text-muted) tabular-nums" data-work-range>
						{facts.join(" · ")}
					</p>
				)}
				{cwd && <PathText className="mt-0.5 text-sc-2xs text-(--sc-text-subtle)" path={folderLabel} />}
			</div>
		</PanelSection>
	);
}

function TodoSection() {
	const t = useT();
	const phases = useTodoStore(state => state.phases);
	const rows = useMemo<TodoRow[]>(
		() =>
			phases.flatMap(p =>
				p.tasks
					.filter(task => task.status !== "abandoned")
					.map(task => ({
						content: task.content,
						status: task.status === "completed" ? "done" : task.status === "in_progress" ? "active" : "open",
					})),
			),
		[phases],
	);
	if (rows.length === 0) return null;
	const done = rows.filter(r => r.status === "done").length;
	const shown = rows.slice(0, WORK_TODO_ROWS);
	return (
		<PanelSection figure={`${done}/${rows.length}`} label={t("work.summary.todos")} name="todos">
			<ProgressBar
				ariaLabel={t("work.summary.todos")}
				ariaValueText={`${done}/${rows.length}`}
				className="mb-1.5"
				height={2}
				tone="progress"
				value={done / rows.length}
				valueText=""
			/>
			<ul className="flex flex-col">
				{shown.map((row, index) => (
					<li
						className={cx("flex h-7 min-w-0 items-center gap-2.5 text-sc-sm", TODO_ROW_TONE[row.status])}
						data-todo-state={row.status}
						key={`${index}:${row.content}`}
					>
						{row.status === "done" ? (
							<Check aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
						) : row.status === "active" ? (
							<span className="flex size-(--sc-icon-sm) shrink-0 items-center text-sc-sm">
								<WorkingArc state="turn" />
							</span>
						) : (
							<Circle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />
						)}
						<span
							className={
								row.status === "done" ? "truncate line-through decoration-(--sc-line-control)" : "truncate"
							}
						>
							{row.content}
						</span>
					</li>
				))}
			</ul>
			{rows.length > shown.length && (
				<p className="mt-0.5 text-sc-xs text-(--sc-text-subtle)">
					{t("work.summary.todosMore", { count: rows.length - shown.length })}
				</p>
			)}
		</PanelSection>
	);
}

function ChangesSection({ repository }: { repository: Repository }) {
	const t = useT();
	const files = repository.compare?.files ?? repository.changes?.files ?? [];
	if (files.length === 0) return null;
	const { added, removed, capped } = repositoryDiff(repository);
	const openDiff = () => useUiStore.getState().setPanelTab("diff");
	const shown = files.slice(0, WORK_CHANGES_ROWS);
	return (
		<PanelSection
			end={!capped && <ChangeCounts added={added} removed={removed} />}
			figure={capped ? `${files.length}+` : files.length}
			label={t("work.summary.changes")}
			name="changes"
		>
			<ul className="-mx-2 flex flex-col">
				{shown.map(file => {
					const slash = file.path.lastIndexOf("/");
					return (
						<li key={file.path}>
							<ListRow
								className="min-h-6.5 py-0 font-mono"
								leading={<ChangeStatus quiet status={statusName(file)} />}
								meta={<ChangeCounts added={file.added} removed={file.removed} />}
								onClick={openDiff}
								rowProps={{ "data-work-file": file.path }}
								size="sm"
								title={
									<span className="flex min-w-0">
										{slash >= 0 && (
											<span className="min-w-[3ch] shrink truncate text-(--sc-text-subtle) [direction:rtl]">
												<bdi>{file.path.slice(0, slash + 1)}</bdi>
											</span>
										)}
										<span className="max-w-full shrink-0 truncate">{file.path.slice(slash + 1)}</span>
									</span>
								}
								titleText={file.path}
							/>
						</li>
					);
				})}
			</ul>
			{files.length > shown.length && (
				<ListRow
					className="-mx-2 min-h-6.5 py-0"
					onClick={openDiff}
					size="sm"
					title={
						<span className="text-sc-xs text-(--sc-text-subtle)">
							{t("work.summary.changesMore", { count: files.length - shown.length })}
						</span>
					}
				/>
			)}
		</PanelSection>
	);
}

function CheckRow({ check }: { check: LastCheck }) {
	const t = useT();
	const running = check.state === "running";
	const now = useNowTick(running);
	const minute = useMinuteTick(!running);
	const time = running
		? elapsedLabel(now - check.startedAt)
		: check.durationMs !== undefined
			? formatDuration(check.durationMs)
			: undefined;
	const endedAt = check.durationMs !== undefined ? check.startedAt + check.durationMs : undefined;
	const word = running
		? t("work.summary.check.running")
		: endedAt !== undefined
			? formatAgo(endedAt, Math.max(minute, endedAt))
			: "";
	return (
		<ListRow
			className="min-h-6.5 py-0"
			leading={
				running ? (
					<span className="flex text-sc-sm">
						<WorkingArc state="turn" />
					</span>
				) : check.state === "passed" ? (
					<Check aria-hidden className="text-(--sc-success)" />
				) : (
					<X aria-hidden className="text-(--sc-danger)" />
				)
			}
			meta={
				<span className="font-mono text-sc-2xs text-(--sc-text-subtle) tabular-nums">
					{[time, word].filter(Boolean).join(" · ")}
				</span>
			}
			onClick={() => useUiStore.getState().setPanelTab("checks")}
			rowProps={{ "data-work-check": check.state }}
			size="sm"
			title={<span className="font-mono text-(--sc-text-secondary)">{checkWords(t, check)}</span>}
			titleText={check.command}
		/>
	);
}

function ChecksSection() {
	const t = useT();
	const checks = useRecentChecks();
	if (checks.length === 0) return null;
	const passed = checks.filter(c => c.state === "passed").length;
	return (
		<PanelSection figure={`${passed}/${checks.length}`} label={t("work.summary.checks")} name="checks">
			<ul className="-mx-2 flex flex-col">
				{checks.map(check => (
					<li key={check.key ?? check.command}>
						<CheckRow check={check} />
					</li>
				))}
			</ul>
		</PanelSection>
	);
}

function PortRow({ server }: { server: DevServer }) {
	const t = useT();
	const rpc = useTabRpc();
	const readJobs = useJobsRead();
	const [stopping, setStopping] = useState(false);
	const port = new URL(server.url).port;
	const stop = async () => {
		setStopping(true);
		try {
			await unwrapRpc(rpc.command({ type: "cancel_job", jobId: server.jobId }), t("work.summary.port.stopFailed"));
			await readJobs();
		} catch (cause) {
			toastError({ title: t("work.summary.port.stopFailed"), error: cause });
		} finally {
			setStopping(false);
		}
	};
	return (
		<li className="flex h-7.5 min-w-0 items-center gap-2" data-work-port={port}>
			<span aria-hidden className="mx-1 size-1.5 shrink-0 rounded-full bg-(--sc-success)" />
			<span className="shrink-0 font-mono text-sc-sm text-(--sc-text)">:{port}</span>
			<span className="min-w-0 truncate text-sc-xs text-(--sc-text-muted)" title={server.command}>
				{server.command}
			</span>
			<span className="ml-auto flex shrink-0 items-center text-(--sc-text-subtle)">
				<IconButton
					className="text-inherit"
					icon={<Globe />}
					label={t("work.summary.port.preview")}
					onClick={() => useUiStore.getState().openPreview(server.url)}
					size="sm"
				/>
				<IconButton
					className="text-inherit"
					icon={<SquareTerminal />}
					label={t("work.summary.port.terminal")}
					onClick={() => useUiStore.getState().setPanelTab("terminal")}
					size="sm"
				/>
				<IconButton
					className="text-inherit"
					icon={
						<span className="flex">
							<Square aria-hidden className="size-2.5 fill-current" />
						</span>
					}
					label={t("work.summary.port.stop")}
					loading={stopping}
					onClick={() => void stop()}
					size="sm"
				/>
			</span>
		</li>
	);
}

function PortsSection() {
	const t = useT();
	const jobs = useBackgroundJobs();
	const servers = useMemo(() => devServers(jobs), [jobs]);
	if (servers.length === 0) return null;
	return (
		<PanelSection figure={servers.length} label={t("work.summary.ports")} name="ports">
			<ul className="flex flex-col">
				{servers.map(server => (
					<PortRow key={server.url} server={server} />
				))}
			</ul>
		</PanelSection>
	);
}

export function WorkSummaryPanel() {
	const t = useT();
	const rpc = useTabRpc();
	const cwd = useSessionStore(state => state.cwd);
	const repository = useRepository(rpc);
	const hasTodos = useTodoStore(state => state.phases.some(p => p.tasks.length > 0));
	return (
		<div className="flex min-h-0 flex-1 flex-col overflow-auto pb-3" data-work-summary-panel="">
			{!hasTodos && repository.changes === null && !cwd ? (
				<EmptyState
					description={t("work.summary.empty")}
					icon={<Minus />}
					size="sm"
					title={t("panel.inspector.work")}
				/>
			) : (
				<>
					<WorktreeSection cwd={cwd} repository={repository} />
					<TodoSection />
					<ChangesSection repository={repository} />
					<ChecksSection />
					<PortsSection />
				</>
			)}
		</div>
	);
}
