/**
 * The Resources popover's Memory tab (after Orca's resource usage popover, stablyai/orca
 * `components/status-bar/resources/popover/*` at d75eb51c, MIT; re-implemented): one row per connected computer
 * (this one and each paired host: Momo's CPU, the machine's memory, what Momo holds), then what the picked computer's
 * work holds now, grouped by repository, workspace, bot and session. Both tabs refresh while visible. This computer's
 * rows use the host's supervised actions for sleep, session cleanup and closing a PTY; a paired host's are read only.
 */

import { ArrowUpRight, Moon, Square } from "lucide-react";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import type {
	HostView,
	MachineResources,
	ResourceProcess,
	ResourceSession,
	ResourcesAction,
	ResourcesActionResult,
	ResourceUsage,
	ResourceWorkspace,
} from "../../../shared/ipc-types";
import { machineCpuShare, machineResources, momoCpu } from "../../../shared/machine-resources";
import { pathBaseName } from "../../../shared/project-origin";
import { parseTerminalOwner, SCRATCH_TERMINAL_TAB } from "../../../shared/terminal-types";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { errorDetail } from "../../lib/error-detail";
import { basename, cx, formatBytes } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { pollWhileVisible } from "../../lib/visible-poll";
import { useFocusedHost, usePairedHosts, useRemoteStore } from "../../stores/remote";
import { useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { BackendMark } from "../agent-backends/BackendMark";
import { Button, ConfirmDialog, IconButton, InlineNotice, StatusDot } from "../common";
import { useConfirming } from "./confirming";
import { ResourceRow } from "./ResourceRow";

/** How often the popover reads the computer whose list it shows (Orca's `POLL_MS`), this one or a paired host. */
export const MEMORY_READ_EVERY_MS = 2_000;
/**
 * How often a computer whose list does not show is read while the popover shows: only its row's figures change, and
 * a paired host's reading crosses the link. A closed popover reads nothing.
 */
export const HOST_READ_EVERY_MS = 5_000;

export { momoCpu };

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
 * terminals), what everything else in use holds, and what is not in use. Each from the core's reading of the machine
 * now; none when the OS reading failed. In use is never less than Momo's own (the core keeps it so; an older host may
 * not): Momo's footprints may count compressed pages at full size, which the machine's in use does not.
 */
export function memoryParts(
	usage: Pick<ResourceUsage, "totalBytes" | "systemBytes" | "availableBytes">,
): { momo: number; other: number; free: number } | null {
	const total = usage.systemBytes ?? 0;
	if (total <= 0) return null;
	const momo = Math.min(Math.max(usage.totalBytes, 0), total);
	const free = Math.min(Math.max(usage.availableBytes ?? 0, 0), total - momo);
	return { momo, other: total - free - momo, free };
}

const FIGURE = "shrink-0 text-right font-mono text-sc-xs tabular-nums";
/** Momo's column: room for the widest figure `formatBytes` writes (`999.9 MB`). */
const MOMO_COLUMN = "w-16";
const GIB = 1024 ** 3;
/** Memory in use of the machine's, in one unit: `10.6/16 GB`. */
export function inUseOf(used: number, total: number): string {
	if (total < GIB) return `${formatBytes(used)} / ${formatBytes(total)}`;
	return `${(used / GIB).toFixed(1)}/${Math.round(total / GIB)} GB`;
}
const percent = (value: number | null | undefined) =>
	value === null || value === undefined ? "—" : value > 0 && value < 1 ? "<1%" : `${Math.round(value)}%`;

/**
 * One computer's row: its link, name, Momo's CPU, the machine's memory in use of its total and what Momo holds, over
 * a hairline bar of the three parts. `resources` null: no reading (yet, or an older host); `offline`: only its name.
 */
