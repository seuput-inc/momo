import { ChevronRight, Rocket, X, XCircle } from "lucide-react";
import { type DragEvent, type ReactNode, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { worktreeLabel } from "../../../shared/project-origin";
import {
	findSplitLeaf,
	leafKey,
	MAX_SPLIT_LEAVES,
	type PaneView,
	type SplitLeaf,
	type SplitNode,
	splitLeaves,
	splitTabIds,
} from "../../../shared/split-layout";
import { useSessionList } from "../../hooks/use-session-list";
import { maxSplitPanes } from "../../hooks/use-shell-mode";
import { useShownSplit, useSinglePane } from "../../hooks/use-shown-split";
import { useTabListRows } from "../../hooks/use-tab-list-rows";
import { useTabRun } from "../../hooks/use-tab-run";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { useProjectNames, useWorktreeKindLabels } from "../../lib/project-origin";
import { combinedTitle, type TitleParts } from "../../lib/session-title";
import { SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { useSidebarPrefs } from "../../stores/sidebar-prefs";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import {
	focusedPaneKey,
	paneViewLeaf,
	type SessionTab,
	type SplitPlacement,
	tabDisplayParts,
	useTabsStore,
} from "../../stores/tabs";
import { type PanelSubagent, useUiStore } from "../../stores/ui";
import { ChatStream } from "../chat/ChatStream";
import { WorkspaceDock } from "../chat/dock/WorkspaceDock";
import { IconButton, SessionTitle, Spinner } from "../common";
import { DeviceChip } from "../remote/DeviceChip";
import { RemoteTabBanner } from "../remote/RemoteTabBanner";
import { InputArea } from "./composer/InputArea";
import { useTabLive } from "./SessionLiveTitle";
import { SidecarBanner } from "./SidecarBanner";
import { DIVIDER_SIZE, setSessionRoom, splitGrid, useSessionRoom } from "./session-room";
import { useSplitDivider } from "./sidebar-chunk";
import {
	type PaneDrag,
	PaneMenuButton,
	PaneSlot,
	paneDragProps,
	paneTitleParts,
	useDiscardFollowUps,
	useFilesPaneWanted,
	usePaneViewsActive,
	useRetainedHosts,
	ViewPane,
} from "./split-panes";
import { WorkBoardHost } from "./work-board/WorkBoard";

/** `omp:subagent-drag` detail (SidebarSubagents rows); null when the drag ends. */
type SubagentDrag = PanelSubagent & { label: string };

function placementFromPointer(event: DragEvent<HTMLDivElement>): SplitPlacement {
	const bounds = event.currentTarget.getBoundingClientRect();
	const x = (event.clientX - bounds.left) / bounds.width;
	const y = (event.clientY - bounds.top) / bounds.height;
	return Math.min(x, 1 - x) < Math.min(y, 1 - y) ? (x < 0.5 ? "left" : "right") : y < 0.5 ? "top" : "bottom";
}

// Where the dropped session lands: the half the new pane will occupy, inset from the workspace edge so it reads as a
// floating panel, and the half the current view is pushed into. Each orientation has one box (the left and the top
// one) and the opposite placement is that box translated by its own size, so a move between zones glides on `translate`
// (a transform, on the motion tokens) and never lays out; the box itself changes only between orientations.
const HORIZONTAL: Record<SplitPlacement, boolean> = { left: true, right: true, top: false, bottom: false };
const GHOST_BOX = {
	horizontal: "var(--sc-space-2) calc(50% + var(--sc-space-1)) var(--sc-space-2) var(--sc-space-2)",
	vertical: "var(--sc-space-2) var(--sc-space-2) calc(50% + var(--sc-space-1)) var(--sc-space-2)",
} as const;
const PUSHED_BOX = { horizontal: "0 0 0 50%", vertical: "50% 0 0 0" } as const;
const GHOST_SHIFT: Record<SplitPlacement, string | undefined> = {
	left: undefined,
	right: "calc(100% + var(--sc-space-2)) 0",
	top: undefined,
	bottom: "0 calc(100% + var(--sc-space-2))",
};
const PUSHED_SHIFT: Record<SplitPlacement, string | undefined> = {
	left: undefined,
	right: "-100% 0",
	top: undefined,
	bottom: "0 -100%",
};

function SplitDropPreview({ placement, replace }: { placement: SplitPlacement; replace: boolean }) {
	const morph = "absolute transition-[translate] duration-(--sc-duration-fast) ease-(--sc-ease-standard)";
	const orientation = HORIZONTAL[placement] ? "horizontal" : "vertical";
	return (
		<div aria-hidden className="omp-fade-in pointer-events-none absolute inset-0 z-(--sc-z-drawer)">
			{!replace && (
				<div
					className={cx(morph, "bg-(--sc-surface-canvas) opacity-50")}
					key={`pushed:${orientation}`}
					style={{ inset: PUSHED_BOX[orientation], translate: PUSHED_SHIFT[placement] }}
				/>
			)}
			<div
				data-split-ghost={placement}
				className={cx(
					morph,
					"rounded-(--sc-radius-lg) border border-(--sc-accent-border) bg-(--sc-accent-soft) shadow-(--sc-shadow-md)",
				)}
				// A new box is a new element: only a move within one orientation glides, never a jump across the window.
				key={replace ? "replace" : `ghost:${orientation}`}
				style={{
					inset: replace ? "var(--sc-space-2)" : GHOST_BOX[orientation],
					translate: replace ? undefined : GHOST_SHIFT[placement],
				}}
			/>
		</div>
	);
}

/** A dragged subagent row over a pane: the ghost sits where the side panel will open. */
function SubagentDropPreview({ name }: { name: string }) {
	const t = useT();
	const side = useUiStore(state => state.panelSide);
	return (
		<div aria-hidden className="omp-fade-in pointer-events-none absolute inset-0 z-(--sc-z-drawer)">
			<div
				data-subagent-ghost={side}
				className="absolute flex items-center justify-center rounded-(--sc-radius-lg) border border-(--sc-accent-border) bg-(--sc-accent-soft) p-4 text-center text-sc-sm text-(--sc-text) shadow-(--sc-shadow-md)"
				style={{
					inset:
						side === "left"
							? "var(--sc-space-2) 60% var(--sc-space-2) var(--sc-space-2)"
							: "var(--sc-space-2) var(--sc-space-2) var(--sc-space-2) 60%",
				}}
			>
				{t("panel.subagent.drop", { name })}
			</div>
		</div>
	);
}

/** Gap between the cursor and the chip, and the chip's minimum distance from the window edge. */
const CHIP_OFFSET = 14;
const CHIP_MARGIN = 8;

/** The dragged session's title, following the cursor in place of the native drag image. */
function DragChip({ title }: { title: string }) {
	const ref = useRef<HTMLDivElement>(null);
	useEffect(() => {
		const follow = (event: globalThis.DragEvent) => {
			const chip = ref.current;
			if (!chip) return;
			// Near the right or bottom edge the chip flips to the cursor's other side instead of clipping.
			const fitsRight = event.clientX + CHIP_OFFSET + chip.offsetWidth + CHIP_MARGIN <= window.innerWidth;
			const fitsBelow = event.clientY + CHIP_OFFSET + chip.offsetHeight + CHIP_MARGIN <= window.innerHeight;
			const x = fitsRight ? event.clientX + CHIP_OFFSET : event.clientX - CHIP_OFFSET - chip.offsetWidth;
			const y = fitsBelow ? event.clientY + CHIP_OFFSET : event.clientY - CHIP_OFFSET - chip.offsetHeight;
			chip.style.transform = `translate3d(${Math.max(CHIP_MARGIN, x)}px, ${Math.max(CHIP_MARGIN, y)}px, 0)`;
			chip.style.opacity = "1";
		};
		// dragover is throttled; dragenter adds a position at every element crossing.
		window.addEventListener("dragenter", follow, true);
		window.addEventListener("dragover", follow, true);
		return () => {
			window.removeEventListener("dragenter", follow, true);
			window.removeEventListener("dragover", follow, true);
		};
	}, []);
	return createPortal(
		<div
			ref={ref}
			aria-hidden
			data-split-drag-chip
			className="pointer-events-none fixed top-0 left-0 z-(--sc-z-tooltip) max-w-60 truncate rounded-(--sc-radius-full) border border-(--sc-line) bg-(--sc-surface-popover) px-2.5 py-1 text-sc-xs font-medium text-(--sc-text) opacity-0 shadow-(--sc-shadow-md) transition-opacity duration-(--sc-duration-fast) ease-(--sc-ease-standard)"
		>
			{title}
		</div>,
		document.body,
	);
}

export function SplitPaneHeader({ tab, parts }: { tab: SessionTab; parts: TitleParts }) {
	const t = useT();
	const removePane = useTabsStore(state => state.removePane);
	const groupAliases = useSidebarPrefs(state => state.groupAliases);
	// A paired host's folders are not on this computer: git here cannot tell about them.
	const projectNameOf = useProjectNames(
		useMemo(
			() => (tab.kind === "chat" || !tab.cwd || tab.device !== undefined ? [] : [tab.cwd]),
			[tab.kind, tab.cwd, tab.device],
		),
	);
	const kindLabels = useWorktreeKindLabels();
	const shown = tab.kind === "chat" || !tab.cwd ? null : projectNameOf(tab.cwd);
	// What the session does, as its summary and its sidebar row say (`sessionRun`). The header's own title wears the
	// working cue: its turn or a compaction, or (fainter) its subagents, background work and opened sessions still
	// working behind an idle turn; a still warning colour while it waits on the person. A session coming up, restarting
	// or held by another omp keeps the spinner; a failed or exited one the failure mark.
	const { summary, run } = useTabRun(tab);
	const busy = run.down && !run.failed && summary?.status !== "exited";
	const failed = run.failed || summary?.status === "exited";
	const live = useTabLive(tab.id, summary, run);
	return (
		<header
			className="relative flex h-9 shrink-0 items-center gap-2 border-b border-(--sc-line) pr-1 pl-3 text-sc-sm"
			data-pane-running={(run.running && !run.settling) || undefined}
			{...paneDragProps(tab.id, combinedTitle(parts))}
		>
			{busy ? (
				<span aria-hidden className="inline-flex">
					<Spinner size="sm" />
				</span>
			) : failed ? (
				<XCircle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-danger)" />
			) : null}
			<span className="flex min-w-0 flex-1 items-center gap-1">
				<span
					title={shown?.tooltip ?? tab.cwd}
					className="omp-titlebar-project min-w-0 max-w-48 shrink-[4] truncate text-(--sc-text-muted)"
				>
					{shown ? (groupAliases[tab.cwd] ?? shown.worktree?.project ?? shown.name) : t("sidebar.chats")}
				</span>
				{shown?.worktree && (
					<>
						<ChevronRight
							aria-hidden
							className="omp-titlebar-crumb-sep size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)"
						/>
						<span
							className="flex min-w-0 max-w-40 shrink-[3] items-center text-(--sc-text-muted)"
							data-pane-worktree=""
							title={shown.tooltip}
						>
							{/* An Autopilot run is its rocket alone, as in the title bar; the word is for screen readers. */}
							{shown.worktree.worktree?.kind === "autopilot" ? (
								<>
									<Rocket aria-hidden className="size-(--sc-icon-sm) shrink-0" />
									<span className="sr-only">{worktreeLabel(shown.worktree, kindLabels)}</span>
								</>
							) : (
								<span className="truncate">{worktreeLabel(shown.worktree, kindLabels)}</span>
							)}
						</span>
					</>
				)}
				<ChevronRight
					aria-hidden
					className="omp-titlebar-crumb-sep size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)"
				/>
				<SessionTitle live={live} parts={parts} titleClassName="font-medium text-(--sc-text)" />
			</span>
			{tab.device !== undefined && <DeviceChip deviceId={tab.device} />}
			<PaneMenuButton leaf={{ tabId: tab.id }} />
			<IconButton icon={<X />} label={t("split.removePane")} onClick={() => void removePane(tab.id)} size="sm" />
		</header>
	);
}

function SessionPane({ tabId, split, parts }: { tabId: string; split: boolean; parts: TitleParts }) {
	const t = useT();
	const runtime = ensureTabRuntime(tabId);
	const tab = useTabsStore(state => state.tabs.find(entry => entry.id === tabId));
	const active = useTabsStore(state => focusedPaneKey(state) === tabId);
	if (!tab) return null;

	return (
		<SessionRuntimeProvider runtime={runtime}>
			<section
				aria-label={t("split.paneLabel", { title: combinedTitle(parts) })}
				data-tab-id={tabId}
				data-pane-key={tabId}
				data-active={active ? "true" : "false"}
				onPointerDownCapture={() => {
					if (!active) void useTabsStore.getState().focusPane(tabId);
				}}
				className={cx(
					"omp-session-pane relative flex min-h-0 min-w-0 flex-col overflow-hidden",
					active && split && "omp-session-pane--active",
				)}
			>
				{split && <SplitPaneHeader parts={parts} tab={tab} />}
				{tab.device !== undefined && <RemoteTabBanner deviceId={tab.device} />}
				<SidecarBanner />
				<div className="relative flex min-h-0 flex-1 flex-col">
					<ChatStream />
					<WorkBoardHost />
					<div data-composer-placeholder className="omp-composer-region relative shrink-0 bg-transparent pt-2">
						<div className="omp-composer-shell relative w-full">
							<WorkspaceDock />
						</div>
					</div>
				</div>
				<InputArea />
			</section>
		</SessionRuntimeProvider>
	);
}

export function SplitBranch({
	node,
	path,
	renderPane,
	width,
}: {
	node: SplitNode;
	path: ("first" | "second")[];
	renderPane: (leaf: SplitLeaf) => ReactNode;
	/** The width it is drawn at: the sessions' measured room for the whole split (unmeasured: any ratio fits). */
	width: number;
}) {
	const root = useRef<HTMLDivElement>(null);
	const Divider = useSplitDivider();
	if ("tabId" in node) return renderPane(node);
	// Each side's width by the tracks `splitGrid` draws: side by side, the width less the divider at the ratio;
	// stacked, the whole width.
	const side = (share: number) => (node.axis === "columns" ? (width - DIVIDER_SIZE) * share : width);
	return (
		<div ref={root} className="grid min-h-0 min-w-0" style={splitGrid(node.axis, node.ratio)}>
			<SplitBranch node={node.first} path={[...path, "first"]} renderPane={renderPane} width={side(node.ratio)} />
			{/* A split is shown only once the divider is here (`useSinglePane`); the bar only holds the track. */}
			{Divider ? <Divider grid={root} node={node} path={path} width={width} /> : <div />}
			<SplitBranch
				node={node.second}
				path={[...path, "second"]}
				renderPane={renderPane}
				width={side(1 - node.ratio)}
			/>
		</div>
	);
}

interface KeptComposer {
	tabId: string;
	/** The composer's selection, where the focus was in it; else the focus was elsewhere in the workspace. */
	selection: { start: number; end: number; direction: "forward" | "backward" | "none" } | null;
}

/**
 * Switching between the split and one pane lays the panes out anew, and what held the focus in the workspace is drawn
 * again or gone (a divider, when the split folds). The composer the person was typing in gets its focus and selection
 * back (its draft is kept by its store); a focus elsewhere in the workspace goes to its pane's composer, the shown
 * tab's for a divider. Read while the old element still holds it (the render that switches), given back once committed.
 */
export function useComposerKeptAcross(single: boolean, activeTabId?: string | null): void {
	const last = useRef(single);
	const kept = useRef<KeptComposer | null>(null);
	if (last.current !== single) {
		last.current = single;
		const focused = typeof document === "undefined" ? null : document.activeElement;
		const inWorkspace = focused instanceof HTMLElement && focused.closest(".omp-split-workspace") !== null;
		const tabId = inWorkspace
			? (focused.closest<HTMLElement>(".omp-session-pane[data-tab-id]")?.dataset.tabId ?? activeTabId)
			: undefined;
		kept.current = tabId
			? {
					tabId,
					selection:
						focused instanceof HTMLTextAreaElement && focused.matches("textarea[data-composer-input]")
							? {
									start: focused.selectionStart,
									end: focused.selectionEnd,
									direction: focused.selectionDirection ?? "none",
								}
							: null,
				}
			: null;
	}
	// biome-ignore lint/correctness/useExhaustiveDependencies: runs after each switch's commit, the moment the new field exists.
	useLayoutEffect(() => {
		const keep = kept.current;
		kept.current = null;
		if (!keep) return;
		const field = document.querySelector<HTMLTextAreaElement>(
			`.omp-session-pane[data-tab-id="${CSS.escape(keep.tabId)}"] textarea[data-composer-input]`,
		);
		if (!field) return;
		// What held the focus is still there (a field the switch did not redraw): leave it.
		const holder = document.activeElement;
		if (!keep.selection && holder && holder !== document.body && holder.isConnected) return;
		if (document.activeElement !== field) field.focus({ preventScroll: true });
		if (keep.selection) field.setSelectionRange(keep.selection.start, keep.selection.end, keep.selection.direction);
	}, [single]);
}

/** The workspace's width is the sessions' room between the sides: whether a split's panes each get 320 px. */
function measureSessionRoom(element: HTMLDivElement | null): (() => void) | undefined {
	if (!element || typeof ResizeObserver === "undefined") return;
	const observer = new ResizeObserver(() => setSessionRoom(element.getBoundingClientRect().width));
	observer.observe(element);
	return () => observer.disconnect();
}

export function SplitWorkspace() {
	const t = useT();
	const { sessions } = useSessionList("global");
	const listedRowOf = useTabListRows();
	const tabs = useTabsStore(state => state.tabs);
	const activeTabId = useTabsStore(state => state.activeTabId);
	const split = useTabsStore(state => state.split);
	const rememberedSplits = useTabsStore(state => state.rememberedSplits);
	const focusKey = useTabsStore(focusedPaneKey);
	// What the window shows of it (the focused tab alone in a drawer shell): the sidebar marks the same panes selected.
	const shownSplit = useShownSplit();
	// One pane and the switcher: a drawer shell, or a window too narrow for every pane's 320 px (side-widths.ts).
	const single = useSinglePane();
	// A split holds a tab's views wherever the list docks; a phone or a portrait tablet shows its chats only, as before.
	const paneViews = usePaneViewsActive();
	const room = useSessionRoom();
	useComposerKeptAcross(single, activeTabId);
	const splitTab = useTabsStore(state => state.splitTab);
	const switchTab = useTabsStore(state => state.switchTab);
	const [dragTabId, setDragTabId] = useState<string | null>(null);
	// A sidebar subagent row in flight: dropping it on any pane opens it in the side panel.
	const [dragSubagent, setDragSubagent] = useState<SubagentDrag | null>(null);
	// A pane's header in flight: dropped on another pane's edge, the pane moves there.
	const [dragPane, setDragPane] = useState<PaneDrag | null>(null);
	// Null until the drag is over the workspace: the ghost shows only where a drop would land.
	const [dropTarget, setDropTarget] = useState<{ key: string; placement: SplitPlacement } | null>(null);
	const sessionsById = useMemo(() => new Map(sessions.map(session => [session.id, session])), [sessions]);
	const sessionsByPath = useMemo(() => new Map(sessions.map(session => [session.path, session])), [sessions]);
	const labelFor = (tabId: string) => {
		const tab = tabs.find(entry => entry.id === tabId);
		if (!tab) return null;
		// The index lists this device's sessions; a remote tab's path may coincide with one of them.
		const indexedSession =
			tab.device !== undefined
				? undefined
				: ((tab.sessionPath ? sessionsByPath.get(tab.sessionPath) : undefined) ??
					(tab.sessionId ? sessionsById.get(tab.sessionId) : undefined));
		return tabDisplayParts(tab, tabs, indexedSession, t("sidebar.untitled"), listedRowOf);
	};
	// The Files editor is retained while any split of the window holds it (its draft lives in its pane, on screen or
	// not); the side panel points to it meanwhile (PanelContainer).
	const filesLeaf = paneViews ? paneViewLeaf({ split, rememberedSplits }, "files") : undefined;
	const filesOffScreen = filesLeaf !== undefined && !(split && findSplitLeaf(split, leafKey(filesLeaf)));
	useEffect(() => {
		useUiStore.setState({ filesPaneTabId: filesLeaf?.tabId ?? null, filesPaneOffScreen: filesOffScreen });
	}, [filesLeaf?.tabId, filesOffScreen]);
	useEffect(() => () => useUiStore.setState({ filesPaneTabId: null, filesPaneOffScreen: false }), []);
	useDiscardFollowUps();
	useFilesPaneWanted(single);

	useEffect(() => {
		const onTabDrag = (event: Event) => {
			setDragTabId((event as CustomEvent<{ tabId: string | null }>).detail.tabId);
			setDropTarget(null);
		};
		const onSubagentDrag = (event: Event) => {
			setDragSubagent((event as CustomEvent<SubagentDrag | null>).detail);
			setDropTarget(null);
		};
		const onPaneDrag = (event: Event) => {
			setDragPane((event as CustomEvent<PaneDrag | null>).detail);
			setDropTarget(null);
		};
		window.addEventListener("omp:tab-drag", onTabDrag);
		window.addEventListener("omp:subagent-drag", onSubagentDrag);
		window.addEventListener("omp:pane-drag", onPaneDrag);
		return () => {
			window.removeEventListener("omp:tab-drag", onTabDrag);
			window.removeEventListener("omp:subagent-drag", onSubagentDrag);
			window.removeEventListener("omp:pane-drag", onPaneDrag);
		};
	}, []);

	// One pane at a time (a narrow window, a phone): the pane in focus, which a phone reads as its tab's chat.
	const focusedLeaf = paneViews && split && focusKey ? findSplitLeaf(split, focusKey) : undefined;
	const drawn: SplitNode | null = shownSplit ?? focusedLeaf ?? (activeTabId ? { tabId: activeTabId } : null);
	const drawnLeaves = drawn ? splitLeaves(drawn).filter(leaf => paneViews || !leaf.view) : [];
	const retained = filesLeaf && !drawnLeaves.some(leaf => leafKey(leaf) === leafKey(filesLeaf)) ? [filesLeaf] : [];
	const mounted = [...drawnLeaves, ...retained];
	const hostFor = useRetainedHosts(mounted.map(leafKey));
	if (!activeTabId || !drawn) return null;
	const visible = split ? splitTabIds(split) : [activeTabId];
	const paneCount = split ? splitLeaves(split).length : 1;
	const isSplit = split !== null && !single;
	// A finger cannot drag a session onto a pane, and a window with no room for another pane makes none: no split is
	// made on a phone, a portrait tablet or a window showing one pane.
	const canDrop = !single && dragTabId !== null && !visible.includes(dragTabId);
	const replaces = paneCount >= Math.min(maxSplitPanes(), MAX_SPLIT_LEAVES);
	const content = (leaf: SplitLeaf) => {
		const parts = labelFor(leaf.tabId);
		if (parts === null) return null;
		if (!leaf.view) return <SessionPane parts={parts} split={isSplit} tabId={leaf.tabId} />;
		return (
			<ViewPane
				focused={focusKey === leafKey(leaf)}
				leaf={leaf as SplitLeaf & { view: PaneView }}
				parts={parts}
				shown={drawnLeaves.some(drawnLeaf => leafKey(drawnLeaf) === leafKey(leaf))}
				split={isSplit}
			/>
		);
	};
	// Every grid around a pane has definite tracks: the pane is a size container
	// (`omp-workspace`), and an auto track laid it out at an indefinite height to
	// size itself first. Its height queries then matched a short pane and unmatched
	// again in the same layout, so every work card in the transcript was restyled
	// twice per frame.
	const renderPane = (leaf: SplitLeaf) => {
		const key = leafKey(leaf);
		// A drag in flight covers the pane with its drop zone: the pane's content lives in a retained host, whose
		// events reach the workspace and not this slot.
		const movable = dragPane !== null && dragPane.key !== key && isSplit;
		const dropping = canDrop || dragSubagent !== null || movable;
		const zone = dropTarget?.key === key ? dropTarget : null;
		return (
			<div
				key={key}
				data-split={isSplit ? "pane" : undefined}
				data-pane-slot={key}
				className="relative grid min-h-0 min-w-0 grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)]"
				onDragOver={event => {
					if (!dropping) return;
					event.preventDefault();
					event.stopPropagation();
					event.dataTransfer.dropEffect = "move";
					setDropTarget({ key, placement: placementFromPointer(event) });
				}}
				onDragLeave={event => {
					const bounds = event.currentTarget.getBoundingClientRect();
					if (
						event.clientX <= bounds.left ||
						event.clientX >= bounds.right ||
						event.clientY <= bounds.top ||
						event.clientY >= bounds.bottom
					)
						setDropTarget(current => (current?.key === key ? null : current));
				}}
				onDrop={event => {
					if (dragSubagent) {
						event.preventDefault();
						event.stopPropagation();
						useUiStore.getState().openSubagentPanel({ tabId: dragSubagent.tabId, agentId: dragSubagent.agentId });
						setDragSubagent(null);
						setDropTarget(null);
						return;
					}
					if (movable && dragPane) {
						event.preventDefault();
						event.stopPropagation();
						void useTabsStore.getState().movePane(dragPane.key, key, placementFromPointer(event));
						setDragPane(null);
						setDropTarget(null);
						return;
					}
					if (!canDrop || !dragTabId) return;
					event.preventDefault();
					event.stopPropagation();
					void splitTab(dragTabId, placementFromPointer(event), key);
					setDragTabId(null);
					setDropTarget(null);
				}}
			>
				<PaneSlot host={hostFor(key)}>
					{dropping && <div aria-hidden className="absolute inset-0 z-(--sc-z-drawer)" data-pane-drop-zone="" />}
					{dragSubagent && zone && <SubagentDropPreview name={dragSubagent.label} />}
					{(canDrop || movable) && zone && (
						<SplitDropPreview placement={zone.placement} replace={canDrop && replaces} />
					)}
				</PaneSlot>
			</div>
		);
	};
	const dragParts = dragTabId ? labelFor(dragTabId) : null;
	const dragLabel = dragSubagent
		? dragSubagent.label
		: dragPane
			? dragPane.label
			: dragParts
				? combinedTitle(dragParts)
				: null;
	const workspace = (
		<div
			className="omp-split-workspace relative grid min-h-0 min-w-0 flex-1 grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)]"
			ref={measureSessionRoom}
		>
			<SplitBranch node={drawn} path={[]} renderPane={renderPane} width={room} />
			{/* After the tree: each slot has placed its host before the content's own layout effects measure it. */}
			{mounted.map(leaf => createPortal(content(leaf), hostFor(leafKey(leaf)), leafKey(leaf)))}
			{dragLabel !== null && <DragChip title={dragLabel} />}
		</div>
	);
	// One pane at a time, whatever split view the window holds: a switcher names the others.
	if (!single || !split) return workspace;
	const switcherLeaves = splitLeaves(split).filter(leaf => paneViews || !leaf.view);
	const panes = paneViews ? switcherLeaves.map(leafKey) : splitTabIds(split);
	const paneLabel = (key: string) => {
		const leaf = findSplitLeaf(split, key) ?? { tabId: key };
		const parts = labelFor(leaf.tabId);
		return parts && paneTitleParts(t, leaf, parts);
	};
	return (
		<div className="flex min-h-0 min-w-0 flex-1 flex-col">
			<PaneSwitcher
				activeTabId={paneViews ? focusKey : activeTabId}
				ids={panes}
				labelFor={paneLabel}
				onPick={id => void (paneViews ? useTabsStore.getState().focusPane(id) : switchTab(id))}
			/>
			{workspace}
		</div>
	);
}

/** The panes of a split shown one at a time: one button per pane, the one on screen the group's current item. */
export function PaneSwitcher({
	ids,
	activeTabId,
	labelFor,
	onPick,
}: {
	ids: readonly string[];
	activeTabId: string | null;
	labelFor: (id: string) => TitleParts | null;
	onPick: (id: string) => void;
}) {
	const t = useT();
	return (
		<div aria-label={t("split.switcher")} className="omp-pane-switcher" role="group">
			{ids.map(id => (
				// Each pane is named by SessionTitle (name and muted automatic title), where the kit Tabs' label is a string.
				// controls-ok: .omp-pane-switcher draws the button whole around a SessionTitle
				<button aria-current={id === activeTabId || undefined} key={id} onClick={() => onPick(id)} type="button">
					<SessionTitle noTooltip parts={labelFor(id) ?? { title: "" }} />
				</button>
			))}
		</div>
	);
}
