/**
 * Sidebar sections for paired hosts (remote devices). Each host gets a header
 * — name, link dot, ⌄ toggle, its Add project button — over its projects and then
 * its Chats section, like the local list. An offline host shows one offline line
 * and no sessions; its list is only read while the link is up. Opening a row
 * reuses the tab already attached to it, else opens a remote tab; Add project
 * browses the host's disk with the remote folder picker, the Chats section's
 * button starts a chat on the host.
 */

import { closestCenter, DndContext, type DragEndEvent, PointerSensor, useSensor, useSensors } from "@dnd-kit/core";
import { SortableContext, verticalListSortingStrategy } from "@dnd-kit/sortable";
import {
	Archive,
	ChevronsDownUp,
	ChevronsUpDown,
	ExternalLink,
	Folder,
	FolderOpen,
	FolderPlus,
	Monitor,
	MoreHorizontal,
	Pin,
	Plus,
	Settings2,
} from "lucide-react";
import { Fragment, type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import { reviewUnmerged } from "../../../../shared/agent-control";
import { botRowOwners } from "../../../../shared/bot-row-owners";
import { ipcErrorCode } from "../../../../shared/ipc-error-codes";
import type { HostView, SessionKind } from "../../../../shared/ipc-types";
import { isNativeSessionId, isNonFileSessionKey, nativeDeleteTargetOf } from "../../../../shared/native-session";
import { sessionPathOptionsForPlatform } from "../../../../shared/session-path-match";
import { unsavedSessionKey } from "../../../../shared/session-summary";
import {
	profileScopedProjects,
	profileScopedSessions,
	type SidebarLayoutChange,
	tabInForeignProject,
} from "../../../../shared/sidebar-projects";
import {
	CHATS_ORDER_KEY,
	familyRows,
	filterSidebarRows,
	holdRows,
	indexRowTabs,
	indexShownTabs,
	type RowGroup,
	type RowSession,
} from "../../../../shared/sidebar-rows";
import { splitTabIds } from "../../../../shared/split-layout";
import { useSessionList } from "../../../hooks/use-session-list";
import { useShellInput } from "../../../hooks/use-shell-mode";
import { useBotsAvailable } from "../../../lib/bots-source";
import { DEVICE_COLORS, type DeviceColorChoice, deviceColorOf } from "../../../lib/device-color";
import { saveDiagnosticBundle } from "../../../lib/diagnostic-bundle";
import { basename, copyText, formatClock } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { useMinuteTick } from "../../../lib/now-tick";
import { openExternal } from "../../../lib/open-external";
import { moveInOrder, reorderProjects } from "../../../lib/project-order";
import { laneState } from "../../../lib/session-lane";
import {
	combinedTitle,
	sessionDisplayLabel,
	sessionDisplayParts,
	sessionDisplayTitle,
	sessionHasContent,
	type TitleParts,
} from "../../../lib/session-title";
import { deviceGroupKey, LOCAL_DEVICE } from "../../../lib/sidebar-memory";
import { tabSignalPresentation } from "../../../lib/tab-signal";
import { pickWorkspaceDirectory } from "../../../lib/workspace-dirs";
import { botOfFolder, useBotsStore } from "../../../stores/bots";
import { useBotChatsView, useBotsView } from "../../../stores/bots-view";
import { type BranchRow, branchPrOf, branchPrTone, useBranchPrs, watchBranchPrs } from "../../../stores/branch-prs";
import { summariesOf, useHostedSessionsStore, useSummaryMap } from "../../../stores/hosted-sessions";
import { pickRemoteDirectory, useTailscaleHint } from "../../../stores/remote";
import type { SessionStore } from "../../../stores/session";
import { useAllSessionLinks } from "../../../stores/session-links";
import { sessionListFeed } from "../../../stores/session-list";
import { sessionPortsWords, useSessionPortsStore } from "../../../stores/session-ports";
import { sessionRuntimeStore } from "../../../stores/session-runtime-context";
import { requestSessionTargets, useSessionTargetsOn } from "../../../stores/session-targets";
import { setSidebarEntry } from "../../../stores/sidebar-entries";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { useSidebarPrefs } from "../../../stores/sidebar-prefs";
import { useProjectList, useSidebarProjects } from "../../../stores/sidebar-projects";
import { openProjectDialog } from "../../../stores/sidebar-request";
import { useSidebarSubagentsStore } from "../../../stores/sidebar-subagents";
import { type SessionTab, tabChipLabel, useTabsStore } from "../../../stores/tabs";
import { toast, toastError } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { webPwa } from "../../../web/pwa";
import { openBotDialog } from "../../bots/bot-launch";
import { sidebarBotProjection, sidebarListedBots } from "../../bots/bot-projection";
import { botTreeFacts } from "../../bots/bot-view";
import {
	anchorFromEvent,
	anchorFromMenuKey,
	Button,
	Collapse,
	ConfirmDialog,
	ContextMenu,
	type ContextMenuItem,
	DisclosureButton,
	IconButton,
	InlineNotice,
	ListRow,
	MenuButton,
	Spinner,
	StatusDot,
	type StatusTone,
	TimeAgo,
} from "../../common";
import { workingAgentCount } from "../live-work";
import { SessionLiveTitle, sessionLive } from "../SessionLiveTitle";
import { childFoldSignal, type FoldSignal, type FoldSummary, foldSummary } from "./fold-summary";
import {
	hostRowDeletable,
	hostSectionSummary,
	looseChildHeld,
	ownerSummary,
	remoteOpenedTab,
	rowActivity,
	summaryRowState,
} from "./host-row-state";
import { useHostWorkspace } from "./host-workspace";
import { NewTaskRows } from "./NewTaskRows";
import { ProjectDeleteDialog } from "./ProjectDeleteDialog";
import { ProjectGlyph } from "./ProjectGlyph";
import { ProjectNameField } from "./ProjectNameField";
import { portMenuActions } from "./port-menu";
import { deleteProject, isStoredRow } from "./project-delete";
import { projectMenuItems } from "./project-menu";
import { clearPicks, pickRow, usePickedRows } from "./row-picks";
import { logSelection, type RowSelectionOf } from "./row-selection";
import { SessionStatusLane } from "./SessionStatusLane";
import { SidebarChats } from "./SidebarChats";
import { useDeviceHeaderHandle } from "./SidebarDeviceSections";
import { SidebarFoldButton } from "./SidebarFoldButton";
import { SidebarFolderMissingMark } from "./SidebarFolderMissingMark";
import { SidebarFoldSummary } from "./SidebarFoldSummary";
import { projectSectionFold, SidebarProjectSection } from "./SidebarProjectSection";
import { SidebarRenameField } from "./SidebarRenameField";
import { SessionLinksDialog, sessionLinksWords } from "./SidebarSessionLinks";
import { SidebarGroupRows } from "./SidebarSleeping";
import { type FamilyOpened, SidebarLooseChildren, SidebarSubagents, SidebarSubagentsToggle } from "./SidebarSubagents";
import { SortableProject } from "./SortableProject";
import { pickedMenuItems, sessionMenuItems } from "./session-menu";
import { canDropOn, canMoveWithin, type SessionList, useSessionReorder } from "./session-reorder";
import {
	branchPrWords,
	headWords,
	resolveRowTarget,
	SessionRowArtwork,
	SessionRowEnd,
	SessionRowLine,
} from "./session-row-target";
import { CHILD_TOKEN, hasFamilyChip, openedChildStatus, reviewKey } from "./sidebar-family";
import { useHeld } from "./sidebar-hold";
import { useSidebarReviews } from "./sidebar-review";
import { useSidebarListMotion } from "./use-sidebar-list-motion";

/** A host row: an indexed remote session, or an open remote tab the host has not listed yet. */
type DeviceSession = RowSession;

const NO_PATHS: ReadonlySet<string> = new Set();
const NO_KEYS: readonly string[] = [];

interface RemoteOpenArgs {
	cwd: string;
	sessionPath?: string;
	kind?: SessionKind;
}

const DOT_TONE: Record<HostView["state"], StatusTone> = {
	online: "success",
	connecting: "warning",
	offline: "neutral",
};

/**
 * Folds every project of one device's list or opens them all again (Orca's `SectionCollapseAllButton`,
 * sidebar/worktree-list/controls/SectionCollapseAllButton.tsx:10-67): with a mouse it shows while its header is
 * hovered or holds focus. A finger has no hover and folds through the palette's commands: a fourth button in the 32 px
 * header would leave each of them under a finger's 36 px (responsive-smoke's tap check).
 */
function FoldAllButton({ allFolded, onToggle }: { allFolded: boolean; onToggle: () => void }) {
	const t = useT();
	return (
		<span
			className="hidden [@media(hover:hover)]:group-focus-within/device:contents [@media(hover:hover)]:group-hover/device:contents"
			data-sidebar-fold-all={allFolded ? "folded" : "open"}
		>
			<IconButton
				className="text-(--sc-text-subtle) hover:text-(--sc-text)"
				icon={allFolded ? <ChevronsUpDown /> : <ChevronsDownUp />}
				label={allFolded ? t("sidebar.foldAll.expand") : t("sidebar.foldAll.collapse")}
				onClick={onToggle}
				size="sm"
				tabIndex={-1}
				variant="ghost"
			/>
		</span>
	);
}

/** A device section's header: the toggle that folds its list (glyph, name, what follows the name, chevron) and, at
 * the end, the button that opens or makes a project folder on that device (a new chat is its Chats section's). This
 * device's and every host's alike. */
function DeviceHeader({
	deviceId,
	folded,
	name,
	children,
	canAct = true,
	offline = false,
	onAction,
	local,
	extra,
	badge,
	summary,
	foldAll,
}: {
	deviceId: string;
	folded: boolean;
	name: string;
	children?: ReactNode;
	/** The host's state dot, drawn on the glyph's corner. */
	badge?: ReactNode;
	/** Another button before the project button (a phone's way to the host's own page). */
	extra?: ReactNode;
	canAct?: boolean;
	/** The host is offline: its header drops the project button, which could start nothing there. */
	offline?: boolean;
	onAction: () => void;
	/** This device's header (`data-sidebar-device-header="local"`); a host's sits in its `[data-device-state]` section. */
	local?: boolean;
	/** What the folded header says of the sessions it hides (`fold-summary.ts`); asked only while folded. */
	summary: () => FoldSummary;
	/** The list's projects all folded or not, and the toggle that folds or opens them all. */
	foldAll?: { allFolded: boolean; onToggle: () => void };
}) {
	const t = useT();
	const handle = useDeviceHeaderHandle();
	const choice = useSidebarFolds(s => s.deviceColors[deviceId]);
	const color = deviceColorOf(deviceId, choice, local === true);
	const pick = (next: DeviceColorChoice | undefined) => useSidebarFolds.getState().setDeviceColor(deviceId, next);
	const colorItems: ContextMenuItem[] = [
		{
			id: "auto",
			label: t("remote.sidebar.color.auto"),
			checked: choice === undefined,
			onSelect: () => pick(undefined),
		},
		...DEVICE_COLORS.map(
			(value, index): ContextMenuItem => ({
				id: value,
				label: t(`remote.sidebar.color.${value}`),
				swatch: value,
				checked: choice === value,
				separatorBefore: index === 0,
				onSelect: () => pick(value),
			}),
		),
		{
			id: "none",
			label: t("remote.sidebar.color.none"),
			swatch: "",
			checked: choice === "none",
			separatorBefore: true,
			onSelect: () => pick("none"),
		},
	];
	return (
		<div
			className="omp-device-header group/device flex h-8 items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)"
			data-device-color={color ?? undefined}
			data-sidebar-device-header={local ? "local" : undefined}
		>
			<DisclosureButton
				{...handle}
				chevron="end"
				chevronClassName="size-(--sc-icon-sm)"
				className="h-full min-w-0 flex-1 gap-1.5 rounded-(--sc-radius-md) pr-1 pl-2 text-sc-xs font-medium text-(--sc-text-muted) select-none [-webkit-touch-callout:none] hover:text-(--sc-text)"
				data-roving-item={`device:${deviceId}`}
				data-sidebar-device-toggle={deviceId}
				onToggle={() => useSidebarFolds.getState().setDeviceFolded(deviceId, !folded)}
				open={!folded}
				tabIndex={-1}
				// The name truncates in a narrow sidebar; hovering names the device whole.
				title={name}
			>
				{/* The state dot rides the glyph's corner: beside the name it cost the name ~14 px and "Build server in the
				    office closet" lost its last word at rest. */}
				<span className="relative flex shrink-0">
					<Monitor aria-hidden className="size-(--sc-icon-sm) shrink-0" data-device-glyph />
					{badge}
				</span>
				<span className="min-w-0 truncate">{name}</span>
				{children}
				{folded && <SidebarFoldSummary summary={summary()} />}
			</DisclosureButton>
			{/* At rest with a mouse the gear gives the name its room; hovering or focusing the header, or the open menu,
			    brings it back. A finger has no hover, so it stays. */}
			<span
				className="hidden group-focus-within/device:contents group-hover/device:contents has-[[aria-expanded=true]]:contents [@media(hover:none)]:contents"
				data-sidebar-device-color={deviceId}
			>
				<MenuButton
					className="text-(--sc-text-subtle) hover:text-(--sc-text)"
					icon={<Settings2 />}
					items={colorItems}
					label={t("remote.sidebar.color", { name })}
					size="sm"
					variant="ghost"
				/>
			</span>
			{foldAll && !folded && <FoldAllButton {...foldAll} />}
			{extra}
			{offline ? (
				// An offline host can start nothing: no dead button takes the name's room (a tablet's sidebar left
				// "Old desktop" 36 px beside its offline badge and the gear).
				<span className="w-1 shrink-0" />
			) : (
				// A host's name ("Build server in the office") is longer than "This device": with a mouse its project
				// button shows with the gear, so the name keeps the room at rest. This device's stays, the only
				// project button once a host is paired.
				<span
					className={
						local
							? "contents"
							: "hidden group-focus-within/device:contents group-hover/device:contents [@media(hover:none)]:contents"
					}
				>
					<IconButton
						className="mr-1 text-(--sc-text-subtle) hover:text-(--sc-text)"
						data-sidebar-device-add={deviceId}
						disabled={!canAct}
						icon={<FolderPlus />}
						label={t("remote.sidebar.addProject", { name })}
						onClick={onAction}
						size="sm"
						tabIndex={-1}
					/>
				</span>
			)}
		</div>
	);
}

/** The header over this device's own list, shown only once a host is paired: it folds the list and, like a host's
 * header, ends in its project button here (the search row's then gives way). */
export function SidebarLocalHeader({
	onAddProject,
	summary,
	foldAll,
}: {
	onAddProject: () => void;
	/** This device's whole list, by the rows' rule (Sidebar.tsx). */
	summary: () => FoldSummary;
	foldAll?: { allFolded: boolean; onToggle: () => void };
}) {
	const t = useT();
	const folded = useSidebarFolds(s => s.devices[LOCAL_DEVICE] === true);
	return (
		<DeviceHeader
			deviceId={LOCAL_DEVICE}
			foldAll={foldAll}
			folded={folded}
			local
			name={t("remote.sidebar.thisDevice")}
			onAction={onAddProject}
			summary={summary}
		/>
	);
}

export function SidebarDeviceSection({
	host,
	query,
	selectionOf,
	childForTab,
	pending = false,
	onNewChat,
}: {
	host: HostView;
	query: string;
	selectionOf: RowSelectionOf;
	/** The family row of a session here a tab of this computer holds (its live state is the tab's). */
	childForTab: (tab: SessionTab) => FamilyOpened;
	/** A host the last host-list read named, drawn before this launch's first read: still, as it will look. */
	pending?: boolean;
	/** The sidebar's own New chat, started on this host. */
	onNewChat: (device: string) => void;
}) {
	const t = useT();
	const collapsed = useSidebarFolds(s => s.devices[host.deviceId] === true);
	// A folded section counts what the host's summaries say its sessions do (an open one's rows read their own).
	const hostSummaryList = useHostedSessionsStore(s => summariesOf(s, host.deviceId));
	const online = host.state === "online";
	const webPage = webPwa() !== null;
	const stateLabel = t(`remote.state.${host.state}`);
	const tailscaleHint = useTailscaleHint(host.deviceId);
	// While the link comes up the host's last known rows stand in (never read: an unlinked host is not asked), so the
	// rows are already in place when it connects and nothing below them moves.
	const hasLastKnownRows = useStore(sessionListFeed("global", host.deviceId).store, s => s.sessions.length > 0);
	const showRows = online || hasLastKnownRows;
	// The host's projects are its folder groups here (DeviceSessions draws one per project of its list).
	const hostList = useSidebarProjects(s => s.lists[host.deviceId]);
	const deviceGroupFolds = useSidebarFolds(s => s.deviceGroups);
	// The host's active local profile: another profile's projects are not its groups here either.
	const projectPaths = useMemo(
		() => (hostList ? profileScopedProjects(hostList).projects : []).map(project => project.path),
		[hostList],
	);
	const allFolded =
		projectPaths.length > 0 &&
		projectPaths.every(path => deviceGroupFolds[deviceGroupKey(host.deviceId, path)] === true);

	const openRemote = async (args: RemoteOpenArgs) => {
		if (!online) return null;
		useUiStore.getState().closeDestination();
		return useTabsStore.getState().openTab({ ...args, device: host.deviceId });
	};

	return (
		<section
			aria-label={host.name}
			data-device-pending={pending ? "" : undefined}
			data-device-state={host.state}
			data-sidebar-device={host.deviceId}
		>
			<DeviceHeader
				canAct={online}
				offline={host.state === "offline"}
				deviceId={host.deviceId}
				foldAll={
					showRows && projectPaths.length > 0
						? {
								allFolded,
								onToggle: () =>
									useSidebarFolds.getState().setGroupsFolded(projectPaths, !allFolded, host.deviceId),
							}
						: undefined
				}
				extra={
					// On a phone or tablet page: the host's own page, which this computer's paired host shares (the phone
					// then talks to the host directly instead of through this computer).
					webPage && online && host.webUrl ? (
						<IconButton
							className="text-(--sc-text-subtle) hover:text-(--sc-text)"
							data-sidebar-device-web={host.deviceId}
							icon={<ExternalLink />}
							label={t("remote.sidebar.openWebPage", { name: host.name })}
							onClick={() => openExternal(host.webUrl ?? "")}
							size="sm"
							tabIndex={-1}
						/>
					) : undefined
				}
				badge={
					<StatusDot
						className="absolute -right-0.5 -bottom-0.5 ring-2 ring-(--sc-surface-sidebar)"
						data-device-dot
						decorative
						pulse={host.state === "connecting" && !pending}
						size="md"
						tone={pending && host.state !== "offline" ? "neutral" : DOT_TONE[host.state]}
					/>
				}
				folded={collapsed}
				name={host.name}
				summary={() => hostSectionSummary(hostSummaryList)}
				onAction={() =>
					void pickRemoteDirectory(host.deviceId).then(path => {
						if (path) void openRemote({ cwd: path, kind: "agent" });
					})
				}
			>
				{host.state === "offline" ? (
					<span
						className="shrink-0 rounded-(--sc-radius-sm) bg-(--sc-hover) px-1 text-sc-xs text-(--sc-text-secondary)"
						data-device-offline
						title={
							tailscaleHint
								? `${t("remote.sidebar.offline")} ${t("remote.sidebar.tailscaleHint")}`
								: t("remote.sidebar.offline")
						}
					>
						{stateLabel}
					</span>
				) : (
					<span className="sr-only">, {stateLabel}</span>
				)}
			</DeviceHeader>
			<Collapse open={!collapsed}>
				{showRows ? (
					<fieldset className="min-w-0" disabled={!online}>
						<DeviceSessions
							childForTab={childForTab}
							host={host}
							onNewChat={() => onNewChat(host.deviceId)}
							onOpen={openRemote}
							query={query}
							read={online && !pending}
							selectionOf={selectionOf}
						/>
					</fieldset>
				) : host.state === "connecting" ? (
					<p className="flex items-center gap-2 px-2.5 py-1.5 text-sc-xs text-(--sc-text-muted)">
						<Spinner size="sm" />
						{stateLabel}
					</p>
				) : null}
				{!online && <NewTaskRows device={host.deviceId} offline />}
			</Collapse>
		</section>
	);
}

const rowTitle = (session: RowSession) => sessionDisplayTitle(session, "");

/** The host's list. Read only while the link is up (`read`), so an unlinked host is never asked: before that its last
 * known rows show. */
function DeviceSessions({
	host,
	query,
	selectionOf,
	childForTab,
	onNewChat,
	onOpen,
	read,
}: {
	host: HostView;
	query: string;
	selectionOf: RowSelectionOf;
	childForTab: (tab: SessionTab) => FamilyOpened;
	onNewChat: () => void;
	onOpen: (args: RemoteOpenArgs) => Promise<string | null>;
	read: boolean;
}) {
	const t = useT();
	// Each shown row's branch PR, read on the host (stores/branch-prs.ts, as Sidebar.tsx's rows).
	const branchPrs = useBranchPrs(state => state.prs);
	const shownBranches: BranchRow[] = [];
	const selectedBranches: BranchRow[] = [];
	const prView = `device:${host.deviceId}`;
	useEffect(() => watchBranchPrs(prView, shownBranches, selectedBranches));
	useEffect(() => () => watchBranchPrs(prView, [], []), [prView]);
	// The links attached to the host's sessions, kept on the host (stores/session-links.ts, as Sidebar.tsx's rows).
	const sessionLinks = useAllSessionLinks(host.deviceId);
	const [linksFor, setLinksFor] = useState<string | null>(null);
	// What every row shows of the host's sessions, as the host built it (its windows' tabs, the tabs it runs for any
	// device): a row reads its run, prompt and subagents from it whether or not a tab here holds the session.
	const hostSummaries = useSummaryMap(host.deviceId, sessionPathOptionsForPlatform(host.platform));
	const {
		sessions: hostSessions,
		live: catalogReady,
		isLoading,
		ownerCatalog,
		error,
		refresh,
		deleteSession,
		renameSession,
	} = useSessionList("global", host.deviceId, {
		read,
	});
	const [pendingDelete, setPendingDelete] = useState<DeviceSession | null>(null);
	// The rows ⌘/Shift-click picked in this host's list, whose menu acts on them all (as Sidebar.tsx).
	const picked = usePickedRows(host.deviceId);
	const [pendingPicked, setPendingPicked] = useState<readonly DeviceSession[] | null>(null);
	const portsByTab = useSessionPortsStore(state => state.byTab);
	const [pendingProject, setPendingProject] = useState<RowGroup | null>(null);
	const [deleting, setDeleting] = useState(false);
	// A finger has no hover, so Close and Delete would sit on every row for good: one ⋯ opens them as an action sheet
	// instead, as on this computer's own rows (Sidebar.tsx).
	const touchInput = useShellInput() === "touch";
	// Which families the person hid: a hidden family's subagents leave the row's chip (`hasFamilyChip`).
	const hiddenFamilies = useSidebarSubagentsStore(s => s.hidden);
	// A session row's menu keeps the session, not its items: it is drawn from the live tab and host summary while open,
	// so a session that starts running disables Close session at once. A project header's menu keeps its items.
	const [rowMenu, setRowMenu] = useState<
		({ x: number; y: number; label: string } & ({ items: ContextMenuItem[] } | { session: DeviceSession })) | null
	>(null);
	// Where the open row menu stood: the Move to project… list opens in its place.
	const menuAnchor = useRef({ x: 0, y: 0 });
	const [moveMenu, setMoveMenu] = useState<{ session: DeviceSession; x: number; y: number } | null>(null);
	const [renaming, setRenaming] = useState<{ path: string; initialName: string } | null>(null);
	const [renameDraft, setRenameDraft] = useState("");
	const [renamingProject, setRenamingProject] = useState<string | null>(null);
	const allTabs = useTabsStore(state => state.tabs);
	const activeTabId = useTabsStore(state => state.activeTabId);
	const split = useTabsStore(state => state.split);
	const splitIds = useMemo(() => (split ? new Set(splitTabIds(split)) : null), [split]);
	const deviceGroupFolds = useSidebarFolds(s => s.deviceGroups);
	const sectionFolds = useSidebarFolds(s => s.groups);
	const deviceTabs = useMemo(() => allTabs.filter(tab => tab.device === host.deviceId), [allTabs, host.deviceId]);
	// The host's own rule (Sidebar.tsx): a session in its no-project workspace (`~/momo/chats`, where a session opened
	// there without a folder starts) is one of its chats, so it is here too.
	const hostWorkspace = useHostWorkspace(host.deviceId, read);
	// The host's own project list: its empty projects show here too, and one removed there (or here) is gone from both.
	const projectList = useProjectList(host.deviceId, read);
	// The host's active local profile's sessions: another profile's projects leave with theirs, as on the host.
	const sessions = useMemo(() => profileScopedSessions(hostSessions, projectList), [hostSessions, projectList]);
	const layout = projectList.layout;
	const aliases = layout?.groupAliases;
	const nameOf = useCallback((cwd: string) => aliases?.[cwd] ?? (basename(cwd) || cwd), [aliases]);
	const liveLayout = useSidebarProjects(s => s.liveLayouts[host.deviceId]);
	const editable = read && layout !== undefined && layout === liveLayout;
	const hostPins = layout?.pinnedSessions ?? NO_KEYS;
	const hostArchived = useMemo(() => new Set(layout?.archivedSessions), [layout?.archivedSessions]);
	// How this view sorts every computer's lists and folds their sleeping rows: its own choice (the sidebar header's).
	const sessionSort = useSidebarPrefs(s => s.sessionSort);
	const hideSleeping = useSidebarPrefs(s => s.hideSleeping);
	const minute = useMinuteTick(hideSleeping);
	const [wokenGroups, setWokenGroups] = useState<ReadonlySet<string>>(() => new Set());
	const changeLayout = async (change: SidebarLayoutChange): Promise<boolean> => {
		try {
			if (!editable) return false;
			await useSidebarProjects.getState().changeLayout(host.deviceId, layout, change);
			return true;
		} catch (error) {
			toastError({ title: t("settings.saveFailed"), error });
			return false;
		}
	};

	// Stand-ins for the tabs the host's windows hold on paired devices that its sessions opened (`host.remoteOpened`).
	const remoteTabs = useMemo(() => (host.remoteOpened ?? []).map(remoteOpenedTab), [host.remoteOpened]);
	// The host's rows by the host's own rule (`familyRows`, as its own sidebar draws them): what the host says beside
	// each row (`openedBySession`, `heldOnHost`), what it works on now, its project list and what its git said of each
	// folder (`worktrees`, `worktreeKinds`, `gone`), and this computer's tabs on it. A tab its windows
	// hold on a paired device that a session of it opened (`host.remoteOpened`, a stand-in here) nests under its opener.
	// A device cannot ask the host's git or records. A row made from a tab before the host lists its session keeps the
	// time this section first saw the tab, as on the host.
	const liveSince = useRef(new Map<string, string>());
	const allBots = useBotsStore(s => s.state.bots);
	const hostBots = useMemo(() => allBots.filter(bot => bot.device === host.deviceId), [allBots, host.deviceId]);
	const botsAvailable = useBotsAvailable();
	const botsNavHidden = useSidebarFolds(s => s.navHidden.bots === true);
	const hidePausedBots = useBotsView(s => s.hidePaused);
	const botChatsView = useBotChatsView();
	const botsShown = botsAvailable && !botsNavHidden;
	// The host's bots keep their chats out of its projects and Chats here while the Bots section shows, a paused or
	// filtered-out one too (Orca lists a bot's chats under the bot only), by the host's path rules.
	const botRows = useMemo(
		() => botRowOwners(hostBots, sessionPathOptionsForPlatform(host.platform)),
		[hostBots, host.platform],
	);
	// The bots the two bot sections list, by the same rule as this computer's own (`sidebarListedBots`).
	const { rooms } = botChatsView;
	const listedBots = useMemo(
		() => sidebarListedBots(hostBots, { shown: botsShown, hidePaused: hidePausedBots, query, rooms }),
		[botsShown, hostBots, hidePausedBots, query, rooms],
	);
	const tabFor = useMemo(
		() => indexRowTabs(deviceTabs, sessionPathOptionsForPlatform(host.platform)),
		[deviceTabs, host.platform],
	);
	const shownTabFor = useMemo(
		() => indexShownTabs(deviceTabs, tabFor, sessionPathOptionsForPlatform(host.platform)),
		[deviceTabs, host.platform, tabFor],
	);
	const awakeTabId = hideSleeping ? activeTabId : null;
	const tree = useMemo(() => {
		const gone = new Set(projectList.gone ?? []);
		const since = liveSince.current;
		for (const id of since.keys()) if (!deviceTabs.some(tab => tab.id === id)) since.delete(id);
		let stamp = Date.now();
		// The host's active local profile's only, as its sessions: a tab here still open in a project another profile of
		// the host owns makes no row of it.
		const rowTabs = deviceTabs
			.filter(tab => !tabInForeignProject(projectList, tab))
			.map(tab => {
				let seenAt = since.get(tab.id);
				if (!seenAt) {
					seenAt = new Date(stamp++).toISOString();
					since.set(tab.id, seenAt);
				}
				return { ...tab, title: tab.title ?? tabChipLabel(tab, deviceTabs), seenAt };
			});
		return familyRows(
			{
				sessions,
				ownerCatalog,
				tabs: rowTabs,
				usedThere: new Set(hostSummaries.keys()),
				// The host names an opener beside a row its windows' tabs hold (then `heldOnHost`) or that its records say
				// it closed: a row no tab holds that names one is a closed child.
				closed: new Set(
					sessions.flatMap(session => (typeof session.openedBySession === "string" ? [session.path] : [])),
				),
				botWorkers: new Set(
					hostBots.flatMap(bot => (bot.workers ?? bot.workerLinks)?.map(worker => worker.session) ?? []),
				),
				botRows,
				botsRoot: projectList.botsRoot,
				projects: projectList.projects,
				removed: projectList.removed,
				folder: cwd => {
					const project = projectList.worktrees[cwd];
					const kind = projectList.worktreeKinds?.[cwd];
					return {
						...(project === undefined ? {} : { project }),
						...(kind === undefined ? {} : { kind }),
						gone: gone.has(cwd),
					};
				},
				workspace: hostWorkspace,
				titleOf: rowTitle,
				nameOf,
				hasContent: sessionHasContent,
				archived: hostArchived,
				nested: NO_PATHS,
				order: {
					pinnedSessions: hostPins,
					pinnedGroups: layout?.pinnedGroups ?? NO_KEYS,
					groupOrder: layout?.groupOrder ?? NO_KEYS,
					sessionOrder: list => layout?.sessionOrder[list],
					sessionParents: layout?.sessionParents,
					projectGroup: cwd => layout?.projectGroups?.[cwd],
					sort: sessionSort,
					hideSleeping,
				},
				query: "",
				// The host's summary of each row, as the row reads it.
				activity: session =>
					rowActivity(
						ownerSummary(hostSummaries, session) ??
							(session.liveTabId === undefined
								? undefined
								: hostSummaries.get(unsavedSessionKey(session.liveTabId))),
						session,
					),
				current: session => shownTabFor(session)?.id === awakeTabId,
				now: minute,
				pathOptions: sessionPathOptionsForPlatform(host.platform),
			},
			remoteTabs,
		);
	}, [
		sessions,
		hostBots,
		botRows,
		deviceTabs,
		remoteTabs,
		ownerCatalog,
		hostSummaries,
		projectList,
		nameOf,
		hostWorkspace,
		layout,
		hostPins,
		hostArchived,
		shownTabFor,
		sessionSort,
		hideSleeping,
		awakeTabId,
		minute,
		host.platform,
	]);
	// What each of the host's sessions works in (picture, branch), asked of the host, as this computer's rows ask it.
	// Only this host's answers re-render its rows.
	const sessionTargets = useSessionTargetsOn(host.deviceId);
	useEffect(() => {
		const rows = new Map<string, { sessionPath: string; cwd: string; stamp?: string }>();
		for (const tab of deviceTabs)
			if (tab.sessionPath && tab.kind !== "chat")
				rows.set(tab.sessionPath, { sessionPath: tab.sessionPath, cwd: tab.cwd });
		for (const session of sessions)
			if (session.kind !== "chat")
				rows.set(session.path, { sessionPath: session.path, cwd: session.cwd, stamp: session.modified });
		return requestSessionTargets(host.deviceId, [...rows.values()]);
	}, [sessions, deviceTabs, host.deviceId]);
	// While the pointer is on the sidebar the host's rows keep their places (`sidebar-hold.ts`), as this computer's do.
	const ownOrder = useMemo(
		() => JSON.stringify([layout, query, sessionSort, hideSleeping]),
		[layout, query, sessionSort, hideSleeping],
	);
	const filtered = useMemo(
		() => filterSidebarRows(tree.rows, query, { titleOf: rowTitle, nameOf }),
		[tree, query, nameOf],
	);
	const rows = useHeld(filtered, holdRows, ownOrder);
	const {
		chats,
		groups: folderGroups,
		children: familyChildrenOf,
		archived: archivedRows,
		folderMissing: missingFolders,
	} = rows;
	// The host's projects and its bots' trees by the one projection this computer's own sidebar uses
	// (`sidebarBotProjection`): the host's bots' folders are no projects here (orca-bots-remote), and a worker leaves
	// its project only while the Bots section draws it under its bot's chat (`RemoteBotChats`, same `botTree`).
	const { groups } = useMemo(
		() =>
			sidebarBotProjection({
				groups: folderGroups,
				owners: botRows,
				bots: listedBots,
				rows: sessions,
				facts: botTreeFacts(projectList),
				options: sessionPathOptionsForPlatform(host.platform),
				query,
				view: botChatsView,
			}),
		[listedBots, botRows, folderGroups, sessions, projectList, host.platform, query, botChatsView],
	);
	// The host's tabs on paired devices its sessions opened, by the row they nest under.
	const remoteChildrenOf = useMemo(() => {
		const byRoot = new Map<string, SessionTab[]>();
		for (const tab of remoteTabs) {
			const root = tree.remote.get(tab.id);
			if (root !== undefined) byRoot.set(root, [...(byRoot.get(root) ?? []), tab]);
		}
		return byRoot;
	}, [remoteTabs, tree]);
	const archivedOpen = useSidebarFolds(s => s.deviceArchived[host.deviceId] === true);
	const archivedShown = archivedOpen || query.length > 0;
	const motionRef = useRef<HTMLDivElement>(null);
	const groupDropped = useSidebarListMotion(
		motionRef,
		groups.map(group => group.cwd),
		query.length > 0,
	);

	const projectPaths = groups.map(group => group.cwd);
	const projectListOrder = { paths: projectPaths, pinned: layout?.pinnedGroups ?? NO_KEYS };
	const moveGroup = (cwd: string, delta: -1 | 1) => {
		const next = canMoveWithin(projectListOrder, cwd, delta) && moveInOrder(projectPaths, cwd, delta);
		if (next) void changeLayout({ op: "set-group-order", order: next });
	};
	// Dragging a project header moves it, as on this computer's own list (a 6 px move arms it, so a click still folds).
	const groupSensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));
	const onGroupDragEnd = ({ active, over }: DragEndEvent) => {
		if (!editable || query || !over || !canDropOn(projectListOrder, String(active.id), String(over.id))) return;
		groupDropped();
		void changeLayout({
			op: "set-group-order",
			order: reorderProjects(projectPaths, String(active.id), String(over.id)),
		});
	};
	/** The list a session row sits in (its project, or the Chats section) and that list's visible order. */
	const listOf = (session: DeviceSession): SessionList | null => {
		// A filtered list, or one sorted other than by the person's order, shows the rows in another order: a move there
		// would forget where the hidden ones were.
		if (!editable || query || sessionSort !== "manual" || session.liveTabId !== undefined) return null;
		// A row the host has no file for yet (a new tab's) has no place to keep.
		const stored = (list: readonly DeviceSession[]) =>
			list.filter(row => row.liveTabId === undefined && !row.departed).map(row => row.path);
		if (chats.some(item => item.path === session.path))
			return { key: CHATS_ORDER_KEY, paths: stored(chats), pinned: hostPins };
		const group = groups.find(item => item.sessions.some(row => row.path === session.path));
		return group && group.sleeping.length === 0
			? { key: group.cwd, paths: stored(group.sessions), pinned: hostPins }
			: null;
	};
	const reorder = useSessionReorder({
		titleOf: path => {
			const found = tree.rows.sessions.find(session => session.path === path);
			return found ? sessionDisplayLabel(found, "") : "";
		},
		save: (list, order, path, over) =>
			changeLayout({ op: "set-session-order", list: list.key, order, move: { path, over } }),
	});
	const moveSession = (session: DeviceSession, delta: -1 | 1) =>
		reorder.moveBy(listOf(session), session.path, delta, sessionDisplayLabel(session, ""));

	const { reviewOfPath } = useSidebarReviews();

	const openSession = (session: DeviceSession) => {
		if (!read) return;
		if (session.historyOnly) {
			useUiStore.getState().openMissingFolder({
				sessionPath: session.path,
				folder: session.cwd,
				historyOnly: true,
				device: host.deviceId,
			});
			return;
		}
		const owner = tabFor(session);
		logSelection(
			{ list: "device", how: owner ? "focus" : "open", held: rows.held.has(session.path) },
			session,
			owner,
		);
		if (owner) {
			useUiStore.getState().closeDestination();
			void useTabsStore.getState().switchTab(owner.id);
			return;
		}
		// openTab reports its own failures (toast) and resolves null.
		void onOpen({ cwd: session.cwd, sessionPath: session.sessionRef ?? session.path, kind: session.kind ?? "agent" });
	};

	/**
	 * A session the host's own agent opened, as a one-line child under its opener, from what the host says of it (its
	 * summary, its review list's verdict on the row, the review list here when this window views the opener, the
	 * indexed failure), by the local rows' status rule (Sidebar.tsx). A tab here on it changes nothing but the
	 * selection: built from the tab, a selected child lost the host's verdict and read "done".
	 */
	const familyChildFor = (child: DeviceSession): FamilyOpened => {
		const tab = tabFor(child);
		const run = summaryRowState(ownerSummary(hostSummaries, child));
		const review = reviewOfPath.get(reviewKey(host.deviceId, child.path));
		// The host's live summary (its omp failed) and the last run a tab here saw end in an error count with its review
		// and indexed verdicts: held or not, a failed child never reads "done".
		const failed =
			run.failed ||
			review?.failed === true ||
			child.childProblem === "failed" ||
			child.status === "error" ||
			(child.personClosedChild === true && child.status === "aborted") ||
			tab?.lastRun?.stopReason === "error" ||
			tab?.lastRun?.stopReason === "aborted";
		const running = run.running || review?.state === "running";
		const status = openedChildStatus({
			waiting: run.waiting || review?.waiting === true,
			running,
			finished: !running,
			failed,
			unmerged: reviewUnmerged(review) || child.childProblem === "unmerged",
		});
		const childParts = sessionDisplayParts(child, t("sidebar.untitled"));
		const title = childParts.title;
		const statusLabel =
			status === "failed"
				? t("sidebar.row.failed")
				: status === "unmerged"
					? t("sidebar.family.readyToMerge")
					: status === "waiting"
						? t("sidebar.row.needsInput")
						: status === "running"
							? t("sidebar.signal.running")
							: status === "done"
								? t("tabs.done")
								: "";
		const { selected } = selectionOf(shownTabFor(child)?.id);
		const id = `device:${host.deviceId}:${child.path}`;
		const key = `session:${id}`;
		return {
			key: id,
			kind: review?.branch !== undefined || projectList.worktrees[child.cwd] !== undefined ? "worktree" : "session",
			status,
			state: status ? CHILD_TOKEN[status] : null,
			stateLabel: statusLabel,
			title,
			auto: childParts.auto,
			age: status !== "running" ? <TimeAgo className="text-(--sc-text-subtle)" iso={child.modified} /> : undefined,
			// The host's own child, under the host's own name already: no device label, as on the host's window.
			tooltip: [
				combinedTitle(childParts),
				statusLabel,
				`${host.name} · ${child.cwd}`,
				missingFolders.has(child.path) ? t("sidebar.folderMissingTip", { folder: child.cwd }) : null,
			]
				.filter(Boolean)
				.join("\n"),
			selected,
			onOpen: () => openSession(child),
			// The same row menu as the host's own rows: the child is the host's session, with the host's paths and rights.
			buttonProps: {
				tabIndex: -1,
				"data-roving-item": key,
				onKeyDown: event => {
					const anchor = anchorFromMenuKey(event);
					if (anchor) openRowMenu(child, anchor, title);
				},
			},
			rowProps: {
				onContextMenu: event => openRowMenu(child, anchorFromEvent(event), title),
				"data-active": selected,
				"data-session-path": child.path,
				"data-folder-missing": missingFolders.has(child.path) || undefined,
				"data-sidebar-opened-session": true,
				"data-device": host.deviceId,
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
	 * A delete a turn running on the host refused (in a tab here, a host window's or another device's): one action
	 * stops every turn on the session there (the host answers once their runs ended) and runs the same delete again,
	 * which the person already confirmed.
	 */
	const refuseRunning = (session: DeviceSession) => {
		setPendingDelete(null);
		toast({
			variant: "warning",
			message: t("remote.sidebar.deleteRunning", { device: host.name }),
			action: {
				label: t("sidebar.stopAndDelete"),
				run: () =>
					void window.omp.sessions.stop(session.path, host.deviceId).then(
						() => confirmDelete(session),
						error => toastError({ title: t("remote.sidebar.stopFailed", { device: host.name }), error }),
					),
			},
			durationMs: 15_000,
		});
	};

	// Like the local list (Sidebar.tsx): the tab showing the session closes first, then main waits for the host's
	// omp to let go of the file and the host deletes it (its own `sessions.delete`). A turn running there, in a tab
	// here or one the device cannot see (a host window's, another device's), refuses it and offers Stop and delete.
	const confirmDelete = async (session: DeviceSession) => {
		if (tabFor(session)?.status === "running") {
			refuseRunning(session);
			return;
		}
		const tab = tabFor(session);
		const nativeOwner = nativeDeleteTargetOf(session.path, tab);
		setDeleting(true);
		try {
			if (!(await useTabsStore.getState().closeDeletedSession(session.path, tab?.id))) {
				setPendingDelete(null);
				return;
			}
			await deleteSession(session.path, nativeOwner);
			setPendingDelete(null);
		} catch (cause) {
			if (ipcErrorCode(cause) === "session_running") refuseRunning(session);
			else toastError({ title: t("sidebar.deleteFailed"), error: cause });
		} finally {
			setDeleting(false);
		}
	};

	/** Deletes the picked sessions on the host one after another; one with a turn running there stays. */
	const confirmDeletePicked = async (rows: readonly DeviceSession[]) => {
		setDeleting(true);
		let running = false;
		try {
			for (const session of rows) {
				const tab = tabFor(session);
				if (tab?.status === "running") {
					running = true;
					continue;
				}
				const nativeOwner = nativeDeleteTargetOf(session.path, tab);
				// eslint-disable-next-line no-await-in-loop -- sequential, as this computer's picked rows
				if (!(await useTabsStore.getState().closeDeletedSession(session.path, tab?.id))) continue;
				try {
					// eslint-disable-next-line no-await-in-loop -- sequential, as this computer's picked rows
					await deleteSession(session.path, nativeOwner);
				} catch (error) {
					if (ipcErrorCode(error) !== "session_running") throw error;
					running = true;
				}
			}
			clearPicks();
			if (running) toast({ variant: "warning", message: t("sidebar.menu.taskRunning") });
		} catch (error) {
			toastError({ title: t("sidebar.deleteFailed"), error });
		} finally {
			setPendingPicked(null);
			setDeleting(false);
		}
	};

	/** A turn running on the host in a tab here (a host window's or another device's is refused by the host). */
	const isHostBusy = (session: DeviceSession) => {
		const tab = tabFor(session);
		return tab !== undefined && tab.status !== "asleep" && tabSignalPresentation(tab).active;
	};

	/** The project's one Delete (project-delete.ts): off the host's project list, its sessions too when asked. */
	const confirmDeleteProject = async (group: RowGroup, alsoSessions: boolean) => {
		setDeleting(true);
		try {
			await deleteProject({
				device: host.deviceId,
				cwd: group.cwd,
				members: group.members,
				sessions: group.sessions,
				alsoSessions,
				isBusy: isHostBusy,
				deleteSession,
			});
			setPendingProject(null);
		} catch (cause) {
			toastError({ title: t("sidebar.deleteFailed"), error: cause });
		} finally {
			setDeleting(false);
		}
	};

	/** Shows a new name in the title bar of the tab that holds the session, without waiting for the list to refresh. */
	const showName = (session: DeviceSession, name: string) => {
		const store = sessionRuntimeStore<SessionStore>(tabFor(session)?.id ?? null, "session");
		if (store?.getState().sessionId === session.id) store.setState({ sessionName: name });
	};
	const startRename = (session: DeviceSession) => {
		const initialName = sessionDisplayTitle(session, "");
		setRenameDraft(initialName);
		setRenaming({ path: session.path, initialName });
	};
	const commitRename = (session: DeviceSession, value: string) => {
		setRenaming(null);
		const name = value.trim();
		if (!renaming || !name || name === renaming.initialName.trim()) return;
		renameSession(session.path, name).then(
			() => showName(session, name),
			error => toastError({ title: t("sidebar.renameFailed"), error }),
		);
	};

	/** Open a stored session in a new tab placed beside the focused one (this computer's rule, Sidebar.tsx). */
	const openInSplit = async (session: DeviceSession) => {
		const anchorTabId = useTabsStore.getState().activeTabId;
		const opened = await onOpen({ cwd: session.cwd, sessionPath: session.path, kind: session.kind ?? "agent" });
		if (!opened || !anchorTabId || opened === anchorTabId) return;
		// openTab focused the new tab: bring the previous one back, then split the new one in beside it.
		await useTabsStore.getState().switchTab(anchorTabId);
		await useTabsStore.getState().splitTab(opened, "right");
	};

	/** Move a stored session's file to another project folder of the host (stock SessionManager.moveTo there). */
	const moveStoredSession = async (session: DeviceSession, target: string) => {
		setMoveMenu(null);
		try {
			await window.omp.sessions.move(session.path, target, host.deviceId);
			toast({ variant: "success", message: t("sidebar.moved", { name: nameOf(target) }) });
			refresh();
		} catch (error) {
			toastError({ title: t("sidebar.moveFailed"), error });
		}
	};
	const moveToOtherFolder = async (session: DeviceSession) => {
		try {
			const picked = await pickWorkspaceDirectory({
				title: t("sidebar.move.pickTitle"),
				buttonLabel: t("sidebar.move.pickButton"),
				device: host.deviceId,
			});
			if (picked && picked !== session.cwd) await moveStoredSession(session, picked);
		} catch (error) {
			toastError({ title: t("sidebar.moveFailed"), error });
		}
	};

	/** The row's menu: the one builder this computer's rows use (session-menu.ts), with what a host's row can do. */
	const menuFor = (session: DeviceSession): ContextMenuItem[] => {
		const tab = tabFor(session);
		const list = listOf(session);
		const signal = tab && tab.status !== "asleep" ? tabSignalPresentation(tab) : null;
		return sessionMenuItems({
			facts: {
				// A tab's row whose omp already names its file is the host's session as much as an indexed one: it can be
				// renamed and deleted there; one still on `tab:<id>` has no file (`hostRowDeletable`).
				stored: !session.path.startsWith("tab:") && !isNativeSessionId(session.path),
				deletable: hostRowDeletable(session.path, tab),
				hasTab: tab !== undefined,
				busy: signal?.active === true,
				tabFocused: tab !== undefined && tab.id === activeTabId,
				tabInSplit: tab !== undefined && splitIds?.has(tab.id) === true,
				splitShown: splitIds !== null,
				unread: tab?.unreadDone === true,
				canCloseTab: allTabs.filter(entry => !entry.ghost).length > 1,
				chat: session.kind === "chat",
				pinned: hostPins.includes(session.path),
				archived: hostArchived.has(session.id),
				agentHidden: false,
				canMoveUp: canMoveWithin(list, session.path, -1),
				canMoveDown: canMoveWithin(list, session.path, 1),
				...(tab ? { ports: portsByTab[tab.id] ?? [] } : {}),
				idOnly: isNonFileSessionKey(session.path),
				native: isNativeSessionId(session.path),
			},
			actions: {
				openSplit: () => void openInSplit(session),
				openWindow: () =>
					void window.omp.sessions
						.openInNewWindow({ sessionPath: session.path, cwd: session.cwd, device: host.deviceId })
						.then(
							ok => {
								if (!ok) toast({ variant: "error", message: t("sidebar.openFailed") });
							},
							error => toastError({ title: t("sidebar.openFailed"), error }),
						),
				...(tab
					? {
							splitTab: placement => {
								useUiStore.getState().closeDestination();
								void useTabsStore.getState().splitTab(tab.id, placement);
							},
							unsplit: () => void useTabsStore.getState().unsplit(tab.id),
							markUnread: () => useTabsStore.getState().markUnread(tab.id),
							// The host refuses it if a turn started after the menu was drawn (`tab.closeIfIdle`).
							closeTab: () =>
								void useTabsStore
									.getState()
									.closeTab(tab.id, undefined, { rejectIfBusy: true, notifyRefusal: true }),
						}
					: {}),
				rename: () => startRename(session),
				...(session.path.startsWith("tab:") ? {} : { links: () => setLinksFor(session.path) }),
				copyTitle: () => void copyText(sessionDisplayLabel(session, t("sidebar.untitled"))),
				// The path on the host (or a Provider CLI session's ID there); a tab's row before its first write has none.
				...(session.path.startsWith("tab:") ? {} : { copyPath: () => void copyText(session.path) }),
				togglePin: editable
					? () =>
							void changeLayout({
								op: "set-session-pinned",
								path: session.path,
								pinned: !hostPins.includes(session.path),
							})
					: undefined,
				...(list
					? {
							moveUp: () => void moveSession(session, -1),
							moveDown: () => void moveSession(session, 1),
						}
					: {}),
				moveToProject: () => setMoveMenu({ session, ...menuAnchor.current }),
				// A bot of that computer takes it there; a bot's own chat is not handed to a bot.
				...(!session.path.startsWith("tab:") &&
				allBots.some(bot => bot.device === host.deviceId) &&
				!botOfFolder(allBots, session.cwd, host.deviceId)
					? {
							handToBot: () =>
								openBotDialog({
									kind: "hand",
									tabId: session.path,
									title: sessionDisplayTitle(session, ""),
									device: host.deviceId,
								}),
						}
					: {}),
				toggleArchive: editable
					? () =>
							void changeLayout({
								op: "set-sessions-archived",
								ids: [session.id],
								archived: !hostArchived.has(session.id),
							})
					: undefined,
				...(editable && !session.path.startsWith("tab:")
					? {
							setEmoji: () =>
								openProjectDialog({
									kind: "emoji",
									device: host.deviceId,
									path: session.path,
									name: sessionDisplayTitle(session, t("sidebar.untitled")),
								}),
							setParent: () =>
								openProjectDialog({
									kind: "parent",
									device: host.deviceId,
									path: session.path,
									name: sessionDisplayTitle(session, t("sidebar.untitled")),
									candidates: tree.rows.code
										.filter(
											other =>
												other.cwd === session.cwd &&
												other.path !== session.path &&
												other.liveTabId === undefined &&
												tree.rows.rootOf.get(other.path) !== session.path,
										)
										.map(other => ({
											path: other.path,
											title: sessionDisplayTitle(other, t("sidebar.untitled")),
										})),
								}),
							...(tree.rows.rootOf.has(session.path)
								? {
										removeParent: () =>
											void setSidebarEntry(host.deviceId, "sessionParents", session.path, ""),
									}
								: {}),
						}
					: {}),
				saveBundle: anonymized => {
					if (tab)
						void saveDiagnosticBundle({ tabId: tab.id, title: sessionDisplayTitle(session, "") }, anonymized);
				},
				remove: () => setPendingDelete(session),
				...(tab ? portMenuActions(tab.id, t) : {}),
			},
			t,
			altHint: !touchInput,
		});
	};

	/** Opens a row's menu at `anchor`; on one of several picked rows it acts on them all. */
	const openRowMenu = (session: DeviceSession, anchor: { x: number; y: number }, label: string) => {
		const rows = picked.has(session.path)
			? [...tree.rows.code, ...tree.rows.chats, ...tree.rows.archived].filter(row => picked.has(row.path))
			: [];
		if (rows.length < 2) {
			setRowMenu({ ...anchor, session, label });
			return;
		}
		const archived = rows.every(row => hostArchived.has(row.id));
		const archivable = archived ? rows : rows.filter(row => tabFor(row) === undefined);
		setRowMenu({
			...anchor,
			label: t("sidebar.pickedMenu", { count: rows.length }),
			items: pickedMenuItems({
				count: rows.length,
				archivable: archivable.length,
				archived,
				actions: {
					...(editable
						? {
								toggleArchive: () => {
									clearPicks();
									void changeLayout({
										op: "set-sessions-archived",
										ids: archivable.map(row => row.id),
										archived: !archived,
									});
								},
							}
						: {}),
					remove: () => setPendingPicked(rows),
				},
				t,
			}),
		});
	};

	/**
	 * The sessions a row's agent opened, as family rows: the host's own, then the tabs the host's windows hold on paired
	 * devices that it opened.
	 */
	const openedOf = (session: DeviceSession): FamilyOpened[] => [
		...(familyChildrenOf.get(session.path) ?? []).map(familyChildFor),
		...(remoteChildrenOf.get(session.path) ?? []).map(childForTab),
	];

	/** What a folded header of this host's list counts of a row: its own token, then its family's (`fold-summary.ts`). */
	const hostFoldSignals = (session: DeviceSession): (FoldSignal | null)[] => [
		summaryRowState(ownerSummary(hostSummaries, session)).fold,
		...openedOf(session).map(childFoldSignal),
	];

	const renderRow = (session: DeviceSession) => {
		// It left while the person points at the list: its place stays, empty, until the pointer leaves.
		if (session.departed)
			return (
				<div
					aria-hidden
					className="py-1"
					data-flip-key={`session:${session.path}`}
					data-sidebar-gap="session"
					key={session.sessionRef ?? session.path}
				/>
			);
		const tab = tabFor(session);
		// The host's summary of it, by its file; a tab here the host's omp has named no file for yet, by that tab.
		const summary =
			ownerSummary(hostSummaries, session) ??
			(tab && !tab.sessionPath ? hostSummaries.get(unsavedSessionKey(tab.id)) : undefined);
		const rowRun = summaryRowState(summary);
		const { signal, waiting, running, settling, reason } = rowRun;
		const working = signal?.running === true || running;
		// Every pane of the split on screen reads as selected, like the local list (Sidebar.tsx); the focused one adds data-pane-focus.
		const { current, inSplit: inVisibleSplit, selected: active } = selectionOf(shownTabFor(session)?.id);
		const indexed = session.liveTabId === undefined;
		const folderMissing = missingFolders.has(session.path);
		const titleParts: TitleParts = sessionDisplayParts(
			// The name the host's running omp reports (its summary) outranks the host's indexed row.
			{
				...session,
				...(summary?.title ? { title: summary.title } : {}),
				autoTitle: summary ? summary.autoTitle : session.autoTitle,
			},
			indexed ? t("sidebar.untitled") : t("sidebar.newSession"),
		);
		const title = combinedTitle(titleParts);
		if (renaming?.path === session.path) {
			const rovingKey = `device-session:${host.deviceId}:${session.path}`;
			const stopRenaming = () => {
				setRenaming(null);
				// The field unmounts: the row takes focus back.
				requestAnimationFrame(() =>
					document.querySelector<HTMLElement>(`[data-roving-item="${CSS.escape(rovingKey)}"]`)?.focus(),
				);
			};
			return (
				<div
					className="omp-sidebar-session-rename grid content-center py-0.5 pr-1 pl-1"
					data-flip-key={`session:${session.path}`}
					key={session.sessionRef ?? session.path}
				>
					<SidebarRenameField
						onCancel={stopRenaming}
						onChange={setRenameDraft}
						onCommit={(value, via) => {
							commitRename(session, value);
							if (via === "enter") stopRenaming();
						}}
						onGenerated={generated => {
							showName(session, generated);
							stopRenaming();
						}}
						tabId={tab?.id}
						value={renameDraft}
					/>
				</div>
			);
		}
		// The same two lines as this computer's rows (Sidebar.tsx): the picture of the repository the host says it
		// works in, the title, then the state, branch, family count and the one ⋯; a tab open elsewhere is said in
		// words only.
		const openElsewhere = tab !== undefined && !current && !inVisibleSplit;
		const target =
			session.kind === "chat"
				? null
				: resolveRowTarget(sessionTargets, host.deviceId, session.path, {
						name: nameOf(projectList.worktrees[session.cwd] ?? session.cwd),
						artwork: null,
						head: null,
					});
		const branchRow: BranchRow | null =
			target?.root && target.head?.kind === "branch"
				? { device: host.deviceId, root: target.root, branch: target.head.name }
				: null;
		if (branchRow) {
			shownBranches.push(branchRow);
			if (current) selectedBranches.unshift(branchRow);
			else if (tab) selectedBranches.push(branchRow);
		}
		const pr = branchPrOf(branchPrs, branchRow);
		const prWords = pr ? branchPrWords(t, pr) : null;
		const linkWords = indexed ? sessionLinksWords(t, sessionLinks[session.path] ?? []) : null;
		const portWords = tab ? sessionPortsWords(t, portsByTab[tab.id] ?? []) : null;
		// Its family, as a local row's (Sidebar.tsx): the tab's subagents and the sessions its agent opened. The ones
		// running light the row as on the host, though no tab here holds it.
		const opened = openedOf(session);
		const runningOpened = opened.filter(child => child.status === "running").length;
		// The leading status lane, by this computer's rows' rule (Sidebar.tsx): the host's summary decides it.
		const lane = laneState({
			run: rowRun,
			attention: rowRun.ask,
			live: sessionLive({
				agents: workingAgentCount(summary?.agents ?? []),
				opened: runningOpened,
				running,
				settling,
				waiting,
			}),
			stopped: tab?.lastRun?.stopReason === "aborted",
			pullRequest: pr?.state === "OPEN",
			open: tab !== undefined,
		});
		const age = indexed ? <TimeAgo className="text-(--sc-text-subtle)" iso={session.modified} /> : null;
		const list = listOf(session);
		const pinned = hostPins.includes(session.path);
		const marker = pinned ? <Pin aria-label={t("sidebar.pinned")} className="size-(--sc-icon-sm)" /> : null;
		const family = tab !== undefined || opened.length > 0 || (summary?.agents.length ?? 0) > 0;
		// Its own key: two hosts may keep a session at the same path, and this computer's prune never sees host rows.
		const familyKey = `device:${host.deviceId}:${session.path}`;
		const rowTip = [
			title,
			target ? t("sidebar.row.repositoryTip", { name: target.name }) : null,
			target?.head ? headWords(t, target.head).tip : null,
			prWords,
			linkWords,
			openElsewhere && !working ? t("sidebar.row.open") : null,
			folderMissing ? t("sidebar.folderMissingTip", { folder: session.cwd }) : null,
			reason ?? null,
			portWords,
			indexed ? formatClock(session.modified) : null,
		]
			.filter(Boolean)
			.join("\n");
		return (
			<Fragment key={session.sessionRef ?? session.path}>
				<ListRow
					leading={
						<span className="omp-session-leading">
							<SessionStatusLane prTone={pr ? branchPrTone(pr) : undefined} state={lane} />
							<SessionRowArtwork target={target} />
						</span>
					}
					buttonProps={{
						tabIndex: -1,
						"data-roving-item": `device-session:${host.deviceId}:${session.path}`,
						// As on this computer's rows (Sidebar.tsx): the last exchange joins the native tooltip on hover.
						onPointerEnter: event => {
							const row = event.currentTarget;
							void import("../../../lib/last-exchange").then(
								({ rowTipWithExchange }) => {
									const tip = rowTipWithExchange(t, rowTip, {
										tabId: tab?.id,
										sessionPath: session.path,
										device: host.deviceId,
										stamp: session.modified,
									});
									if (tip) row.title = tip;
								},
								() => undefined,
							);
						},
						onKeyDown: event => {
							const anchor = anchorFromMenuKey(event);
							if (anchor) {
								openRowMenu(session, anchor, title);
								return;
							}
							// Alt+↑/↓ moves the row in its list, as on this computer's own rows.
							if (
								event.altKey &&
								(event.key === "ArrowUp" || event.key === "ArrowDown") &&
								moveSession(session, event.key === "ArrowUp" ? -1 : 1)
							)
								event.preventDefault();
							else if (event.key === "F2" && indexed) {
								event.preventDefault();
								startRename(session);
							}
						},
					}}
					className="omp-sidebar-session-row"
					key={session.sessionRef ?? session.path}
					secondary={
						<SessionRowLine
							age={folderMissing ? null : age}
							head={target?.head ?? null}
							marks={
								<>
									{folderMissing && <SidebarFolderMissingMark />}
									{marker}
								</>
							}
						/>
					}
					secondaryEnd={
						<SessionRowEnd>
							{hasFamilyChip(summary?.agents ?? [], opened, hiddenFamilies.has(familyKey)) && (
								<SidebarSubagentsToggle
									agents={summary?.agents}
									opened={opened}
									sessionKey={familyKey}
									tabId={tab?.id ?? null}
								/>
							)}
							<IconButton
								data-sidebar-row-menu
								icon={<MoreHorizontal />}
								label={t("sidebar.sessionMenu")}
								onClick={event => {
									const rect = event.currentTarget.getBoundingClientRect();
									openRowMenu(session, { x: rect.left, y: rect.bottom + 4 }, title);
								}}
								size="sm"
								tabIndex={-1}
							/>
						</SessionRowEnd>
					}
					onClick={event => {
						if (
							pickRow({
								list: host.deviceId,
								path: session.path,
								pickable: indexed,
								event,
								rows: () =>
									[...(motionRef.current?.querySelectorAll<HTMLElement>("[data-pickable-there]") ?? [])].map(
										row => row.dataset.deviceSession ?? "",
									),
								shown: deviceTabs.find(entry => entry.id === activeTabId)?.sessionPath,
							})
						)
							return;
						openSession(session);
					}}
					rowProps={{
						// Dragged onto a session pane, the open tab joins the split there (SplitWorkspace takes `omp:tab-drag`);
						// dropped on a row of its own list it moves there.
						...reorder.rowDrag(session.path, list, tab ? { id: tab.id, shown: current } : undefined),
						"data-device-session": session.path,
						"data-pickable-there": indexed || undefined,
						"data-picked": (indexed && picked.has(session.path)) || undefined,
						"data-flip-key": `session:${session.path}`,
						onContextMenu: event => openRowMenu(session, anchorFromEvent(event), title),
						"data-active": active,
						"data-current": (current && active) || undefined,
						"data-pane-focus": (active && current && selectionOf(tab?.id).splitShown) || undefined,
						"data-pane-shown": (active && !current && selectionOf(tab?.id).splitShown) || undefined,
						"data-folder-missing": folderMissing || undefined,
						"data-unseen": lane === "done" || undefined,
						"data-live": indexed ? undefined : true,
					}}
					selected={active}
					title={
						<>
							{layout?.sessionEmoji?.[session.path] && (
								<span aria-hidden className="mr-1 shrink-0" data-session-emoji>
									{layout.sessionEmoji[session.path]}
								</span>
							)}
							<SessionLiveTitle
								agents={workingAgentCount(summary?.agents ?? [])}
								opened={runningOpened}
								parts={titleParts}
								running={running}
								settling={settling}
								waiting={waiting}
							/>
							{working && <span className="sr-only">, {t("sidebar.signal.running")}</span>}
							{openElsewhere && !working && <span className="sr-only">, {t("sidebar.row.open")}</span>}
							{prWords && <span className="sr-only">, {prWords}</span>}
							{linkWords && <span className="sr-only">, {linkWords}</span>}
							{portWords && <span className="sr-only">, {portWords}</span>}
						</>
					}
					titleText={rowTip}
				/>
				{family && (
					<SidebarSubagents
						agents={summary?.agents}
						opened={opened}
						sessionKey={familyKey}
						tabId={tab?.id ?? null}
					/>
				)}
			</Fragment>
		);
	};

	if (error && tree.rows.sessions.length === 0) {
		return (
			<InlineNotice
				action={
					<Button onClick={() => refresh(true)} size="sm" variant="ghost">
						{t("common.retry")}
					</Button>
				}
				className="px-2.5 py-1.5"
				detail={error}
				live
				title={t("sidebar.loadFailed")}
				tone="danger"
			/>
		);
	}
	if (isLoading && tree.rows.sessions.length === 0) {
		return (
			<div aria-label={t("sidebar.loading")} className="flex justify-center py-2" role="status">
				<Spinner size="sm" />
			</div>
		);
	}
	if (chats.length === 0 && groups.length === 0 && archivedRows.length === 0) {
		if (!read) return null;
		if (!catalogReady || !ownerCatalog)
			return (
				<p className="px-2.5 py-1.5 text-sc-xs text-(--sc-text-muted)" role="status">
					{t("sidebar.catalogPartial")}
				</p>
			);
		return (
			<p className="px-2.5 py-1.5 text-sc-xs text-(--sc-text-muted)" data-device-empty>
				{query ? t("sidebar.noMatch") : t("remote.sidebar.empty")}
			</p>
		);
	}
	const dialog = (
		<>
			<ConfirmDialog
				busy={deleting}
				consequence={
					pendingDelete
						? t("remote.sidebar.deleteMessage", {
								name: sessionDisplayTitle(pendingDelete, t("sidebar.untitled")),
								device: host.name,
							})
						: ""
				}
				onCancel={() => setPendingDelete(null)}
				onConfirm={() => {
					if (pendingDelete) void confirmDelete(pendingDelete);
				}}
				open={pendingDelete !== null}
				title={t("sidebar.deleteConfirm")}
			/>
			<ConfirmDialog
				busy={deleting}
				consequence={t("sidebar.deleteGroupWarning")}
				onCancel={() => setPendingPicked(null)}
				onConfirm={() => {
					if (pendingPicked) void confirmDeletePicked(pendingPicked);
				}}
				open={pendingPicked !== null}
				title={t("sidebar.deletePickedConfirm", { count: pendingPicked?.length ?? 0 })}
			>
				{t("remote.sidebar.deletePickedMessage", { count: pendingPicked?.length ?? 0, device: host.name })}
			</ConfirmDialog>
			<ProjectDeleteDialog
				busy={deleting}
				onCancel={() => setPendingProject(null)}
				onConfirm={alsoSessions => {
					if (pendingProject) void confirmDeleteProject(pendingProject, alsoSessions);
				}}
				project={
					pendingProject
						? {
								name: nameOf(pendingProject.cwd),
								saved: pendingProject.sessions.filter(isStoredRow).length,
								open: pendingProject.sessions.filter(session => tabFor(session) !== undefined).length,
							}
						: null
				}
			/>
			{rowMenu && (
				<ContextMenu
					ariaLabel={rowMenu.label}
					items={("session" in rowMenu ? menuFor(rowMenu.session) : rowMenu.items).map(item => ({
						...item,
						onSelect: modifiers => {
							menuAnchor.current = { x: rowMenu.x, y: rowMenu.y };
							setRowMenu(null);
							item.onSelect(modifiers);
						},
					}))}
					onClose={() => setRowMenu(null)}
					x={rowMenu.x}
					y={rowMenu.y}
				/>
			)}
			{moveMenu && (
				<ContextMenu
					ariaLabel={t("sidebar.menu.moveToProject")}
					items={[
						...tree.rows.allGroups
							.filter(group => group.cwd !== moveMenu.session.cwd)
							.map(group => ({
								id: `move-${group.cwd}`,
								label: nameOf(group.cwd),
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
					onClose={() => setMoveMenu(null)}
					x={moveMenu.x}
					y={moveMenu.y}
				/>
			)}
			{linksFor && (
				<SessionLinksDialog device={host.deviceId} onClose={() => setLinksFor(null)} sessionPath={linksFor} />
			)}
		</>
	);
	return (
		<div className="space-y-px" ref={motionRef}>
			{reorder.status}
			{dialog}
			{host.state === "online" && <NewTaskRows device={host.deviceId} except={projectPaths} />}
			<DndContext collisionDetection={closestCenter} onDragEnd={onGroupDragEnd} sensors={groupSensors}>
				<SortableContext items={projectPaths} strategy={verticalListSortingStrategy}>
					{groups.map((group, index) => {
						const groupCollapsed = !query && deviceGroupFolds[deviceGroupKey(host.deviceId, group.cwd)] === true;
						// A project group's first project heads it (the local list's rule, Sidebar.tsx `renderGroup`).
						const section =
							group.section && groups[index - 1]?.section !== group.section ? (
								<SidebarProjectSection
									count={groups.filter(other => other.section === group.section).length}
									device={host.deviceId}
									name={group.section}
								/>
							) : null;
						if (
							group.section &&
							!query &&
							sectionFolds[projectSectionFold(host.deviceId, group.section)] === true
						)
							return <Fragment key={group.cwd}>{section}</Fragment>;
						const name = nameOf(group.cwd);
						const pinned = layout?.pinnedGroups.includes(group.cwd) === true;
						const archivable = group.sessions.filter(
							row => !row.departed && isStoredRow(row) && !rows.held.has(row.path),
						);
						const groupItems = projectMenuItems({
							facts: {
								pinned,
								canMoveUp: canMoveWithin(projectListOrder, group.cwd, -1),
								canMoveDown: canMoveWithin(projectListOrder, group.cwd, 1),
								archivable: archivable.length,
							},
							actions: {
								// The row's + in the menu too: a session in a folder that is there, on a host that answers.
								...(!group.missing && read
									? {
											newAgent: () => void onOpen({ cwd: group.cwd, kind: "agent" }),
											newWorktree: () =>
												useUiStore
													.getState()
													.openWorktreeDialog({ baseCwd: group.cwd, device: host.deviceId }),
										}
									: {}),
								// The folder is on the host: its path copies, but no file manager here can open it.
								copyPath: () => void copyText(group.cwd),
								...(editable
									? {
											// A host older than project names on the link sends none, and takes no rename.
											...(aliases
												? {
														rename: () => setRenamingProject(group.cwd),
													}
												: {}),
											togglePin: () =>
												void changeLayout({ op: "set-group-pinned", cwd: group.cwd, pinned: !pinned }),
											archiveAll: () =>
												void changeLayout({
													op: "set-sessions-archived",
													ids: archivable.map(row => row.id),
													archived: true,
												}),
											moveToGroup: () =>
												openProjectDialog({ kind: "move", device: host.deviceId, cwd: group.cwd, name }),
											appearance: () =>
												openProjectDialog({ kind: "look", device: host.deviceId, cwd: group.cwd, name }),
										}
									: {}),
								...(!editable || query
									? {}
									: { moveUp: () => moveGroup(group.cwd, -1), moveDown: () => moveGroup(group.cwd, 1) }),
								...(group.missing && read
									? {
											locate: () =>
												void import("../../../lib/relocate-folder")
													.then(module =>
														module.relocateFolder({ device: host.deviceId, from: group.cwd, sessions }),
													)
													.catch((error: unknown) =>
														toastError({ title: t("sidebar.project.addFailed"), error }),
													),
										}
									: {}),
								remove: () => setPendingProject(group),
							},
							t,
						});
						return (
							<Fragment key={group.cwd}>
								{section}
								<SortableProject
									className=""
									disabled={!editable || query.length > 0 || renamingProject !== null}
									id={group.cwd}
								>
									{dragHandle => (
										<div data-device-group={group.cwd} data-project-missing={group.missing ? "" : undefined}>
											<div
												className="omp-sidebar-head group/head flex items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)"
												data-sidebar-group-head
												data-flip-key={`group:${group.cwd}`}
												onContextMenu={event =>
													setRowMenu({ ...anchorFromEvent(event), items: groupItems, label: name })
												}
												{...dragHandle}
											>
												{renamingProject === group.cwd ? (
													<ProjectNameField
														name={name}
														onClose={() => setRenamingProject(null)}
														onSave={value => {
															const alias = value.trim();
															if (alias !== name)
																void changeLayout({
																	op: "set-group-alias",
																	cwd: group.cwd,
																	alias: alias || null,
																});
														}}
													/>
												) : (
													<SidebarFoldButton
														className={
															group.missing ? "text-(--sc-text-subtle)" : "text-(--sc-text-muted)"
														}
														data-roving-item={`device-group:${host.deviceId}:${group.cwd}`}
														onClick={() =>
															useSidebarFolds
																.getState()
																.setDeviceGroupFolded(host.deviceId, group.cwd, !groupCollapsed)
														}
														tabIndex={-1}
														title={
															group.missing ? `${group.cwd}\n${t("sidebar.project.missing")}` : group.cwd
														}
														folded={groupCollapsed}
														icon={
															<ProjectGlyph
																color={layout?.projectColors?.[group.cwd]}
																emoji={layout?.projectEmoji?.[group.cwd]}
																open={!groupCollapsed}
															/>
														}
													>
														<span className="min-w-0 flex-1 truncate">{name}</span>
														{pinned && (
															<Pin
																aria-label={t("sidebar.pinned")}
																className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-subtle)"
																data-sidebar-group-pin
															/>
														)}
														{group.missing && (
															<span className="sr-only">, {t("sidebar.project.missing")}</span>
														)}
														{groupCollapsed && (
															<SidebarFoldSummary
																summary={foldSummary([
																	...group.sessions.flatMap(hostFoldSignals),
																	...group.folded.map(child => childFoldSignal(familyChildFor(child))),
																])}
															/>
														)}
													</SidebarFoldButton>
												)}
												<IconButton
													className="omp-sidebar-project-menu pointer-events-none text-(--sc-text-subtle) opacity-0 transition-opacity duration-(--sc-duration-fast) ease-(--sc-ease-standard) group-focus-within/head:pointer-events-auto group-focus-within/head:opacity-100 group-hover/head:pointer-events-auto group-hover/head:opacity-100 hover:text-(--sc-text) [@media(hover:none)]:pointer-events-auto [@media(hover:none)]:opacity-100"
													icon={<MoreHorizontal />}
													label={t("sidebar.groupMenu")}
													onClick={event => {
														const rect = event.currentTarget.getBoundingClientRect();
														setRowMenu({
															x: rect.left,
															y: rect.bottom + 4,
															items: groupItems,
															label: name,
														});
													}}
													size="sm"
													tabIndex={-1}
												/>
												<IconButton
													className="mr-1 text-(--sc-text-subtle) hover:text-(--sc-text)"
													data-device-group-new={group.cwd}
													disabled={group.missing}
													icon={<Plus />}
													label={t("sidebar.menu.newAgentHere")}
													onClick={() => void onOpen({ cwd: group.cwd, kind: "agent" })}
													size="sm"
													tabIndex={-1}
												/>
											</div>
											<Collapse open={!groupCollapsed}>
												<div className="space-y-px">
													<SidebarGroupRows
														group={group}
														renderRow={renderRow}
														onToggle={() =>
															setWokenGroups(open => {
																const next = new Set(open);
																if (!next.delete(group.cwd)) next.add(group.cwd);
																return next;
															})
														}
														open={wokenGroups.has(group.cwd)}
														rovingKey={`device-sleeping:${host.deviceId}:${group.cwd}`}
													>
														{host.state === "online" && (
															<NewTaskRows cwd={group.cwd} device={host.deviceId} />
														)}
													</SidebarGroupRows>
													<SidebarLooseChildren
														foldKey={`device-group:${host.deviceId}:${group.cwd}`}
														opened={group.folded.map(child => ({
															...familyChildFor(child),
															held: looseChildHeld(child, tree.rows.held, deviceTabs),
														}))}
													/>
												</div>
											</Collapse>
										</div>
									)}
								</SortableProject>
							</Fragment>
						);
					})}
				</SortableContext>
			</DndContext>
			{(chats.length > 0 || !query) && (
				<SidebarChats
					canAdd={read}
					count={chats.length}
					summary={() => foldSummary(chats.flatMap(hostFoldSignals))}
					deviceId={host.deviceId}
					filtering={query.length > 0}
					label={t("sidebar.chatsOn", { name: host.name })}
					newChatData={{ "data-sidebar-device-new-chat": host.deviceId }}
					newChatLabel={t("remote.sidebar.newChat", { name: host.name })}
					onNewChat={onNewChat}
				>
					{chats.map(session => renderRow(session))}
				</SidebarChats>
			)}
			{archivedRows.length > 0 && (
				<section className="mt-1" data-sidebar-archived={host.deviceId}>
					<div
						className="omp-sidebar-head flex items-center rounded-(--sc-radius-md) hover:bg-(--sc-hover)"
						data-flip-key="archived"
					>
						<SidebarFoldButton
							className="text-(--sc-text-muted)"
							data-roving-item={`device-archived:${host.deviceId}`}
							folded={!archivedShown}
							icon={<Archive aria-hidden className="size-(--sc-icon-sm) shrink-0" />}
							onClick={() => useSidebarFolds.getState().setDeviceArchivedOpen(host.deviceId, !archivedOpen)}
							tabIndex={-1}
						>
							<span className="min-w-0 flex-1 truncate">
								{t("sidebar.archived", { count: archivedRows.length })}
							</span>
							{!archivedShown && (
								<SidebarFoldSummary summary={foldSummary(archivedRows.flatMap(hostFoldSignals))} />
							)}
						</SidebarFoldButton>
					</div>
					{archivedShown && (
						<div className="space-y-px" data-archived-list>
							{archivedRows.map(session => renderRow(session))}
						</div>
					)}
				</section>
			)}
		</div>
	);
}