function MachineRow({
	id,
	name,
	note,
	resources,
	offline,
	selected,
	onSelect,
}: {
	id: string;
	name: string;
	note?: string;
	resources: MachineResources | null;
	offline?: boolean;
	selected: boolean;
	onSelect?: () => void;
}) {
	const t = useT();
	const parts = resources
		? memoryParts({
				totalBytes: resources.momoBytes,
				systemBytes: resources.systemBytes,
				availableBytes: resources.availableBytes,
			})
		: null;
	const system = resources?.systemBytes ?? 0;
	const cpu = resources ? machineCpuShare(resources) : null;
	return (
		<li data-resources-machine={id} data-state={offline ? "offline" : resources ? "read" : "unread"}>
			<Button
				aria-pressed={onSelect ? selected : undefined}
				className={cx("relative h-auto w-full flex-col items-stretch! gap-1 rounded-none px-2 py-1.5 font-normal")}
				disabled={offline || !onSelect}
				onClick={onSelect}
				size="sm"
				title={
					parts
						? `Momo ${formatBytes(parts.momo)} · ${t("resources.ram.other")} ${formatBytes(parts.other)} · ${t("resources.ram.free")} ${formatBytes(parts.free)}`
						: undefined
				}
				variant="ghost"
			>
				{selected && onSelect && (
					<span aria-hidden className="absolute inset-y-1 left-0 w-0.5 bg-(--sc-accent)" data-resources-picked />
				)}
				<span className="flex items-center gap-2">
					<StatusDot decorative ring={offline} tone={offline ? "neutral" : "success"} />
					<span
						title={name}
						className={cx(
							"min-w-0 flex-1 truncate text-left text-sc-sm",
							offline
								? "text-(--sc-text-muted)"
								: selected
									? "font-medium text-(--sc-text)"
									: "text-(--sc-text)",
						)}
					>
						{name}
						{note && <span className="ml-1.5 text-sc-xs font-normal text-(--sc-text-muted)">{note}</span>}
					</span>
					{offline ? (
						<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{t("resources.offline")}</span>
					) : (
						<>
							<span
								className={cx(FIGURE, "w-9 text-(--sc-text-secondary)")}
								data-resources-cpu
								title={
									resources?.cpuCores && resources.cpuPercent !== null
										? t("resources.cpu.cores", {
												percent: Math.round(resources.cpuPercent),
												cores: resources.cpuCores,
											})
										: undefined
								}
							>
								{percent(cpu)}
							</span>
							<span className={cx(FIGURE, "w-[5.75rem] text-(--sc-text-secondary)")} data-resources-ram>
								{parts ? inUseOf(system - parts.free, system) : "—"}
							</span>
							<span className={cx(FIGURE, MOMO_COLUMN, "text-(--sc-text)")} data-resources-momo>
								{resources ? formatBytes(parts ? parts.momo : resources.momoBytes) : "—"}
							</span>
						</>
					)}
				</span>
				{parts && (
					<span aria-hidden className="flex h-0.5 overflow-hidden bg-(--sc-line)">
						<span className="bg-(--sc-accent)" style={{ flexGrow: parts.momo }} />
						<span
							className="bg-[color-mix(in_srgb,var(--sc-text-muted)_55%,transparent)]"
							style={{ flexGrow: parts.other }}
						/>
						<span style={{ flexGrow: parts.free }} />
					</span>
				)}
			</Button>
		</li>
	);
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

/** Shows a paired computer's session here: its open tab, else a new one on it. */
async function goToHostSession(session: ResourceSession, device: string): Promise<Jump> {
	const opened = await useTabsStore.getState().openTab({
		sessionPath: session.sessionPath,
		...(session.cwd ? { cwd: session.cwd } : {}),
		device,
	});
	return opened ? "shown" : "superseded";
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
	const botFolderName = useBotFolderName();
	const hosts = usePairedHosts();
	const ownName = useRemoteStore(store => store.state?.host?.name);
	const focused = useFocusedHost();
	// The computer whose list shows: null = this one. It opens on the focused tab's computer.
	const [picked, setPicked] = useState<string | null>(() => (focused?.online ? focused.deviceId : null));
	const [remote, setRemote] = useState<Readonly<Record<string, MachineResources | null>>>({});
	const online = hosts
		.filter(host => host.state === "online")
		.map(host => host.deviceId)
		.join("\n");
	const device = picked !== null && online.split("\n").includes(picked) ? picked : null;
	// A paired host's rows act there: only a terminal's jump is its own window's.
	const here = device === null;
	useEffect(() => {
		if (online === "") return;
		let alive = true;
		const reading = new Set<string>();
		// While a host's list shows, the ticks come every MEMORY_READ_EVERY_MS: the other hosts' rows are read on every
		// `slower`-th one, near their own pace.
		const slower = device === null ? 1 : Math.max(1, Math.floor(HOST_READ_EVERY_MS / MEMORY_READ_EVERY_MS));
		let tick = 0;
		const update = () => {
			const others = tick++ % slower === 0;
			for (const id of online.split("\n")) {
				if (reading.has(id) || (id !== device && !others)) continue;
				reading.add(id);
				const settle = (next: MachineResources | null) => {
					reading.delete(id);
					if (alive) setRemote(current => ({ ...current, [id]: next }));
				};
				window.omp.sessions
					.use({ machine: true, device: id, detail: id === device })
					.then(settle, () => settle(null));
			}
		};
		update();
		const stop = pollWhileVisible(update, device === null ? HOST_READ_EVERY_MS : MEMORY_READ_EVERY_MS);
		return () => {
			alive = false;
			stop();
		};
	}, [online, device]);
	const went = (jump: Promise<Jump>) => {
		jump.then(
			result => {
				if (result === "shown") onNavigate?.();
				else if (result === "elsewhere") toast({ variant: "warning", message: t("resources.tabElsewhere") });
			},
			() => toast({ variant: "warning", message: t("resources.tabElsewhere") }),
		);
	};
	const [own, setUsage] = useState<ResourceUsage | null>(initial ?? null);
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
		// While a paired host's list shows, this computer's read feeds only its row.
		const stop = pollWhileVisible(update, here ? MEMORY_READ_EVERY_MS : HOST_READ_EVERY_MS);
		return () => {
			alive = false;
			stop();
		};
	}, [refresh, revision, here]);
	const [pending, ask] = useState<(Pending & { device: string | null }) | null>(null);
	// The confirm keeps the computer it was asked for: one that drops off meanwhile never turns it into this one's.
	const setPending = (next: Pending | null) => ask(next && { ...next, device });
	const [busy, setBusy] = useState(false);
	useConfirming(pending !== null);
	const run = async ({ action, device: on }: Pending & { device: string | null }) => {
		setBusy(true);
		const result = await window.omp.sessions
			.act(action, ...(on === null ? [] : [on]))
			.catch((error: unknown) => ({ kind: "failed" as const, message: errorDetail(error) }));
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

	const usage = here ? own : (remote[device]?.usage ?? null);
	const machines = (
		<ul className="flex flex-col border-b border-(--sc-line)" data-resources-machines>
			<li
				aria-hidden
				className="flex items-center gap-2 border-b border-(--sc-line) px-2 pb-1 text-sc-xs text-(--sc-text-muted)"
			>
				<span className="flex-1">{t("resources.computer")}</span>
				<span className="w-9 text-right">CPU</span>
				<span className="w-[5.75rem] text-right">{t("resources.tab.memory")}</span>
				<span className={cx(MOMO_COLUMN, "text-right")}>Momo</span>
			</li>
			<MachineRow
				id="local"
				name={ownName || t("resources.thisDevice")}
				note={ownName && hosts.length > 0 ? t("resources.thisDevice") : undefined}
				onSelect={hosts.length > 0 ? () => setPicked(null) : undefined}
				resources={own ? machineResources(own, false) : null}
				selected={here}
			/>
			{hosts.map((host: HostView) => (
				<MachineRow
					id={host.deviceId}
					key={host.deviceId}
					name={host.name || host.deviceId}
					offline={host.state !== "online"}
					onSelect={() => setPicked(host.deviceId)}
					resources={host.state === "online" ? (remote[host.deviceId] ?? null) : null}
					selected={device === host.deviceId}
				/>
			))}
		</ul>
	);
	if (!usage)
		return (
			<div
				className="flex flex-col gap-2"
				data-resources-memory={!pty || undefined}
				data-resources-pty={pty || undefined}
			>
				{machines}
				{here && failed && <InlineNotice title={t("resources.memory.unreadable")} tone="warning" />}
			</div>
		);
	// Loose terminals can use the folder name for both rows. Keep names supplied by the host.
	const folderLabel = (path: string, name: string) => {
		if (!path || (name && name !== path && name !== pathBaseName(path))) return name;
		return botFolderName(path, device ?? undefined) ?? name;
	};
	// The shell may have started in a different folder from the tab that owns it.
	const terminals = usage.ptys.map(row => ({
		...row,
		title: folderLabel(row.cwd, row.title),
		ownerLabel: row.ownerLabel && folderLabel(row.workspace || row.cwd, row.ownerLabel),
		cwdLabel: folderLabel(row.cwd, row.cwd),
	}));
	const workspaceForDisplay = (index: number) => {
		const workspace = usage.workspaces[index];
		const { repo, repoName } = workspace;
		return {
			...workspace,
			name: folderLabel(workspace.path, workspace.name),
			repoName: repo && repoName ? folderLabel(repo, repoName) : repoName,
		};
	};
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
				{sorted([...workspace.sessions, ...(workspace.terminals ?? []).map(i => terminals[i])], sort, row =>
					"incarnation" in row ? row.title : sessionName(row),
				).map(row => {
					if ("incarnation" in row)
						return (
							<ResourceRow
								actions={
									here && (
										<IconButton
											icon={<ArrowUpRight />}
											label={t("resources.goToTerminal")}
											onClick={() => went(goToTerminal(row.owner, row.id))}
											size="sm"
										/>
									)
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
					const jump = (here ? session.tabId : session.sessionPath) ? (
						<IconButton
							data-resource-go={session.tabId ?? session.sessionPath}
							icon={<ArrowUpRight />}
							label={t("resources.goToTab")}
							onClick={() => went(here ? goToTab(session.tabId!) : goToHostSession(session, device))}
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
									) : session.tabId && session.quiet ? (
										<IconButton
											data-resource-give-back={session.tabId}
											size="sm"
											icon={<Moon />}
											label={t("board.resources.giveBack")}
											onClick={async () => {
												try {
													const outcome = await window.omp.sessions.giveBack(
														session.tabId!,
														...(device === null ? [] : [device]),
													);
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
	const columns = (
		<div className="flex items-center gap-2 border-b border-(--sc-line) pr-1 text-sc-xs text-(--sc-text-muted)">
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
			{machines}
			{here && failed && <InlineNotice title={t("resources.memory.unreadable")} tone="warning" />}
			{pty ? (
				<>
					{columns}
					<ul>
						{sorted(terminals, sort).map(row => (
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
									row.ownerLabel !== row.cwdLabel && row.ownerLabel,
									row.cwdLabel,
								]
									.filter(Boolean)
									.join(" · ")}
								title={row.cwdLabel}
								bytes={row.bytes}
								cpuPercent={row.cpuPercent}
								actions={
									<>
										{here && (
											<IconButton
												size="sm"
												data-resource-go={row.owner}
												icon={<ArrowUpRight />}
												label={t("resources.goToTerminal")}
												onClick={() => went(goToTerminal(row.owner, row.id))}
											/>
										)}
										<IconButton
											size="sm"
											data-resource-close-pty={row.id}
											icon={<Square />}
											disabled={here && failed}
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
					</ul>
				</>
			) : (
				<>
					<p className="px-2 font-mono text-sc-xs tabular-nums text-(--sc-text-muted)" data-resources-breakdown>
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
								...usage.groups.map(g => ({ ...g, type: "repo" as const, name: folderLabel(g.key, g.name) })),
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
									{sorted(g.workspaces.map(workspaceForDisplay), sort, w => workspaceName(t, w)).map(w =>
										workspaceRow(w, g.key),
									)}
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
				consequence={
					pending ? (
						<span className="flex flex-col gap-1" data-resource-confirm>
							<span>{pending.message}</span>
							<span>{pending.kept}</span>
						</span>
					) : null
				}
				onCancel={busy ? null : () => setPending(null)}
				onConfirm={pending ? () => void run(pending) : undefined}
				open={pending !== null}
				title={pending?.title ?? ""}
			/>
		</div>
	);
}
