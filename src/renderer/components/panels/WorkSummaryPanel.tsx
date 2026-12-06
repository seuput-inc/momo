/**
 * The side panel's Work view for a project session (#47, the 5.2 work surface, sheet A2): what the session's code
 * stands at, in dense one-line monospace rows under five sections parted by one hairline each. No pills, no cards.
 *
 * - Worktree: the branch, how far it is ahead of and behind its base (`get_git_compare`), the uncommitted changes
 *   (`get_git_changes`) and the folder.
 * - Todos (done/total): the session's todo list in stored order, a finished task struck through behind a check, the
 *   task at work behind the working arc (`--sc-working`), the rest behind an empty ring.
 * - Changes (files · +A −D): the files the branch changed against its base (else the uncommitted ones), each with its
 *   git letter and lines; a row opens Source Control.
 * - Checks (passed/total): the session's newest check runs (`recentChecks`), passed, failed or running with their time;
 *   a row opens the Checks view.
 * - Running: the dev servers the session's background jobs serve (`devServers`), each with Preview, Terminal and Stop;
 *   the section is left out while none runs.
 *
 * Everything is read from what the app already keeps or asks git for: the repository reads repeat only when the
 * checkout's fingerprint moves, polled while the window shows (as the Changes view does).
 */
import { Check, Circle, Globe, Minus, Square, SquareTerminal, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import type { RpcGitChanges, RpcGitCompare } from "../../../shared/rpc-types";
import { useBackgroundJobs, useJobsRead } from "../../hooks/use-background-jobs";
import { formatDuration } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useNowTick } from "../../lib/now-tick";
import { type TabRpc, useTabRpc } from "../../lib/tab-rpc";
import { useSessionStore } from "../../stores/session";
import { toastError } from "../../stores/toast";
import { useTodoStore } from "../../stores/todo";
import { useUiStore } from "../../stores/ui";
import { EmptyState, IconButton, ListRow, PanelSection, PathText, ProgressBar, WorkingArc } from "../common";
import { elapsedLabel } from "../layout/work-board/board-parts";
import { type DevServer, devServers, type LastCheck } from "../layout/work-board/session-board";
import { checkWords, useRecentChecks } from "../layout/work-board/use-turn-check";
import { ChangeCounts, ChangeStatus } from "./PanelChrome";
import { REPOSITORY_WATCH_MS, readFingerprint, statusName } from "./RepositoryChanges";

/** Changed files the section lists before "N more files" (the rest are one tap away in Source Control). */
export const WORK_CHANGES_ROWS = 8;
/** Todos the section lists before "+N more". */
export const WORK_TODO_ROWS = 10;

interface Repository {
	changes: RpcGitChanges | null;
	compare: RpcGitCompare | null;
}

/** The checkout's uncommitted changes and its range against the base, read again whenever its fingerprint moves. */
function useRepository(rpc: TabRpc): Repository {
	const [repository, setRepository] = useState<Repository>({ changes: null, compare: null });
	const fingerprint = useRef<string | null>(null);
	const root = useRef<string | null>(null);
	useEffect(() => {
		let active = true;
		let reading = false;
		fingerprint.current = null;
		root.current = null;
		setRepository({ changes: null, compare: null });
		const read = async () => {
			if (reading || document.hidden) return;
			reading = true;
			try {
				const next = await readFingerprint(rpc, root.current);
				if (!active || (next !== null && next === fingerprint.current)) return;
				const [changes, compare] = await Promise.all([
					rpc.getGitChanges().catch(() => null),
					rpc.command({ type: "get_git_compare" }).catch(() => null),
				]);
				if (!active) return;
				fingerprint.current = next;
				const changesData = changes?.success ? (changes.data as RpcGitChanges) : null;
				root.current = changesData?.root ?? null;
				setRepository({
					changes: changesData,
					compare: compare?.success ? ((compare.data as RpcGitCompare | null) ?? null) : null,
				});
			} finally {
				reading = false;
			}
		};
		void read();
		const timer = window.setInterval(() => void read(), REPOSITORY_WATCH_MS);
		const onVisible = () => void read();
		document.addEventListener("visibilitychange", onVisible);
		return () => {
			active = false;
			window.clearInterval(timer);
			document.removeEventListener("visibilitychange", onVisible);
		};
	}, [rpc]);
	return repository;
}

