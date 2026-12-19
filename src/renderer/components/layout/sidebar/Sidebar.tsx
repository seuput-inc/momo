import { closestCenter, DndContext, type DragEndEvent, PointerSensor, useSensor, useSensors } from "@dnd-kit/core";
import { SortableContext, verticalListSortingStrategy } from "@dnd-kit/sortable";
import {
	AlertTriangle,
	Archive,
	ArchiveRestore,
	type Bot,
	CircleHelp,
	Command,
	Folder,
	FolderOpen,
	FolderPlus,
	GitFork,
	Monitor,
	MoreHorizontal,
	PanelLeftClose,
	Pin,
	Plus,
	RefreshCw,
	Settings,
	Trash2,
} from "lucide-react";
import {
	Fragment,
	lazy,
	type KeyboardEvent as ReactKeyboardEvent,
	type MouseEvent as ReactMouseEvent,
	type ReactNode,
	type PointerEvent as ReactPointerEvent,
	Suspense,
	useCallback,
	useEffect,
	useLayoutEffect,
	useMemo,
	useRef,
	useState,
} from "react";
import { useShallow } from "zustand/react/shallow";
import { localClosedOpeners, reviewUnmerged } from "../../../../shared/agent-control";
import { SIDEBAR_WIDTH } from "../../../../shared/boot-shell-geometry";
import { botRowOwners, replacementChat } from "../../../../shared/bot-row-owners";
import { type Bot as BotRecord, itemsNeedingYou } from "../../../../shared/bots";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import { type HostView, type SessionInfo, THIS_COMPUTER_PATH_TAB } from "../../../../shared/ipc-types";
import {
	canDeleteSessionRow,
	isNativeSessionId,
	isNonFileSessionKey,
	nativeDeleteTargetOf,
} from "../../../../shared/native-session";
import { worktreeKindOf, worktreeLabel } from "../../../../shared/project-origin";
import { sessionPathOptionsForPlatform } from "../../../../shared/session-path-match";
import { hostedSummaries, type SessionSummary, unsavedSessionKey } from "../../../../shared/session-summary";
import type { FooterPin } from "../../../../shared/sidebar-prefs";
import { isLocalWindowsProject, profileScopedSessions, tabInForeignProject } from "../../../../shared/sidebar-projects";
import {
	CHATS_ORDER_KEY,
	familyRows,
	filterSidebarRows,
	holdRows,
	indexRowTabs,
	isChatSession,
	type RowGroup,
	type RowSession,
	type RowTab,
	rowsWaiting,
	type SidebarFacts,
	sameSessionPath,
} from "../../../../shared/sidebar-rows";
import { splitTabIds } from "../../../../shared/split-layout";
import { useHostSessionLists } from "../../../hooks/use-host-session-lists";
import { useSessionList } from "../../../hooks/use-session-list";
import { requestSessionSwitch, useSwitchingTabs } from "../../../hooks/use-session-switch";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { useTabListRows } from "../../../hooks/use-tab-list-rows";
import { ATTENTION_LABEL_KEY, type AttentionKind, isAsk } from "../../../lib/attention";
import { useBotsAvailable } from "../../../lib/bots-source";
import { activeComposerInput } from "../../../lib/composer-focus";
import { saveDiagnosticBundle } from "../../../lib/diagnostic-bundle";
import { hideNativeDragImage } from "../../../lib/drag-image";
import { copyText, cx, formatClock } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { isImeKeyEvent } from "../../../lib/ime";
import { actionKbd, onEscape } from "../../../lib/keymap";
import { useMinuteTick } from "../../../lib/now-tick";
import { reorderProjects, withLocalProjectOrder } from "../../../lib/project-order";
import { useProjectNames } from "../../../lib/project-origin";
import { sessionForkOrigin } from "../../../lib/session-fork";
import { laneState } from "../../../lib/session-lane";
import type { RunFacts } from "../../../lib/session-run";
import {
	combinedTitle,
	sessionDisplayLabel,
	sessionDisplayParts,
	sessionDisplayTitle,
	sessionHasContent,
	sessionTitleParts,
	type TitleParts,
} from "../../../lib/session-title";
import { deviceGroupKey, isRememberedSession, LOCAL_DEVICE } from "../../../lib/sidebar-memory";
import { clampSidebarWidth, readSidebarWidth, writeSidebarWidth } from "../../../lib/sidebar-width";
import { snapshotNs, snapshots } from "../../../lib/snapshot-cache";
import { askTabAccount, useTabAccounts } from "../../../lib/tab-accounts";
import { performTabClose } from "../../../lib/tab-close";
import { useTabRpc } from "../../../lib/tab-rpc";
import { isTabFailed, tabSignalPresentation } from "../../../lib/tab-signal";
import { chromePlatform } from "../../../lib/window-chrome";
import { pickWorkspaceDirectory } from "../../../lib/workspace-dirs";
import { ensureAgentReviewSubscription, useAgentReviewStore } from "../../../stores/agent-review";
import {
	botOfFolder,
	botOfSession,
	currentBotChat,
	editingBotChat,
	ensureBots,
	listedBotItems,
	useBotsStore,
} from "../../../stores/bots";
import { useBotsView } from "../../../stores/bots-view";
import { type BranchRow, branchPrOf, branchPrTone, useBranchPrs, watchBranchPrs } from "../../../stores/branch-prs";
import { ensureClosedChildren, useClosedChildrenStore } from "../../../stores/closed-children";
import { useComposerStore } from "../../../stores/composer";
import { LOCAL_SUMMARIES, summariesOf, useHostedSessionsStore, useSummaryMap } from "../../../stores/hosted-sessions";
import { useMessagesStore } from "../../../stores/messages";
import { useQueueStore } from "../../../stores/queue";
import { sessionPathOptionsForDevice, usePairedHosts, useRemoteStore } from "../../../stores/remote";
import { type SessionStore, useSessionStore } from "../../../stores/session";
import { useAllSessionLinks } from "../../../stores/session-links";
import { sessionListFeed } from "../../../stores/session-list";
import { sessionPortsWords, useSessionPortsPoll, useSessionPortsStore } from "../../../stores/session-ports";
import { sessionRuntimeStore } from "../../../stores/session-runtime-context";
import { requestSessionTargets, useSessionTargetsOn } from "../../../stores/session-targets";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { RAIL_PIN_LABEL_KEYS, useSidebarPrefs } from "../../../stores/sidebar-prefs";
import { useProjectList, useSidebarProjects } from "../../../stores/sidebar-projects";
import { openProjectDialog, useSidebarRequest } from "../../../stores/sidebar-request";
import { toggleSidebarSubagents, useSidebarSubagentsStore } from "../../../stores/sidebar-subagents";
import { type SessionTab, tabAutoTitle, useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import { type PanelTab, useUiStore } from "../../../stores/ui";
import { webRuntime } from "../../../web/runtime";
import { BotAvatar } from "../../bots/BotAvatar";
import { BotHomeIcon, BotHomeRow } from "../../bots/BotHomeRow";
import { isOwnedLocalBotTab, openBotChat, openBotDialog } from "../../bots/bot-launch";
import { botPageKey } from "../../bots/bot-page";
import {
	type BotChatFacts,
	type BotTreeFacts,
	botChatsDrawn,
	botFacts,
	botMatches,
	botTree,
	botTreeFacts,
	botWorkRuns,
	sidebarBotProjection,
	sidebarListedBots,
} from "../../bots/bot-view";
import {
	anchorFromEvent,
	anchorFromMenuKey,
	Badge,
	BrandMark,
	Button,
	Collapse,
	ConfirmDialog,
	ContextMenu,
	type ContextMenuAnchor,
	type ContextMenuItem,
	EmptyState,
	ErrorDetail,
	IconButton,
	Input,
	Kbd,
	ListRow,
	MenuButton,
	SearchField,
	SkeletonRows,
	SwipeActions,
	TimeAgo,
} from "../../common";
import { StarterGuide } from "../../onboarding/StarterGuide";
import { ForkParent } from "../ForkParent";
import { workingAgentCount } from "../live-work";
import { SessionLiveTitle, sessionLive } from "../SessionLiveTitle";
import { useChosenWidths, useSideFit } from "../use-side-widths";

// The docked panel's column and a split's divider travel with the list (sidebar-chunk.ts): never on a phone's first screen.
export { DockedPanel } from "../DockedPanel";
export { SplitDivider } from "../SplitDivider";
// Customize sidebar's sheet, hosted by AppShell beside the list or drawer, so it outlives a switch between them.
export { SidebarCustomizeHost } from "./sidebar-customize";

import { openedChildCounts, openedChildRows } from "../work-board/opened-children";
import { childFoldSignal, type FoldSignal, foldSummary, sessionFoldSignal } from "./fold-summary";
import {
	looseChildHeld,
	ownerSummary,
	remoteOpenedTab,
	rowActivity,
	rowWorking,
	summaryRowState,
} from "./host-row-state";
import { NewTaskRows } from "./NewTaskRows";
import { ProjectDeleteDialog } from "./ProjectDeleteDialog";
import { ProjectGlyph } from "./ProjectGlyph";
import { deleteProject, isStoredRow } from "./project-delete";
import { projectMenuItems } from "./project-menu";
import { RAIL_PIN_ICONS } from "./rail-pin-icons";
import { logSelection, useRowSelection } from "./row-selection";
import { SessionStatusLane } from "./SessionStatusLane";
import { type SidebarBotEntry, SidebarBots } from "./SidebarBots";
import { SidebarChats } from "./SidebarChats";
import { SidebarDeviceSections } from "./SidebarDeviceSections";
import { SidebarDeviceSection, SidebarLocalHeader } from "./SidebarDevices";
import { SidebarFoldButton } from "./SidebarFoldButton";
import { SidebarFolderMissingMark } from "./SidebarFolderMissingMark";
import { SidebarFoldSummary } from "./SidebarFoldSummary";
import { SidebarNav } from "./SidebarNav";

// The rail beside the list is part of the list's chunk (sidebar-chunk.ts): never on a phone's first screen.
import { SidebarRail } from "./SidebarRail";

export { SidebarRail };

import { useListFocusHandoff } from "./list-focus-handoff";
import { SidebarOptions } from "./SidebarOptions";
import { PinMenu, type PinMenuState, pinMenuHandlers } from "./SidebarPinsSheet";
import { isProjectSectionFold, projectSectionFold, SidebarProjectSection } from "./SidebarProjectSection";
import { projectRenameRef, SidebarRenameField } from "./SidebarRenameField";
import { SessionLinksDialog, sessionLinksWords } from "./SidebarSessionLinks";
import { SidebarGroupRows } from "./SidebarSleeping";
import { type FamilyOpened, SidebarLooseChildren, SidebarSubagents, SidebarSubagentsToggle } from "./SidebarSubagents";
import { SidebarUpdateCard } from "./SidebarUpdateCard";
import { SidebarUsage, useOfferedFooterPins } from "./SidebarUsage";
import { SortableProject } from "./SortableProject";
import { pickedMenuItems, sessionMenuItems, sessionSwipeItems } from "./session-menu";
import { canMoveWithin, type SessionList, useSessionReorder } from "./session-reorder";
import {
	branchPrWords,
	headWords,
	resolveRowTarget,
	SessionRowArtwork,
	SessionRowEnd,
	SessionRowLine,
	targetFromOrigin,
} from "./session-row-target";
import { openSidebarCustomize } from "./sidebar-customize";
import { CHILD_TOKEN, hasFamilyChip, isShownOpened, openedChildStatus, reviewKey } from "./sidebar-family";
import { useCustomizeSidebarItem, useHelpItems } from "./sidebar-help";
import { SidebarHoldContext, useHeld, usePointingAt } from "./sidebar-hold";
import { type DrawerScope, SESSION_LIST_ID } from "./sidebar-rail";
import { useSidebarReviews } from "./sidebar-review";
import { anchorBelow, canRenameBotChat, SessionRowMenuButton, useBotChatMenu } from "./use-bot-chat-menu";
import { useSidebarListMotion } from "./use-sidebar-list-motion";

/**
 * A sidebar row: an indexed session, or one synthesized from an open tab the
 * global index has not listed yet (a brand-new or still-empty session). The
 * sidebar is the only session navigator, so every open tab keeps a row.
 * Live-only rows (`liveTabId` set) have no transcript file yet: nothing to
 * rename, pin, or delete.
 */
type SidebarSession = RowSession;

function sessionRowKey(session: SessionInfo) {
	return session.device ? `device-session:${session.device}:${session.path}` : `session:${session.path}`;
}

/** Let Collapse mount the chat rows. A folded bot only needs its summary. */
function LocalBotChats({
	bot,
	editingPath,
	chats,
	workers,
	renderRow,
}: {
	bot: BotRecord;
	editingPath?: string;
	chats: readonly SidebarSession[];
	workers?: ReadonlyMap<string, readonly SidebarSession[]>;
	renderRow: (session: SidebarSession, nested: boolean, variant?: BotRecord) => ReactNode;
}) {
	return chats.map(session => (
		<Fragment key={sameSessionPath(editingPath, session.path) ? "bot-rename:" : (session.sessionRef ?? session.path)}>
			{renderRow(session, true, bot)}
			{workers?.has(session.path) && (
				<div className="pl-3" data-bot-worker-rows={session.path}>
					{workers.get(session.path)?.map(worker => renderRow(worker, true))}
				</div>
			)}
		</Fragment>
	));
}

interface WorkspaceGroup extends RowGroup {
	name: string;
	/** The full path: the group header's tooltip. */
	tooltip: string;
}

/** The palette's Clone repository… (it pulls in the GitHub center's dialog, so not on the first screen). */
const SidebarCloneDialog = lazy(() => import("./SidebarCloneDialog"));
/** A project header's Move to group, Rename group and Appearance dialogs, on first use. */
const ProjectDialog = lazy(() => import("./ProjectDialogs"));
/** A paired host's bot's chats under its row (the host's session list), once a row of one unfolds. */
const RemoteBotChats = lazy(() =>
	import("../../bots/RemoteBotChats").then(module => ({ default: module.RemoteBotChats })),
);

/** A delete the row or context menu queued, awaiting the confirmation dialog. */
type PendingDelete =
	| { kind: "session"; session: SidebarSession }
	| { kind: "group"; group: WorkspaceGroup }
	| { kind: "archived"; sessions: SidebarSession[] }
	| { kind: "picked"; sessions: SidebarSession[] };

const NO_PICKS: ReadonlySet<string> = new Set();

/** Floor for the docked column: the sidebar never folds on its own, so this is what a narrow window keeps. */

/**
 * The focused tab is still the untouched landing surface: no transcript, no
 * draft, nothing queued or running. Opening a session or a project there
 * replaces it instead of leaving an empty tab behind.
 */
function activeTabUntouched(): boolean {
	const tabs = useTabsStore.getState();
	// A pane of a split is never re-rooted by opening a session or project: that opens it alone.
	if (tabs.split) return false;
	const tab = tabs.tabs.find(entry => entry.id === tabs.activeTabId);
	// A remote tab runs on its host: it can never be re-rooted to this device's sessions or folders.
	if (!tab || tab.device !== undefined || tab.worktree || tab.status === "running" || tab.compacting) return false;
	// A pick still loading has not reached the stores below: the tab is not empty, whatever they read yet.
	if (useSwitchingTabs.getState().includes(tab.id)) return false;
	// Main names a saved session there (a switch it answered, a restored tab): its transcript may still be loading, and
	// a pick that ends the switch before the replacement's stores fill would otherwise re-root it.
	if (tab.sessionPath && tab.unstarted !== true) return false;
	const session = useSessionStore.getState();
	const composer = useComposerStore.getState();
	const queue = useQueueStore.getState();
	return (
		!session.isStreaming &&
		!session.isCompacting &&
		session.messageCount === 0 &&
		useMessagesStore.getState().messages.length === 0 &&
		queue.steering.length === 0 &&
		queue.followUp.length === 0 &&
		composer.draft.trim().length === 0 &&
		composer.pictureSlots.length === 0
	);
}

function focusComposer(): void {
	requestAnimationFrame(() => activeComposerInput()?.focus());
}

/** This computer's lists leave out no session another section nests: each is a row of its own project too. */
const NO_SESSIONS: ReadonlySet<string> = new Set();

/** A pinned side panel view: back to the session (a page hides the panel) with that view open. */
function showPanelView(tab: PanelTab): void {
	const ui = useUiStore.getState();
	if (ui.destination !== "session") ui.closeDestination();
	ui.setPanelTab(tab);
}

/** Footer shortcuts the user pins from Customize sidebar (usage renders as bars, the rest as rows). */
const RAIL_PIN_ROWS: Record<Exclude<FooterPin, "usage">, { icon: typeof Bot; open: () => void }> = {
	terminal: { icon: RAIL_PIN_ICONS.terminal, open: () => showPanelView("terminal") },
	diff: { icon: RAIL_PIN_ICONS.diff, open: () => showPanelView("diff") },
	preview: { icon: RAIL_PIN_ICONS.preview, open: () => showPanelView("preview") },
	files: { icon: RAIL_PIN_ICONS.files, open: () => showPanelView("files") },
	jobs: { icon: RAIL_PIN_ICONS.jobs, open: () => useUiStore.getState().openJobs() },
};

/**
 * Footer: the pinned shortcuts. Where the rail docks beside the list, Settings and Help are the rail's foot (Orca's
 * account button).
 */
function SidebarFooter({ rail }: { rail: boolean }) {
	const t = useT();
	const destination = useUiStore(s => s.destination);
	const keymapOverrides = useUiStore(s => s.keymapOverrides);
	const [pinMenu, setPinMenu] = useState<PinMenuState | null>(null);
	const helpItems = [...useHelpItems(), useCustomizeSidebarItem()];
	const railPins = useSidebarPrefs(s => s.railPins);
	const offeredPins = useOfferedFooterPins();
	const pins = offeredPins.filter(pin => railPins.includes(pin));
	const settingsHere = destination === "settings";
	if (rail && pins.length === 0) return null;
	return (
		<nav
			aria-label={t("sidebar.destinations")}
			className="flex shrink-0 flex-col gap-px border-t border-(--sc-line) p-2"
			data-sidebar-destinations={rail ? undefined : ""}
			data-sidebar-footer
		>
			{pins.map(pin => {
				if (pin === "usage") return <SidebarUsage key={pin} {...pinMenuHandlers(pin, setPinMenu)} />;
				const { icon: Icon, open: openPin } = RAIL_PIN_ROWS[pin];
				return (
					<Button
						{...pinMenuHandlers(pin, setPinMenu)}
						className="omp-sidebar-destination w-full min-w-0 justify-start gap-2.5 px-2.5 text-(--sc-text-secondary)"
						data-rail-pin={pin}
						icon={<Icon />}
						key={pin}
						onClick={openPin}
						variant="ghost"
					>
						<span className="min-w-0 flex-1 truncate text-left">{t(RAIL_PIN_LABEL_KEYS[pin])}</span>
					</Button>
				);
			})}
			{/* Help closes the Settings row: one footer, no orphaned icon underneath. */}
			{!rail && (
				<div className="flex min-w-0 items-center gap-1">
					<div className="flex min-w-0 flex-1">
						<Button
							aria-current={settingsHere ? "page" : undefined}
							className={cx(
								"omp-sidebar-destination w-full min-w-0 justify-start gap-2.5 px-2.5",
								settingsHere ? "bg-(--sc-selected) text-(--sc-text)" : "text-(--sc-text-secondary)",
							)}
							data-destination="settings"
							icon={<Settings />}
							onClick={() => useUiStore.getState().openSettings()}
							variant="ghost"
						>
							<span className="min-w-0 flex-1 truncate text-left">{t("destination.settings")}</span>
							<Kbd className="omp-sidebar-kbd" shortcut={actionKbd("settings", keymapOverrides)} />
						</Button>
					</div>
					<MenuButton
						align="end"
						className="text-(--sc-text-secondary)"
						icon={<CircleHelp />}
						items={helpItems}
						label={t("help.menu")}
						variant="ghost"
					/>
				</div>
			)}
			{pinMenu && <PinMenu menu={pinMenu} onClose={() => setPinMenu(null)} onCustomize={openSidebarCustomize} />}
		</nav>
	);
}

/**
 * Focus a roving item and bring its whole row into view. focus() alone reveals
 * only the row's title button, while the focus ring (the button's ::after) spans
 * the row, so a row reached at the list's edge stayed cut off under it.
 */
function focusRovingItem(item: HTMLElement) {
	item.focus({ preventScroll: true });
	(item.closest(".omp-sidebar-session-row") ?? item).scrollIntoView?.({ block: "nearest" });
}

/**
 * Sessions-first sidebar and the app's only session navigator: the left side's second level, beside the rail
 * (SidebarRail.tsx) where it docks: one search, sessions grouped by project and then the Chats section (oldest first, a
 * new session at the bottom; status as icon + text; every open tab keeps a row), and a footer with the pinned shortcuts.
 * An open drawer includes the rail and lets a device or bot narrow the list.
 */
export function Sidebar({
	desktopChrome = false,
	rail = false,
	drawer = false,
}: {
	desktopChrome?: boolean;
	rail?: boolean;
	drawer?: boolean;
} = {}) {
	const tabRpc = useTabRpc();
	const t = useT();
	// The focus across a switch between this list and the drawer's (list-focus-handoff.ts).
	const listRoot = useRef<HTMLElement>(null);
	useListFocusHandoff(listRoot);
	const keymapOverrides = useUiStore(state => state.keymapOverrides);
	// Hiding the Bots nav row from this device's sidebar hides the Bots section too (Settings › Bots shows it again):
	// then a bot's chats list under its folder as any project's.
	const botsAvailable = useBotsAvailable();
	const botsNavHidden = useSidebarFolds(state => state.navHidden.bots === true);
	const botsShown = botsAvailable && !botsNavHidden;
	const botsState = useBotsStore(state => state.state);
	const bots = botsState.bots;
	const hidePausedBots = useBotsView(state => state.hidePaused);
	const openBots = useBotsView(state => state.open);
	const botsFolded = useBotsView(state => state.folded);
	useEffect(() => {
		if (botsShown) ensureBots();
	}, [botsShown]);
	// Each shown row's branch PR (stores/branch-prs.ts): this render collects the rows, the effect after it paces reads.
	const branchPrs = useBranchPrs(state => state.prs);
	// Links a person or an agent attached to this computer's sessions: said in each row's tooltip.
	const sessionLinks = useAllSessionLinks();
	const shownBranches: BranchRow[] = [];
	const selectedBranches: BranchRow[] = [];
	useEffect(() => watchBranchPrs("local", shownBranches, selectedBranches));
	useEffect(() => () => watchBranchPrs("local", [], []), []);
	// This computer's no-project workspace decides whether a session's row is a chat (`isChatSession`): its last answer
	// paints the first frame, as a paired host's does (host-workspace.ts). Without it such a session was missing
	// from the first frame's list and its row and selection came one frame later (300 ms on a slow machine).
	const [defaultWorkspace, setDefaultWorkspace] = useState<string | null>(
		() => snapshots().read<string>("panel", snapshotNs(), "workspace")?.value ?? null,
	);
	const [drawerScope, setDrawerScope] = useState<DrawerScope | null>(null);
	const [filter, setFilter] = useState("");
	const switchPendingTo = useSessionStore(s => s.switchPending?.toId ?? null);
	// Resizable docked column; the width persists like every other chrome pref. What is drawn is that width fitted beside
	// the side panel and the sessions (side-widths.ts); the panel reads the choice from `useChosenWidths`.
	const [sidebarWidth, setSidebarWidth] = useState(readSidebarWidth);
	const sidebarWidthRef = useRef(sidebarWidth);
	useLayoutEffect(() => useChosenWidths.setState({ list: sidebarWidth }), [sidebarWidth]);
	const sideFit = useSideFit({ list: sidebarWidth });
	const listShown = sideFit.list ?? sidebarWidth;
	const listMaxRef = useRef(sideFit.listMax);
	listMaxRef.current = sideFit.listMax;
	useLayoutEffect(() => {
		if (desktopChrome) document.documentElement.style.setProperty("--boot-sidebar-w", `${sidebarWidth}px`);
	}, [desktopChrome, sidebarWidth]);
	useEffect(() => {
		void window.omp.prefs
			.get("sidebarWidth")
			.then(value => {
				if (typeof value !== "number" || !Number.isFinite(value)) return;
				const clamped = clampSidebarWidth(value);
				sidebarWidthRef.current = clamped;
				setSidebarWidth(clamped);
				writeSidebarWidth(clamped);
			})
			.catch(() => {});
	}, []);
	const sidebarDragging = useRef(false);
	const startSidebarDrag = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
		sidebarDragging.current = true;
		e.currentTarget.setPointerCapture(e.pointerId);
	}, []);
	const onSidebarDrag = useCallback((e: ReactPointerEvent<HTMLDivElement>) => {
		if (!sidebarDragging.current) return;
		// Sidebar is left-anchored: dragging right grows it.
		const host = e.currentTarget.parentElement;
		if (!host) return;
		const hostRect = host.getBoundingClientRect();
		const clamped = Math.min(listMaxRef.current, clampSidebarWidth(e.clientX - hostRect.left));
		sidebarWidthRef.current = clamped;
		setSidebarWidth(clamped);
	}, []);
	const endSidebarDrag = useCallback(() => {
		if (!sidebarDragging.current) return;
		sidebarDragging.current = false;
		writeSidebarWidth(sidebarWidthRef.current);
		void window.omp.prefs.set("sidebarWidth", sidebarWidthRef.current).catch(() => {});
	}, []);
	const [deleting, setDeleting] = useState(false);
	const groupFolds = useSidebarFolds(s => s.groups);
	// Deleting a session hard-deletes its transcript file, so the row and menu
	// clicks only queue it: the dialog names the target and states the
	// consequence before anything is removed.
	const [pendingDelete, setPendingDelete] = useState<PendingDelete | null>(null);
	const [rename, setRename] = useState<{
		session: SessionInfo;
		inputRef?: ReturnType<typeof projectRenameRef>;
		chat?: { bot: BotRecord; path: string };
		failedName?: string;
	} | null>(null);
	const renameKey = rename && sessionRowKey(rename.session);
	const renamingSessionKey = rename?.chat ? null : renameKey;
	const [renameDraft, setRenameDraft] = useState("");
	const [groupMenu, setGroupMenu] = useState<{ anchor: ContextMenuAnchor; group: WorkspaceGroup } | null>(null);
	const [sessionMenu, setSessionMenu] = useState<{ anchor: ContextMenuAnchor; session: SidebarSession } | null>(null);
	// The menu of a family row for a session another computer runs (`remoteFamilyChildFor`): that computer's session.
	const [remoteChildMenu, setRemoteChildMenu] = useState<{
		anchor: ContextMenuAnchor;
		tab: SessionTab;
		here: boolean;
	} | null>(null);
	// The rows ⌘/Shift-click picked (stored sessions of this computer), whose menu acts on them all.
	const [picked, setPicked] = useState<ReadonlySet<string>>(NO_PICKS);
	const pickAnchor = useRef<string | null>(null);
	/** The session whose links dialog is open. */
	const [linksFor, setLinksFor] = useState<string | null>(null);
	// A session row's actions are one ⋯ on every input, so the title keeps its width: at rest under touch (no hover
	// to reveal it), on hover or keyboard focus elsewhere.
	const touchInput = useShellInput() === "touch";
	// Which families the person hid: a hidden family's subagents leave the row's chip (`hasFamilyChip`).
	const hiddenFamilies = useSidebarSubagentsStore(s => s.hidden);

	// "Move to project…": the second menu listing the projects a stored session can go to.
	const [moveMenu, setMoveMenu] = useState<{ anchor: ContextMenuAnchor; session: SidebarSession } | null>(null);
	// The Archived section starts folded: archived sessions are out of the way by design.
	const archivedOpen = useSidebarFolds(s => s.archivedOpen);
	const setArchivedOpen = useSidebarFolds.getState().setArchivedOpen;
	const archivedRef = useRef<HTMLElement>(null);
	// The section sits at the end of the list: opening it brings it to the top, or its rows stay below the fold.
	useEffect(() => {
		if (archivedOpen) archivedRef.current?.scrollIntoView?.({ block: "start" });
	}, [archivedOpen]);
	const [archivedMenu, setArchivedMenu] = useState<ContextMenuAnchor | null>(null);
	// Project display alias rename (group header inline input).
	const [renamingGroupCwd, setRenamingGroupCwd] = useState<string | null>(null);
	const [groupRenameDraft, setGroupRenameDraft] = useState("");
	// Roving focus: the session list is one tab stop; arrows move inside it.
	const [focusKey, setFocusKey] = useState<string | null>(null);
	const listRef = useRef<HTMLDivElement>(null);
	// The list's non-scrolling content (this device's section): its rows glide in it (`useSidebarListMotion`).
	const localMotionRef = useRef<HTMLDivElement>(null);
	// Which sessions were listed, and whether each was already finished, as of the last commit: a ✓ that turns on for a
	// row already on screen pops once (`SidebarDoneMark`); one that comes with the row stays still.
	const doneBefore = useRef<ReadonlyMap<string, boolean>>(new Map());
	const doneNow = useRef(new Map<string, boolean>());
	useEffect(() => {
		doneBefore.current = doneNow.current;
		doneNow.current = new Map();
	});
	/** A row to focus after the next render, if focus is lost or still on the row `leaving`. */
	const refocusRow = useRef<{ key: string; leaving?: string } | null>(null);
	const openTab = useTabsStore(s => s.openTab);
	const tabs = useTabsStore(s => s.tabs);
	const activeTabId = useTabsStore(s => s.activeTabId);
	const activeTab = tabs.find(tab => tab.id === activeTabId);
	const sessionShown = useUiStore(state => state.destination === "session");
	const activeTabKind = activeTab?.kind;
	// Remote tabs (a paired host's sessions) live in their device sections; this list is this device's. It stays the
	// same array while this computer's tabs are the same objects, so a paired host's tab changing rebuilds none of the
	// rows below that read only these.
	const localTabs = useTabsStore(useShallow(s => s.tabs.filter(tab => tab.device === undefined)));
	// What each open tab's processes listen on: its row's tooltip and menu (stores/session-ports.ts).
	// A tab waiting for an account runs no omp, so it has no processes to read.
	useSessionPortsPoll(localTabs.map(tab => tab.id));
	const portsByTab = useSessionPortsStore(s => s.byTab);
	const activeTabRemote = activeTab?.device !== undefined;
	// What every row shows of the sessions this computer runs (its windows' tabs, and those it runs for paired devices),
	// built once by main: a row's run state, prompt and subagents, whether or not a tab of this window holds it.
	const summaryByPath = useSummaryMap(undefined);
	const summaryList = useHostedSessionsStore(s => summariesOf(s, undefined));
	// Sessions paired devices' tabs run on this computer: rows of this device's list, also before the index lists them.
	const hostedSessions = useMemo(() => hostedSummaries(summaryList), [summaryList]);
	const hostedByKey = useMemo(() => {
		const index = new Map<string, SessionSummary>();
		for (const hosted of hostedSessions) {
			index.set(hosted.sessionPath, hosted);
			if (hosted.sessionId) index.set(hosted.sessionId, hosted);
		}
		return index;
	}, [hostedSessions]);
	const hosts = usePairedHosts();
	// Every computer's summaries this window holds: a session a host runs reads its row from that host's.
	const allSummaries = useHostedSessionsStore(s => s.summaries);
	// The lists of the hosts whose bots this sidebar shows: each names the opener of a worker a bot opened there.
	const botHosts = useMemo(
		() => (botsShown ? [...new Set(bots.flatMap(bot => (bot.device ? [bot.device] : [])))] : []),
		[bots, botsShown],
	);
	const botHostLists = useHostSessionLists(
		botHosts,
		botHosts.filter(device => hosts.some(host => host.deviceId === device && host.state === "online")),
	);
	// This computer's own name: a session a host's agent opened here is named by it in that host's section.
	const selfName = useRemoteStore(s => s.state?.host.name);
	// A tab another window of this computer holds on a paired device that a session here opened (this page's computer's,
	// on a phone): a stand-in, so this view nests it as the window holding it does (`familyRows`).
	const remoteOpened = useHostedSessionsStore(s => s.remoteOpened);
	const familyTabs = useMemo(() => {
		const own = new Set(tabs.map(tab => tab.id));
		const standIns = remoteOpened.filter(tab => !own.has(tab.tabId)).map(remoteOpenedTab);
		return standIns.length === 0 ? tabs : [...tabs, ...standIns];
	}, [tabs, remoteOpened]);
	const pinnedGroups = useSidebarPrefs(s => s.pinnedGroups);
	const groupOrder = useSidebarPrefs(s => s.groupOrder);
	const sessionOrder = useSidebarPrefs(s => s.sessionOrder);
	const pinnedSessions = useSidebarPrefs(s => s.pinnedSessions);
	const agentHidden = useSidebarPrefs(s => s.agentHidden);
	const groupAliases = useSidebarPrefs(s => s.groupAliases);
	const archivedSessions = useSidebarPrefs(s => s.archivedSessions);
	const projectGroups = useSidebarPrefs(s => s.projectGroups);
	const projectColors = useSidebarPrefs(s => s.projectColors);
	const projectEmoji = useSidebarPrefs(s => s.projectEmoji);
	const sessionEmoji = useSidebarPrefs(s => s.sessionEmoji);
	const sessionParents = useSidebarPrefs(s => s.sessionParents);
	const sessionSort = useSidebarPrefs(s => s.sessionSort);
	const hideSleeping = useSidebarPrefs(s => s.hideSleeping);
	// The sleep rule's clock: once a minute, and only while sleeping rows fold.
	const minute = useMinuteTick(hideSleeping);
	// The projects whose "N sleeping" line the person opened, this launch.
	const [wokenGroups, setWokenGroups] = useState<ReadonlySet<string>>(NO_PICKS);
	// The projects this computer lists apart from its sessions: an empty one keeps its group (src/main/sidebar-projects.ts).
	const projectList = useProjectList();
	const {
		sessions: everySession,
		ownerCatalog,
		isLoading,
		live: listLive,
		error: listError,
		refresh,
		deleteSession,
	} = useSessionList("global");
	// The active local profile's sessions: another profile's projects (`foreign`) leave with their sessions.
	const sessions = useMemo(() => profileScopedSessions(everySession, projectList), [everySession, projectList]);
	const listedRowOf = useTabListRows();
	// Stock lists a fork under its parent's title and marks it (`fork`, "Forked from …"); a fork's
	// `parentSessionPath` holds the parent's file path or, after a move, its id.
	const sessionsByPathOrId = useMemo(() => {
		const index = new Map<string, SessionInfo>();
		for (const session of sessions) {
			index.set(session.path, session);
			index.set(session.id, session);
		}
		return index;
	}, [sessions]);
	// The focused tab's folder: the one source of which session and project are on screen is the tab list. The session
	// store this component would read is the fallback one (no runtime provider is above the sidebar), never the
	// focused tab's, so a session id or file read from it named a session no tab here shows.
	const cwd = activeTab?.cwd ?? "";

	useEffect(() => {
		void window.omp.sidecar
			.defaultWorkspace()
			.then(workspace => {
				snapshots().write("panel", snapshotNs(), "workspace", workspace);
				setDefaultWorkspace(workspace);
			})
			.catch(() => {});
	}, []);

	const query = filter.trim().toLocaleLowerCase();
	// A session another session's agent opened (`momo_session_open`, a worktree or not) nests under its opener, one
	// level in like a subagent, whatever its folder: what main recorded names the opener.
	const closedChildren = useClosedChildrenStore(s => s.rows);
	const closedTitleOf = useMemo(() => new Map(closedChildren.map(row => [row.path, row.title])), [closedChildren]);
	const childUsage = useAgentReviewStore(s => s.usage);
	const closedCwdOf = useMemo(
		() => new Map(closedChildren.flatMap(row => (row.cwd ? [[row.path, row.cwd] as const] : []))),
		[closedChildren],
	);
	const { reviewByTab, reviewOfPath } = useSidebarReviews();
	// How many sessions each tab here opened wait on the person, for every parent row, not only the attached one: the
	// board's own rows (`openedChildRows` over the tabs and that parent's review list).
	const childrenWaitingOf = useMemo(() => {
		const waiting = new Map<string, number>();
		for (const parent of localTabs) {
			const review = new Map((reviewByTab[parent.id] ?? []).map(item => [item.tabId, item]));
			const count = openedChildCounts(openedChildRows({ parent, tabs, review, closed: [] })).waiting;
			if (count > 0) waiting.set(parent.id, count);
		}
		return waiting;
	}, [localTabs, tabs, reviewByTab]);
	// The opener's file is exact even when the brief names a title that has since changed.
	const recordedOpeners = useMemo(() => {
		const openers = localClosedOpeners(closedChildren);
		for (const [openerTabId, items] of Object.entries(reviewByTab)) {
			const opener = localTabs.find(tab => tab.id === openerTabId)?.sessionPath;
			if (!opener) continue;
			for (const item of items) if (!item.device && item.sessionPath) openers.set(item.sessionPath, opener);
		}
		return openers;
	}, [closedChildren, reviewByTab, localTabs]);
	useEffect(() => {
		ensureClosedChildren();
		ensureAgentReviewSubscription();
	}, []);
	// A tab this window views (another window or device holds it) learns its children's states only from main's
	// pushes, which come when a child starts or ends: ask once for each, so a page that just opened sees them now.
	const viewedTabIds = localTabs
		.filter(tab => tab.shared)
		.map(tab => tab.id)
		.join("\n");
	useEffect(() => {
		for (const tabId of viewedTabIds ? viewedTabIds.split("\n") : [])
			void useAgentReviewStore.getState().refresh(tabId);
	}, [viewedTabIds]);
	const projectName = useProjectNames(
		useMemo(
			() => [
				...new Set([
					...sessions.filter(session => !isChatSession(session, defaultWorkspace)).map(session => session.cwd),
					...localTabs.map(tab => tab.cwd),
					...hostedSessions.map(hosted => hosted.cwd),
				]),
			],
			[sessions, localTabs, hostedSessions, defaultWorkspace],
		),
		sessions,
	);
	const agentLabel = t("project.worktree.agent");
	// What each row's session works in (its picture and branch), asked of this computer for every row this list holds;
	// a row whose journal moved is asked again (a turn may have switched its branch), a window coming back asks again.
	// Only this computer's answers re-render the list (a paired host's rows read theirs in `SidebarDevices`).
	const sessionTargets = useSessionTargetsOn(undefined);
	useEffect(() => {
		// One query per session: the index's (with its journal's time) outranks a tab's for the same file.
		const rows = new Map<string, { sessionPath: string; cwd: string; stamp?: string }>();
		for (const tab of localTabs)
			if (tab.sessionPath && tab.kind !== "chat" && !tab.device)
				rows.set(tab.sessionPath, { sessionPath: tab.sessionPath, cwd: tab.cwd });
		for (const session of sessions)
			if (!isChatSession(session, defaultWorkspace))
				rows.set(session.path, { sessionPath: session.path, cwd: session.cwd, stamp: session.modified });
		return requestSessionTargets(undefined, [...rows.values()]);
	}, [sessions, localTabs, defaultWorkspace]);
	// The tabs that hold this computer's sessions as this window knows them: its own, as the tab list names them (the
	// focused one included: no second source names its session), and a stand-in for each a paired device runs here. A
	// row made from one before the index lists its session keeps the time this sidebar first saw it (one shared "now"
	// tied every live row, so they sorted by path, oldest first, and flipped once the index listed them).
	const liveSince = useRef(new Map<string, string>());
	// The active local profile's only, as its sessions: a tab or a live session still open in a project another profile
	// owns (moved there, or a profile switch) makes no row of it.
	const profileTabs = useMemo(
		() => localTabs.filter(tab => !tabInForeignProject(projectList, tab)),
		[localTabs, projectList],
	);
	const profileHosted = useMemo(
		() => hostedSessions.filter(hosted => !tabInForeignProject(projectList, hosted)),
		[hostedSessions, projectList],
	);
	const rowTabs = useMemo<RowTab[]>(() => {
		const since = liveSince.current;
		const ids = [...profileTabs.map(tab => tab.id), ...profileHosted.map(hosted => `hosted:${hosted.sessionPath}`)];
		for (const id of since.keys()) if (!ids.includes(id)) since.delete(id);
		let stamp = Date.now();
		const seenAt = (id: string) => {
			let seen = since.get(id);
			if (!seen) {
				seen = new Date(stamp++).toISOString();
				since.set(id, seen);
			}
			return seen;
		};
		return [
			...profileTabs.map(tab => ({
				id: tab.id,
				botChatId: tab.botChatId,
				sessionPath: tab.sessionPath,
				sessionId: tab.sessionId,
				cwd: tab.cwd,
				kind: tab.kind,
				// An agent-opened session reads as its task until stock names it.
				title: tab.title || tab.task || null,
				status: tab.status,
				ghost: tab.ghost,
				unstarted: tab.unstarted === true,
				placeholder: tab.placeholder,
				openedBy: tab.openedBy,
				openedBySession: tab.openedBySession,
				openedByDevice: tab.openedByDevice,
				seenAt: seenAt(tab.id),
			})),
			...profileHosted.map(hosted => ({
				id: `hosted:${hosted.sessionPath}`,
				sessionPath: hosted.sessionPath,
				sessionId: hosted.sessionId,
				cwd: hosted.cwd,
				kind: hosted.kind,
				title: hosted.title || null,
				status: hosted.status,
				seenAt: seenAt(`hosted:${hosted.sessionPath}`),
			})),
		];
	}, [profileTabs, profileHosted]);
	// What a tab of another window holds, idle or not: this window sees none of those tabs, as a paired device's list of
	// this computer (`heldOnHost`) sees none, and the host's own rule keeps such a session a row there too.
	const heldByWindows = useHostedSessionsStore(s => s.held);
	const heldByOtherWindows = useMemo(() => {
		const own = new Set(rowTabs.flatMap(tab => [tab.sessionPath, tab.sessionId]));
		return heldByWindows.filter(file => !own.has(file));
	}, [heldByWindows, rowTabs]);
	const archivedIds = useMemo(() => new Set(archivedSessions), [archivedSessions]);
	const tabAccounts = useTabAccounts(s => s.accounts);
	// Session folders main found missing on disk: git's origin only marks a gone Momo worktree.
	const goneFolders = useMemo(() => new Set(projectList.gone ?? []), [projectList.gone]);
	const localBots = useMemo(() => bots.filter(bot => !bot.device), [bots]);
	const sidebarBots = useMemo(
		() => sidebarListedBots(localBots, { shown: botsShown, hidePaused: hidePausedBots, query }),
		[botsShown, localBots, hidePausedBots, query],
	);
	// Every bot of this computer keeps its chats out of the projects and Chats while the Bots section shows, paused or
	// filtered out of it as well (Orca lists a bot's chats under the bot only).
	const botRows = useMemo(() => botRowOwners(localBots), [localBots]);
	const homeTitle = t("bots.chats.home");
	const homeTitleOf = useCallback(
		(path: string) => t("bots.chats.homeOf", { name: botRows.homeName(path) ?? "" }),
		[botRows, t],
	);
	const workerOpeners = useMemo(() => {
		const openers = new Map<string, string | undefined>();
		for (const bot of localBots)
			for (const worker of bot.workers ?? []) openers.set(worker.session, worker.openedBySession);
		return openers;
	}, [localBots]);
	const tabForSession = useMemo(() => indexRowTabs(localTabs), [localTabs]);
	// Selection only affects the row projection when keeping the current session awake.
	const awakeTabId = hideSleeping ? activeTabId : null;
	const rowFacts = useMemo<SidebarFacts>(
		() => ({
			// What main recorded of who opened each, as a host says it of its rows to a device.
			sessions: sessions.map(session => {
				const review = reviewOfPath.get(reviewKey(undefined, session.path));
				return {
					...session,
					...(!session.device &&
						botRows.isHome(session.path) && { title: homeTitleOf(session.path), autoTitle: undefined }),
					childProblem: review?.failed ? "failed" : reviewUnmerged(review) ? "unmerged" : session.childProblem,
					openedBySession:
						session.openedBySession ??
						recordedOpeners.get(session.path) ??
						workerOpeners.get(session.path) ??
						null,
				};
			}),
			ownerCatalog,
			tabs: rowTabs,
			// A session this computer runs (a paired device's tab here, another window's tab) is in use, whatever its
			// state: its summary says so though this window holds no tab of it.
			usedThere: new Set([...hostedByKey.keys(), ...summaryByPath.keys(), ...heldByOtherWindows]),
			closed: new Set(closedChildren.filter(row => !row.device).map(row => row.path)),
			botWorkers: new Set(workerOpeners.keys()),
			botRows,
			botsRoot: projectList.botsRoot,
			projects: projectList.projects,
			removed: projectList.removed,
			folder: at => {
				const shown = projectName(at);
				// Git's answer, else main's list, else, for a worktree being made that git cannot place yet, the binding of a
				// tab here (`worktree_create` names the main checkout as `baseCwd`).
				const project = shown.worktree
					? shown.root
					: (projectList.worktrees[at] ?? localTabs.find(tab => tab.worktree?.path === at)?.worktree?.baseCwd);
				// Git's answer, else what main's list says of the folder (the device's only source).
				const kind = shown.worktree?.worktree?.kind ?? projectList.worktreeKinds?.[at];
				return {
					...(project === undefined ? {} : { project }),
					root: shown.root,
					...(kind === undefined ? {} : { kind }),
					gone: shown.gone || goneFolders.has(at),
				};
			},
			workspace: defaultWorkspace,
			titleOf: session => sessionDisplayTitle(session, ""),
			hasContent: sessionHasContent,
			archived: archivedIds,
			nested: NO_SESSIONS,
			order: {
				pinnedSessions,
				pinnedGroups,
				groupOrder,
				sessionOrder: list => sessionOrder[list],
				projectGroup: cwd => projectGroups[cwd],
				sessionParents,
				sort: sessionSort,
				hideSleeping,
			},
			query: "",
			nameOf: key => groupAliases[key] ?? projectName(key).name,
			// This computer's summary of each row (any window's tab, or a paired device's here; a tab of this window
			// whose omp has named no file yet by that tab), as the row itself reads it.
			activity: session =>
				rowActivity(
					ownerSummary(summaryByPath, session) ??
						hostedByKey.get(session.id) ??
						(session.liveTabId === undefined
							? undefined
							: summaryByPath.get(unsavedSessionKey(session.liveTabId))),
					session,
				),
			current: session => tabForSession(session)?.id === awakeTabId,
			now: minute,
		}),
		[
			sessions,
			recordedOpeners,
			reviewOfPath,
			workerOpeners,
			botRows,
			homeTitleOf,
			ownerCatalog,
			rowTabs,
			hostedByKey,
			summaryByPath,
			closedChildren,
			projectList,
			goneFolders,
			projectName,
			defaultWorkspace,
			localTabs,
			archivedIds,
			pinnedSessions,
			pinnedGroups,
			groupOrder,
			heldByOtherWindows,
			sessionOrder,
			tabForSession,
			groupAliases,
			projectGroups,
			sessionParents,
			sessionSort,
			hideSleeping,
			awakeTabId,
			minute,
		],
	);
	// A session an agent here opened on a paired device is that opener's child too: its tab, or a stand-in for one
	// another window holds, nests where a local child of that opener would, named by its device.
	const family = useMemo(() => familyRows(rowFacts, familyTabs), [rowFacts, familyTabs]);
	const { remote: remoteChildTabs } = family;
	// While the pointer is on the list its rows keep their places (`sidebar-hold.ts`); the person's own changes apply.
	const pointing = usePointingAt(listRef);
	const ownOrder = useMemo(
		() =>
			JSON.stringify([
				pinnedSessions,
				pinnedGroups,
				groupOrder,
				sessionOrder,
				archivedSessions,
				filter,
				projectGroups,
				sessionParents,
				sessionSort,
				hideSleeping,
			]),
		[
			pinnedSessions,
			pinnedGroups,
			groupOrder,
			sessionOrder,
			archivedSessions,
			filter,
			projectGroups,
			sessionParents,
			sessionSort,
			hideSleeping,
		],
	);
	const filtered = useMemo(() => filterSidebarRows(family.rows, filter, rowFacts), [family, filter, rowFacts]);
	const rows = useHeld(filtered, holdRows, ownOrder, pointing);
	const rowsHeldBack = rows === filtered ? 0 : rowsWaiting(rows, filtered);
	const { listed: listedSessions, sessions: allSessions, code: codeSessions, chats: chatSessions } = rows;
	const { children: familyChildrenOf, archived: archivedRows, folderMissing: missingFolders } = rows;
	const named = useCallback(
		(group: RowGroup): WorkspaceGroup => {
			const shown = projectName(group.cwd);
			return { ...group, name: groupAliases[group.cwd] ?? shown.name, tooltip: shown.tooltip };
		},
		[projectName, groupAliases],
	);
	const allGroups = useMemo(() => rows.allGroups.map(named), [rows, named]);
	// The bots the Bots section lists.
	const botFolders = useMemo(() => new Set(sidebarBots.map(bot => bot.folder)), [sidebarBots]);
	// This computer's projects and its bots' trees by the one projection a paired device's section of it uses
	// (`sidebarBotProjection`): a bot's folder is no project (its chats list under the bot in the Bots section), and a
	// worker leaves its project only while the Bots section draws it under its bot's chat.
	const closedTabs = useTabsStore(s => s.closedTabs);
	const localBotFacts = useMemo<BotTreeFacts>(
		() => ({
			archived: archivedSessions,
			tabs: profileTabs,
			closedTabs,
			summaries: summaryByPath,
			...(projectList.gone ? { gone: projectList.gone } : {}),
			...(projectList.botsRoot ? { botsRoot: projectList.botsRoot } : {}),
			sessionParents,
		}),
		[
			archivedSessions,
			profileTabs,
			closedTabs,
			summaryByPath,
			projectList.gone,
			projectList.botsRoot,
			sessionParents,
		],
	);
	const botProjection = useMemo(
		() =>
			sidebarBotProjection({
				groups: rows.groups,
				owners: botRows,
				bots: sidebarBots,
				rows: rows.sessions,
				facts: localBotFacts,
				query,
				view: { folded: botsFolded, open: openBots },
			}),
		[rows, botRows, sidebarBots, localBotFacts, query, botsFolded, openBots],
	);
	/** A bot of this computer's tree: the projection's, else (a bot the section does not list) one holding no worker. */
	const localBotTree = useCallback(
		(bot: BotRecord) =>
			botProjection.trees.get(bot.id) ?? {
				...botTree(bot, rows.sessions, localBotFacts, undefined, query),
				children: new Map<string, SidebarSession[]>(),
			},
		[botProjection, rows, localBotFacts, query],
	);
	const groups = useMemo(() => botProjection.groups.map(named), [botProjection, named]);
	const projectDropped = useSidebarListMotion(
		localMotionRef,
		groups.map(group => group.cwd),
		query.length > 0,
	);
	const remoteChildrenOf = useMemo(() => {
		const byRoot = new Map<string, SessionTab[]>();
		for (const tab of familyTabs) {
			const root = remoteChildTabs.get(tab.id);
			if (root === undefined) continue;
			const siblings = byRoot.get(root);
			if (siblings) siblings.push(tab);
			else byRoot.set(root, [tab]);
		}
		return byRoot;
	}, [familyTabs, remoteChildTabs]);
	const totalCount = groups.length + chatSessions.length;
	// Projects with an open tab, or one a paired device's tab here works in, start expanded so every open session is
	// in view.
	const openTabCwds = useMemo(
		() =>
			new Set([
				...localTabs.filter(tab => tab.kind !== "chat").map(tab => tab.cwd),
				...hostedSessions.filter(hosted => hosted.kind !== "chat").map(hosted => hosted.cwd),
			]),
		[localTabs, hostedSessions],
	);

	const isCollapsed = (group: Pick<WorkspaceGroup, "cwd" | "members">) => {
		// A filter shows every match.
		if (query) return false;
		if (group.cwd in groupFolds) return groupFolds[group.cwd];
		// Default: the current project and projects with open tabs expanded, others collapsed.
		return !group.members.some(member => member === cwd || openTabCwds.has(member));
	};
	const toggleGroup = (group: Pick<WorkspaceGroup, "cwd" | "members">) => {
		useSidebarFolds.getState().setGroupFolded(group.cwd, !isCollapsed(group));
	};
	// Fold every project of this device's list or open them all (Orca's `ProjectsCollapseAllButton`,
	// worktree-list/controls/ProjectsCollapseAllButton.tsx:11-38) from This device's header; a filter shows every
	// match, so it has none.
	const allFolded = groups.length > 0 && groups.every(isCollapsed);
	const localFoldAll =
		query || groups.length === 0
			? undefined
			: {
					allFolded,
					onToggle: () =>
						useSidebarFolds.getState().setGroupsFolded(
							groups.map(group => group.cwd),
							!allFolded,
						),
				};
	// The folds and the open families as they were left: the mirror painted the first frame, the saved pref is read
	// again here and wins when it differs.
	useEffect(() => {
		void useSidebarFolds.getState().hydrate();
		void useSidebarSubagentsStore.getState().hydrate();
	}, []);
	// Forget the folds of folders, hosts and sessions that are gone. Only a live read (not the last-known snapshot,
	// which holds the newest rows only), main's tab list (a folder or session only a tab names: the shared session list
	// can answer before the first tab list does) and a loaded host list say what still exists.
	const tabsListed = useTabsStore(s => s.listed);
	useEffect(() => {
		if (!listLive || !tabsListed) return;
		const folders = new Set(allGroups.map(group => group.cwd));
		for (const session of sessions) if (!projectName(session.cwd).gone) folders.add(session.cwd);
		useSidebarFolds.getState().pruneGroups(key => folders.has(key) || isProjectSectionFold(key));
		// A session an open tab holds stays known even before the index lists its file.
		const known = new Set([
			...sessions.map(session => session.path),
			...rowTabs.flatMap(tab => (tab.sessionPath ? [tab.sessionPath] : [])),
		]);
		// A paired host's rows (`device:<id>:<path>`) are not this computer's sessions: FOLD_LIMIT bounds them.
		useSidebarSubagentsStore
			.getState()
			.pruneFamilies(key => !isRememberedSession(key) || key.startsWith("device:") || known.has(key));
	}, [listLive, tabsListed, allGroups, sessions, rowTabs, projectName]);
	const hostsLoaded = useRemoteStore(s => s.state !== null);
	useEffect(() => {
		if (!hostsLoaded) return;
		useSidebarFolds
			.getState()
			.syncHosts(
				hosts.map(host =>
					host.state === "offline"
						? { id: host.deviceId, name: host.name, offline: true }
						: { id: host.deviceId, name: host.name },
				),
			);
	}, [hostsLoaded, hosts]);
	// Until the host list's first read the sections are the hosts the last read named, so the first frame already has
	// their place (a host saved above this device would otherwise push its rows down when the read lands).
	const knownHosts = useSidebarFolds(s => s.knownHosts);
	const sectionHosts = useMemo<readonly (HostView & { pending?: true })[]>(
		() =>
			hostsLoaded
				? hosts
				: knownHosts.map(host => ({
						deviceId: host.id,
						name: host.name,
						state: host.offline ? "offline" : "connecting",
						pending: true,
					})),
		[hostsLoaded, hosts, knownHosts],
	);
	// This device's own list folds under its header once a host is paired; a filter shows every match.
	const localFoldedPref = useSidebarFolds(s => s.devices[LOCAL_DEVICE] === true);
	const localFolded = localFoldedPref && sectionHosts.length > 0 && query.length === 0;
	// A drag arms only after 6px of movement, so clicking a project still toggles it.
	const projectSensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));
	/**
	 * Each stored session's list (its project, or Chats) and that list's rows in order; empty while a filter shows only
	 * some rows or a sort other than the person's own orders them, and none for a project whose sleeping rows fold (a
	 * move there would forget where the hidden rows were). A new session's live row (no file yet) has no place to keep:
	 * it stays on top until it has one.
	 */
	const sessionLists = useMemo(() => {
		const lists = new Map<string, SessionList>();
		if (query || sessionSort !== "manual") return lists;
		const add = (key: string, rows: readonly SidebarSession[]) => {
			const paths = rows.filter(row => row.liveTabId === undefined && !row.departed).map(row => row.path);
			const list: SessionList = { key, paths, pinned: pinnedSessions };
			for (const path of paths) if (!lists.has(path)) lists.set(path, list);
		};
		add(CHATS_ORDER_KEY, chatSessions);
		for (const group of allGroups) if (group.sleeping.length === 0) add(group.cwd, group.sessions);
		return lists;
	}, [query, sessionSort, chatSessions, allGroups, pinnedSessions]);
	const sessionListOf = (session: SidebarSession): SessionList | null =>
		session.liveTabId === undefined ? (sessionLists.get(session.path) ?? null) : null;
	const reorder = useSessionReorder({
		titleOf: path => {
			const found = allSessions.find(session => session.path === path);
			return found ? sessionDisplayLabel(found, "") : "";
		},
		save: (list, next) => void useSidebarPrefs.getState().setSessionOrder(list.key, next),
	});
	/** A neighbour on the other side of the pinned rows' edge never trades places: pins stay on top. */
	const moveSession = (session: SidebarSession, delta: -1 | 1) =>
		reorder.moveBy(sessionListOf(session), session.path, delta, sessionDisplayLabel(session, ""));
	const onProjectDragEnd = ({ active, over }: DragEndEvent) => {
		if (!over || active.id === over.id) return;
		projectDropped();
		const prefs = useSidebarPrefs.getState();
		void prefs.setGroupOrder(
			withLocalProjectOrder(
				prefs.groupOrder,
				reorderProjects(
					allGroups.map(group => group.cwd),
					String(active.id),
					String(over.id),
				),
			),
		);
	};
	const isCurrentSession = (session: SidebarSession) => {
		const tab = tabForSession(session);
		return tab !== undefined && tab.id === activeTabId;
	};
	/**
	 * The summary a session's row reads: this computer's, which runs it (a tab of any window, or one it runs for a paired
	 * device), by its file; a tab of this window whose omp has named no file yet, by that tab (`unsavedSessionKey`).
	 */
	const summaryFor = (session: SidebarSession) => {
		const found = ownerSummary(summaryByPath, session) ?? hostedByKey.get(session.id);
		if (found) return found;
		const tab = tabForSession(session);
		return tab && !tab.sessionPath ? summaryByPath.get(unsavedSessionKey(tab.id)) : undefined;
	};
	const rowFactsOf = (session: SidebarSession): RunFacts | undefined => summaryFor(session);
	const sessionRun = (session: SidebarSession) =>
		summaryRowState(rowFactsOf(session), tabForSession(session)?.unreadDone === true);
	const isSessionBusy = (session: SidebarSession) =>
		sessionRun(session).signal?.active ?? session.status === "pending";

	const openSession = (session: SidebarSession) => {
		if (session.historyOnly) {
			useUiStore.getState().openMissingFolder({ sessionPath: session.path, folder: session.cwd, historyOnly: true });
			return;
		}
		// A session main closed after its work landed may have lost its worktree: it reopens in the checkout it came from.
		const recordedCwd = closedCwdOf.get(session.path);
		const reopened =
			recordedCwd && projectName(session.cwd).gone && session.liveTabId === undefined
				? { ...session, cwd: recordedCwd }
				: session;
		const owner = tabForSession(session);
		// The web host resolves a native bot ID through the bot service too. Ordinary spawn and
		// switching an empty tab cannot claim a bot journal. Desktop also adjudicates shared/asleep tabs.
		const localBot = reopened.device === undefined ? botOfSession(localBots, reopened.path) : undefined;
		if (localBot && (webRuntime() ? !owner && isNativeSessionId(reopened.path) : !isOwnedLocalBotTab(owner))) {
			logSelection(
				{
					list: "local",
					how: owner ? "focus" : "open",
					archived: archivedIds.has(session.id),
					held: rows.held.has(session.path),
				},
				session,
				owner,
			);
			void openBotChat(localBot, reopened.path).catch(() => {});
			return;
		}
		useUiStore.getState().closeDestination();
		if (isCurrentSession(session)) return;
		const how = owner ? "focus" : activeTabUntouched() ? "reroot" : "open";
		logSelection(
			{ list: "local", how, archived: archivedIds.has(session.id), held: rows.held.has(session.path) },
			session,
			owner,
		);
		if (owner) {
			void useTabsStore.getState().switchTab(owner.id);
			return;
		}
		if (how === "reroot" && !session.sessionRef?.startsWith("momo-")) {
			requestSessionSwitch(reopened);
			return;
		}
		void openTab({
			cwd: reopened.cwd,
			sessionPath: reopened.sessionRef ?? reopened.path,
			kind: reopened.kind ?? "agent",
		});
	};
	/** Start in `target`: re-root the untouched tab, else open a new one. */
	const goToProject = async (target: string) => {
		useUiStore.getState().closeDestination();
		if (activeTabUntouched() && activeTab?.kind !== "chat") {
			if (target === cwd) {
				focusComposer();
				return;
			}
			try {
				if (await window.omp.sidecar.setProject(target)) return;
			} catch {
				// Fall through to a fresh tab.
			}
		}
		await openTab({ cwd: target, kind: "agent" });
	};
	/** New chat, on this computer or on a paired host (`device`), which runs it in its own workspace. */
	const startChat = (device?: string) => {
		useUiStore.getState().closeDestination();
		void openTab({ kind: "chat", ...(device === undefined ? {} : { device }) });
	};
	/** Pick an existing folder or make one in the native panel ("New Folder"), then start a session there. */
	const openProjectFolder = async () => {
		try {
			const picked = await pickWorkspaceDirectory({
				title: t("sidebar.project.newFolderTitle"),
				buttonLabel: t("sidebar.project.newFolderButton"),
			});
			if (!picked) return;
			await goToProject(picked);
		} catch (error) {
			toastError({ title: t("titlebar.openProjectFailed"), error });
		}
	};
	// Explicit parallel action: open this session in a NEW window with its own
	// sidecar, leaving the current window's running session untouched.
	const openSessionInNewWindow = async (session: SessionInfo) => {
		const ok = await window.omp.sessions.openInNewWindow({ sessionPath: session.path, cwd: session.cwd });
		if (!ok) {
			toast({ variant: "error", message: t("sidebar.openFailed") });
			return;
		}
	};
	/** Open a stored session in a new tab placed beside the focused one. */
	const openSessionInSplit = async (session: SessionInfo) => {
		useUiStore.getState().closeDestination();
		const anchorTabId = useTabsStore.getState().activeTabId;
		const opened = await openTab({ cwd: session.cwd, sessionPath: session.path, kind: session.kind ?? "agent" });
		if (!opened || !anchorTabId || opened === anchorTabId) return;
		// openTab focused the new tab: bring the previous one back, then split the new one in beside it.
		await useTabsStore.getState().switchTab(anchorTabId);
		await useTabsStore.getState().splitTab(opened, "right");
	};
	/** Archive or restore sessions (prefs only: the files stay); a row that leaves hands focus to its neighbor. */
	const setArchived = (rows: readonly SidebarSession[], archived: boolean) => {
		const items = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-roving-item]") ?? [])];
		const leaving = items.find(item => item === document.activeElement)?.dataset.rovingItem;
		if (leaving && rows.some(row => `session:${row.path}` === leaving)) {
			const index = items.findIndex(item => item.dataset.rovingItem === leaving);
			const neighbor = (items[index + 1] ?? items[index - 1])?.dataset.rovingItem;
			if (neighbor) refocusRow.current = { key: neighbor, leaving };
		}
		void useSidebarPrefs.getState().setSessionsArchived(
			rows.map(row => row.id),
			archived,
		);
	};
	/**
	 * Hand a stored session to a paired computer (main's `handOffSession`): it runs there from now on, so the tab here
	 * opens it on that computer.
	 */
	const handOffStoredSession = async (session: SidebarSession, host: { id: string; name: string }) => {
		toast({ message: t("sidebar.handOff.moving", { device: host.name }) });
		try {
			const { tabId } = await window.omp.sessions.handOff(session.path, host.id);
			if (tabId) {
				toast({ variant: "success", message: t("sidebar.handOff.done", { device: host.name }) });
				await useTabsStore.getState().switchTab(tabId);
			} else {
				toast({ variant: "warning", message: t("sidebar.handOff.notOpened", { device: host.name }) });
			}
		} catch (error) {
			toastError({ title: t("sidebar.handOff.failed"), error });
		}
	};
	/** Move a stored session's file to another project folder (stock SessionManager.moveTo in main). */
	const moveStoredSession = async (session: SidebarSession, target: string) => {
		setMoveMenu(null);
		try {
			const movedPath = await window.omp.sessions.move(session.path, target);
			// Pins are kept by file path, which the move changed.
			if (movedPath !== session.path && useSidebarPrefs.getState().pinnedSessions.includes(session.path)) {
				await useSidebarPrefs.getState().toggleSessionPin(session.path);
				await useSidebarPrefs.getState().toggleSessionPin(movedPath);
			}
			toast({
				variant: "success",
				message: t("sidebar.moved", { name: groupAliases[target] ?? projectName(target).name }),
			});
		} catch (error) {
			toastError({ title: t("sidebar.moveFailed"), error });
		}
	};
	const moveToOtherFolder = async (session: SidebarSession) => {
		setMoveMenu(null);
		try {
			const picked = await pickWorkspaceDirectory({
				title: t("sidebar.move.pickTitle"),
				buttonLabel: t("sidebar.move.pickButton"),
			});
			if (picked && picked !== session.cwd) await moveStoredSession(session, picked);
		} catch (error) {
			toastError({ title: t("sidebar.moveFailed"), error });
		}
	};
	// A row of this computer's list names a file of this computer: shown here even while a paired host's tab is active.
	const revealPath = async (file: string) => {
		try {
			const result = await window.omp.system.revealPath(file, THIS_COMPUTER_PATH_TAB);
			if (!result.ok) toastError({ title: t("sidebar.revealFailed"), error: result.error ? result : file });
		} catch (error) {
			toastError({ title: t("sidebar.revealFailed"), error });
		}
	};
	const revealSession = (session: SessionInfo) => revealPath(session.path);

	const showProjectFolder = async (cwd: string) => {
		try {
			const result = await window.omp.system.openPath(cwd, THIS_COMPUTER_PATH_TAB);
			if (!result.ok) toastError({ title: t("sidebar.openFolderFailed"), error: result.error ? result : cwd });
		} catch (error) {
			toastError({ title: t("sidebar.openFolderFailed"), error });
		}
	};

	const startRename = (session: SessionInfo, bot?: BotRecord) => {
		if (!session.device && botRows.isHome(session.path)) return;
		setRenameDraft(sessionDisplayTitle(session, ""));
		setRename(bot ? { session, chat: { bot, path: session.path } } : { session, inputRef: projectRenameRef() });
	};
	const chatMenu = useBotChatMenu(startRename);
	const commitRename = (
		session: SessionInfo,
		tabId: string | undefined,
		value: string,
		via: "enter" | "blur",
		bot?: BotRecord,
	) => {
		const name = value.trim();
		const changed = name && name !== session.title;
		const target = bot && rename?.chat && currentBotChat(rename.chat.bot, rename.chat.path);
		if (changed && bot && (!target || target.home)) {
			if (rename && (via === "enter" || rename.failedName !== name)) {
				setRename({ ...rename, failedName: name });
				toast({ variant: "error", message: t("sidebar.renameFailed") });
			}
			return;
		}
		if (via === "enter") refocusRow.current = { key: sessionRowKey(session) };
		setRename(null);
		if (!changed) return;
		void sessionListFeed("global", session.device)
			.renameSession(target?.path ?? session.path, name)
			.then(() => {
				// The owning tab's store — a split pane or the focused one — so a
				// running session's own title bar follows without waiting for a refresh.
				const store = sessionRuntimeStore<SessionStore>((target ? target.tab?.id : tabId) ?? null, "session");
				if (store?.getState().sessionId === (target?.tab?.sessionId ?? session.id))
					store.setState({ sessionName: name });
			})
			.catch(error => toastError({ title: t("sidebar.renameFailed"), error }));
	};

	/**
	 * A delete a running turn refused (this window's tab, another window's, or a paired device's tab this computer
	 * runs): one action stops every turn on the session (main answers once their runs ended) and runs the same
	 * delete again, which the person already confirmed.
	 */
	const refuseRunning = (session: SessionInfo) => {
		setPendingDelete(null);
		toast({
			variant: "warning",
			message: t("sidebar.menu.taskRunning"),
			action: {
				label: t("sidebar.stopAndDelete"),
				run: () =>
					void window.omp.sessions.stop(session.path, undefined).then(
						() => confirmDeleteSession(session),
						error => toastError({ title: t("sidebar.stopFailed"), error }),
					),
			},
			durationMs: 15_000,
		});
	};

	const confirmDeleteSession = async (session: SessionInfo) => {
		if (botRows.isHome(session.path)) {
			setPendingDelete(null);
			return;
		}
		if (isSessionBusy(session)) {
			refuseRunning(session);
			return;
		}
		setDeleting(true);
		// The row's neighbor (below, else above) takes focus once it is gone.
		const items = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-roving-item]") ?? [])];
		const leaving = `session:${session.path}`;
		const index = items.findIndex(item => item.dataset.rovingItem === leaving);
		const neighbor = index === -1 ? undefined : (items[index + 1] ?? items[index - 1])?.dataset.rovingItem;
		const tab = tabForSession(session);
		const nativeOwner = nativeDeleteTargetOf(session.path, tab);
		try {
			// The tab showing the session closes as closing a tab does (the window's last tab gives way to the
			// empty start tab); no session replaces it. A tab whose unsaved Files edits ask first stays, and the
			// session with it.
			if (!(await useTabsStore.getState().closeDeletedSession(session.path, tab?.id))) {
				setPendingDelete(null);
				return;
			}
			// Main waits for that tab's omp to exit, then deletes the stored file (session-mutations.ts).
			await deleteSession(session.path, nativeOwner);
			if (neighbor) refocusRow.current = { key: neighbor, leaving };
			setPendingDelete(null);
		} catch (error) {
			if (ipcErrorCode(error) === "session_running") refuseRunning(session);
			else toastError({ title: t("sidebar.deleteFailed"), error });
		} finally {
			setDeleting(false);
		}
	};

	const confirmDeleteGroup = async (group: WorkspaceGroup, alsoSessions: boolean) => {
		setDeleting(true);
		try {
			await deleteProject({
				device: undefined,
				cwd: group.cwd,
				members: group.members,
				sessions: group.sessions,
				alsoSessions,
				isBusy: isSessionBusy,
				deleteSession,
			});
			setPendingDelete(null);
		} catch (error) {
			toastError({ title: t("sidebar.deleteFailed"), error });
		} finally {
			setDeleting(false);
		}
	};

	/** Delete several sessions one after another (the archived list, the picked rows); a running one stays. */
	const confirmDeleteRows = async (rows: readonly SidebarSession[]) => {
		setDeleting(true);
		const deleted: string[] = [];
		const running = rows.filter(isSessionBusy);
		try {
			for (const session of rows) {
				if (running.includes(session) || botRows.isHome(session.path)) continue;
				const tab = tabForSession(session);
				const nativeOwner = nativeDeleteTargetOf(session.path, tab);
				// eslint-disable-next-line no-await-in-loop -- sequential, keep FS load bounded
				if (!(await useTabsStore.getState().closeDeletedSession(session.path, tab?.id))) continue;
				// eslint-disable-next-line no-await-in-loop -- sequential, keep FS load bounded
				await deleteSession(session.path, nativeOwner);
				deleted.push(session.id);
			}
			setPendingDelete(null);
			setPicked(NO_PICKS);
			if (running.length > 0) toast({ variant: "warning", message: t("sidebar.menu.taskRunning") });
		} catch (error) {
			toastError({ title: t("sidebar.deleteFailed"), error });
		} finally {
			// Forget the ids whose files are gone, also when a later delete failed.
			if (deleted.length > 0) void useSidebarPrefs.getState().setSessionsArchived(deleted, false);
			setDeleting(false);
		}
	};

	/**
	 * ⌘/Ctrl-click adds a stored row of this computer to the picked rows or drops it, Shift-click picks the run from
	 * the last pick (else the current session); a plain click forgets them and opens the row. Orca
	 * worktree-list/navigation/use-selection.ts:66. Answers whether the click only picked.
	 */
	const pickRow = (session: SidebarSession, event: ReactMouseEvent, pickable: boolean): boolean => {
		const toggle = event.metaKey || event.ctrlKey;
		if (!pickable || !(toggle || event.shiftKey)) {
			if (picked.size > 0) setPicked(NO_PICKS);
			pickAnchor.current = pickable ? session.path : null;
			return false;
		}
		const paths = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-pickable]") ?? [])].map(
			row => row.dataset.sessionPath ?? "",
		);
		const anchor = pickAnchor.current ?? activeSessionKey;
		const from = anchor ? paths.indexOf(anchor) : -1;
		const to = paths.indexOf(session.path);
		if (event.shiftKey && from !== -1 && to !== -1) {
			const run = paths.slice(Math.min(from, to), Math.max(from, to) + 1);
			setPicked(new Set([...(toggle ? picked : []), ...run]));
			return true;
		}
		// The first ⌘-click keeps the row in view picked too, as Orca's selection starts from it.
		const shown = activeSessionKey !== undefined && paths.includes(activeSessionKey) ? [activeSessionKey] : [];
		const next = new Set(picked.size === 0 ? shown : picked);
		if (!next.delete(session.path)) next.add(session.path);
		pickAnchor.current = session.path;
		setPicked(next);
		return true;
	};

	const opensMenu = (event: ReactKeyboardEvent) =>
		event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey);

	// Roving focus: items render with tabIndex -1; the effect below makes the
	// remembered (else current, else first) item the list's single tab stop.
	const activeSessionKey = allSessions.find(isCurrentSession)?.path;
	const focused = sessionShown && botsShown && (!botsFolded || query) ? activeTab : undefined;
	const file = focused?.sessionPath ?? (focused && !focused.device ? activeSessionKey : undefined);
	const chatBot = focused
		? (botOfSession(bots, file, focused.device) ?? botOfFolder(bots, focused.cwd, focused.device))
		: undefined;
	const owner =
		chatBot ??
		(focused && file
			? bots.find(
					bot =>
						bot.device === focused.device &&
						(bot.workers ?? bot.workerLinks)?.some(worker => worker.session === file),
				)
			: undefined);
	const home =
		owner !== undefined &&
		((file !== undefined &&
			sameSessionPath(
				owner.home,
				file,
				sessionPathOptionsForPlatform(hosts.find(host => host.deviceId === owner.device)?.platform),
			)) ||
			(!owner.home && !focused?.sessionPath && chatBot === owner));
	const remoteDevice = !home && owner?.device && botMatches(owner, query) ? owner.device : undefined;
	const readRemote =
		remoteDevice !== undefined && hosts.some(host => host.deviceId === remoteDevice && host.state === "online");
	const { sessions: remoteSessions } = useSessionList("global", remoteDevice, { read: readRemote });
	const remoteProjects = useProjectList(remoteDevice, readRemote);
	const remotePlatform = hosts.find(host => host.deviceId === remoteDevice)?.platform;
	const currentBot = useMemo(() => {
		if (!owner || (!query && hidePausedBots && owner.paused)) return;
		const byName = botMatches(owner, query);
		if (home && (byName || homeTitle.toLocaleLowerCase().includes(query.toLocaleLowerCase()))) return owner;
		if (owner.device && !byName) return;
		// The same tree the Bots section draws (`sidebarBotProjection`, `RemoteBotChats`): a worker counts as nested only
		// while that section draws it under its bot's chat.
		const drawn = botChatsDrawn(owner, { folded: botsFolded, open: openBots }, query);
		const tree = remoteDevice
			? botTree(
					owner,
					profileScopedSessions(remoteSessions, remoteProjects),
					botTreeFacts(remoteProjects),
					sessionPathOptionsForPlatform(remotePlatform),
					query,
				)
			: localBotTree(owner);
		const children = drawn ? tree.children : new Map<string, readonly { path: string }[]>();
		const chats = tree.chats;
		if (!byName && !chats?.length) return;
		const nested = chats?.some(chat => chat.path === file || children.get(chat.path)?.some(row => row.path === file));
		if (nested) return !query && !openBots.includes(owner.id) ? owner : undefined;
		// An unlisted chat still has its bot. A worker without a listed opener stays in its project.
		return chatBot;
	}, [
		owner,
		query,
		hidePausedBots,
		remoteDevice,
		remoteSessions,
		remoteProjects,
		remotePlatform,
		localBotTree,
		homeTitle,
		home,
		file,
		openBots,
		botsFolded,
		chatBot,
	]);
	const selectionOf = useRowSelection(activeTabId, sessionShown, currentBot !== undefined);
	const activeRovingKey = currentBot
		? currentBot.device
			? `bot:${currentBot.device}:${currentBot.id}`
			: `bot:${currentBot.id}`
		: owner?.device && file
			? `device-session:${owner.device}:${file}`
			: activeSessionKey && `session:${activeSessionKey}`;
	const onListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		if (event.key === "Escape" && picked.size > 0) {
			event.preventDefault();
			setPicked(NO_PICKS);
			return;
		}
		if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
		const items = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-roving-item]") ?? [])];
		const index = items.indexOf(document.activeElement as HTMLElement);
		if (index === -1) return;
		event.preventDefault();
		const next =
			event.key === "Home"
				? 0
				: event.key === "End"
					? items.length - 1
					: Math.min(items.length - 1, Math.max(0, index + (event.key === "ArrowDown" ? 1 : -1)));
		const item = items[next];
		if (item) focusRovingItem(item);
	};
	// A session made current from outside the list (a title bar tab, the palette, a shortcut) brings its row into view
	// and outlines it once (Orca's reveal highlight). A pick in the list itself moves nothing: it is told by a press or
	// key in the list just before, since a click does not focus a button in WebKit (macOS's window).
	const revealed = useRef(activeRovingKey);
	const pickedInList = useRef(Number.NEGATIVE_INFINITY);
	useEffect(() => {
		if (revealed.current === activeRovingKey) return;
		revealed.current = activeRovingKey;
		const list = listRef.current;
		const picked = performance.now() - pickedInList.current < 5_000;
		pickedInList.current = Number.NEGATIVE_INFINITY;
		if (!list || !sessionShown || !activeRovingKey || picked || list.contains(document.activeElement)) return;
		const row = [...list.querySelectorAll<HTMLElement>("[data-roving-item]")]
			.find(item => item.dataset.rovingItem === activeRovingKey)
			?.closest<HTMLElement>(".omp-list-row");
		if (!row) return;
		row.scrollIntoView?.({ block: "nearest" });
		row.setAttribute("data-reveal", "");
		row.addEventListener("animationend", () => row.removeAttribute("data-reveal"), { once: true });
	}, [activeRovingKey, sessionShown]);
	// Reveal current (Orca's `ScrollToCurrentWorkspaceToolbarButton`, worktree-list/navigation/
	// ScrollToCurrentWorkspaceToolbarButton.tsx:30-71, a palette command here): opens what hides the focused session's
	// row (a filter, its device section, its project or Chats, Archived) and brings the row into view with the reveal
	// outline.
	const revealCurrentRow = () => {
		const tabs = useTabsStore.getState();
		const tab = tabs.tabs.find(candidate => candidate.id === tabs.activeTabId);
		if (!tab) return;
		const folds = useSidebarFolds.getState();
		const device = tab.device ?? LOCAL_DEVICE;
		setFilter("");
		if (folds.devices[device]) folds.setDeviceFolded(device, false);
		if (tab.kind === "chat") {
			if (folds.chats[device]) folds.setChatsFolded(device, false);
		} else if (tab.device) {
			const project = useSidebarProjects.getState().lists[tab.device]?.worktrees?.[tab.cwd] ?? tab.cwd;
			if (folds.deviceGroups[deviceGroupKey(tab.device, project)])
				folds.setDeviceGroupFolded(tab.device, project, false);
		} else {
			const group = allGroups.find(candidate => candidate.members.includes(tab.cwd));
			if (group && isCollapsed(group)) folds.setGroupFolded(group.cwd, false);
			const current = allSessions.find(isCurrentSession);
			if (current && archivedIds.has(current.id)) setArchivedOpen(true);
		}
		setRevealAsked(asked => asked + 1);
	};
	// The row a reveal asked for, once the unfolding it made is drawn.
	const [revealAsked, setRevealAsked] = useState(0);
	useEffect(() => {
		if (revealAsked === 0) return;
		const row = listRef.current?.querySelector<HTMLElement>("[data-current]")?.closest<HTMLElement>(".omp-list-row");
		if (!row) return;
		row.scrollIntoView?.({ block: "center" });
		row.setAttribute("data-reveal", "");
		row.addEventListener("animationend", () => row.removeAttribute("data-reveal"), { once: true });
	}, [revealAsked]);
	const foldEveryProject = (folded: boolean) => {
		const folds = useSidebarFolds.getState();
		folds.setGroupsFolded(
			groups.map(group => group.cwd),
			folded,
		);
		const lists = useSidebarProjects.getState().lists;
		for (const host of sectionHosts)
			folds.setGroupsFolded(
				(lists[host.deviceId]?.projects ?? []).map(project => project.path),
				folded,
				host.deviceId,
			);
	};
	const sidebarRequest = useSidebarRequest(s => s.request);
	// biome-ignore lint/correctness/useExhaustiveDependencies: a request is taken once, with the list as drawn now.
	useEffect(() => {
		if (!sidebarRequest) return;
		useSidebarRequest.setState({ request: null });
		if (sidebarRequest === "reveal-current") revealCurrentRow();
		else if (sidebarRequest === "clone") setCloning(true);
		else foldEveryProject(sidebarRequest === "fold-projects");
	}, [sidebarRequest]);
	const [cloning, setCloning] = useState(false);
	const projectDialog = useSidebarRequest(s => s.dialog);
	// After render, exactly one roving item is tabbable: the remembered one,
	// else the current session, else the first row. Its row's ⋯ (or a section header's own action, such as the Chats
	// section's New chat) is the next tab stop (focus-within reveals it), so Tab then Enter opens or runs it.
	useEffect(() => {
		const items = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-roving-item]") ?? [])];
		if (items.length === 0) return;
		const preferred =
			items.find(item => item.dataset.rovingItem === focusKey) ??
			items.find(item => item.dataset.rovingItem === activeRovingKey) ??
			items[0];
		for (const item of items) {
			item.tabIndex = item === preferred ? 0 : -1;
			const menu =
				item.closest(".omp-list-row")?.querySelector<HTMLElement>("[data-sidebar-row-menu]") ??
				item.parentElement?.querySelector<HTMLElement>(":scope > [data-roving-action]");
			if (menu) menu.tabIndex = item === preferred ? 0 : -1;
		}
	});
	// Hand focus back to the list when the focused control goes away: a rename
	// field ended by keyboard (back to its row), or a deleted row (on to its
	// neighbor; the confirm dialog hands focus back to the row it is removing).
	useEffect(() => {
		const pending = refocusRow.current;
		if (!pending || rename !== null || renamingGroupCwd !== null || pendingDelete !== null) return;
		refocusRow.current = null;
		const active = document.activeElement;
		const leaving = active instanceof HTMLElement && active.dataset.rovingItem === pending.leaving;
		if (active && active !== document.body && !leaving) return;
		const target = [...(listRef.current?.querySelectorAll<HTMLElement>("[data-roving-item]") ?? [])].find(
			item => item.dataset.rovingItem === pending.key,
		);
		if (target) focusRovingItem(target);
	});

	/** What a session row says about the session's run: one computation for a row and for a child of its family. */
	const sessionRowState = (session: SidebarSession) => {
		const tab = tabForSession(session);
		// Every pane of the split on screen reads as selected; the focused one adds a cue (data-pane-focus).
		const { current: isCurrent, inSplit: inVisibleSplit, selected: active } = selectionOf(tab?.id);
		const indexed = session.liveTabId === undefined;
		// What this computer runs of it (its summary: any window's tab, or one it runs for a paired device), the same on
		// every window and phone page whatever tab events each happened to receive.
		const summary = summaryFor(session);
		const run = sessionRun(session);
		// Its own prompt first; a child of its waiting next (the family's own rows say which).
		const waiting: AttentionKind | undefined =
			run.ask ?? (!run.down && tab && childrenWaitingOf.has(tab.id) ? "childWaiting" : undefined);
		const { settling, done: unseen } = run;
		const running = rowWorking(run, session);
		const failed =
			!waiting &&
			!running &&
			(run.signal ? run.signal.labelKey === "titlebar.status.error" : session.status === "error");
		const done = !waiting && !failed && unseen;
		const openElsewhere = tab !== undefined && !isCurrent && !inVisibleSplit;
		// Display evidence of a close never changes the delete guard.
		const busy = isAsk(waiting) || run.running || (run.signal?.active ?? session.status === "pending");
		const waitingLabel = waiting ? t(ATTENTION_LABEL_KEY[waiting]) : null;
		const statusLabel =
			waitingLabel ??
			(running
				? t("sidebar.signal.running")
				: failed
					? [t("sidebar.row.failed"), run.reason].filter(Boolean).join(": ")
					: done
						? t("tabs.done")
						: openElsewhere
							? t("sidebar.row.open")
							: null);
		return {
			run,
			isCurrent,
			tab,
			summary,
			active,
			indexed,
			waiting,
			running,
			settling,
			failed,
			done,
			openElsewhere,
			busy,
			waitingLabel,
			statusLabel,
		};
	};
	const renderRenameField = (
		session: SidebarSession,
		key: string,
		tabId: string | undefined,
		indent: string,
		bot?: BotRecord,
	) => (
		<div
			className={cx("omp-sidebar-session-rename grid content-center py-0.5 pr-1", indent)}
			data-flip-key={`session:${session.path}`}
			key={bot ? renameKey : (session.sessionRef ?? session.path)}
		>
			<SidebarRenameField
				ref={rename?.inputRef}
				onCancel={() => {
					refocusRow.current = { key };
					setRename(null);
				}}
				onChange={setRenameDraft}
				onCommit={(value, via) => commitRename(session, tabId, value, via, bot)}
				onGenerated={title => {
					// The omp saved it: show it in the owning tab's title bar and close the field.
					const store = sessionRuntimeStore<SessionStore>(tabId ?? null, "session");
					if (store?.getState().sessionId === session.id) store.setState({ sessionName: title });
					setRename(null);
					refocusRow.current = { key };
				}}
				tabId={bot ? currentBotChat(bot, session.path)?.tab?.id : tabId}
				value={renameDraft}
			/>
		</div>
	);
	/** One session its agent opened, as a one-line child under the session that opened it. */
	const familyChildFor = (child: SidebarSession): FamilyOpened => {
		const key = `session:${child.path}`;
		const row = sessionRowState(child);
		const origin = projectName(child.cwd);
		const folderMissing = missingFolders.has(child.path);
		const openTabId = row.tab?.id;
		// An opened session reads as its task until it has a title, even when the index lists it without its first
		// message yet; a closed one keeps the title main recorded.
		const childParts = sessionDisplayParts(
			{ ...child, autoTitle: row.tab?.autoTitle === undefined ? child.autoTitle : (row.tab.autoTitle ?? undefined) },
			"",
		);
		const title =
			childParts.title ||
			row.tab?.task ||
			closedTitleOf.get(child.path) ||
			t(row.indexed ? "sidebar.untitled" : "sidebar.newSession");
		const deletable = row.indexed && !row.busy;
		const lastRun = row.tab?.lastRun;
		// Main's review item is the session's, by its file, whatever tab holds it: a tab the person opens on it (a click)
		// is no tab main listed, and looking it up by tab read the child "done" and hid it the moment it was selected.
		const review = reviewOfPath.get(reviewKey(undefined, child.path));
		// No tab here and nothing this computer runs of it: another computer's window holds it, and that item says how it is.
		const elsewhere = row.tab === undefined && row.summary === undefined ? review : undefined;
		const failed =
			row.failed ||
			child.childProblem === "failed" ||
			(child.personClosedChild === true && (child.status === "aborted" || child.status === "error")) ||
			review?.failed === true ||
			lastRun?.stopReason === "error" ||
			lastRun?.stopReason === "aborted";
		const status = openedChildStatus({
			// Only the child's own question or approval waits; its waiting child is its own.
			waiting: isAsk(row.waiting) || elsewhere?.waiting === true,
			running: elsewhere ? elsewhere.state === "running" : row.running,
			finished: elsewhere
				? elsewhere.state !== "running"
				: lastRun !== undefined ||
					child.personClosedChild === true ||
					closedTitleOf.has(child.path) ||
					(row.tab === undefined && row.summary === undefined) ||
					(!row.busy && child.messageCount >= 2),
			failed,
			unmerged: reviewUnmerged(review) || child.childProblem === "unmerged",
		});
		const statusLabel =
			status === "failed"
				? t("sidebar.row.failed")
				: status === "unmerged"
					? t("sidebar.family.readyToMerge")
					: status === "done"
						? t("tabs.done")
						: status === "waiting" && !isAsk(row.waiting)
							? t(ATTENTION_LABEL_KEY.question)
							: status === "running" && !row.running
								? t("sidebar.signal.running")
								: (row.statusLabel ?? "");
		// What it runs on: main's push for an open one, else what main recorded when it closed it.
		const model = (childUsage[child.path] ?? closedChildren.find(row => row.path === child.path))?.model;
		return {
			key: child.path,
			kind: row.tab?.worktree !== undefined || origin.worktree ? "worktree" : "session",
			status,
			ask: isAsk(row.waiting) ? row.waiting : undefined,
			state: status ? CHILD_TOKEN[status] : null,
			stateLabel: statusLabel,
			title,
			auto: childParts.auto,
			// A running child's token is the working arc (`FamilyStatus`); its age comes back when it stops.
			age:
				row.indexed && status !== "running" ? (
					<TimeAgo className="text-(--sc-text-subtle)" iso={child.modified} />
				) : undefined,
			// The one line has no room for the status in words, the folder or the model: they are the tooltip.
			tooltip: [
				combinedTitle({ title, auto: childParts.auto }),
				statusLabel,
				origin.tooltip,
				folderMissing ? t("sidebar.folderMissingTip", { folder: child.cwd }) : null,
				model,
			]
				.filter(Boolean)
				.join("\n"),
			selected: row.active,
			onOpen: () => openSession(child),
			renaming: renamingSessionKey === key ? renderRenameField(child, key, openTabId, "pl-3.5") : undefined,
			buttonProps: {
				tabIndex: -1,
				"data-roving-item": key,
				onFocus: () => setFocusKey(key),
				onKeyDown: event => {
					if (opensMenu(event)) {
						event.preventDefault();
						setSessionMenu({ anchor: anchorBelow(event.currentTarget), session: child });
					} else if (event.key === "F2" && row.indexed) {
						event.preventDefault();
						startRename(child);
					} else if (event.key === "Delete" && deletable) {
						event.preventDefault();
						setPendingDelete({ kind: "session", session: child });
					}
				},
			},
			rowProps: {
				draggable: openTabId !== undefined && !row.isCurrent,
				onDragStart: event => {
					if (!openTabId) return;
					event.dataTransfer.effectAllowed = "move";
					hideNativeDragImage(event.dataTransfer);
					window.dispatchEvent(new CustomEvent("omp:tab-drag", { detail: { tabId: openTabId } }));
				},
				onDragEnd: () => window.dispatchEvent(new CustomEvent("omp:tab-drag", { detail: { tabId: null } })),
				onContextMenu: event => setSessionMenu({ anchor: anchorFromEvent(event), session: child }),
				"data-active": row.active,
				"data-current": row.isCurrent || undefined,
				"data-live": row.indexed ? undefined : true,
				"data-session-kind": child.kind ?? "agent",
				"data-session-path": child.path,
				"data-folder-missing": folderMissing || undefined,
				"data-sidebar-opened-session": true,
				"data-signal":
					status === "waiting"
						? "waiting"
						: status === "running"
							? "running"
							: status === "failed"
								? "error"
								: undefined,
				"data-child-status": status ?? undefined,
			},
		};
	};

	/**
	 * A session on a paired device as one family row, from the tab here or a stand-in for one another view of its
	 * computer holds (`remoteOpenedTab`): one this computer's agent opened there, one a device's own agent opened (in
	 * its section), or one a host's agent opened here (`here`, in that host's section). Named by its device.
	 */
	/** A remote family row's run: the row rule over the summary of the computer it runs on (this one, for a session a host opened here). */
	const remoteChildRun = (tab: SessionTab, here: boolean) =>
		summaryRowState(
			tab.sessionPath
				? allSummaries[here ? LOCAL_SUMMARIES : (tab.device ?? "")]?.sessions.find(
						summary => summary.sessionPath === tab.sessionPath,
					)
				: undefined,
		);
	const remoteFamilyChildFor = (tab: SessionTab): FamilyOpened => {
		// Two paired devices can keep a session at the same path: the row's identity names the device too.
		const id = `device:${tab.device ?? ""}:${tab.sessionPath ?? `tab:${tab.id}`}`;
		const key = `session:${id}`;
		const host = hosts.find(entry => entry.deviceId === tab.device);
		const here = hosts.some(entry => entry.remoteOpened?.some(opened => opened.here && opened.tabId === tab.id));
		const review = tab.sessionPath
			? reviewOfPath.get(reviewKey(here ? undefined : tab.device, tab.sessionPath))
			: undefined;
		const failed =
			review?.failed === true ||
			isTabFailed(tab) ||
			tab.lastRun?.stopReason === "error" ||
			tab.lastRun?.stopReason === "aborted";
		const run = remoteChildRun(tab, here);
		const waiting = run.waiting || review?.waiting === true;
		const status = openedChildStatus({
			waiting,
			running: run.running,
			finished: tab.lastRun !== undefined,
			failed,
			unmerged: reviewUnmerged(review),
		});
		const device = (here ? selfName : host?.name) ?? tab.device ?? "";
		const title = tab.title || tab.task || t("sidebar.newSession");
		const auto = tab.title ? sessionTitleParts(tab.title, tabAutoTitle(tab, listedRowOf(tab))).auto : undefined;
		const statusLabel =
			status === "failed"
				? t("sidebar.row.failed")
				: status === "unmerged"
					? t("sidebar.family.readyToMerge")
					: status === "waiting"
						? t(ATTENTION_LABEL_KEY[run.ask ?? "question"])
						: status === "running"
							? t("sidebar.signal.running")
							: status === "done"
								? t("tabs.done")
								: t("sidebar.row.open");
		const model = childUsage[tab.sessionPath ?? tab.id]?.model;
		return {
			key: id,
			kind: tab.worktree !== undefined ? "worktree" : "session",
			status,
			ask: run.ask,
			state: status ? CHILD_TOKEN[status] : null,
			stateLabel: statusLabel,
			title,
			auto,
			device,
			tooltip: [combinedTitle({ title, auto }), statusLabel, `${device} · ${tab.cwd}`, model]
				.filter(Boolean)
				.join("\n"),
			selected: selectionOf(tab.id).selected,
			// A stand-in has no tab here: its session opens as any row of its computer's does.
			onOpen: () => {
				useUiStore.getState().closeDestination();
				void (tabs.some(entry => entry.id === tab.id)
					? useTabsStore.getState().switchTab(tab.id)
					: openTab({ cwd: tab.cwd, sessionPath: tab.sessionPath, ...(here ? {} : { device: tab.device }) }));
			},
			buttonProps: {
				tabIndex: -1,
				"data-roving-item": key,
				onFocus: () => setFocusKey(key),
				onKeyDown: event => {
					const anchor = anchorFromMenuKey(event);
					if (anchor) openRemoteChildMenu(tab, here, anchor);
				},
			},
			rowProps: {
				onContextMenu: event => openRemoteChildMenu(tab, here, anchorFromEvent(event)),
				"data-active": selectionOf(tab.id).selected,
				"data-session-path": tab.sessionPath ?? `tab:${tab.id}`,
				"data-sidebar-opened-session": true,
				"data-device": tab.device,
				"data-signal": waiting ? "waiting" : run.running ? "running" : status === "failed" ? "error" : undefined,
				"data-child-status": status ?? undefined,
			},
		};
	};

	/**
	 * A remote family row's menu. A session a host's agent opened here is this computer's: its listed row's own menu
	 * (Show in folder included). One on a paired device is that device's: open in a window there, the tab's items while a
	 * tab here holds it, copy its title and its path (or ID) there; no folder of this computer is shown for it. Open in
	 * new window only where this computer reaches that device (paired and online): a host's child on a third computer
	 * this one is not paired with copies, and opens from its row. Drawn from the live tab and summary on every render, so
	 * a child that starts running while the menu is open disables Close session at once; the close itself still asks
	 * main to refuse a busy tab (`rejectIfBusy`).
	 */
	const openRemoteChildMenu = (tab: SessionTab, here: boolean, anchor: ContextMenuAnchor) => {
		const listed = here && tab.sessionPath ? allSessions.find(row => row.path === tab.sessionPath) : undefined;
		if (listed) setSessionMenu({ anchor, session: listed });
		else setRemoteChildMenu({ anchor, tab, here });
	};
	const remoteChildMenuItems = (opened: SessionTab, here: boolean): ContextMenuItem[] => {
		const { split, activeTabId: focusedId } = useTabsStore.getState();
		const open = tabs;
		const live = open.find(entry => entry.id === opened.id);
		const held = live !== undefined;
		const tab = live ?? opened;
		const busy =
			remoteChildRun(tab, here).signal?.active === true ||
			(live !== undefined && live.status !== "asleep" && tabSignalPresentation(live).active);
		const sessionPath = tab.sessionPath;
		const shownTitle = tab.title || tab.task;
		const reachable = here || hosts.some(host => host.deviceId === tab.device && host.state === "online");
		const then = (run: () => void) => () => {
			setRemoteChildMenu(null);
			run();
		};
		return sessionMenuItems({
			facts: {
				stored: sessionPath !== undefined,
				deletable: false,
				hasTab: held,
				busy,
				tabFocused: held && tab.id === focusedId,
				tabInSplit: held && split !== null && splitTabIds(split).includes(tab.id),
				splitShown: split !== null,
				unread: tab.unreadDone === true,
				canCloseTab: open.filter(entry => !entry.ghost).length > 1,
				chat: tab.kind === "chat",
				pinned: false,
				archived: false,
				agentHidden: false,
				canMoveUp: false,
				canMoveDown: false,
				idOnly: sessionPath !== undefined && isNonFileSessionKey(sessionPath),
			},
			actions: {
				...(shownTitle ? { copyTitle: then(() => void copyText(shownTitle)) } : {}),
				...(sessionPath && reachable
					? {
							openWindow: then(
								() =>
									void window.omp.sessions
										.openInNewWindow({
											sessionPath,
											cwd: tab.cwd,
											kind: tab.kind,
											...(here ? {} : { device: tab.device }),
										})
										.then(
											ok => {
												if (!ok) toast({ variant: "error", message: t("sidebar.openFailed") });
											},
											error => toastError({ title: t("sidebar.openFailed"), error }),
										),
							),
						}
					: {}),
				...(sessionPath
					? {
							copyPath: then(() => void copyText(sessionPath)),
							// Only a file on this computer opens in this computer's file manager.
							...(here ? { reveal: then(() => void revealPath(sessionPath)) } : {}),
						}
					: {}),
				...(held
					? {
							splitTab: placement =>
								then(() => {
									useUiStore.getState().closeDestination();
									void useTabsStore.getState().splitTab(tab.id, placement);
								})(),
							unsplit: then(() => void useTabsStore.getState().unsplit(tab.id)),
							markUnread: then(() => useTabsStore.getState().markUnread(tab.id)),
							closeTab: then(() => performTabClose(tab, { rejectIfBusy: true })),
						}
					: {}),
			},
			t,
			altHint: !touchInput,
		});
	};

	/**
	 * What a folded section says of a session (`fold-summary.ts`): its row's own token, then each session its agent
	 * opened, this computer's and a paired device's, by its family row's.
	 */
	const sessionFoldSignals = (session: SidebarSession): (FoldSignal | null)[] => [
		sessionFoldSignal(sessionRowState(session)),
		...(familyChildrenOf.get(session.path) ?? []).map(child => childFoldSignal(familyChildFor(child))),
		...(remoteChildrenOf.get(session.path) ?? []).map(tab => childFoldSignal(remoteFamilyChildFor(tab))),
	];
	/** A project's sessions and the opened ones no opener row holds (`loose`, its own rows). */
	const groupFoldSignals = (group: WorkspaceGroup, loose: readonly FamilyOpened[]): (FoldSignal | null)[] => [
		...group.sessions.flatMap(session => sessionFoldSignals(session)),
		...loose.map(childFoldSignal),
	];
	/** An archived row shows no family: its own token alone. */
	const archivedFoldSignals = () => archivedRows.map(session => sessionFoldSignal(sessionRowState(session)));
	/** A group's loose children that show: the ones that need a look, and any a tab holds, in the place they have. */
	const looseOf = (group: RowGroup) =>
		group.folded
			.map(child => ({ ...familyChildFor(child), held: looseChildHeld(child, rows.held, localTabs) }))
			.filter(isShownOpened);
	/** This device's whole list, while its section is folded: every project, the chats, the archive. A
	 * filter shows every match under it: its rows say it. */
	const localFoldSummary = () =>
		foldSummary(
			query
				? []
				: [
						...groups.flatMap(group => groupFoldSignals(group, looseOf(group))),
						...chatSessions.flatMap(session => sessionFoldSignals(session)),
						...archivedFoldSignals(),
					],
		);

	/** A session row's menu: the one builder (session-menu.ts) given what this computer's list knows and can do. */
	const rowMenuItems = (session: SidebarSession, anchor: ContextMenuAnchor): ContextMenuItem[] => {
		const targetTab = tabForSession(session);
		const { split } = useTabsStore.getState();
		const list = sessionListOf(session);
		// Every action closes the menu first.
		const then = (run: () => void) => () => {
			setSessionMenu(null);
			run();
		};
		return sessionMenuItems({
			facts: {
				stored: session.liveTabId === undefined,
				deletable:
					!botRows.isHome(session.path) &&
					(session.liveTabId === undefined || canDeleteSessionRow(session.path, targetTab)),
				hasTab: targetTab !== undefined,
				busy: isSessionBusy(session),
				tabFocused: targetTab !== undefined && targetTab.id === activeTabId,
				tabInSplit: targetTab !== undefined && split !== null && splitTabIds(split).includes(targetTab.id),
				splitShown: split !== null,
				unread: targetTab?.unreadDone === true,
				canCloseTab: tabs.filter(tab => !tab.ghost).length > 1,
				chat: session.kind === "chat",
				pinned: pinnedSessions.includes(session.path),
				archived: archivedIds.has(session.id),
				agentHidden: agentHidden.includes(session.path),
				canMoveUp: canMoveWithin(list, session.path, -1),
				canMoveDown: canMoveWithin(list, session.path, 1),
				...(targetTab ? { ports: portsByTab[targetTab.id] ?? [] } : {}),
				idOnly: isNonFileSessionKey(session.path),
				native: isNativeSessionId(session.path),
			},
			actions: {
				openSplit: then(() => void openSessionInSplit(session)),
				openWindow: then(() => void openSessionInNewWindow(session)),
				...(targetTab
					? {
							splitTab: placement =>
								then(() => {
									useUiStore.getState().closeDestination();
									void useTabsStore.getState().splitTab(targetTab.id, placement);
								})(),
							unsplit: then(() => void useTabsStore.getState().unsplit(targetTab.id)),
							markUnread: then(() => useTabsStore.getState().markUnread(targetTab.id)),
							closeTab: then(() => performTabClose(targetTab)),
						}
					: {}),
				rename: !session.device && botRows.isHome(session.path) ? undefined : then(() => startRename(session)),
				togglePin: then(() => {
					const pinned = !pinnedSessions.includes(session.path);
					useSidebarPrefs.getState().toggleSessionPin(session.path);
					const failed = () => toast({ variant: "warning", message: t("sidebar.pinSyncFailed") });
					void tabRpc.setSessionPinned(session.id, pinned).then(response => {
						if (!response.success) failed();
					}, failed);
				}),
				...(list
					? {
							moveUp: then(() => void moveSession(session, -1)),
							moveDown: then(() => void moveSession(session, 1)),
						}
					: {}),
				moveToProject: () => {
					setMoveMenu({ anchor, session });
					setSessionMenu(null);
				},
				// A bot's own chat is not handed to a bot; a session on a paired host has no opener here (R91).
				...(botsShown && !botFolders.has(session.cwd) && session.device === undefined
					? {
							handToBot: then(() =>
								openBotDialog({
									kind: "hand",
									tabId: targetTab?.id ?? "",
									title: sessionDisplayTitle(session, ""),
								}),
							),
						}
					: {}),
				toggleArchive: then(() => setArchived([session], !archivedIds.has(session.id))),
				...(session.device === undefined
					? {
							toggleAgentHidden: then(() => void useSidebarPrefs.getState().toggleAgentHidden(session.path)),
							links: then(() => setLinksFor(session.path)),
							// Only where this computer is paired with another; offline ones are left out.
							...(hosts.length > 0
								? {
										handOff: {
											hosts: hosts
												.filter(host => host.state === "online")
												.map(host => ({ id: host.deviceId, name: host.name })),
											run: (id: string) =>
												then(() => {
													const host = hosts.find(view => view.deviceId === id);
													if (host) void handOffStoredSession(session, { id, name: host.name });
												})(),
										},
									}
								: {}),
							...(session.liveTabId === undefined
								? {
										setEmoji: then(() =>
											openProjectDialog({
												kind: "emoji",
												path: session.path,
												name: sessionDisplayTitle(session, t("sidebar.untitled")),
											}),
										),
										setParent: then(() =>
											openProjectDialog({
												kind: "parent",
												path: session.path,
												name: sessionDisplayTitle(session, t("sidebar.untitled")),
												candidates: codeSessions
													.filter(
														other =>
															other.cwd === session.cwd &&
															other.path !== session.path &&
															other.liveTabId === undefined &&
															rows.rootOf.get(other.path) !== session.path,
													)
													.map(other => ({
														path: other.path,
														title: sessionDisplayTitle(other, t("sidebar.untitled")),
													})),
											}),
										),
									}
								: {}),
							...(rows.rootOf.has(session.path)
								? {
										removeParent: then(
											() => void useSidebarPrefs.getState().setEntry("sessionParents", session.path, ""),
										),
									}
								: {}),
						}
					: {}),
				copyTitle: then(() => void copyText(sessionDisplayLabel(session, t("sidebar.untitled")))),
				// A tab's row before its first write has no file yet (`tab:<id>`): nothing to copy.
				...(session.path.startsWith("tab:") ? {} : { copyPath: then(() => void copyText(session.path)) }),
				reveal: then(() => void revealSession(session)),
				saveBundle: anonymized =>
					then(() => {
						if (targetTab)
							void saveDiagnosticBundle(
								{ tabId: targetTab.id, title: sessionDisplayTitle(session, "") },
								anonymized,
							);
					})(),
				remove: then(() => setPendingDelete({ kind: "session", session })),
				...(targetTab
					? {
							openPort: port =>
								then(() => {
									const worktree =
										targetTab.worktree?.path ?? (projectName(session.cwd).worktree ? session.cwd : null);
									void import("../../../lib/session-port-actions")
										.then(actions => actions.openSessionPort(targetTab.id, port, worktree))
										.catch((error: unknown) => toastError({ title: t("sidebar.ports.openFailed"), error }));
								})(),
							stopPort: (process, port) =>
								then(() => {
									import("../../../lib/session-port-actions")
										.then(actions => actions.endSessionPort(targetTab.id, process))
										.then(
											ended =>
												toast(
													ended
														? { variant: "success", message: t("sidebar.ports.stopped", { port }) }
														: { variant: "warning", message: t("sidebar.ports.stopFailed", { port }) },
												),
											(error: unknown) =>
												toastError({ title: t("sidebar.ports.stopFailed", { port }), error }),
										);
								})(),
						}
					: {}),
			},
			t,
			altHint: !touchInput,
		});
	};

	/** `archived`: a row of the Archived section. */
	const renderSessionRow = (session: SidebarSession, nested = false, variant?: "archived" | BotRecord) => {
		const key = `session:${session.path}`;
		// It left while the person points at the list: its place stays, empty, until the pointer leaves.
		if (session.departed)
			return (
				<div
					aria-hidden
					className="py-1"
					data-flip-key={key}
					data-sidebar-gap="session"
					key={session.sessionRef ?? session.path}
				/>
			);
		const {
			run,
			isCurrent,
			tab,
			active,
			indexed,
			waiting,
			summary,
			running,
			settling,
			failed,
			done,
			busy,
			waitingLabel,
			statusLabel,
		} = sessionRowState(session);
		doneNow.current.set(session.path, done);
		// The sessions this one's agent opened nest under it, one indent level in, like its subagents.
		const opened =
			variant === "archived"
				? []
				: [
						...(familyChildrenOf.get(session.path) ?? [])
							.filter(child => !botProjection.nested.has(child.path))
							.map(child => familyChildFor(child)),
						...(remoteChildrenOf.get(session.path) ?? []).map(child => remoteFamilyChildFor(child)),
					];
		// The name the running omp reports (its summary) outranks the index's, which follows the journal later.
		const bot = typeof variant === "object" ? variant : undefined;
		const homeChat = !session.device && botRows.isHome(session.path);
		const shownParts = homeChat
			? { title: homeTitleOf(session.path) }
			: sessionDisplayParts(
					{
						...session,
						...(summary?.title ? { title: summary.title } : {}),
						autoTitle: summary
							? summary.autoTitle
							: tab?.autoTitle === undefined
								? session.autoTitle
								: (tab.autoTitle ?? undefined),
					},
					"",
				);
		// A row with no name reads as its task, else a placeholder.
		const titleParts: TitleParts = shownParts.title
			? shownParts
			: {
					title:
						tab?.task ||
						(bot ? t("bots.chats.untitled") : indexed ? t("sidebar.untitled") : t("sidebar.newSession")),
				};
		const title = combinedTitle(titleParts);
		const fork = sessionForkOrigin(session, sessionsByPathOrId);
		const pinned = pinnedSessions.includes(session.path);
		const openMenu = (anchor: ContextMenuAnchor) =>
			bot ? chatMenu.open({ anchor, bot, session }) : setSessionMenu({ anchor, session });
		// A bot's chats have no archive or project bulk actions.
		const pickable = !bot && !homeChat && indexed && session.device === undefined;
		const canRename = !homeChat && (bot ? canRenameBotChat(session.path, !!tab) : indexed);
		const deletable = !homeChat && (indexed || canDeleteSessionRow(session.path, tab)) && !busy;
		const tabIndex = -1;
		if (
			!homeChat &&
			(bot ? sameSessionPath(editingBotChat(bot, rename?.chat), session.path) : renamingSessionKey === key)
		)
			return renderRenameField(session, key, tab?.id, nested ? "omp-sidebar-session-rename-nested" : "pl-1", bot);
		// What a session in a linked worktree is for (parallel work, a branch): its tooltip and
		// screen-reader text say it. git's answer, else (a worktree being made) the tab's binding.
		const chat = session.kind === "chat";
		const shownFolder = projectName(session.cwd);
		const origin = chat
			? null
			: (shownFolder.worktree ??
				(tab?.worktree
					? {
							project: "",
							root: tab.worktree.baseCwd,
							worktree: {
								kind: worktreeKindOf(tab.worktree.branch),
								branch: tab.worktree.branch,
								slug: tab.worktree.name,
							},
						}
					: null));
		const worktree = origin?.worktree
			? { kind: origin.worktree.kind, label: worktreeLabel(origin, agentLabel) }
			: null;
		// The picture and the second line's branch: what this computer read of the session's checkout
		// (`stores/session-targets.ts`), until it answers what this view's git said of the folder.
		const target = chat
			? null
			: resolveRowTarget(sessionTargets, undefined, session.path, targetFromOrigin(origin, shownFolder.name));
		// Two fixed lines (the owner's approved design, 15 Nov 2026): the title alone on the first; the state, the
		// checkout's branch, the family count and the one ⋯ on the second. The state is also the title sweeping
		// (`SessionLiveTitle`) or the left-edge bar (sidebar.css `data-signal`), its words the tooltip and screen-reader
		// text. Anything that needs the person is the warning signal; a failed run is the danger one.
		const signal = waiting ? "waiting" : running ? "running" : failed ? "error" : undefined;
		// One small mark before the state: a pin or a fork. An unseen finish is the status lane's ✓.
		const marker: ReactNode = pinned ? (
			<Pin aria-label={t("sidebar.pinned")} className="size-(--sc-icon-sm)" />
		) : fork ? (
			<GitFork aria-hidden className="size-(--sc-icon-sm)" data-sidebar-fork />
		) : null;
		const openTabId = tab?.id;
		const branchRow: BranchRow | null =
			target?.root && target.head?.kind === "branch" ? { root: target.root, branch: target.head.name } : null;
		if (branchRow) {
			shownBranches.push(branchRow);
			// An open tab's row is in the minute tier, the current one first.
			if (isCurrent) selectedBranches.unshift(branchRow);
			else if (tab) selectedBranches.push(branchRow);
		}
		const pr = branchPrOf(branchPrs, branchRow);
		const prWords = pr ? branchPrWords(t, pr) : null;
		const linkWords =
			indexed && session.device === undefined ? sessionLinksWords(t, sessionLinks[session.path] ?? []) : null;
		const portWords = openTabId ? sessionPortsWords(t, portsByTab[openTabId] ?? []) : null;
		const folderMissing = missingFolders.has(session.path);
		// The leading status lane (Orca's, the owner's decision of 25 Nov 2026): what needs the person, a failure, the
		// working arc while the session or anything it started works, an unseen finish, its branch's pull request.
		const runningOpened = opened.filter(child => child.status === "running").length;
		const workingAgents = workingAgentCount(summary?.agents ?? []);
		const lane = laneState({
			run: { ...run, failed, done },
			attention: waiting,
			live: sessionLive({
				agents: workingAgents,
				opened: runningOpened,
				running: signal === "running",
				settling,
				waiting: false,
			}),
			stopped: tab?.lastRun?.stopReason === "aborted",
			pullRequest: pr?.state === "OPEN",
			open: tab !== undefined,
		});
		const waitingBadge = waiting ? (
			<Badge className="omp-sidebar-approval" variant="attention">
				{/* The glyph stays when the word has no room left beside the title (it truncates, then hides). */}
				<AlertTriangle aria-hidden className="size-(--sc-icon-sm) shrink-0" />
				<span className="min-w-0 truncate" title={waitingLabel ?? undefined}>
					{waitingLabel}
				</span>
			</Badge>
		) : null;
		const rowTip = [
			title,
			worktree?.label,
			fork?.tooltip,
			statusLabel,
			tab && tabAccounts[tab.id]?.length
				? t("sidebar.row.accountTip", { account: tabAccounts[tab.id]?.join(", ") ?? "" })
				: null,
			target ? t("sidebar.row.repositoryTip", { name: target.name }) : null,
			target?.head ? headWords(t, target.head).tip : null,
			prWords,
			linkWords,
			portWords,
			folderMissing ? t("sidebar.folderMissingTip", { folder: session.cwd }) : null,
			indexed ? formatClock(session.modified) : null,
		]
			.filter(Boolean)
			.join("\n");
		// The age slot: the waiting token (a mark that stays), else the time since it last did something.
		const age = waiting || !indexed ? null : <TimeAgo className="text-(--sc-text-subtle)" iso={session.modified} />;
		// On a touch screen a swipe uncovers the row's everyday actions, taken from its own menu (session-menu.ts).
		const swipe = touchInput && !bot ? sessionSwipeItems(rowMenuItems(session, { x: 0, y: 0 })) : {};
		return (
			<Fragment key={session.sessionRef ?? session.path}>
				<SwipeActions {...swipe}>
					<ListRow
						leading={
							<span className="omp-session-leading">
								<SessionStatusLane
									fresh={doneBefore.current.get(session.path) === false}
									prTone={pr ? branchPrTone(pr) : undefined}
									state={lane}
								/>
								{homeChat ? <BotHomeIcon /> : <SessionRowArtwork target={target} />}
							</span>
						}
						buttonProps={{
							tabIndex,
							"data-roving-item": key,
							onFocus: () => setFocusKey(key),
							// The last exchange joins the native tooltip on hover only (lib/last-exchange.ts, its own chunk), since
							// reading it for every row on each render would parse every transcript snapshot; React leaves the
							// attribute until the row's text changes.
							onPointerEnter: event => {
								const row = event.currentTarget;
								void import("../../../lib/last-exchange").then(
									({ rowTipWithExchange }) => {
										const tip = rowTipWithExchange(t, rowTip, {
											tabId: tab?.id,
											sessionPath: session.path,
											stamp: session.modified,
										});
										if (tip) row.title = tip;
									},
									() => undefined,
								);
							},
							onKeyDown: event => {
								if (opensMenu(event)) {
									event.preventDefault();
									openMenu(anchorBelow(event.currentTarget));
								} else if (event.altKey && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
									// Alt+↑/↓ moves the row in its list, as a project header and a device section do.
									if (moveSession(session, event.key === "ArrowUp" ? -1 : 1)) event.preventDefault();
								} else if (event.key === "F2" && canRename) {
									event.preventDefault();
									startRename(session, bot);
								} else if (event.key === "Delete" && deletable) {
									event.preventDefault();
									if (bot) chatMenu.askDelete({ bot, path: session.path, title });
									else setPendingDelete({ kind: "session", session });
								} else if (
									(event.key === "ArrowRight" || event.key === "ArrowLeft") &&
									(summary?.agents.length ?? 0) + opened.length > 0
								) {
									const open = event.key === "ArrowRight";
									const subagents = useSidebarSubagentsStore.getState();
									if (open === subagents.expanded.has(session.path)) return;
									event.preventDefault();
									subagents.setExpanded(session.path, open);
								}
							},
						}}
						className="omp-sidebar-session-row"
						secondary={
							<SessionRowLine
								// The mark takes the age's place: the time is in the tooltip.
								age={folderMissing ? null : age}
								head={target?.head ?? null}
								marks={
									<>
										{folderMissing && <SidebarFolderMissingMark />}
										{marker}
										{folderMissing ? null : waitingBadge}
									</>
								}
								worktree={worktree?.kind}
							/>
						}
						secondaryEnd={
							<SessionRowEnd>
								{hasFamilyChip(summary?.agents ?? [], opened, hiddenFamilies.has(session.path)) && (
									<SidebarSubagentsToggle
										agents={summary?.agents}
										opened={opened}
										sessionKey={session.path}
										tabId={openTabId ?? null}
									/>
								)}
								{(indexed || bot) && <SessionRowMenuButton onOpen={openMenu} />}
							</SessionRowEnd>
						}
						onClick={event => {
							if (pickRow(session, event, pickable)) return;
							// Clicking the session already in view folds/unfolds its family rows.
							if (active && (summary?.agents.length ?? 0) + opened.length > 0)
								toggleSidebarSubagents(session.path);
							openSession(session);
						}}
						rowProps={{
							...reorder.rowDrag(
								session.path,
								variant === undefined ? sessionListOf(session) : null,
								openTabId ? { id: openTabId, shown: isCurrent } : undefined,
							),
							onContextMenu: event => openMenu(anchorFromEvent(event)),
							"data-pickable": pickable || undefined,
							"data-picked": (pickable && picked.has(session.path)) || undefined,
							"data-active": active,
							"data-current": (active && isCurrent) || undefined,
							"data-pane-focus": (active && isCurrent && selectionOf(openTabId).splitShown) || undefined,
							"data-pane-shown": (active && !isCurrent && selectionOf(openTabId).splitShown) || undefined,
							"data-live": indexed ? undefined : true,
							"data-switch-pending": switchPendingTo === session.id || undefined,
							"data-session-kind": session.kind ?? "agent",
							"data-signal": signal,
							// An unseen finish also bolds the title (Orca's unread card).
							"data-unseen": lane === "done" || undefined,
							"data-session-path": session.path,
							"data-bot-chat": homeChat ? "home" : bot ? "side" : undefined,
							// The tooltip names the account the open session runs on, read as the pointer arrives.
							onMouseEnter: tab ? () => askTabAccount(tab.id) : undefined,
							"data-folder-missing": folderMissing || undefined,
							"data-flip-key": `session:${session.path}`,
						}}
						selected={active}
						title={
							<>
								{sessionEmoji[session.path] && (
									<span aria-hidden className="mr-1 shrink-0" data-session-emoji>
										{sessionEmoji[session.path]}
									</span>
								)}
								<SessionLiveTitle
									agents={workingAgents}
									opened={runningOpened}
									parts={titleParts}
									running={signal === "running"}
									settling={settling}
									swapScope={session.path}
									waiting={signal === "waiting"}
								/>
								{fork?.parentTitle && <ForkParent name={fork.parentTitle} />}
								{fork && <span className="sr-only">, {fork.label}</span>}
								{worktree?.label && <span className="sr-only">, {worktree.label}</span>}
								{statusLabel && <span className="sr-only">, {statusLabel}</span>}
								{prWords && <span className="sr-only">, {prWords}</span>}
								{linkWords && <span className="sr-only">, {linkWords}</span>}
								{portWords && <span className="sr-only">, {portWords}</span>}
							</>
						}
						titleText={rowTip}
					/>
				</SwipeActions>
				{(openTabId || opened.length > 0 || (summary?.agents.length ?? 0) > 0) && (
					<SidebarSubagents
						agents={summary?.agents}
						opened={opened}
						sessionKey={session.path}
						tabId={openTabId ?? null}
					/>
				)}
			</Fragment>
		);
	};

	const renderProject = (group: WorkspaceGroup) => {
		const key = `group:${group.cwd}`;
		const groupCollapsed = isCollapsed(group);
		const isCurrentProject = group.cwd === cwd && activeTabKind !== "chat" && !activeTabRemote;
		const tabIndex = -1;
		const pinned = pinnedGroups.includes(group.cwd);
		// Sessions an agent opened that no opener row holds: only the ones that need a look or a tab holds are listed, so
		// a group made only of those, with nothing to show, is not drawn. A project of the list is, empty or not.
		const loose = looseOf(group);
		// A folded project still says what its hidden rows would: who waits, who works, what finished unseen.
		const summary = groupCollapsed ? foldSummary(groupFoldSignals(group, loose)) : null;
		if (!group.listed && !group.open && group.sessions.length === 0 && loose.length === 0) return null;
		return (
			<SortableProject disabled={query.length > 0 || renamingGroupCwd !== null} id={group.cwd} key={group.cwd}>
				{dragHandle => (
					<>
						<div
							className="omp-sidebar-head group/head relative flex cursor-default items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)"
							data-flip-key={`group:${group.cwd}`}
							data-workspace-group={group.cwd}
							data-project-missing={group.missing ? "" : undefined}
							onContextMenu={event => setGroupMenu({ anchor: anchorFromEvent(event), group })}
							{...dragHandle}
						>
							{renamingGroupCwd === group.cwd ? (
								<div className="min-w-0 flex-1 pl-1">
									<Input
										aria-label={t("sidebar.menu.rename")}
										autoFocus
										controlSize="sm"
										onBlur={() => {
											useSidebarPrefs.getState().setGroupAlias(group.cwd, groupRenameDraft);
											setRenamingGroupCwd(null);
										}}
										onChange={event => setGroupRenameDraft(event.target.value)}
										onFocus={event => event.currentTarget.select()}
										onKeyDown={event => {
											if (isImeKeyEvent(event)) return;
											if (event.key === "Enter") {
												event.preventDefault();
												refocusRow.current = { key };
												useSidebarPrefs.getState().setGroupAlias(group.cwd, groupRenameDraft);
												setRenamingGroupCwd(null);
											}
											onEscape(event, () => {
												refocusRow.current = { key };
												setRenamingGroupCwd(null);
											});
										}}
										value={groupRenameDraft}
									/>
								</div>
							) : (
								<SidebarFoldButton
									className={cx(
										group.missing
											? "text-(--sc-text-subtle)"
											: isCurrentProject
												? "text-(--sc-text)"
												: "text-(--sc-text-muted)",
									)}
									data-roving-item={key}
									onClick={() => toggleGroup(group)}
									onFocus={() => setFocusKey(key)}
									onKeyDown={event => {
										if (opensMenu(event)) {
											event.preventDefault();
											setGroupMenu({ anchor: anchorBelow(event.currentTarget), group });
										} else if (event.key === "ArrowRight" && groupCollapsed) {
											event.preventDefault();
											toggleGroup(group);
										} else if (event.key === "ArrowLeft" && !groupCollapsed) {
											event.preventDefault();
											toggleGroup(group);
										}
									}}
									tabIndex={tabIndex}
									title={group.missing ? `${group.tooltip}\n${t("sidebar.project.missing")}` : group.tooltip}
									folded={groupCollapsed}
									icon={
										<ProjectGlyph
											color={projectColors[group.cwd]}
											data-sidebar-workspace-icon
											emoji={projectEmoji[group.cwd]}
											open={!groupCollapsed}
										/>
									}
								>
									<span className="min-w-0 flex-1 truncate">{group.name}</span>
									{group.missing && <span className="sr-only">, {t("sidebar.project.missing")}</span>}
									{pinned && (
										<Pin
											aria-label={t("sidebar.pinned")}
											className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)"
											data-sidebar-group-pin
										/>
									)}
									{summary && <SidebarFoldSummary summary={summary} />}
								</SidebarFoldButton>
							)}
							{renamingGroupCwd !== group.cwd && (
								<span className="omp-sidebar-project-actions relative flex shrink-0 items-center pr-1">
									<IconButton
										className="omp-sidebar-project-menu pointer-events-none opacity-0 transition-opacity duration-(--sc-duration-fast) ease-(--sc-ease-standard) group-focus-within/head:pointer-events-auto group-focus-within/head:opacity-100 group-hover/head:pointer-events-auto group-hover/head:opacity-100 [@media(hover:none)]:pointer-events-auto [@media(hover:none)]:opacity-100"
										icon={<MoreHorizontal />}
										label={t("sidebar.groupMenu")}
										onClick={event => setGroupMenu({ anchor: anchorBelow(event.currentTarget), group })}
										size="sm"
										tabIndex={-1}
									/>
									{/* Always visible (Claude-style): a new session in this project, one click. */}
									<IconButton
										className="text-(--sc-text-subtle) hover:text-(--sc-text)"
										data-sidebar-group-new={group.cwd}
										disabled={group.missing}
										icon={<Plus />}
										label={t("sidebar.menu.newAgentHere")}
										onClick={() => {
											useUiStore.getState().closeDestination();
											void openTab({ cwd: group.cwd });
										}}
										size="sm"
										tabIndex={-1}
									/>
								</span>
							)}
						</div>
						{/* A folded group renders nothing once its fold has played (Collapse unmounts it): a long-lived
						    install with hundreds of sessions must not build the full DOM per debounced refresh just to hide it. */}
						<Collapse open={!groupCollapsed}>
							<div className="space-y-px" data-session-group={group.cwd} data-state="expanded">
								<SidebarGroupRows
									group={group}
									renderRow={session => renderSessionRow(session, true)}
									onToggle={() =>
										setWokenGroups(open => {
											const next = new Set(open);
											if (!next.delete(group.cwd)) next.add(group.cwd);
											return next;
										})
									}
									open={wokenGroups.has(group.cwd)}
									rovingKey={`sleeping:${group.cwd}`}
								>
									{/* A task being made joins the bottom, where its session will list (#257). */}
									<NewTaskRows cwd={group.cwd} />
								</SidebarGroupRows>
								<SidebarLooseChildren foldKey={`group:${group.cwd}`} opened={loose} />
							</div>
						</Collapse>
					</>
				)}
			</SortableProject>
		);
	};
	// A project group's first project heads it with the group's header; a folded group draws its header alone (a filter
	// shows every match).
	const renderGroup = (group: WorkspaceGroup, index: number) => {
		const section =
			group.section && groups[index - 1]?.section !== group.section ? (
				<SidebarProjectSection
					count={groups.filter(other => other.section === group.section).length}
					name={group.section}
				/>
			) : null;
		const hidden = group.section && !query && groupFolds[projectSectionFold(undefined, group.section)] === true;
		return (
			<Fragment key={group.cwd}>
				{section}
				{!hidden && renderProject(group)}
			</Fragment>
		);
	};

	// The Bots section's rows: each bot with what its chats' rows say (`botFacts`) and those rows; a filter keeps a bot
	// its name or purpose matches (all its chats) or whose chats match (only those). A paired host's bot folds its chats
	// (the host's sessions in its folder, which the host's section leaves out of its projects) under its row.
	const botEntries: SidebarBotEntry[] = botsShown
		? bots.flatMap(bot => {
				// This computer's bot reads the projection's tree (Home first, then the newest, as a paired host's bot does).
				const tree = bot.device ? undefined : localBotTree(bot);
				const all = tree?.all ?? [];
				const byName = !query || botMatches(bot, query);
				const showHome = byName || homeTitle.toLocaleLowerCase().includes(query.toLocaleLowerCase());
				const shown = tree?.chats ?? [];
				const homeMissing = showHome && !shown.some(session => botRows.isHome(session.path));
				if (!showHome && (bot.device || shown.length === 0)) return [];
				const chats: BotChatFacts[] = all.map(session => {
					const state = sessionRowState(session);
					return {
						path: session.path,
						title: botRows.isHome(session.path) ? homeTitleOf(session.path) : sessionDisplayTitle(session, ""),
						modified: session.modified,
						waiting: state.waitingLabel,
						running: state.running,
						failed: state.failed,
						unread: state.done,
					};
				});
				const items = listedBotItems(botsState, bot.device, bot.id);
				const needing = itemsNeedingYou(items, null, Date.now()).length;
				// Its work no chat row here shows: a paired host's chats, a worker in a project, an item In progress, a
				// chat no row lists yet; read from the summaries of the computer it lives on, as every row is.
				const busyElsewhere = botWorkRuns(
					bot,
					summariesOf({ summaries: allSummaries }, bot.device),
					items,
					bot.device
						? sessionPathOptionsForPlatform(hosts.find(host => host.deviceId === bot.device)?.platform)
						: undefined,
					bot.device ? botHostLists.get(bot.device) : undefined,
				);
				const editingPath = editingBotChat(bot, rename?.chat);
				return [
					{
						bot,
						facts: botFacts(bot, chats, needing, busyElsewhere),
						chats: bot.device ? (
							<Suspense fallback={null}>
								<RemoteBotChats
									editingPath={editingPath}
									onMenu={chatMenu.open}
									bot={bot}
									selectionOf={selectionOf}
									homeOnly={!byName}
									renameField={(session, tabId) => {
										const row = { ...session, device: bot.device };
										const key = sessionRowKey(row);
										return renderRenameField(row, key, tabId, "omp-sidebar-session-rename-nested", bot);
									}}
								/>
							</Suspense>
						) : (
							<>
								{homeMissing && (
									<BotHomeRow
										bot={bot}
										sidebar
										onMenu={anchor => chatMenu.open({ anchor, bot, session: null })}
									/>
								)}
								<LocalBotChats
									editingPath={editingPath}
									bot={bot}
									chats={shown}
									workers={tree?.children}
									renderRow={renderSessionRow}
								/>
							</>
						),
						chatCount: bot.device ? Math.max(1, bot.sessions.length) : shown.length + Number(homeMissing),
						current: currentBot === bot,
					},
				];
			})
		: [];

	// This device's own list; once a host is paired it is one of the device sections, under its own header.
	const localList = (
		<>
			{reorder.status}
			<Collapse open={!localFolded}>
				{listError &&
					(allSessions.length > 0 ? (
						<div
							className="mx-1 mb-2 flex flex-col items-start gap-1.5 rounded-(--sc-radius-md) bg-(--sc-danger-soft) px-2.5 py-2 text-sc-xs"
							role="alert"
						>
							<p className="flex items-center gap-1.5 font-medium text-(--sc-text)">
								<AlertTriangle aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-danger)" />
								{sessions.length > 0 ? t("sidebar.stale") : t("sidebar.loadFailed")}
							</p>
							<ErrorDetail error={listError} />
							<Button icon={<RefreshCw />} onClick={() => refresh(true)} size="sm" variant="ghost">
								{t("common.retry")}
							</Button>
						</div>
					) : (
						<EmptyState
							actions={
								<Button icon={<RefreshCw />} onClick={() => refresh(true)} size="sm" variant="secondary">
									{t("common.retry")}
								</Button>
							}
							className="omp-sidebar-empty"
							description={<ErrorDetail error={listError} />}
							icon={<AlertTriangle />}
							size="sm"
							title={t("sidebar.loadFailed")}
						/>
					))}
				{isLoading && !listError && allSessions.length === 0 && (
					<SkeletonRows label={t("sidebar.loading")} widths={[72, 54, 64, 46]} />
				)}
				{!isLoading && !listError && ownerCatalog && !listLive && totalCount === 0 && (
					<p className="omp-sidebar-empty-line" role="status">
						{t("sidebar.catalogPartial")}
					</p>
				)}
				{!isLoading &&
					!listError &&
					listLive &&
					totalCount === 0 &&
					(query ? (
						<div className="omp-sidebar-empty-line" data-sidebar-empty="filter">
							<span>{t("sidebar.noMatch")}</span>
							<Button onClick={() => setFilter("")} size="sm" variant="ghost">
								{t("sidebar.clearFilter")}
							</Button>
						</div>
					) : (
						// One line, as a host's empty section reads (SidebarDevices), not a card above the next device.
						<div className="omp-sidebar-empty-line" data-sidebar-empty="code">
							<span>{t("sidebar.emptyCode")}</span>
							<Button
								icon={<FolderOpen />}
								onClick={() => useUiStore.getState().openProjectPicker("new-session")}
								size="sm"
								variant="ghost"
							>
								{t("sidebar.project.open")}
							</Button>
						</div>
					))}
				<NewTaskRows except={groups.map(group => group.cwd)} sections={sectionHosts.map(host => host.deviceId)} />
				{groups.length > 0 && (
					<DndContext collisionDetection={closestCenter} onDragEnd={onProjectDragEnd} sensors={projectSensors}>
						<SortableContext items={groups.map(group => group.cwd)} strategy={verticalListSortingStrategy}>
							{groups.map(renderGroup)}
						</SortableContext>
					</DndContext>
				)}
				{/* Chats follow the projects in the same list (no Code/Chat switch, the user's call of 22 Oct 2026). */}
				{!listError && (chatSessions.length > 0 || (!query && !(isLoading && allSessions.length === 0))) && (
					<SidebarChats
						count={chatSessions.length}
						summary={() => foldSummary(chatSessions.flatMap(session => sessionFoldSignals(session)))}
						deviceId={LOCAL_DEVICE}
						filtering={query.length > 0}
						newChatData={{ "data-sidebar-new-chat": "" }}
						newChatLabel={t("sidebar.newChat")}
						onNewChat={() => startChat()}
					>
						{chatSessions.map(session => renderSessionRow(session))}
					</SidebarChats>
				)}
				{archivedRows.length > 0 && (
					<section className="mt-2" data-sidebar-archived ref={archivedRef}>
						<div
							className="omp-sidebar-head group/head relative flex items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)"
							data-flip-key="archived"
							onContextMenu={event => setArchivedMenu(anchorFromEvent(event))}
						>
							<SidebarFoldButton
								className="text-(--sc-text-muted)"
								folded={!archivedOpen && query.length === 0}
								icon={<Archive aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
								data-roving-item="archived"
								onClick={() => setArchivedOpen(!archivedOpen)}
								onFocus={() => setFocusKey("archived")}
								onKeyDown={event => {
									if (opensMenu(event)) {
										event.preventDefault();
										setArchivedMenu(anchorBelow(event.currentTarget));
									} else if (event.key === "ArrowRight" && !archivedOpen) {
										event.preventDefault();
										setArchivedOpen(true);
									} else if (event.key === "ArrowLeft" && archivedOpen) {
										event.preventDefault();
										setArchivedOpen(false);
									}
								}}
								tabIndex={-1}
							>
								<span className="min-w-0 flex-1 truncate">
									{t("sidebar.archived", { count: archivedRows.length })}
								</span>
								{!archivedOpen && !query && <SidebarFoldSummary summary={foldSummary(archivedFoldSignals())} />}
							</SidebarFoldButton>
							<span className="relative flex shrink-0 items-center pr-1">
								<IconButton
									className="pointer-events-none opacity-0 transition-opacity duration-(--sc-duration-fast) ease-(--sc-ease-standard) group-focus-within/head:pointer-events-auto group-focus-within/head:opacity-100 group-hover/head:pointer-events-auto group-hover/head:opacity-100 [@media(hover:none)]:pointer-events-auto [@media(hover:none)]:opacity-100"
									icon={<MoreHorizontal />}
									label={t("sidebar.archivedMenu")}
									onClick={event => setArchivedMenu(anchorBelow(event.currentTarget))}
									size="sm"
									tabIndex={-1}
								/>
							</span>
						</div>
						{(archivedOpen || query.length > 0) && (
							<div className="space-y-px" data-archived-list>
								{archivedRows.map(session => renderSessionRow(session, true, "archived"))}
							</div>
						)}
					</section>
				)}
			</Collapse>
		</>
	);

	const palette = (
		<IconButton
			className="omp-sidebar-search no-drag"
			data-command-center-entry
			icon={<Command />}
			label={t("help.palette")}
			onClick={() => useUiStore.getState().openCommandPalette()}
			shortcut={actionKbd("palette", keymapOverrides)}
			size="sm"
		/>
	);
	const deviceItem = (id: string, label: string) => ({
		id: `device:${id}` as const,
		label,
		icon: (
			<span className="flex min-w-0 flex-col items-center">
				<Monitor className="size-4" />
				<span className="text-sc-2xs">
					{label
						.trim()
						.split(/\s+/u)
						.slice(0, 2)
						.map(word => Array.from(word)[0])
						.join("")
						.toLocaleUpperCase()}
				</span>
			</span>
		),
	});
	const scopeItems: { id: DrawerScope; label: string; icon: ReactNode }[] = drawer
		? [
				deviceItem(LOCAL_DEVICE, selfName || t("remote.sidebar.thisDevice")),
				...sectionHosts.map(host => deviceItem(host.deviceId, host.name)),
				...(botsShown
					? bots
							.filter(bot => !hidePausedBots || !bot.paused)
							.map(bot => ({
								id: `bot:${botPageKey(bot.id, bot.device)}` as const,
								label: bot.name,
								icon: <BotAvatar bot={bot} size={22} />,
							}))
					: []),
			]
		: [];
	const selected = scopeItems.find(item => item.id === drawerScope);
	const botScope = selected?.id.startsWith("bot:");
	// A host alias moves the row out of its project. Keep the same draft and
	// bind the editor to that bot before paint, even on a paired computer.
	useLayoutEffect(() => {
		if (!rename || rename.chat || !botsShown) return;
		const { device, path } = rename.session;
		const options = sessionPathOptionsForDevice(device);
		const bot = bots.find(entry => entry.device === device && replacementChat(entry, path, options));
		if (!bot) return;
		setRename({ ...rename, chat: { bot, path } });
		if (
			selected ||
			(bot.paused && hidePausedBots && !query) ||
			!botChatsDrawn(bot, { folded: botsFolded, open: openBots }, query)
		)
			toast({ variant: "error", message: t("sidebar.renameFailed") });
	}, [rename, botsShown, bots, selected, hidePausedBots, query, botsFolded, openBots, t]);
	return (
		<>
			{drawer && (
				<SidebarRail
					drawer={{
						items: scopeItems,
						selected: selected?.id ?? null,
						select: scope => {
							setDrawerScope(scope);
							setFilter("");
							if (scope?.startsWith("device:"))
								useSidebarFolds.getState().setDeviceFolded(scope.slice(7), false);
							listRef.current?.scrollTo(0, 0);
						},
					}}
				/>
			)}
			<aside
				aria-label={t("sidebar.label")}
				id={SESSION_LIST_ID}
				ref={listRoot}
				className="omp-session-sidebar relative flex h-full min-h-0 shrink-0 flex-col border-r border-(--sc-line) bg-(--sc-surface-sidebar)"
				style={{ width: listShown }}
			>
				{!desktopChrome && (
					<div className="omp-sidebar-header flex h-(--sc-topbar-h) shrink-0 items-center gap-1 px-3">
						<span className="omp-sidebar-brand flex min-w-0 flex-1 items-center gap-2 pl-1.5 text-sc-md font-semibold text-(--sc-text)">
							<BrandMark size={18} />
							<span className="truncate">{selected?.label ?? "Momo"}</span>
						</span>
						{palette}
						<IconButton
							className="omp-sidebar-collapse no-drag"
							icon={<PanelLeftClose />}
							label={t("sidebar.collapse")}
							onClick={() => useUiStore.getState().toggleSidebar()}
							shortcut={actionKbd("sidebar.toggle", keymapOverrides)}
							size="sm"
						/>
					</div>
				)}

				<div className="omp-sidebar-controls flex shrink-0 flex-col gap-1.5 px-2 pt-1">
					{/* One line: the search over every session (projects and chats), then the open-or-create project
					    folder button. Once device sections show, each device header carries its own, so the search takes
					    the whole line. New code sessions start from a project row's +, ⌘N, the palette, the menu and the
					    tray; a new chat from the Chats section's own button. */}
					<div className="flex items-center gap-1" data-sidebar-header-row>
						<div className="min-w-0 flex-1">
							<SearchField
								controlSize="lg"
								data-sidebar-filter
								label={t("sidebar.filter")}
								onKeyDown={event => {
									// From the filter into the list: ↓ to its first row, Enter to the first session it shows, this
									// device's or a paired host's (a row's own Enter then opens it), so a match is never Tab presses away.
									if (isImeKeyEvent(event) || (event.key !== "ArrowDown" && event.key !== "Enter")) return;
									const items = [
										...(listRef.current?.querySelectorAll<HTMLElement>("[data-roving-item]") ?? []),
									];
									const target =
										event.key === "Enter"
											? items.find(item => /^(?:device-)?session:/.test(item.dataset.rovingItem ?? ""))
											: items[0];
									if (!target) return;
									event.preventDefault();
									focusRovingItem(target);
								}}
								onValueChange={setFilter}
								placeholder={t("sidebar.filterPlaceholder")}
								value={filter}
							/>
						</div>
						{/* How the lists sort and whether sleeping rows fold (Orca's Workspace options beside its search). */}
						<SidebarOptions />
						{/* A desktop window has no sidebar header of its own (docs/design/title-bar.md). */}
						{desktopChrome && palette}
						{/* Once a host is paired every device header ends in its own project button, so the search row's
						    would be a second one for this device. */}
						{sectionHosts.length > 0 ? null : (
							<IconButton
								data-sidebar-open-project
								icon={<FolderPlus />}
								label={t("sidebar.project.newFolder")}
								onClick={() => void openProjectFolder()}
								variant="ghost"
							/>
						)}
					</div>
					{/* Standalone lists include their own page navigation. */}
					{!rail && <SidebarNav />}
				</div>

				<div
					aria-label={t("sidebar.sessions")}
					data-tour="sessions"
					className="omp-sidebar-list min-h-0 flex-1 overflow-x-hidden overflow-y-auto px-2 pb-2 [overflow-anchor:none]"
					// Any roving item that takes focus (a Chats or device header too, not only rows that set it themselves)
					// becomes the list's tab stop, so its own action is the next one.
					onFocus={event => {
						const key = event.target instanceof HTMLElement ? event.target.dataset.rovingItem : undefined;
						if (key && key !== focusKey) setFocusKey(key);
					}}
					onKeyDownCapture={() => {
						pickedInList.current = performance.now();
					}}
					onKeyDown={onListKeyDown}
					onPointerDownCapture={() => {
						pickedInList.current = performance.now();
					}}
					ref={listRef}
					role="group"
					data-sidebar-held-back={rowsHeldBack}
				>
					<SidebarHoldContext.Provider value={pointing}>
						{botScope &&
							botEntries.find(({ bot }) => `bot:${botPageKey(bot.id, bot.device)}` === selected?.id)?.chats}
						{!selected && botsShown && <SidebarBots entries={botEntries} filtering={query.length > 0} />}
						{/* One tree whether or not a host is paired, so pairing (or the host list's first read at launch)
					    never remounts this device's list. */}
						{!botScope && (
							<SidebarDeviceSections
								sections={[
									{
										id: LOCAL_DEVICE,
										label: t("remote.sidebar.thisDevice"),
										node: (
											<div
												aria-label={sectionHosts.length > 0 ? t("remote.sidebar.thisDevice") : undefined}
												data-sidebar-local-device
												ref={localMotionRef}
												role={sectionHosts.length > 0 ? "region" : undefined}
											>
												{sectionHosts.length > 0 && (
													<SidebarLocalHeader
														foldAll={localFoldAll}
														onAddProject={() => void openProjectFolder()}
														summary={localFoldSummary}
													/>
												)}
												{localList}
											</div>
										),
									},
									...sectionHosts.map(host => ({
										id: host.deviceId,
										label: host.name,
										node: (
											<SidebarDeviceSection
												rename={{
													start: session => startRename({ ...session, device: host.deviceId }),
													field: (session, tabId) => {
														if (!renamingSessionKey) return null;
														const row = { ...session, device: host.deviceId };
														const key = sessionRowKey(row);
														return key === renamingSessionKey
															? renderRenameField(row, key, tabId, "pl-1")
															: null;
													},
												}}
												host={host}
												selectionOf={selectionOf}
												childForTab={remoteFamilyChildFor}
												onNewChat={startChat}
												pending={host.pending === true}
												query={query}
											/>
										),
									})),
								].filter(section => !selected || selected.id === `device:${section.id}`)}
							/>
						)}
					</SidebarHoldContext.Provider>
				</div>

				<SidebarUpdateCard />
				<StarterGuide projectOpened={codeSessions.length > 0} promptSent={listedSessions.length > 0} />
				<SidebarFooter rail={rail} />
				<div
					aria-label={t("sidebar.resize")}
					aria-orientation="vertical"
					aria-valuemax={sideFit.listMax}
					aria-valuemin={SIDEBAR_WIDTH.min}
					aria-valuenow={Math.round(listShown)}
					className="absolute inset-y-0 right-0 z-(--sc-z-raised) w-1 translate-x-1/2 cursor-col-resize transition-colors duration-(--sc-duration-fast) ease-(--sc-ease-standard) hover:bg-(--sc-accent-border) focus-visible:bg-(--sc-accent) active:bg-(--sc-accent)"
					onKeyDown={event => {
						if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
						event.preventDefault();
						const step = event.key === "ArrowRight" ? 24 : event.key === "ArrowLeft" ? -24 : 0;
						// From what is drawn, never past what leaves the panel its minimum and the sessions theirs.
						const next =
							event.key === "Home"
								? SIDEBAR_WIDTH.min
								: event.key === "End"
									? sideFit.listMax
									: Math.min(sideFit.listMax, clampSidebarWidth(listShown + step));
						sidebarWidthRef.current = next;
						setSidebarWidth(next);
						writeSidebarWidth(next);
						void window.omp.prefs.set("sidebarWidth", next).catch(() => {});
					}}
					onPointerDown={startSidebarDrag}
					onPointerMove={onSidebarDrag}
					onPointerUp={endSidebarDrag}
					role="separator"
					tabIndex={0}
				/>
			</aside>
			{cloning && (
				<Suspense fallback={null}>
					<SidebarCloneDialog onClose={() => setCloning(false)} />
				</Suspense>
			)}
			{projectDialog && (
				<Suspense fallback={null}>
					<ProjectDialog onClose={() => openProjectDialog(null)} request={projectDialog} />
				</Suspense>
			)}
			{/* Project menu: the one builder every computer's project headers use (project-menu.ts). */}
			{groupMenu &&
				(() => {
					const { group } = groupMenu;
					const index = allGroups.findIndex(item => item.cwd === group.cwd);
					const canChooseHost =
						chromePlatform() === "win32" &&
						activeTab &&
						!activeTabRemote &&
						!activeTab.shared &&
						!hostedByKey.has(activeTab.sessionPath ?? activeTab.sessionId ?? "") &&
						isLocalWindowsProject(group.cwd) &&
						projectList.projects.some(project => project.path === group.cwd && !project.missing);
					const archivable = group.sessions.filter(
						session => session.liveTabId === undefined && tabForSession(session) === undefined,
					);
					// Every action closes the menu first.
					const then = (run: () => void) => () => {
						setGroupMenu(null);
						run();
					};
					const move = (to: number) => {
						const target = allGroups[to];
						if (!target) return;
						const prefs = useSidebarPrefs.getState();
						void prefs.setGroupOrder(
							withLocalProjectOrder(
								prefs.groupOrder,
								reorderProjects(
									allGroups.map(item => item.cwd),
									group.cwd,
									target.cwd,
								),
							),
						);
					};
					return (
						<ContextMenu
							ariaLabel={t("sidebar.groupMenu")}
							x={groupMenu.anchor.x}
							y={groupMenu.anchor.y}
							onClose={() => setGroupMenu(null)}
							items={projectMenuItems({
								facts: {
									pinned: pinnedGroups.includes(group.cwd),
									canMoveUp: index > 0,
									canMoveDown: index !== -1 && index < allGroups.length - 1,
									archivable: archivable.length,
								},
								actions: {
									newAgent: then(() => {
										useUiStore.getState().closeDestination();
										void openTab({ cwd: group.cwd });
									}),
									newWorktree: then(() => useUiStore.getState().openWorktreeDialog({ baseCwd: group.cwd })),
									// The folder opens on the computer the window runs on: a paired page has none of its own.
									...(!webRuntime() && !group.missing
										? { openFolder: then(() => void showProjectFolder(group.cwd)) }
										: {}),
									copyPath: then(() => void copyText(group.cwd)),
									rename: then(() => {
										setGroupRenameDraft(group.name);
										setRenamingGroupCwd(group.cwd);
									}),
									...(canChooseHost
										? {
												executionHost: then(() =>
													openProjectDialog({ kind: "host", cwd: group.cwd, name: group.name }),
												),
											}
										: {}),
									moveUp: then(() => move(index - 1)),
									moveDown: then(() => move(index + 1)),
									togglePin: then(() => useSidebarPrefs.getState().toggleGroupPin(group.cwd)),
									archiveAll: then(() => setArchived(archivable, true)),
									moveToGroup: then(() =>
										openProjectDialog({ kind: "move", cwd: group.cwd, name: group.name }),
									),
									...(window.omp?.profiles && !webRuntime() && !group.missing
										? {
												moveToProfile: then(() =>
													openProjectDialog({ kind: "profile", cwd: group.cwd, name: group.name }),
												),
											}
										: {}),
									appearance: then(() =>
										openProjectDialog({ kind: "look", cwd: group.cwd, name: group.name }),
									),
									...(group.missing
										? {
												locate: then(
													() =>
														void import("../../../lib/relocate-folder")
															.then(module => module.relocateFolder({ from: group.cwd, sessions }))
															.catch((error: unknown) =>
																toastError({ title: t("sidebar.project.addFailed"), error }),
															),
												),
											}
										: {}),
									remove: then(() => setPendingDelete({ kind: "group", group })),
								},
								t,
							})}
						/>
					);
				})()}

			{chatMenu.overlays}
			{/* Session row menu: the one builder every device's rows use (session-menu.ts). */}
			{sessionMenu &&
				(() => {
					const { session, anchor } = sessionMenu;
					// A right click on one of several picked rows acts on them all (Orca's batch menu).
					const pickedRows =
						picked.has(session.path) && picked.size > 1
							? [...allSessions, ...archivedRows].filter(row => picked.has(row.path))
							: [];
					if (pickedRows.length > 1) {
						const archived = pickedRows.every(row => archivedIds.has(row.id));
						const archivable = archived ? pickedRows : pickedRows.filter(row => !tabForSession(row));
						return (
							<ContextMenu
								ariaLabel={t("sidebar.pickedMenu", { count: pickedRows.length })}
								x={anchor.x}
								y={anchor.y}
								onClose={() => setSessionMenu(null)}
								items={pickedMenuItems({
									count: pickedRows.length,
									archivable: archivable.length,
									archived,
									actions: {
										toggleArchive: () => {
											setSessionMenu(null);
											setPicked(NO_PICKS);
											setArchived(archivable, !archived);
										},
										remove: () => {
											setSessionMenu(null);
											setPendingDelete({ kind: "picked", sessions: pickedRows });
										},
									},
									t,
								})}
							/>
						);
					}
					return (
						<ContextMenu
							ariaLabel={sessionDisplayLabel(session, t("sidebar.untitled"))}
							x={anchor.x}
							y={anchor.y}
							onClose={() => setSessionMenu(null)}
							items={rowMenuItems(session, anchor)}
						/>
					);
				})()}

			{remoteChildMenu && (
				<ContextMenu
					ariaLabel={remoteChildMenu.tab.title || remoteChildMenu.tab.task || t("sidebar.newSession")}
					x={remoteChildMenu.anchor.x}
					y={remoteChildMenu.anchor.y}
					onClose={() => setRemoteChildMenu(null)}
					items={remoteChildMenuItems(remoteChildMenu.tab, remoteChildMenu.here)}
				/>
			)}

			{/* Move to project: every other project in the list, then any folder. */}
			{moveMenu && (
				<ContextMenu
					ariaLabel={t("sidebar.menu.moveToProject")}
					x={moveMenu.anchor.x}
					y={moveMenu.anchor.y}
					onClose={() => setMoveMenu(null)}
					items={[
						...allGroups
							.filter(group => group.cwd !== moveMenu.session.cwd)
							.map(group => ({
								id: `move-${group.cwd}`,
								label: group.name,
								icon: Folder,
								onSelect: () => void moveStoredSession(moveMenu.session, group.cwd),
							})),
						{
							id: "move-other",
							separatorBefore: true,
							label: t("sidebar.move.otherFolder"),
							icon: FolderOpen,
							onSelect: () => void moveToOtherFolder(moveMenu.session),
						},
					]}
				/>
			)}

			{archivedMenu && (
				<ContextMenu
					ariaLabel={t("sidebar.archivedMenu")}
					x={archivedMenu.x}
					y={archivedMenu.y}
					onClose={() => setArchivedMenu(null)}
					items={[
						{
							id: "archived-restore-all",
							label: t("sidebar.menu.restoreAll"),
							icon: ArchiveRestore,
							onSelect: () => {
								setArchivedMenu(null);
								setArchived(archivedRows, false);
							},
						},
						{
							id: "archived-delete-all",
							separatorBefore: true,
							label: t("sidebar.menu.deleteArchived"),
							icon: Trash2,
							danger: true,
							onSelect: () => {
								setArchivedMenu(null);
								setPendingDelete({ kind: "archived", sessions: archivedRows });
							},
						},
					]}
				/>
			)}

			{linksFor && <SessionLinksDialog onClose={() => setLinksFor(null)} sessionPath={linksFor} />}
			<ConfirmDialog
				open={pendingDelete !== null && pendingDelete.kind !== "group"}
				title={
					pendingDelete?.kind === "archived"
						? t("sidebar.deleteArchivedConfirm")
						: pendingDelete?.kind === "picked"
							? t("sidebar.deletePickedConfirm", { count: pendingDelete.sessions.length })
							: t("sidebar.deleteConfirm")
				}
				consequence={
					pendingDelete?.kind === "archived" || pendingDelete?.kind === "picked"
						? t("sidebar.deleteGroupWarning")
						: undefined
				}
				busy={deleting}
				onConfirm={() => {
					if (pendingDelete?.kind === "archived" || pendingDelete?.kind === "picked")
						void confirmDeleteRows(pendingDelete.sessions);
					else if (pendingDelete?.kind === "session") void confirmDeleteSession(pendingDelete.session);
				}}
				onCancel={() => setPendingDelete(null)}
			>
				{pendingDelete?.kind === "archived"
					? t("sidebar.deleteArchivedMessage", { count: pendingDelete.sessions.length })
					: pendingDelete?.kind === "picked"
						? t("sidebar.deletePickedMessage", { count: pendingDelete.sessions.length })
						: pendingDelete?.kind === "session"
							? t("sidebar.deleteMessage", {
									name: sessionDisplayTitle(pendingDelete.session, t("sidebar.untitled")),
								})
							: ""}
			</ConfirmDialog>
			<ProjectDeleteDialog
				busy={deleting}
				onCancel={() => setPendingDelete(null)}
				onConfirm={alsoSessions => {
					if (pendingDelete?.kind === "group") void confirmDeleteGroup(pendingDelete.group, alsoSessions);
				}}
				project={
					pendingDelete?.kind === "group"
						? {
								name: pendingDelete.group.name,
								saved: pendingDelete.group.sessions.filter(isStoredRow).length,
								open: pendingDelete.group.sessions.filter(
									session => session.liveTabId !== undefined || tabForSession(session) !== undefined,
								).length,
							}
						: null
				}
			/>
		</>
	);
}
