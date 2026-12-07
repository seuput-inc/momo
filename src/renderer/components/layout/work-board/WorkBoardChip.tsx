import { ChevronUp, Rocket } from "lucide-react";
import {
	type CSSProperties,
	type ReactNode,
	type RefObject,
	type TouchEvent,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useBackLayer } from "../../../hooks/use-back-layer";
import { useBackgroundJobs } from "../../../hooks/use-background-jobs";
import { useOpenedChildren } from "../../../hooks/use-opened-children";
import { useOverlayPresence } from "../../../hooks/use-overlay-presence";
import { useSessionQuestions } from "../../../hooks/use-question-inbox";
import { attentionClause } from "../../../lib/attention";
import { useT } from "../../../lib/i18n";
import { useModelWait } from "../../../lib/model-wait";
import { questionAttentionKind } from "../../../lib/question-inbox";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../../../stores/agent-review";
import { isAutopilotTab, isLiveAutopilot, useAutopilotStore } from "../../../stores/autopilot";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useSubagentsStore } from "../../../stores/subagents";
import { useTabAwaitsAccount, useTabsStore } from "../../../stores/tabs";
import { selectTodoCardVisible, useTodoStore } from "../../../stores/todo";
import { useWorkBoardStore } from "../../../stores/work-board";
import { useAutopilotStateText } from "../../autopilot/use-autopilot-state-text";
import { useTodoFreshness } from "../../chat/dock/TodoFreshness";
import { SummaryBoard, type ZoneOpen } from "./board-parts";
import { boardCounts, liveSubagents, todoBoard, workingSubagents } from "./work-board";

const PANEL_ID = "omp-work-strip-panel";
/** An upward drag at least this long on the strip or the grip collapses the panel. */
const SWIPE_UP_PX = 32;
/** Space kept between the panel's far edge and its pane's edge. */
const ROOM_MARGIN_PX = 8;
/** Room above the strip that still shows a few of the board's rows: the panel opens upward from this much. */
const MIN_UP_PX = 160;

interface StripRoom {
	/** The panel opens above the strip (clear of the composer) when its pane leaves room for a few rows there. */
	up: boolean;
	/** That side's room: `--strip-room` caps the panel's height below the stylesheet's 50dvh. */
	px: number;
}

/**
 * Where the panel opens and how tall it may be. A phone's strip sits under the header, so it opens downward over the
 * transcript; a desktop window's sits in the dock just above the composer, where opening downward covered the
 * composer and ran past the window (22 Oct 2026), so it opens upward while {@link MIN_UP_PX} fits there. A short
 * pane (a short window, a split stacked in two, a question card filling the dock) can leave less: then it opens
 * downward, over the dock and never past the composer's top. Measured again
 * when the pane resizes or anything beside the strip on the way up to it is added or resizes (a card appearing in the
 * dock moves the strip without resizing it).
 */
function useStripRoom(root: RefObject<HTMLDivElement | null>, open: boolean, shown: boolean): StripRoom | undefined {
	const [room, setRoom] = useState<StripRoom | undefined>(undefined);
	// biome-ignore lint/correctness/useExhaustiveDependencies: measured once the strip shows and again at each open.
	useLayoutEffect(() => {
		const strip = root.current;
		if (!strip) return;
		const pane = strip.closest(".omp-session-pane") ?? document.documentElement;
		const measure = (): void => {
			const box = strip.getBoundingClientRect();
			const bounds = pane.getBoundingClientRect();
			const above = box.top - bounds.top;
			// Downward it stops at the pane's composer, never over it (the composer sits below the strip in every shell).
			const composer = pane.querySelector(".omp-composer-box")?.getBoundingClientRect();
			const floor = composer && composer.top > box.bottom ? composer.top : bounds.bottom;
			const below = floor - box.bottom;
			const up = above - ROOM_MARGIN_PX >= MIN_UP_PX || above > below;
			const px = Math.max(0, Math.floor((up ? above : below) - ROOM_MARGIN_PX));
			setRoom(previous => (previous?.up === up && previous.px === px ? previous : { up, px }));
		};
		const resized = typeof ResizeObserver === "function" ? new ResizeObserver(measure) : null;
		const ancestors: Element[] = [];
		for (let node: Element = strip; node !== pane && node.parentElement; node = node.parentElement)
			ancestors.push(node.parentElement);
		// Every sibling on the way up, also one added later (a card landing in the dock moves the strip unresized).
		const watch = (): void => {
			resized?.disconnect();
			resized?.observe(pane);
			for (const ancestor of ancestors) for (const child of ancestor.children) resized?.observe(child);
		};
		const added =
			typeof MutationObserver === "function"
				? new MutationObserver(() => {
						watch();
						measure();
					})
				: null;
		for (const ancestor of ancestors) added?.observe(ancestor, { childList: true });
		watch();
		measure();
		return () => {
			resized?.disconnect();
			added?.disconnect();
		};
	}, [root, open, shown]);
	return room;
}