function WorktreeSection({ repository, cwd }: { repository: Repository; cwd: string }) {
	const t = useT();
	const { changes, compare } = repository;
	const branch = changes?.head?.branch ?? null;
	const uncommitted = changes?.files.length ?? 0;
	if (changes && !changes.isRepo)
		return (
			<PanelSection label={t("work.summary.worktree")} name="worktree">
				<p className="text-sc-xs text-(--sc-text-muted)">{t("work.summary.worktree.none")}</p>
				{cwd && <PathText className="mt-1 text-sc-2xs text-(--sc-text-subtle)" path={cwd} />}
			</PanelSection>
		);
	const facts = [
		compare
			? t("work.summary.worktree.range", {
					base: compare.baseRef,
					ahead: compare.ahead,
					behind: compare.behind,
				})
			: null,
		changes ? t("work.summary.worktree.uncommitted", { count: uncommitted }) : null,
	].filter((fact): fact is string => fact !== null);
	return (
		<PanelSection label={t("work.summary.worktree")} name="worktree">
			<div className="flex min-w-0 items-center gap-2 font-mono text-sc-sm text-(--sc-text)">
				<span className="truncate" data-work-branch>
					{changes ? (branch ?? t("work.summary.worktree.detached")) : "—"}
				</span>
			</div>
			{facts.length > 0 && (
				<p className="mt-1 truncate text-sc-xs text-(--sc-text-muted) tabular-nums" data-work-range>
					{facts.join(" · ")}
				</p>
			)}
			{cwd && <PathText className="mt-0.5 text-sc-2xs text-(--sc-text-subtle)" path={cwd} />}
		</PanelSection>
	);
}

type TodoRow = { content: string; status: "done" | "active" | "open" };

function TodoMark({ status }: { status: TodoRow["status"] }) {
	if (status === "done") return <Check aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />;
	if (status === "active")
		return (
			<span className="flex size-(--sc-icon-sm) shrink-0 items-center text-sc-sm">
				<WorkingArc state="turn" />
			</span>
		);
	return <Circle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)" />;
}

function TodoSection() {
	const t = useT();
	const phases = useTodoStore(state => state.phases);
	const rows = useMemo(() => {
		const list: TodoRow[] = [];
		for (const phase of phases)
			for (const task of phase.tasks) {
				if (task.status === "abandoned") continue;
				list.push({
					content: task.content,
					status: task.status === "completed" ? "done" : task.status === "in_progress" ? "active" : "open",
				});
			}
		return list;
	}, [phases]);
	if (rows.length === 0) return null;
	const done = rows.filter(row => row.status === "done").length;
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
						className={
							row.status === "done"
								? "flex h-7 min-w-0 items-center gap-2.5 text-sc-sm text-(--sc-text-subtle)"
								: row.status === "active"
									? "flex h-7 min-w-0 items-center gap-2.5 text-sc-sm font-medium text-(--sc-text)"
									: "flex h-7 min-w-0 items-center gap-2.5 text-sc-sm text-(--sc-text-secondary)"
						}
						data-todo-state={row.status}
						key={`${index}:${row.content}`}
					>
						<TodoMark status={row.status} />
						<span className={row.status === "done" ? "truncate line-through" : "truncate"}>{row.content}</span>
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
	const { changes, compare } = repository;
	const files = compare?.files ?? changes?.files ?? [];
	if (files.length === 0) return null;
	const added = files.reduce((sum, file) => sum + (file.added ?? 0), 0);
	const removed = files.reduce((sum, file) => sum + (file.removed ?? 0), 0);
	const capped = (compare ?? changes)?.truncated === true;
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
								leading={<ChangeStatus status={statusName(file)} />}
								meta={<ChangeCounts added={file.added} removed={file.removed} />}
								onClick={openDiff}
								rowProps={{ "data-work-file": file.path }}
								size="sm"
								title={
									<>
										<span className="text-(--sc-text-subtle)">
											{slash >= 0 ? file.path.slice(0, slash + 1) : ""}
										</span>
										{file.path.slice(slash + 1)}
									</>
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

function CheckMark({ check }: { check: LastCheck }) {
	if (check.state === "running")
		return (
			<span className="flex text-sc-sm">
				<WorkingArc state="turn" />
			</span>
		);
	if (check.state === "passed") return <Check aria-hidden className="text-(--sc-success)" />;
	return <X aria-hidden className="text-(--sc-danger)" />;
}

function CheckRow({ check }: { check: LastCheck }) {
	const t = useT();
	const running = check.state === "running";
	const now = useNowTick(running);
	const time = running
		? elapsedLabel(now - check.startedAt)
		: check.durationMs !== undefined
			? formatDuration(check.durationMs)
			: undefined;
	const word = t(`work.summary.check.${check.state}`);
	return (
		<ListRow
			className="min-h-6.5 py-0"
			leading={<CheckMark check={check} />}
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
	const passed = checks.filter(check => check.state === "passed").length;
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
			const response = await rpc.command({ type: "cancel_job", jobId: server.jobId });
			if (!response.success) throw new Error(response.error);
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
			<span className="ml-auto flex shrink-0 items-center">
				<IconButton
					icon={<Globe />}
					label={t("work.summary.port.preview")}
					onClick={() => useUiStore.getState().openPreview(server.url)}
					size="sm"
				/>
				<IconButton
					icon={<SquareTerminal />}
					label={t("work.summary.port.terminal")}
					onClick={() => useUiStore.getState().setPanelTab("terminal")}
					size="sm"
				/>
				<IconButton
					icon={<Square />}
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
	const hasTodos = useTodoStore(state => state.phases.some(phase => phase.tasks.length > 0));
	const quiet = !hasTodos && repository.changes === null && !cwd;
	return (
		<div className="flex min-h-0 flex-1 flex-col overflow-auto pb-3" data-work-summary-panel="">
			{quiet ? (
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
