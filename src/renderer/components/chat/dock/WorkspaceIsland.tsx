import { Activity, Bot, CalendarClock, GitBranch, SquareTerminal } from "lucide-react";
import { useRef } from "react";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useSchedulesOf } from "../../../hooks/use-schedules";
import { useShellMode } from "../../../hooks/use-shell-mode";
import { useTabPollKey } from "../../../hooks/use-tab-poll";
import { ATTENTION_LABEL_KEY } from "../../../lib/attention";
import { cx, formatClock, formatClockFull } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useSessionStore } from "../../../stores/session";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { revealSidebarSubagents } from "../../../stores/sidebar-subagents";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";
import { Badge, Button, StatusDot, Tooltip } from "../../common";
import { sessionRoutines } from "./session-routines";

/** Subagent statuses that are doing work; `idle`/`parked` agents wait for a follow-up. */
const WORKING_STATUSES: Record<string, true> = { started: true, running: true, pending: true };
const WAITING_STATUSES: Record<string, true> = { idle: true, parked: true };

const SEGMENT_ICON = "text-(--sc-text-muted)";

/**
 * One row above the composer collecting the session's work that outlives a
 * turn: subagents still working or waiting, the sessions its agent opened (with
 * how many wait on the person, in the title bar's word), background shells, the
 * routines that wake this session or answer into it (with the next start, a dot
 * while one runs), and background work no list names (main's `settling`, e.g. a
 * session on another backend whose run goes on after its turn).
 * The session's own question is its prompt card's to say, not this row's. While
 * a turn runs the work card shows the same lanes and the sessions its agent
 * waits on, so the row hides itself until the turn ends. It never shows beside the side panel, nor beside the composer's
 * work rail (WorkRail.tsx), which say the same.
 */