/** What the board's disclosure says while collapsed: the one line a screen reader hears, its pulse and a run's mark. */
export interface BoardStatus {
	/** Null while the board has nothing to say (no question, run, plan or running work). */
	label: string | null;
	/** The label as announced: a run's own words, or a plan with how fresh its list is. */
	spoken: string | null;
	state: "waiting" | "working" | "idle";
	/** An Autopilot run with no question waiting: its rocket stands for it. */
	run: boolean;
}

/**
 * The collapsed board in a word, for whatever opens it: the rail's chevron (`WorkBoardChip`) and a phone's one rail
 * line, whose sheet holds the board (WorkRail.tsx, #121). It also asks for the sessions this one opened, since the
 * board that would ask mounts only once opened.
 */
export function useBoardStatus(): BoardStatus {
	const t = useT();
	const turnActive = useTodoStore(state => state.turnActive);
	const modelWait = useModelWait();
	const phases = useTodoStore(state => state.phases);
	const planVisible = useTodoStore(selectTodoCardVisible);
	const plan = useMemo(() => (planVisible ? todoBoard(phases) : null), [phases, planVisible]);
	const freshness = useTodoFreshness();
	const subagents = useSubagentsStore(state => state.subagents);
	const agents = useMemo(() => liveSubagents(subagents), [subagents]);
	const jobs = useBackgroundJobs();
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const opened = useOpenedChildren(runtimeTabId ?? activeTabId);
	const awaitsAccount = useTabAwaitsAccount(runtimeTabId ?? activeTabId);
	// The board asks for the opened sessions when it mounts; the chevron mounts it only when expanded, so it asks
	// itself (a phone viewing a desktop's session knows the children only from this list).
	useEffect(() => {
		const tabId = runtimeTabId ?? activeTabId;
		ensureAgentReviewSubscription();
		if (tabId && !awaitsAccount) void useAgentReviewStore.getState().refresh(tabId);
	}, [runtimeTabId, activeTabId, awaitsAccount]);
	const hasOpened = opened.rows.length > 0;
	// The board's rows of those sessions are a lazy chunk: loaded before the panel opens, so a tap on Now's line shows
	// them with the zone instead of a frame after it.
	useEffect(() => {
		if (hasOpened) void import("./WorkBoardOpened").catch(() => {});
	}, [hasOpened]);
	const questions = useSessionQuestions(runtimeTabId ?? activeTabId);
	// A run's own words (cycle and area, a pause reason, a quota wait, its end): in an Autopilot tab the board is where
	// the run is reached.
	const runText = useAutopilotStateText();
	const ended = useAutopilotStore(state => isAutopilotTab(state) && state.status.state === "ended");
	const autopilotState = runText ?? (ended ? t("autopilot.state.ended") : null);
	const autopilotRunning = useAutopilotStore(state => isLiveAutopilot(state) && state.status.state === "running");
	const counts = boardCounts({
		asks: questions.map(questionAttentionKind),
		childrenWaiting: opened.counts.waiting,
		childrenRunning: opened.counts.running,
		agents: agents.length,
		agentsWorking: workingSubagents(agents).length,
		jobs: jobs.length,
		turnWorking: turnActive || autopilotRunning,
	});
	const running = counts.running + counts.childrenRunning;
	const baseLabel = counts.attention
		? attentionClause(counts.attention, t)
		: autopilotState
			? `${t("autopilot.name")} · ${autopilotState}`
			: plan
				? t("workBoard.planProgress", { done: plan.done, total: plan.total })
				: turnActive
					? // A request the model has not answered for a while is said as that wait, not "Working…".
						(modelWait ?? t("workBoard.step.working"))
					: running > 0
						? `${t("workBoard.running")} · ${running}`
						: null;
	const spoken =
		baseLabel === null
			? null
			: autopilotState && counts.needs === 0
				? `${t("autopilot.name")} · ${autopilotState}`
				: plan && freshness?.summary
					? `${baseLabel} · ${freshness.summary}`
					: baseLabel;
	return { label: baseLabel, spoken, state: counts.pulse, run: autopilotState !== null && counts.needs === 0 };
}

/**
 * The work board's disclosure, the work rail's last part (#48: the composer's first line while the side panel is
 * closed, `WorkRail`): a chevron alone, its status line read by screen readers (a live region, so the board's
 * announcements stay). A tap opens the board above the composer (below it only when the pane leaves no room there),
 * an inline panel over the transcript (no scrim, nothing dimmed, nothing pushed), on its summary (`SummaryBoard`:
 * Needs you listed, every other zone one line until a tap opens it). It collapses on a second tap, a swipe up on the
 * chevron or the panel's grip, the back gesture, a tap outside, or a tap on a row (which also acts). Nothing is
 * remembered: every mount starts collapsed. A bump of `reveal` (the pane's "show the run", WorkBoardHost) expands it.
 * With nothing to say (no question, run, plan or running work) it draws nothing.
 */
