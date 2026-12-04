/**
 * The Resources popover's Memory tab (after Orca's resource usage popover, stablyai/orca
 * `components/status-bar/resources/popover/*` at d75eb51c, MIT; re-implemented): what this computer's work holds now,
 * grouped by repository, workspace, bot and session. Both tabs refresh while visible and use the host's supervised
 * actions for sleep, session cleanup and closing a PTY.
 */

import { ArrowUpRight, Moon, Square } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import type {
	ResourceProcess,
	ResourceSession,
	ResourcesAction,
	ResourcesActionResult,
	ResourceUsage,
	ResourceWorkspace,
} from "../../../shared/ipc-types";
import { parseTerminalOwner, SCRATCH_TERMINAL_TAB } from "../../../shared/terminal-types";
import { basename, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { pollWhileVisible } from "../../lib/visible-poll";
import { useFocusedHost } from "../../stores/remote";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { BackendMark } from "../agent-backends/BackendMark";
import { Button, ConfirmDialog, EmptyState, IconButton, InlineNotice } from "../common";
import { useConfirming } from "./confirming";
import { ResourceRow } from "./ResourceRow";

/** How often the popover reads again while it shows (Orca's `POLL_MS`). */
export const MEMORY_READ_EVERY_MS = 2_000;

type Translate = ReturnType<typeof useT>;

/** `key` for any count, `key.one` for one. */
function counted(t: Translate, key: string, count: number): string {
	return count === 1 ? t(`${key}.one`) : t(key, { count });
}

function sessionName(session: ResourceSession): string {
	return session.label || basename(session.sessionPath) || session.tag.slice(0, 8);
}

/** The name a group row shows: the bots' header, else its repository's, else the loose folders'. */
export function groupName(t: Translate, group: Pick<ResourceUsage["groups"][number], "bots" | "name">): string {
	return group.bots ? t("resources.bots") : group.name || t("resources.memory.loose");
}

/** The name a workspace row shows: its own, else its folder's path, else the loose folders'. */
export function workspaceName(t: Translate, workspace: Pick<ResourceWorkspace, "name" | "path">): string {
	return workspace.name || workspace.path || t("resources.memory.loose");
}

export type Sort = "name" | "cpu" | "memory";
interface Sortable {
	cpuPercent?: number | null;
	bytes?: number;
	totalBytes?: number;
	name?: string;
	label?: string;
	title?: string;
}
/**
 * Name A to Z, CPU or memory largest first (Orca's sort). By name, each row is placed by the name it shows (`nameOf`;
 * by default a row's name, a chat's title or a terminal's title).
 */
export function sorted<T extends Sortable>(
	rows: readonly T[],
	sort: Sort,
	nameOf: (row: T) => string = r => r.name || r.label || r.title || "",
): T[] {
	if (sort === "name")
		return [...rows].sort((a, b) => nameOf(a).localeCompare(nameOf(b), undefined, { sensitivity: "base" }));
	const value = (r: T) => (sort === "cpu" ? (r.cpuPercent ?? -1) : (r.bytes ?? r.totalBytes ?? 0));
	return [...rows].sort((a, b) => value(b) - value(a));
}

/**
 * The summary bar's three parts of this computer's RAM: what Momo's processes hold (the app, its agents and its
 * terminals), what everything else in use holds, and what the OS can still hand out. Each from the core's reading of
 * the machine now; none when the OS reading failed.
 */
export function memoryParts(
	usage: Pick<ResourceUsage, "totalBytes" | "systemBytes" | "availableBytes">,
): { momo: number; other: number; free: number } | null {
	const total = usage.systemBytes ?? 0;
	if (total <= 0) return null;
	const free = Math.min(Math.max(usage.availableBytes ?? 0, 0), total);
	const momo = Math.min(Math.max(usage.totalBytes, 0), total - free);
	return { momo, other: Math.max(0, total - free - momo), free };
}

/** Momo's processor use now, summed over the app, every workspace (its chats and terminals) and closed sessions. */
export function momoCpu(usage: ResourceUsage): number | null {
	const rates = [usage.app.cpuPercent, usage.closed.cpuPercent, ...usage.workspaces.map(w => w.cpuPercent)].filter(
		(rate): rate is number => typeof rate === "number",
	);
	return rates.length > 0 ? rates.reduce((sum, rate) => sum + rate, 0) : null;
}

/**
 * Where a row's jump ended: `shown`; `elsewhere` when its tab or terminal is not this window's (another window's, a
 * paired device's, or gone since the read); `superseded` when a newer switch took the window while this one waited.
 */
export type Jump = "shown" | "elsewhere" | "superseded";

/**
 * Shows a tab of this window (a chat's, or the one a terminal belongs to; with `terminal` its Terminal panel on that
 * terminal).
 */
export async function goToTab(tabId: string, terminal?: string): Promise<Jump> {
	const tabs = useTabsStore.getState();
	if (!tabs.tabs.some(tab => tab.id === tabId && !tab.ghost)) return "elsewhere";
	await tabs.switchTab(tabId);
	// `switchTab` yields to a newer switch (another click, a key) and still returns: that tab stays, nothing opens here.
	if (useTabsStore.getState().activeTabId !== tabId) return "superseded";
	if (terminal) {
		useUiStore.setState({ terminalFocusId: terminal });
		useUiStore.getState().setPanelTab("terminal");
	}
	return "shown";
}

/**
 * Shows the terminal `id` by its owner key (`<windowId>:<tabId>`, `parseTerminalOwner`): its tab's Terminal panel, or
 * the quick terminal when it is one of this window's. Every window keys its quick terminal `~scratch`, so the window
 * asks its own quick terminal for its list: another window's terminal is not in it.
 */
export async function goToTerminal(owner: string, id: string): Promise<Jump> {
	const parsed = parseTerminalOwner(owner);
	if (!parsed) return "elsewhere";
	if (parsed.tabId !== SCRATCH_TERMINAL_TAB) return goToTab(parsed.tabId, id);
	const listed = await window.omp.terminal
		.request(SCRATCH_TERMINAL_TAB, { action: "list", budget: 1 })
		.catch(() => null);
	if (!listed?.some(terminal => terminal.id === id)) return "elsewhere";
	useUiStore.setState({ terminalFocusId: id });
	useUiStore.getState().setQuickTerminalOpen(true);
	return "shown";
}
function processRows(t: Translate, processes: readonly ResourceProcess[], depth: number, sort: Sort) {
	return sorted(processes, sort).map(process => (
		<ResourceRow
			attrs={{ "data-resource-process": process.pid }}
			bytes={process.bytes}
			cpuPercent={process.cpuPercent ?? null}
			depth={depth}
			detail={String(process.pid)}
			key={process.pid}
			mono
			name={process.omp ? t("board.resources.omp", { name: process.name }) : process.name}
		/>
	));
}

/** An action waiting for the person's confirm: what it stops and what it keeps, by name. */
interface Pending {
	title: string;
	message: ReactNode;
	kept: string;
	confirm: string;
	action: ResourcesAction;
}

/** Names of processes, the first few, then how many more. */
function names(processes: readonly ResourceProcess[]): string {
	const shown = processes.slice(0, 4).map(process => `${process.name} (${process.pid})`);
	return processes.length > 4 ? `${shown.join(", ")} +${processes.length - 4}` : shown.join(", ");
}

function told(t: Translate, result: ResourcesActionResult): void {
	if (result.kind === "slept")
		toast({
			variant: result.kept.length > 0 ? "warning" : "success",
			message: [
				t("resources.sleep.done", { slept: result.slept.length, kept: result.kept.length }),
				...result.kept.map(tab => `${tab.label}: ${t(`resources.sleep.reason.${tab.reason}`)}`),
			].join(" · "),
		});
	else if (result.kind === "ended")
		toast({
			variant: result.left.length > 0 ? "warning" : "success",
			message:
				result.left.length > 0
					? t("resources.end.left", { count: result.ended.length, left: result.left.length })
					: t("resources.end.done", { count: result.ended.length }),
		});
	else if (result.kind === "failed")
		toast({ variant: "warning", message: t("resources.action.failed", { message: result.message }) });
}

export function MemoryPane({
	initial,
	pty = false,
	refresh = 0,
	onNavigate,
}: {
	initial?: ResourceUsage | null;
	pty?: boolean;
	refresh?: number;
	/** A row took the person to its tab: the popover closes. */
	onNavigate?: () => void;
}) {
	const [sort, setSort] = useState<Sort>("memory");
	const t = useT();
	const remote = useFocusedHost();
	const went = (jump: Promise<Jump>) => {
		jump.then(
			result => {
				if (result === "shown") onNavigate?.();
				else if (result === "elsewhere") toast({ variant: "warning", message: t("resources.tabElsewhere") });
			},
			() => toast({ variant: "warning", message: t("resources.tabElsewhere") }),
		);
	};
	const [usage, setUsage] = useState<ResourceUsage | null>(initial ?? null);
	const [failed, setFailed] = useState(false);
	const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
	const [revision, setRevision] = useState(0);
	const read = useCallback(() => setRevision(n => n + 1), []);
	// biome-ignore lint/correctness/useExhaustiveDependencies: explicit refresh requests replace the in-flight read.
	useEffect(() => {
		let alive = true,
			reading = false;
		const update = async () => {
			if (reading) return;
			reading = true;
			try {
				const next = await window.omp.sessions.use("workspaces");
				if (alive) {
					setFailed(!next);
					if (next) setUsage(next);
				}
			} catch {
				if (alive) setFailed(true);
			} finally {
				reading = false;
			}
		};
		void update();
		const stop = pollWhileVisible(update, MEMORY_READ_EVERY_MS);
		return () => {
			alive = false;
			stop();
		};
	}, [refresh, revision]);
	const [pending, setPending] = useState<Pending | null>(null);
	const [busy, setBusy] = useState(false);
	useConfirming(pending !== null);
	const run = async (action: ResourcesAction) => {
		setBusy(true);
		const result = await window.omp.sessions
			.act(action)
			.catch((error: unknown) => ({ kind: "failed" as const, message: String(error) }));
		setBusy(false);
		setPending(null);
		told(t, result);
		read();
	};
	const toggle = (key: string) =>
		setOpen(current => {
			const next = new Set(current);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			return next;
		});

	if (!usage)
		return failed ? (
			<InlineNotice title={t("resources.memory.unreadable")} tone="warning" />
		) : (
			<EmptyState size="sm" title={t("resources.memory.reading")} />
		);
	const workspaceRow = (workspace: ResourceWorkspace, parent: string) => {
		const key = `w:${parent}:${workspace.botId ?? workspace.path}`;
		return (
			<ResourceRow
				actions={
					workspace.known && workspace.sessions.length > 0 ? (
						<IconButton
							data-resource-sleep={workspace.path}
							icon={<Moon />}
							label={t("resources.sleep.action")}
							onClick={() =>
								setPending({
									title: t("resources.sleep.title", { name: workspace.name || workspace.path }),
									message: t("resources.sleep.message"),
									kept: t("resources.sleep.kept"),
									confirm: t("resources.sleep.confirm"),
									action: { kind: "sleep", path: workspace.path },
								})
							}
							size="sm"
						/>
					) : undefined
				}
				attrs={{ "data-resource-workspace": workspace.path }}
				bytes={workspace.bytes}
				cpuPercent={workspace.cpuPercent ?? null}
				depth={1}
				detail={
					workspace.botId
						? counted(t, "resources.memory.chats", workspace.sessions.length)
						: workspace.known
							? workspace.repoName && workspace.repoName !== workspace.name
								? workspace.repoName
								: counted(t, "resources.memory.chats", workspace.sessions.length)
							: t("resources.memory.loose")
				}
				key={key}
				name={workspaceName(t, workspace)}
				onToggle={() => toggle(key)}
				open={open.has(key)}
			>
				{sorted([...workspace.sessions, ...(workspace.terminals ?? []).map(i => usage.ptys[i])], sort, row =>
					"incarnation" in row ? row.title : sessionName(row),
				).map(row => {
					if ("incarnation" in row)
						return (
							<ResourceRow
								actions={
									<IconButton
										icon={<ArrowUpRight />}
										label={t("resources.goToTerminal")}
										onClick={() => went(goToTerminal(row.owner, row.id))}
										size="sm"
									/>
								}
								attrs={{ "data-resource-terminal": row.id }}
								key={row.id}
								name={row.title}
								bytes={row.bytes}
								cpuPercent={row.cpuPercent}
								detail={String(row.pid)}
								depth={2}
							/>
						);
					const session = row;
					const sessionKey = `s:${session.tag}`;
					const jump = session.tabId ? (
						<IconButton
							data-resource-go={session.tabId}
							icon={<ArrowUpRight />}
							label={t("resources.goToTab")}
							onClick={() => went(goToTab(session.tabId!))}
							size="sm"
						/>
					) : null;
					return (
						<ResourceRow
							actions={
								<>
									{jump}
									{!session.rootOnly && session.childCount > 0 ? (
										<IconButton
											data-resource-end-session={session.tag}
											icon={<Square />}
											label={t("resources.end.session")}
											onClick={() =>
												setPending({
													title: t("resources.end.sessionTitle", { name: sessionName(session) }),
													message: t("resources.end.sessionMessage", {
														list: names(session.topProcesses.filter(process => !process.omp)),
													}),
													kept: t("resources.end.sessionKept"),
													confirm: t("resources.end.confirm"),
													action: {
														kind: "endSession",
														tag: session.tag,
														picked: true,
														...(session.ompPid !== undefined ? { ompPid: session.ompPid } : {}),
													},
												})
											}
											size="sm"
										/>
									) : session.tabId ? (
										<IconButton
											size="sm"
											icon={<Moon />}
											label={t("board.resources.giveBack")}
											onClick={async () => {
												try {
													const outcome = await window.omp.sessions.giveBack(session.tabId!);
													toast({
														variant: outcome === "released" ? "success" : "warning",
														message: t(
															outcome === "released"
																? "board.resources.givenBack"
																: "board.resources.busy",
														),
													});
													read();
												} catch {
													toast({ variant: "warning", message: t("board.resources.giveBackFailed") });
												}
											}}
										/>
									) : null}
								</>
							}
							attrs={{ "data-resource-session": session.tag }}
							title={sessionName(session)}
							bytes={session.totalBytes}
							cpuPercent={session.cpuPercent ?? null}
							depth={2}
							detail={counted(t, "resources.processes", session.processCount)}
							key={sessionKey}
							name={
								<span className="inline-flex items-center gap-1">
									{session.backend && <BackendMark className="size-3" backend={session.backend} />}
									{sessionName(session)}
								</span>
							}
							onToggle={() => toggle(sessionKey)}
							open={open.has(sessionKey)}
						>
							{processRows(t, session.topProcesses, 3, sort)}
						</ResourceRow>
					);
				})}
			</ResourceRow>
		);
	};
	const parts = memoryParts(usage);
	const buckets = [
		{
			id: "momo",
			label: t("resources.memory.app"),
			bytes: parts?.momo ?? usage.totalBytes,
			color: "var(--sc-accent)",
		},
		...(parts
			? [
					{
						id: "other",
						label: t("resources.ram.other"),
						bytes: parts.other,
						color: "color-mix(in srgb, var(--sc-text-muted) 55%, transparent)",
					},
					{ id: "free", label: t("resources.ram.free"), bytes: parts.free, color: "var(--sc-surface-2)" },
				]
			: []),
	];
	const cpu = momoCpu(usage);
	const columns = (
		<div className="flex items-center gap-2 border-b border-(--sc-border-subtle) pr-1 text-sc-xs text-(--sc-text-muted)">
			{(["name", "cpu", "memory"] as const).map(s => (
				<Button
					size="sm"
					variant="ghost"
					key={s}
					data-resource-sort={s}
					className={s === "name" ? "mr-auto text-left" : s === "cpu" ? "w-12 text-right" : "w-16 text-right"}
					aria-pressed={sort === s}
					onClick={() => setSort(s)}
				>
					{sort === s ? "↓ " : ""}
					{s === "name" ? t("resources.name") : s === "cpu" ? "CPU" : t("resources.tab.memory")}
				</Button>
			))}
		</div>
	);
	return (
		<div
			className="flex flex-col gap-2"
			data-resources-memory={!pty || undefined}
			data-resources-pty={pty || undefined}
		>
			{failed && <InlineNotice title={t("resources.memory.unreadable")} tone="warning" />}
			{remote && (
				<p className="px-1 text-sc-xs text-(--sc-text-muted)" data-resources-remote={remote.deviceId}>
					{t("resources.thisComputer", { host: remote.name ?? remote.deviceId })}
				</p>
			)}
			{pty ? (
				<>
					{columns}
					<ul>
						{sorted(usage.ptys, sort).map(row => (
							<ResourceRow
								key={row.id}
								attrs={{ "data-resource-pty": row.id }}
								name={row.title}
								detailBelow
								detail={[
									row.shell,
									row.pid,
									parseTerminalOwner(row.owner)?.tabId === SCRATCH_TERMINAL_TAB
										? t("quickTerminal.title")
										: row.attached
											? t("resources.attached")
											: t("resources.detached"),
									row.ownerLabel,
									row.cwd,
								]
									.filter(Boolean)
									.join(" · ")}
								title={row.cwd}
								bytes={row.bytes}
								cpuPercent={row.cpuPercent}
								actions={
									<>
										<IconButton
											size="sm"
											data-resource-go={row.owner}
											icon={<ArrowUpRight />}
											label={t("resources.goToTerminal")}
											onClick={() => went(goToTerminal(row.owner, row.id))}
										/>
										<IconButton
											size="sm"
											data-resource-close-pty={row.id}
											icon={<Square />}
											disabled={failed}
											label={t("resources.closePty")}
											onClick={() =>
												setPending({
													title: t("resources.closePty"),
													message: `${row.title} · ${row.pid}`,
													kept: t("resources.closePtyMessage"),
													confirm: t("resources.end.confirm"),
													action: { kind: "closePty", id: row.id, incarnation: row.incarnation },
												})
											}
										/>
									</>
								}
							/>
						))}
						{!usage.ptys.length && <li className="p-2 text-sc-xs">{t("resources.noPtys")}</li>}
					</ul>
				</>
			) : (
				<>
					<div className="flex items-baseline justify-between gap-2 text-sc-sm font-medium" data-resources-summary>
						<span>{t("resources.tab.memory")}</span>
						<span className="ml-auto tabular-nums" data-resources-cpu>
							{t("resources.cpuNow", { value: cpu === null ? "—" : `${Math.round(cpu)}%` })}
						</span>
						<span className="tabular-nums">
							{formatBytes(usage.totalBytes)} / {usage.systemBytes ? formatBytes(usage.systemBytes) : "—"}
						</span>
					</div>
					<div className="flex flex-wrap justify-between gap-1 text-sc-xs">
						{buckets.map(b => (
							<span key={b.id} className="inline-flex items-center gap-1" data-resources-part={b.id}>
								<i
									className="size-2 rounded-full border border-(--sc-border-subtle)"
									style={{ background: b.color }}
								/>
								{b.label} {formatBytes(b.bytes)}
							</span>
						))}
					</div>
					<div aria-hidden className="flex h-2 overflow-hidden rounded-full bg-(--sc-surface-2)">
						{buckets.map(b => (
							<div key={b.id} style={{ flexGrow: b.bytes, background: b.color }} />
						))}
					</div>
					<p className="text-sc-xs text-(--sc-text-muted)" data-resources-breakdown>
						{t("resources.ram.breakdown", {
							app: formatBytes(usage.app.bytes),
							agents: formatBytes(usage.agentBytes),
							terminals: formatBytes(usage.terminalBytes),
						})}
					</p>
					{columns}
					<ul className="flex flex-col">
						{sorted(
							[
								...usage.groups.map(g => ({ ...g, type: "repo" as const })),
								{ type: "app" as const, name: t("resources.memory.app"), ...usage.app },
								{ type: "closed" as const, name: t("resources.memory.closed"), ...usage.closed },
							],
							sort,
							g => (g.type === "repo" ? groupName(t, g) : g.name),
						).map(g =>
							g.type === "repo" ? (
								<ResourceRow
									key={g.bots ? "bots" : `repo:${g.key}`}
									attrs={{ "data-resource-group": g.bots ? "bots" : g.key }}
									name={groupName(t, g)}
									cpuPercent={g.cpuPercent}
									bytes={g.bytes}
									open={!open.has(`repo:${g.key}${g.bots}`)}
									onToggle={() => toggle(`repo:${g.key}${g.bots}`)}
								>
									{sorted(
										g.workspaces.map(index => usage.workspaces[index]),
										sort,
										w => workspaceName(t, w),
									).map(w => workspaceRow(w, g.key))}
								</ResourceRow>
							) : g.type === "app" ? (
								usage.app.processCount > 0 && (
									<ResourceRow
										key="app"
										cpuPercent={usage.app.cpuPercent ?? null}
										attrs={{ "data-resource-app": true }}
										bytes={usage.app.bytes}
										detail={counted(t, "resources.processes", usage.app.processCount)}
										name={t("resources.memory.app")}
										onToggle={() => toggle("app")}
										open={open.has("app")}
									>
										{processRows(t, usage.app.topProcesses, 1, sort)}
									</ResourceRow>
								)
							) : (
								usage.closed.processCount > 0 && (
									<ResourceRow
										actions={
											<IconButton
												data-resource-end-closed
												icon={<Square />}
												label={t("resources.end.closed")}
												onClick={() =>
													setPending({
														title: t("resources.end.closedTitle"),
														message: t("resources.end.closedMessage", {
															list: names(usage.closed.groups.flatMap(group => group.topProcesses)),
														}),
														kept: t("resources.end.closedKept"),
														confirm: t("resources.end.confirm"),
														action: { kind: "endAll" },
													})
												}
												size="sm"
											/>
										}
										key="closed"
										cpuPercent={usage.closed.cpuPercent ?? null}
										attrs={{ "data-resource-closed": true }}
										title={t("resources.memory.closedDetail")}
										bytes={usage.closed.bytes}
										detail={counted(t, "resources.processes", usage.closed.processCount)}
										name={t("resources.memory.closed")}
										onToggle={() => toggle("closed")}
										open={open.has("closed")}
									>
										{processRows(
											t,
											usage.closed.groups.flatMap(group => group.topProcesses),
											1,
											sort,
										)}
									</ResourceRow>
								)
							),
						)}
					</ul>
				</>
			)}
			<ConfirmDialog
				busy={busy}
				confirmLabel={pending?.confirm}
				message={
					pending ? (
						<span className="flex flex-col gap-1" data-resource-confirm>
							<span>{pending.message}</span>
							<span>{pending.kept}</span>
						</span>
					) : null
				}
				onCancel={busy ? null : () => setPending(null)}
				onConfirm={pending ? () => void run(pending.action) : undefined}
				open={pending !== null}
				title={pending?.title ?? ""}
			/>
			{!pty && usage.workspaces.length === 0 && (
				<p className="px-1 text-sc-xs text-(--sc-text-muted)">{t("board.resources.none")}</p>
			)}
		</div>
	);
}