export function WorkspaceIsland() {
	const t = useT();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const workingNow = useSubagentsStore(state => {
		let count = 0;
		for (const agent of state.subagents.values()) if (WORKING_STATUSES[agent.status]) count++;
		return count;
	});
	const waitingNow = useSubagentsStore(state => {
		let count = 0;
		for (const agent of state.subagents.values()) if (WAITING_STATUSES[agent.status]) count++;
		return count;
	});
	const openJobs = useUiStore(state => state.openJobs);
	const shellsNow = useBackgroundJobs().length;
	const opened = useOpenedChildren(tabId);
	const openSettings = useUiStore(state => state.openSettings);
	const device = useTabsStore(state => state.tabs.find(tab => tab.id === tabId)?.device);
	const sessionFile = useSessionStore(state => state.sessionFile);
	const routinesNow = sessionRoutines(useSchedulesOf(device, !!sessionFile), sessionFile);
	// Stock's own word that work goes on behind the ended turn, the composer cue's source (ComposerLive.tsx).
	const pollTab = useTabPollKey();
	const settling = useTabsStore(state => state.tabs.some(tab => tab.id === pollTab && tab.settling === true));
	const listed = workingNow + waitingNow + shellsNow + opened.counts.running + opened.counts.waiting;
	// Only sessions at work or waiting: a finished one folds away like a finished subagent.
	const now = {
		working: workingNow,
		waiting: waitingNow,
		shells: shellsNow,
		running: opened.counts.running,
		needYou: opened.counts.waiting,
		unlisted: settling && listed === 0,
		routines: routinesNow,
	};
	// While a turn runs the live work card says all of it (its lanes, the sessions its agent waits on): no second row.
	const turnRuns = useSessionStore(state => state.isStreaming);
	// One fact, one place (#48): while the side panel shows, the session's work is there and nothing floats above the
	// composer; while it is closed the composer's work rail says it and its pane mark (`data-work-rail`) hides the row.
	const panelShown = useUiStore(state => state.panelVisible);
	const phone = useShellMode() === "phone";
	const panelHolds = panelShown && !phone;
	const shown = !panelHolds && !turnRuns && (listed > 0 || now.unlisted || routinesNow.count > 0);
	const { mounted, closing } = useOverlayPresence(shown, "fast");
	// The row fades out with the counts it last showed: its sources are already empty by then.
	const remembered = useRef(now);
	if (shown) remembered.current = now;
	if (!mounted) return null;
	const { working, waiting, shells, running, needYou, unlisted, routines } = remembered.current;
	const agents = working + waiting;
	const sessions = running + needYou;

	return (
		<section
			aria-hidden={closing || undefined}
			aria-label={t("dock.island.label")}
			className={cx(
				"flex min-w-0 flex-wrap items-center gap-1 rounded-(--sc-radius-full) border border-(--sc-line) bg-(--sc-surface-elevated) p-0.5",
				closing ? "omp-fade-out" : "omp-fade-in",
			)}
			data-workspace-island
			inert={closing}
		>
			{agents > 0 && (
				<Tooltip content={t("dock.island.agentsOpen")}>
					<Button
						className="min-w-0"
						data-island-segment="agents"
						icon={<Bot aria-hidden className={SEGMENT_ICON} />}
						onClick={() => tabId && revealSidebarSubagents(tabId)}
						size="sm"
						variant="ghost"
					>
						<span className="shrink-0 text-(--sc-text)">{t("dock.island.agents")}</span>
						{working > 0 && (
							<StatusDot
								className="shrink-0 tabular-nums"
								label={t("dock.island.working", { count: working })}
								pulse
								tone="info"
							/>
						)}
						{waiting > 0 && (
							<span className="shrink-0 font-normal tabular-nums text-(--sc-text-muted)">
								{t("dock.island.waiting", { count: waiting })}
							</span>
						)}
					</Button>
				</Tooltip>
			)}
			{sessions > 0 && (
				<Tooltip content={t("dock.island.sessionsOpen")}>
					<Button
						className="min-w-0"
						data-island-segment="sessions"
						icon={<GitBranch aria-hidden className={SEGMENT_ICON} />}
						onClick={() => tabId && revealSidebarSubagents(tabId)}
						size="sm"
						variant="ghost"
					>
						<span className="shrink-0 text-(--sc-text)">{t("dock.island.sessions")}</span>
						{running > 0 && (
							<StatusDot
								className="shrink-0 tabular-nums"
								label={t("dock.island.working", { count: running })}
								pulse
								tone="info"
							/>
						)}
						{needYou > 0 && (
							<Badge className="tabular-nums" data-island-sessions-need-you size="xs" variant="warning">
								{t(ATTENTION_LABEL_KEY.childWaiting)} {needYou}
							</Badge>
						)}
					</Button>
				</Tooltip>
			)}
			{shells > 0 && (
				<Tooltip content={t("dock.island.shellsOpen")}>
					<Button
						className="min-w-0"
						data-island-segment="shells"
						icon={<SquareTerminal aria-hidden className={SEGMENT_ICON} />}
						onClick={openJobs}
						size="sm"
						variant="ghost"
					>
						<span className="shrink-0 font-normal tabular-nums">
							{t("dock.island.shells", { count: shells })}
						</span>
					</Button>
				</Tooltip>
			)}
			{unlisted && (
				<Tooltip content={t("dock.island.shellsOpen")}>
					<Button
						className="min-w-0"
						data-island-segment="background"
						icon={<Activity aria-hidden className={SEGMENT_ICON} />}
						onClick={openJobs}
						size="sm"
						variant="ghost"
					>
						<StatusDot
							className="shrink-0"
							label={t("dock.island.background")}
							labelClassName="font-normal text-(--sc-text)"
							pulse
							tone="info"
						/>
					</Button>
				</Tooltip>
			)}
			{routines.count > 0 && (
				<Tooltip
					content={
						routines.next
							? `${t("dock.island.routinesOpen")} · ${formatClockFull(routines.next)}`
							: t("dock.island.routinesOpen")
					}
				>
					<Button
						className="min-w-0"
						data-island-segment="routines"
						icon={<CalendarClock aria-hidden className={SEGMENT_ICON} />}
						onClick={() => openSettings("schedules")}
						size="sm"
						variant="ghost"
					>
						<span className="shrink-0 text-(--sc-text)">
							{t("dock.island.routines", { count: routines.count })}
						</span>
						{routines.running ? (
							<StatusDot
								className="shrink-0"
								label={t("dock.island.routineRunning")}
								labelClassName="font-normal"
								pulse
								tone="info"
							/>
						) : routines.next ? (
							<span className="shrink-0 font-normal tabular-nums text-(--sc-text-muted)" data-island-next>
								{t("dock.island.routineNext", { time: formatClock(routines.next) })}
							</span>
						) : null}
					</Button>
				</Tooltip>
			)}
		</section>
	);
}