export function WorkBoardChip({ children, reveal = 0 }: { children: ReactNode; reveal?: number }) {
	const t = useT();
	const [open, setOpen] = useState(false);
	// The zones opened or closed in this open of the panel: a fresh open, also one while the last still leaves, starts
	// on the summary; a reveal ("show the run") opens the run's zone, also in a panel already open.
	const [zones, setZones] = useState<ZoneOpen>({});
	// The docked board's folds, read once per open: a zone with no summary line starts as they leave it.
	const [folded, setFolded] = useState(() => useWorkBoardStore.getState().collapsed);
	// The saved folds are read before the first open (the board mounts only inside the open panel).
	useEffect(() => {
		void useWorkBoardStore.getState().hydrate();
	}, []);
	const setZone = useCallback((id: keyof ZoneOpen, value: boolean) => {
		setZones(previous => ({ ...previous, [id]: value }));
	}, []);
	const expand = useCallback(
		(revealed = false) => {
			if (!open) {
				setZones(revealed ? { autopilot: true } : {});
				setFolded(useWorkBoardStore.getState().collapsed);
			} else if (revealed) setZone("autopilot", true);
			setOpen(true);
		},
		[open, setZone],
	);
	// A reveal handed in at mount (one taken by a host mounting after the panel closed) expands it too.
	const seenReveal = useRef(0);
	useEffect(() => {
		if (reveal === seenReveal.current) return;
		seenReveal.current = reveal;
		expand(true);
	}, [reveal, expand]);
	/** The panel stays mounted for its exit (`.omp-pop-out`, `instant`); never under reduced motion. */
	const panel = useOverlayPresence(open, "instant");
	const root = useRef<HTMLDivElement>(null);
	const swipe = useRef<number | null>(null);
	const close = useCallback(() => setOpen(false), []);
	useBackLayer(open, close);
	const { label, spoken, state, run } = useBoardStatus();
	// What the strip says is gone (the run ended and the board emptied): nothing to expand either.
	useEffect(() => {
		if (label === null && open) close();
	}, [label, open, close]);
	// A tap outside collapses it; the tap itself still reaches what it hit (a listener, not a backdrop).
	useEffect(() => {
		if (!open) return;
		const away = (event: Event) => {
			if (event.target instanceof Node && !root.current?.contains(event.target)) close();
		};
		document.addEventListener("pointerdown", away);
		return () => document.removeEventListener("pointerdown", away);
	}, [open, close]);
	// Measured while collapsed too (the chevron points the way the panel will open), and again at each open.
	const room = useStripRoom(root, open, label !== null);
	if (label === null) return null;
	const swipeStart = (event: TouchEvent<HTMLElement>) => {
		swipe.current = event.touches[0]?.clientY ?? null;
	};
	const swipeEnd = (event: TouchEvent<HTMLElement>) => {
		const from = swipe.current;
		swipe.current = null;
		const to = event.changedTouches[0]?.clientY;
		if (open && from !== null && to !== undefined && from - to >= SWIPE_UP_PX) close();
	};
	return (
		<div className="omp-work-strip" data-work-strip="" ref={root}>
			{/* controls-ok: the omp-work-chip class draws the whole control */}
			<button
				aria-controls={panel.mounted ? PANEL_ID : undefined}
				aria-expanded={open}
				aria-label={`${t("workBoard.label")} · ${spoken}`}
				className="omp-work-chip"
				data-open={open || undefined}
				data-opens={room?.up ? "up" : undefined}
				data-state={state}
				data-work-chip=""
				onClick={() => (open ? close() : expand())}
				onTouchEnd={swipeEnd}
				onTouchStart={swipeStart}
				type="button"
			>
				<span aria-live="polite" className="sr-only" role="status">
					{spoken}
				</span>
				{/* A run is its rocket (the user's call, 23 Oct 2026); its state is the status line's words. */}
				{run && <Rocket aria-hidden className="size-(--sc-icon-sm) shrink-0" data-work-chip-run />}
				<ChevronUp
					aria-hidden
					className="omp-disclosure-chevron omp-work-chip-chevron size-(--sc-icon-md) shrink-0 text-(--sc-text-muted)"
				/>
			</button>
			{panel.mounted && (
				<div
					aria-hidden={panel.closing || undefined}
					className={`omp-work-strip-panel ${panel.closing ? "omp-pop-out" : "omp-pop-in"}`}
					data-leaving={panel.closing || undefined}
					data-opens={room?.up ? "up" : undefined}
					data-work-strip-panel=""
					id={PANEL_ID}
					inert={panel.closing}
					style={room === undefined ? undefined : ({ "--strip-room": `${room.px}px` } as CSSProperties)}
					// A tap on a row acts (its own handler runs first) and collapses; the fold toggles and a row that
					// expands in place (`data-board-expands`, the memory row) keep the panel open.
					onClick={event => {
						const row =
							event.target instanceof Element ? event.target.closest("button.omp-work-board-row") : null;
						if (row && !row.hasAttribute("data-board-expands")) close();
					}}
				>
					<div className="omp-work-strip-body">
						<SummaryBoard folded={folded} onChange={setZone} open={zones}>
							{children}
						</SummaryBoard>
					</div>
					<div aria-hidden className="omp-work-strip-grip" onTouchEnd={swipeEnd} onTouchStart={swipeStart} />
				</div>
			)}
		</div>
	);
}
