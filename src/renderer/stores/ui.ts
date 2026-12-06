import { create } from "zustand";
import type { CustomProviderView, IpcSavedFolder, SessionInfo } from "../../shared/ipc-types";
import type { SshTarget } from "../../shared/ssh-tools";
import { KEYMAP_ACTIONS, type KeymapOverrides, sanitizeOverrides } from "../lib/keymap";
import type { NotificationChoice, SoundFileProblem } from "../lib/notification-sound";
import { PREFS_BOOT_RETRY_MS, readPref } from "../lib/prefs-read";
import { readSidebarVisible, writeSidebarVisible } from "../lib/sidebar-memory";
import { readPrepaintThemeMode, type ThemeMode } from "../lib/theme";
import { transitionView } from "../lib/view-transition";
import { focusedRuntimeTabId } from "./session-runtime-context";

export type { ThemeMode };

/** The side panel's views: the four the panel's header shows. */
export const PANEL_TABS = ["terminal", "diff", "preview", "files"] as const;
export type PanelTab = (typeof PANEL_TABS)[number];
/**
 * The session views that open as a sheet instead of the side panel (the user's call, 21 Oct 2026: the panel held too
 * much). Each is the component the panel used to hold, over the runtime of the tab focused when it opened.
 */
export const VIEW_SHEETS = ["jobs", "logs", "tree", "work"] as const;
export type ViewSheetId = (typeof VIEW_SHEETS)[number];
/** A stored session whose folder is gone, as main's `folder-missing` refusal names it: what the missing-folder sheet shows. */
export interface MissingFolderRequest {
	historyOnly?: boolean;
	sessionPath: string;
	/** Paired host deviceId the session lives on; absent = this computer. */
	device?: string;
	folder: string;
	/** Disk care saved that worktree before removing it: Restore puts it back. */
	saved?: IpcSavedFolder;
}
/** The Files view with nothing open: what a session switch (or the end of edits that outlived one) leaves. */
/** The side panel draws the Files editor and it holds unsaved edits: a panel change would draw it anew. */
export function panelEditorDirty(state: Pick<UiStore, "fileEditDirty" | "filesPaneTabId">): boolean {
	return state.fileEditDirty && state.filesPaneTabId === null;
}

/**
 * Where a file opens. With no Files pane, the side panel's Files view. With a Files pane in the split on screen, that
 * pane, brought into view (`filesPaneWanted`: one pane at a time draws it). With a Files pane in a split remembered off
 * screen, the editor comes back to the side panel (`release`: SplitWorkspace takes the pane out), which goes with the
 * file and so waits for "Discard" with it while the editor holds unsaved edits.
 */
function filesShown(state: Pick<UiStore, "filesPaneTabId" | "filesPaneOffScreen" | "filesPaneWanted">): {
	shown: Partial<UiStore>;
	release: Partial<UiStore>;
} {
	const panel = { panelTab: "files" as const, panelVisible: true };
	if (state.filesPaneTabId === null) return { shown: panel, release: {} };
	const wanted = { filesPaneWanted: state.filesPaneWanted + 1 };
	return state.filesPaneOffScreen ? { shown: panel, release: wanted } : { shown: wanted, release: {} };
}

export const CLOSED_FILE_VIEW: Pick<
	UiStore,
	"filePreviewPath" | "filePreviewLine" | "fileTabs" | "filesRevealPath" | "filePreviewExpanded"
> = {
	filePreviewPath: null,
	filePreviewLine: null,
	fileTabs: [],
	filesRevealPath: null,
	filePreviewExpanded: false,
};

/**
 * What the side panel shows: a session view or one subagent's transcript (`panelSubagent`). The subagent view stays
 * out of `PANEL_TABS`, which feeds the default-view setting and the `panel.*` shortcuts.
 */
export type InspectorTab = PanelTab | "work" | "agents" | "checks" | "bot-home" | "bot-connectors" | "bot-chats";

/**
 * The view an ordinary (project) session's panel opens on: the Work summary (WorkSummaryPanel: worktree, todos,
 * changes, checks, running ports). It stays out of `PANEL_TABS`, whose `work` would read as the Work view sheet
 * (`VIEW_SHEETS`) to an agent's `momo_app panel` call.
 */
export const PROJECT_DEFAULT_VIEW = "work" satisfies InspectorTab;
export type PanelView = InspectorTab | "subagent" | "plugin";
export type ChangesMode = "repository" | "commits" | "current" | "timeline" | "artifacts";
/** The subagent the side panel shows: its owning tab (whose omp writes its session) and its id. */
export interface PanelSubagent {
	tabId: string;
	agentId: string;
}
/** The plugin panel the side panel shows (`src/shared/plugin-ui.ts`): its plugin, id and declared title. */
export interface PanelPlugin {
	plugin: string;
	id: string;
	title: string;
}
/** Edge the side panel docks to; the session sidebar stays at the left edge either way. */
export type PanelSide = "right" | "left";

/** Existing diff/files/logs preferences retain their meaning; unknown values use Changes. */
export function migrateDefaultPanelTab(value: unknown): PanelTab {
	return PANEL_TABS.find(tab => tab === value) ?? "diff";
}

/** One file in the Files viewer's strip (D29). */
export interface FileTab {
	path: string;
	/** The preview tab: the next file opened in place of it replaces it. */
	preview: boolean;
}

/**
 * `tabs` with `path` shown: an open tab is reused (and kept when `keep`); a new kept file is added
 * after the others, a new preview takes the preview tab's place.
 */
export function withFileTab(tabs: FileTab[], path: string, keep: boolean): FileTab[] {
	const at = tabs.findIndex(tab => tab.path === path);
	if (at >= 0) return keep ? tabs.map(tab => (tab.path === path ? { path, preview: false } : tab)) : tabs;
	if (keep) return [...tabs, { path, preview: false }];
	const previewAt = tabs.findIndex(candidate => candidate.preview);
	const tab = { path, preview: true };
	return previewAt >= 0 ? tabs.map((candidate, index) => (index === previewAt ? tab : candidate)) : [...tabs, tab];
}

/**
 * What fills the main area: the open session (transcript + composer) or one
 * of the destination pages. The sidebar stays visible for all of them.
 */
export type Destination = "session" | "agents" | "board" | "bots" | "questions" | "insights" | "settings";
export type PageDestination = Exclude<Destination, "session">;
export type AgentsTab = "live" | "definitions" | "prs" | "github";
export type InsightsTab = "stats" | "usage";
export type InsightsStatsScope = "session" | "all";
/** The all-sessions page's views: the lanes, one list by latest activity, and what each session holds. */
export type BoardView = "board" | "inbox" | "resources";
const AGENTS_TABS: readonly string[] = ["live", "definitions", "prs", "github"] satisfies AgentsTab[];
const INSIGHTS_TABS: readonly string[] = ["stats", "usage"] satisfies InsightsTab[];
const BOARD_VIEWS: readonly string[] = ["board", "inbox", "resources"] satisfies BoardView[];
/** Settings section a cold ⌘, lands on (SettingsPage maps legacy ids). */
const DEFAULT_SETTINGS_TAB = "general";
/** Documents whose rendered/source choice the Files viewer remembers. */
const FILE_VIEW_MODE_CAP = 200;
/** Center-dock card identifiers: the todo card renders as a live card above the composer. */
export type DockCardId = "todo";

/** The todo card starts collapsed: its header peek (progress, current task) is the at-a-glance view, and the full
 * list is one click away. */
const DOCK_CARD_DEFAULT_COLLAPSED: Record<DockCardId, boolean> = { todo: true };

/** Whether a center-dock card is collapsed: the user's override, else the card's default. */
export function isDockCardCollapsed(overrides: Partial<Record<DockCardId, boolean>>, id: DockCardId): boolean {
	return overrides[id] ?? DOCK_CARD_DEFAULT_COLLAPSED[id];
}

export type TranscriptDetail = "compact" | "full";
/** Composer Modes popover tabs a request can open (`openModes`); none leaves the section closed. */
export type ModesTab = "goal" | "autopilot";

export interface GuiDisplayPreferences {
	hideThinkingBlock?: boolean | null;
	proseOnlyThinking?: boolean | null;
	showTokenUsage?: boolean | null;
	collapseCompacted?: boolean | null;
	goalStatusInFooter?: boolean | null;
	emojiAutocomplete?: boolean | null;
	pasteMenuThreshold?: number | null;
	/** Touch devices only: Enter sends like on a desktop instead of adding a line (default off: only Send sends). */
	mobileEnterSends?: boolean | null;
}

/** What opens the new task sheet with: its project, and a name and first prompt to start from. */
export interface NewTaskSheetContext {
	baseCwd?: string;
	name?: string;
	prompt?: string;
	/** The exact branch the worktree gets (a Linear issue's `branchName`), never prefixed or renamed. */
	branch?: string;
}

interface UiStore {
	displayPreferences: GuiDisplayPreferences;
	sidebarVisible: boolean;
	panelVisible: boolean;
	panelTab: PanelView;
	panelSubagent: PanelSubagent | null;
	/** The approved plugin panel shown while `panelTab` is `plugin`; it mounts only while still approved. */
	panelPlugin: PanelPlugin | null;
	/** The Changes panel's source; kept here so another view or a narrower window (a remount) does not reset it. */
	changesMode: ChangesMode;
	/** A commit the Changes panel's commits view opens and scrolls to (the Autopilot timeline's sha link); the panel clears it. */
	changesFocusCommit: string | null;
	setChangesFocusCommit: (sha: string | null) => void;
	setChangesMode: (mode: ChangesMode) => void;
	previewUrl: string | null;
	/** Local file currently shown in the Files drawer. */
	filePreviewPath: string | null;
	/** 1-based line the Files viewer scrolls to and marks for `filePreviewPath` (a `path:line` link); null = top. */
	filePreviewLine: number | null;
	/**
	 * The Files viewer's open files, in strip order; `filePreviewPath` is the shown one. At most one is
	 * the preview tab, which the next file opened in place of it replaces (D29); "Keep open", a
	 * double-click or editing makes it stay.
	 */
	fileTabs: FileTab[];
	/** Folder (tab-relative or absolute) the Files tree expands, selects and scrolls to; the panel clears it once shown. */
	filesRevealPath: string | null;
	/** Bumped by "Search in files" (⌥⌘F): the Files panel opens its content search and focuses the query. */
	filesSearchSeq: number;
	/** The Files viewer's editor holds unsaved edits: switching to another file waits in `pendingFileSwitch`. */
	fileEditDirty: boolean;
	/** The tab whose Files editor holds those edits: the panel stays on it while another session takes the focus. */
	fileEditTabId: string | null;
	setFileEditTabId: (tabId: string | null) => void;
	/** A file switch held back by unsaved edits; the viewer applies it after "Discard" or drops it on Cancel. */
	pendingFileSwitch: Partial<UiStore> | null;
	setFileEditDirty: (dirty: boolean) => void;
	/** Apply (`true`) or drop the held-back file switch. */
	resolveFileSwitch: (proceed: boolean) => void;
	/** A tab whose close waits for "Discard": it owns the Files editor's unsaved edits. Set by `holdTabClose`. */
	holdTabClose: (tabId: string) => void;
	/**
	 * A change of the layout that waits for "Discard" because it would draw the Files editor anew or take its pane out
	 * (a pane's close, Exit split view, a drop, Files opened beside another session, Show in side panel). `retry` is
	 * the whole request: once the edits are discarded SplitWorkspace runs it again (`discardedRetry`), and it goes ahead.
	 */
	holdUntilDiscard: (retry: () => unknown) => void;
	discardedRetry: (() => unknown) | null;
	/**
	 * The tab whose Files view is a pane of this window's splits (SplitWorkspace keeps it): the editor lives there, not
	 * in the side panel, so opening a file shows it in that pane and a panel switch never draws the editor anew.
	 */
	filesPaneTabId: string | null;
	/** That pane is in a split remembered off screen: a file opened now brings the editor back to the side panel. */
	filesPaneOffScreen: boolean;
	/** Bumped by a file opened while there is a Files pane: SplitWorkspace brings that pane into view or back. */
	filesPaneWanted: number;
	/** The tab to close now that its edits were discarded; the side panel takes it and calls `closeTab`. */
	discardedForTabClose: string | null;
	/** Terminal session the Terminal panel selects once it lists it ("Run in terminal", /cleanse); cleared then. */
	terminalFocusId: string | null;
	/**
	 * A terminal asked for (the keymap's `terminal.new`, the palette, Settings › SSH's Open terminal): the Terminal panel,
	 * or the quick terminal with `scratch`, starts one for each `seq` it has not answered, running `ssh`'s host when set.
	 */
	terminalNew: { seq: number; scratch?: boolean; ssh?: SshTarget };
	newTerminal: (options?: { scratch?: boolean; ssh?: SshTarget }) => void;
	/** The quick terminal (Orca's floating terminal): this window's terminals in the home folder, and its notes. */
	quickTerminalOpen: boolean;
	setQuickTerminalOpen: (open: boolean) => void;
	/** The Files drawer's viewer asked for a wider docked panel (not persisted; the drag width stays the pref). */
	filePreviewExpanded: boolean;
	/** The Terminal panel asked for a wider docked panel, like `filePreviewExpanded` (not persisted). */
	terminalExpanded: boolean;
	/** Rendered/source choice per previewed document path, least recent first (capped; not persisted). */
	fileViewModes: ReadonlyMap<string, "rendered" | "source">;
	commandPaletteOpen: boolean;
	modelPickerOpen: boolean;
	/** What the main area shows: the session or a destination page. */
	destination: Destination;
	agentsTab: AgentsTab;
	boardView: BoardView;
	insightsTab: InsightsTab;
	insightsStatsScope: InsightsStatsScope;
	settingsTab: string;
	benchmarkOpen: boolean;
	/** The model setup assistant (Settings › Models, the advisor row, `/advisor on`). */
	modelSetupOpen: boolean;
	themePickerOpen: boolean;
	modesOpen: boolean;
	modesTab: ModesTab | null;
	importDialogOpen: boolean;
	copySelectorOpen: boolean;
	changelogOpen: boolean;
	/** The changelog window shows only this version's notes ("What's new" after an update). */
	changelogVersion: string | null;
	/** With `changelogVersion`: the last version seen before the update; the notes list every release since. */
	changelogSince: string | null;
	/** The update card waiting in the composer's corner (the newest version, the last seen one). */
	whatsNewCard: { version: string; since: string | null } | null;
	activeToolsOpen: boolean;
	shareSessionOpen: boolean;
	forceToolOpen: boolean;
	/** The recent-projects picker the title bar's project name opens (also the palette's "Switch project"). */
	projectPickerIntent: "switch" | "new-session" | null;
	btwRequest: string | null;
	debugOpen: boolean;
	liveOpen: boolean;
	/** Inline custom-endpoint form in Settings › Models & providers (`edit` null = add). */
	providerForm: { edit: CustomProviderView | null } | null;
	/** A provider whose card Providers & accounts should show: it scrolls to the card and clears this. A new object per ask, so asking again for the same provider shows it again. */
	providerFocus: { id: string } | null;
	renameDialogOpen: boolean;
	/** The new task sheet (`dialogs/WorktreeDialog.tsx`): non-null opens it. `baseCwd` pins the project (a Sidebar
	 * group; default the active session's folder); `name` and `prompt` fill it (a GitHub issue or pull request). */
	worktreeDialog: NewTaskSheetContext | null;
	/** Close-time cleanup prompt for a worktree-bound tab (plan/20): the tab
	 * awaiting the user's delete/keep decision before closeTab proceeds. `rejectIfBusy`: the close came from a menu that
	 * refuses a running tab (a family row's), and the dialog keeps that rule to its end. */
	worktreeClosePrompt: { tabId: string; rejectIfBusy?: boolean } | null;
	/** ⌘P quick open over the focused tab's workspace files. */
	quickOpenOpen: boolean;
	/** ⌃⇥ held: the most-recent-first tab switcher overlay. */
	tabSwitcherOpen: boolean;
	/** ⇧⌘A: the open-tabs overview (search, reorder, close). */
	tabOverviewOpen: boolean;
	/** Live tab whose close is armed for confirmation: set by the chip's ×, ⌘W or
	 * the menu, so all three share one inline confirm (the second commit closes). */
	armedCloseTab: { tabId: string } | null;
	sessionPickerOpen: boolean;
	branchPickerOpen: boolean;
	/** Session the user tried to open while the attached session was busy
	 * (streaming/compacting). Non-null shows the SessionSwitchDialog offering
	 * a parallel new tab (recommended) / new window vs abort-and-switch. */
	sessionSwitchPrompt: SessionInfo | null;
	/** Session whose saved model could not be restored on switch; non-null shows
	 * the ModelRestoreDialog offering to open it with the current model. */
	modelRestorePrompt: { session: SessionInfo; missingModel: string } | null;
	theme: ThemeMode;
	fontSize: number | undefined;
	/** Application-wide display preferences, independent of a task's terminal configuration. */
	compactDensity: boolean;
	colorBlindMode: boolean;
	followAgentTheme: boolean;
	/** Master switch for desktop notifications (Settings → GUI, default on). */
	notifications: boolean;
	/** Chime with each desktop notification (Settings › General, default off). */
	notificationSound: boolean;
	/** Chime volume, 0–100. */
	notificationVolume: number;
	/** Which built-in sound plays (Settings › General, default the chime). */
	notificationTone: NotificationChoice;
	/** The person's own sound file (tone "file"), a path on this computer; null when none was chosen. */
	notificationSoundFile: string | null;
	/** Why the sound file last failed to play (the chime played instead); null once it played. Not persisted. */
	notificationSoundFileProblem: SoundFileProblem | null;
	/** Settings › Appearance › Reduce visual effects: no blur and no see-through surfaces (I03; this device's). */
	reduceVisualEffects: boolean;
	/** Left-clicked web links in replies open in the Preview panel instead of the browser. */
	linkPreview: boolean;
	/** Which edge the side panel docks to (Settings › General › Window). */
	panelSide: PanelSide;
	/** A shown reasoning block starts open (Settings › Appearance › Thinking: expanded; default off). */
	thinkingExpanded: boolean;
	/** Bumps with every change of `thinkingExpanded`: the rows follow the setting again from each change on. */
	thinkingExpandedSeq: number;
	/**
	 * A request to show the work board of the pane holding `tabId` (an Autopilot run's home): `seq` bumps per request.
	 * The work rail's board expands on the run's zone; `shown` once a board took it (one mounting after the panel
	 * closed takes a request not yet shown). Never the side panel.
	 */
	workBoardReveal: { tabId: string | null; seq: number; shown?: boolean } | null;
	/** Transcript density: compact folds reasoning/tools; full shows every step. */
	transcriptDetail: TranscriptDetail;
	/** Expand/collapse-all signal for tool cards (⌃O); `seq` bumps per toggle so cards re-sync their local state. */
	toolsExpandAll: { expanded: boolean; seq: number };
	/** Show / hide the docked sidebar (only ever by the user). */
	toggleSidebar: () => void;
	paneExpanded: boolean;
	togglePaneExpanded: () => void;
	togglePanel: () => void;
	toggleToolsExpandAll: () => void;
	setPanelTab: (tab: InspectorTab) => void;
	/** Show one subagent's transcript in the side panel (a dragged or menu-opened sidebar row). */
	openSubagentPanel: (subagent: PanelSubagent) => void;
	/** Show an approved plugin panel in the side panel (Settings › Plugins). */
	openPluginPanel: (panel: PanelPlugin) => void;
	/** Show the work board of the pane holding `tabId` (the composer chip's and the dock's "show the run"). */
	revealWorkBoard: (tabId: string | null) => void;
	openPreview: (url: string) => void;
	/** `keep` opens the file as a tab that stays; otherwise it takes (or becomes) the preview tab. */
	openFilePreview: (path: string, options?: { line?: number; keep?: boolean }) => void;
	/** Turn the file's preview tab into one that stays. */
	keepFileOpen: (path: string) => void;
	/** Close one viewer tab; closing the shown one shows its neighbor (or the tree). */
	closeFileTab: (path: string) => void;
	/** Show a folder in the Files tree (a folder link in a reply). */
	revealInFiles: (path: string) => void;
	/** Open the Files panel's search in file contents. */
	openFilesSearch: () => void;
	/** Back to the tree; the files kept open stay in the strip, the preview tab goes. */
	closeFilePreview: () => void;
	toggleFilePreviewExpanded: () => void;
	setFileViewMode: (path: string, mode: "rendered" | "source") => void;
	/** Per-card collapse overrides for the center dock (absent = the card's default, see `isDockCardCollapsed`). */
	dockCollapsed: Partial<Record<DockCardId, boolean>>;
	toggleDockCard: (id: DockCardId) => void;
	/** Focus signal: bumps seq so the target card expands and flashes (command-palette deep links). */
	dockFocus: { id: DockCardId; seq: number } | null;
	focusDockCard: (id: DockCardId) => void;
	openCommandPalette: () => void;
	closeCommandPalette: () => void;
	/** Open the model picker. */
	openModelPicker: () => void;
	closeModelPicker: () => void;
	/** Open a destination page; `section` selects its tab/section when valid. */
	openDestination: (destination: PageDestination, section?: string) => void;
	/** Back to the session view (Esc on a page, selecting a session). */
	closeDestination: () => void;
	openAgents: (tab?: AgentsTab) => void;
	/** The all-sessions page (board or inbox). */
	openBoard: (view?: BoardView) => void;
	/** The Bots page (only reachable while `useBotsAvailable`, lib/bots-source.ts). */
	openBots: () => void;
	openInsights: (tab?: InsightsTab, scope?: InsightsStatsScope) => void;
	/** Settings page; without `tab` a cold open lands on the default section and a re-open keeps the current one. */
	openSettings: (tab?: string) => void;
	/** Switch the Settings page section (SettingsPage navigation; no destination change). */
	setSettingsSection: (tab: string) => void;
	/** Settings › Accounts (`계정`). */
	openAccounts: (sub?: string) => void;
	/** Settings › Orchestration (`오케스트레이션`). */
	openOrchestration: (sub?: string) => void;
	/** Settings › Models & providers (routes to Accounts). */
	openProviders: () => void;
	/** Settings › Models & accounts › Providers & accounts, scrolled to that provider's card. */
	focusProvider: (id: string) => void;
	clearProviderFocus: () => void;
	feedbackOpen: boolean;
	/** Error text carried in from a crash/error surface; shown read-only in the dialog. */
	feedbackPrefill: { error?: string; title?: string; description?: string } | null;
	openFeedback: (prefill?: { error?: string; title?: string; description?: string } | null) => void;
	closeFeedback: () => void;
	/** Help › What Momo can do (`dialogs/CapabilitiesSheet`). */
	capabilitiesOpen: boolean;
	openCapabilities: () => void;
	closeCapabilities: () => void;
	openBenchmark: () => void;
	closeBenchmark: () => void;
	openModelSetup: () => void;
	closeModelSetup: () => void;
	openThemePicker: () => void;
	closeThemePicker: () => void;
	openModes: (tab?: ModesTab) => void;
	closeModes: () => void;
	openImportDialog: () => void;
	closeImportDialog: () => void;
	openCopySelector: () => void;
	closeCopySelector: () => void;
	openChangelog: () => void;
	closeChangelog: () => void;
	openWhatsNew: (version: string, since?: string | null) => void;
	showWhatsNewCard: (version: string, since: string | null) => void;
	dismissWhatsNewCard: () => void;
	openActiveTools: () => void;
	closeActiveTools: () => void;
	openShareSession: () => void;
	closeShareSession: () => void;
	/** The Background tasks sheet of the focused tab. */
	openJobs: () => void;
	/** A view sheet and the tab it reads (the one focused when it opened); null while none is open. */
	viewSheet: { view: ViewSheetId; tabId: string | null } | null;
	openViewSheet: (view: ViewSheetId) => void;
	closeViewSheet: () => void;
	/** The session a click found with no folder: open read-only with Restore or Archive; null while none is open. */
	missingFolder: MissingFolderRequest | null;
	openMissingFolder: (request: MissingFolderRequest) => void;
	closeMissingFolder: () => void;
	openForceTool: () => void;
	closeForceTool: () => void;
	openProjectPicker: (intent?: "switch" | "new-session") => void;
	closeProjectPicker: () => void;
	openBtw: (question: string) => void;
	closeBtw: () => void;
	openDebug: () => void;
	closeDebug: () => void;
	openLive: () => void;
	closeLive: () => void;
	/** Settings › Models & providers with the custom-endpoint form open (pre-filled when editing). */
	openProviderConfig: (editProvider?: CustomProviderView | null) => void;
	closeProviderForm: () => void;
	openRenameDialog: () => void;
	closeRenameDialog: () => void;
	openWorktreeDialog: (context?: NewTaskSheetContext) => void;
	closeWorktreeDialog: () => void;
	openWorktreeClosePrompt: (tabId: string, options?: { rejectIfBusy?: boolean }) => void;
	closeWorktreeClosePrompt: () => void;
	openQuickOpen: () => void;
	closeQuickOpen: () => void;
	armCloseTab: (tabId: string) => void;
	cancelCloseTab: () => void;
	openSessionPicker: () => void;
	closeSessionPicker: () => void;
	openBranchPicker: () => void;
	closeBranchPicker: () => void;
	/** The Session tree sheet of the focused tab. */
	openSessionTree: () => void;
	requestSessionSwitch: (session: SessionInfo) => void;
	closeSessionSwitch: () => void;
	requestModelRestore: (prompt: { session: SessionInfo; missingModel: string }) => void;
	closeModelRestore: () => void;
	/** Close UI whose data or actions belong to the outgoing tab. */
	closeSessionOverlays: () => void;
	setTheme: (theme: ThemeMode) => void;
	setFontSize: (size: number | undefined) => void;
	setNotifications: (enabled: boolean) => void;
	setThinkingExpanded: (enabled: boolean) => void;
	setTranscriptDetail: (detail: TranscriptDetail) => void;
	/**
	 * User keybinding overrides (B3 remap layer): actionId → replacement chord
	 * list, compiled with the defaults in lib/keymap.ts into the keydown
	 * dispatch map. GUI-local only — never synced to the TUI's keybindings.yml.
	 */
	keymapOverrides: KeymapOverrides;
	/** Set once the stored table was read; until then edits are queued, never written. */
	keymapHydrated: boolean;
	hydrateKeymap: () => Promise<void>;
	/** Replace one action's chords; an empty list removes the override (reset to default). */
	setKeymapOverride: (actionId: string, chords: string[]) => void;
	/** Every override replaced by `table` (a keymap file's, Settings › Keyboard); none when absent. */
	resetKeymapOverrides: (table?: KeymapOverrides) => void;
}

type KeymapEdit = (table: KeymapOverrides) => KeymapOverrides;

/**
 * Edits made while the stored table is unread. They show at once, but a write
 * would replace stored overrides the app never saw, so they wait here and
 * replay on top of the stored table when a read succeeds.
 */
let queuedKeymapEdits: KeymapEdit[] = [];

function persistKeymap(table: KeymapOverrides): void {
	void window.omp.prefs.set("keymapOverrides", table).catch(() => {});
}

/** Reads the stored table; a failed read leaves the store un-hydrated and its edits queued. */
async function loadKeymap(retryDelaysMs: readonly number[]): Promise<void> {
	if (useUiStore.getState().keymapHydrated) return;
	const read = await readPref("keymapOverrides", retryDelaysMs);
	// Another read (boot backoff or an edit's own) may have landed meanwhile.
	if (!read.ok || useUiStore.getState().keymapHydrated) return;
	const edits = queuedKeymapEdits;
	queuedKeymapEdits = [];
	const keymapOverrides = edits.reduce((table, edit) => edit(table), sanitizeOverrides(KEYMAP_ACTIONS, read.value));
	useUiStore.setState({ keymapOverrides, keymapHydrated: true });
	if (edits.length > 0) persistKeymap(keymapOverrides);
}

function editKeymap(edit: KeymapEdit): void {
	const { keymapHydrated, keymapOverrides } = useUiStore.getState();
	useUiStore.setState({ keymapOverrides: edit(keymapOverrides) });
	if (keymapHydrated) {
		persistKeymap(useUiStore.getState().keymapOverrides);
		return;
	}
	queuedKeymapEdits.push(edit);
	// A read before the write, without the boot backoff.
	void loadKeymap([]);
}

export const useUiStore = create<UiStore>()((set, get) => ({
	displayPreferences: {},
	sidebarVisible: readSidebarVisible(),
	panelVisible: false,
	panelTab: PROJECT_DEFAULT_VIEW,
	panelSubagent: null,
	panelPlugin: null,
	changesMode: "repository",
	setChangesMode: changesMode => set({ changesMode }),
	changesFocusCommit: null,
	setChangesFocusCommit: changesFocusCommit => set({ changesFocusCommit }),
	filePreviewPath: null,
	filePreviewLine: null,
	fileTabs: [],
	filesRevealPath: null,
	filesSearchSeq: 0,
	fileEditDirty: false,
	fileEditTabId: null,
	pendingFileSwitch: null,
	discardedForTabClose: null,
	discardedRetry: null,
	filesPaneTabId: null,
	filesPaneOffScreen: false,
	filesPaneWanted: 0,
	terminalFocusId: null,
	terminalNew: { seq: 0 },
	quickTerminalOpen: false,
	setQuickTerminalOpen: open => set({ quickTerminalOpen: open }),
	filePreviewExpanded: false,
	terminalExpanded: false,
	fileViewModes: new Map(),
	previewUrl: null,
	commandPaletteOpen: false,
	modelPickerOpen: false,
	destination: "session",
	agentsTab: "live",
	boardView: "board",
	insightsTab: "stats",
	insightsStatsScope: "session",
	settingsTab: DEFAULT_SETTINGS_TAB,
	theme: readPrepaintThemeMode(),
	fontSize: undefined,
	compactDensity: false,
	colorBlindMode: false,
	followAgentTheme: false,
	notifications: true,
	notificationSound: false,
	notificationVolume: 60,
	notificationTone: "chime",
	notificationSoundFile: null,
	notificationSoundFileProblem: null,
	reduceVisualEffects: false,
	linkPreview: false,
	panelSide: "right",
	thinkingExpanded: false,
	thinkingExpandedSeq: 0,
	workBoardReveal: null,
	transcriptDetail: "compact",
	toggleSidebar: () => set({ sidebarVisible: !get().sidebarVisible }),
	paneExpanded: false,
	togglePaneExpanded: () => set(state => ({ paneExpanded: !state.paneExpanded })),
	// The editor's own dialog (Files view) asks first, so a switch that would unmount it waits in `pendingFileSwitch`.
	togglePanel: () => {
		const next = { panelVisible: !get().panelVisible };
		if (panelEditorDirty(get()) && get().panelVisible) set({ pendingFileSwitch: next });
		else set(next);
	},
	toolsExpandAll: { expanded: false, seq: 0 },
	toggleToolsExpandAll: () =>
		set({ toolsExpandAll: { expanded: !get().toolsExpandAll.expanded, seq: get().toolsExpandAll.seq + 1 } }),
	setPanelTab: tab => {
		const next = { panelTab: tab, panelVisible: true };
		if (panelEditorDirty(get()) && tab !== get().panelTab) set({ pendingFileSwitch: next });
		else set(next);
	},
	newTerminal: options => {
		if (options?.scratch) set({ quickTerminalOpen: true });
		else get().setPanelTab("terminal");
		set({ terminalNew: { seq: get().terminalNew.seq + 1, ...options } });
	},
	openSubagentPanel: subagent => {
		const next = { panelSubagent: subagent, panelTab: "subagent" as const, panelVisible: true };
		if (panelEditorDirty(get())) set({ pendingFileSwitch: next });
		else set(next);
	},
	openPluginPanel: panel => {
		const next = { panelPlugin: panel, panelTab: "plugin" as const, panelVisible: true };
		if (get().fileEditDirty) set({ pendingFileSwitch: next });
		else set(next);
	},
	openPreview: url => {
		const next = { previewUrl: url, panelTab: "preview" as const, panelVisible: true };
		if (panelEditorDirty(get())) set({ pendingFileSwitch: next });
		else set(next);
	},
	openFilePreview: (path, options) => {
		const next = {
			filePreviewPath: path,
			filePreviewLine: options?.line ?? null,
			fileTabs: withFileTab(get().fileTabs, path, options?.keep === true),
		};
		const { shown, release } = filesShown(get());
		// Bringing an off-screen pane's editor back draws it anew: its edits ask first even for the file it shows.
		if (get().fileEditDirty && (path !== get().filePreviewPath || get().filesPaneOffScreen))
			set({ pendingFileSwitch: { ...next, ...release }, ...shown });
		else set({ ...next, ...shown, ...release });
	},
	keepFileOpen: path =>
		set({ fileTabs: get().fileTabs.map(tab => (tab.path === path ? { path, preview: false } : tab)) }),
	closeFileTab: path => {
		const tabs = get().fileTabs;
		const at = tabs.findIndex(tab => tab.path === path);
		if (at < 0) return;
		const fileTabs = tabs.filter(tab => tab.path !== path);
		if (path !== get().filePreviewPath) {
			set({ fileTabs });
			return;
		}
		const neighbor = fileTabs[Math.min(at, fileTabs.length - 1)]?.path ?? null;
		const next = { fileTabs, filePreviewPath: neighbor, filePreviewLine: null };
		if (get().fileEditDirty) set({ pendingFileSwitch: next });
		else set(neighbor === null ? { ...next, filePreviewExpanded: false } : next);
	},
	revealInFiles: path => {
		const next = { filesRevealPath: path, filePreviewPath: null, filePreviewLine: null };
		const { shown, release } = filesShown(get());
		if (get().fileEditDirty) set({ pendingFileSwitch: { ...next, ...release }, ...shown });
		else set({ ...next, ...shown, ...release });
	},
	openFilesSearch: () => {
		const next = { filesSearchSeq: get().filesSearchSeq + 1, filePreviewPath: null, filePreviewLine: null };
		const { shown, release } = filesShown(get());
		if (get().fileEditDirty) set({ pendingFileSwitch: { ...next, ...release }, ...shown });
		else set({ ...next, ...shown, ...release });
	},
	setFileEditDirty: dirty => set({ fileEditDirty: dirty }),
	holdTabClose: tabId => set({ pendingFileSwitch: { discardedForTabClose: tabId } }),
	holdUntilDiscard: retry => set({ pendingFileSwitch: { discardedRetry: retry } }),
	setFileEditTabId: fileEditTabId => set({ fileEditTabId }),
	resolveFileSwitch: proceed => {
		const pending = get().pendingFileSwitch;
		if (proceed && pending) set({ ...pending, pendingFileSwitch: null, fileEditDirty: false });
		else set({ pendingFileSwitch: null });
	},
	closeFilePreview: () =>
		set({
			filePreviewPath: null,
			filePreviewLine: null,
			filePreviewExpanded: false,
			fileTabs: get().fileTabs.filter(tab => !tab.preview),
		}),
	toggleFilePreviewExpanded: () => set({ filePreviewExpanded: !get().filePreviewExpanded }),
	setFileViewMode: (path, mode) => {
		const next = new Map(get().fileViewModes);
		next.delete(path);
		next.set(path, mode);
		for (const key of next.keys()) {
			if (next.size <= FILE_VIEW_MODE_CAP) break;
			next.delete(key);
		}
		set({ fileViewModes: next });
	},
	dockCollapsed: {},
	toggleDockCard: id =>
		set({
			dockCollapsed: { ...get().dockCollapsed, [id]: !isDockCardCollapsed(get().dockCollapsed, id) },
		}),
	dockFocus: null,
	focusDockCard: id =>
		set({
			dockCollapsed: { ...get().dockCollapsed, [id]: false },
			dockFocus: { id, seq: (get().dockFocus?.seq ?? 0) + 1 },
		}),
	openCommandPalette: () => set({ commandPaletteOpen: true }),
	closeCommandPalette: () => set({ commandPaletteOpen: false }),
	openModelPicker: () => set({ modelPickerOpen: true }),
	closeModelPicker: () => set({ modelPickerOpen: false }),
	openDestination: (destination, section) => {
		if (destination === "settings") get().openSettings(section);
		else if (destination === "agents")
			get().openAgents(section && AGENTS_TABS.includes(section) ? (section as AgentsTab) : undefined);
		else if (destination === "bots") get().openBots();
		else if (destination === "questions") transitionView(() => set({ destination }));
		else if (destination === "board")
			get().openBoard(section && BOARD_VIEWS.includes(section) ? (section as BoardView) : undefined);
		else get().openInsights(section && INSIGHTS_TABS.includes(section) ? (section as InsightsTab) : undefined);
	},
	closeDestination: () => transitionView(() => set({ destination: "session" })),
	openAgents: tab =>
		transitionView(() => set(state => ({ destination: "agents", agentsTab: tab ?? state.agentsTab }))),
	openBots: () => transitionView(() => set({ destination: "bots" })),
	openBoard: view =>
		transitionView(() => set(state => ({ destination: "board", boardView: view ?? state.boardView }))),
	openInsights: (tab, scope) =>
		transitionView(() =>
			set(state => ({
				destination: "insights",
				insightsTab: tab ?? state.insightsTab,
				insightsStatsScope: scope ?? state.insightsStatsScope,
			})),
		),
	// Without an explicit target, a page that is already open stays on its
	// section: ⌘, pressed again must not bounce the user back to the first one
	// (and wipe the search they typed).
	openSettings: tab =>
		transitionView(() =>
			set(state => ({
				destination: "settings",
				settingsTab: tab ?? (state.destination === "settings" ? state.settingsTab : DEFAULT_SETTINGS_TAB),
			})),
		),
	setSettingsSection: tab => transitionView(() => set({ settingsTab: tab })),
	openAccounts: sub => {
		set({ providerForm: null });
		get().openSettings(sub ? `accounts:${sub}` : "accounts");
	},
	openOrchestration: sub => {
		set({ providerForm: null });
		get().openSettings(sub ? `orchestration:${sub}` : "orchestration");
	},
	openProviders: () => {
		set({ providerForm: null });
		get().openSettings("models:accounts");
	},
	focusProvider: id => {
		set({ providerForm: null, providerFocus: { id } });
		get().openSettings("models");
	},
	clearProviderFocus: () => set({ providerFocus: null }),
	feedbackOpen: false,
	feedbackPrefill: null,
	openFeedback: prefill => set({ feedbackOpen: true, feedbackPrefill: prefill ?? null }),
	closeFeedback: () => set({ feedbackOpen: false, feedbackPrefill: null }),
	capabilitiesOpen: false,
	openCapabilities: () => set({ capabilitiesOpen: true }),
	closeCapabilities: () => set({ capabilitiesOpen: false }),
	benchmarkOpen: false,
	openBenchmark: () => set({ benchmarkOpen: true }),
	closeBenchmark: () => set({ benchmarkOpen: false }),
	modelSetupOpen: false,
	openModelSetup: () => set({ modelSetupOpen: true }),
	closeModelSetup: () => set({ modelSetupOpen: false }),
	themePickerOpen: false,
	openThemePicker: () => set({ themePickerOpen: true }),
	closeThemePicker: () => set({ themePickerOpen: false }),
	modesOpen: false,
	modesTab: null,
	// The mode popover lives on the composer: a request from a page returns to the session.
	openModes: tab => set({ modesOpen: true, modesTab: tab ?? null, destination: "session" }),
	closeModes: () => set({ modesOpen: false }),
	importDialogOpen: false,
	openImportDialog: () => set({ importDialogOpen: true }),
	closeImportDialog: () => set({ importDialogOpen: false }),
	copySelectorOpen: false,
	openCopySelector: () => set({ copySelectorOpen: true }),
	closeCopySelector: () => set({ copySelectorOpen: false }),
	changelogOpen: false,
	changelogVersion: null,
	changelogSince: null,
	whatsNewCard: null,
	openChangelog: () => set({ changelogOpen: true, changelogVersion: null, changelogSince: null }),
	openWhatsNew: (version, since = null) =>
		set({ changelogOpen: true, changelogVersion: version, changelogSince: since, whatsNewCard: null }),
	closeChangelog: () => set({ changelogOpen: false }),
	showWhatsNewCard: (version, since) => set({ whatsNewCard: { version, since } }),
	dismissWhatsNewCard: () => set({ whatsNewCard: null }),
	activeToolsOpen: false,
	openActiveTools: () => set({ activeToolsOpen: true }),
	closeActiveTools: () => set({ activeToolsOpen: false }),
	shareSessionOpen: false,
	openShareSession: () => set({ shareSessionOpen: true }),
	closeShareSession: () => set({ shareSessionOpen: false }),
	openJobs: () => get().openViewSheet("jobs"),
	viewSheet: null,
	openViewSheet: view => set({ viewSheet: { view, tabId: focusedRuntimeTabId() }, missingFolder: null }),
	closeViewSheet: () => set({ viewSheet: null }),
	missingFolder: null,
	// One sheet at a time: it replaces a view sheet.
	openMissingFolder: request => set({ missingFolder: request, viewSheet: null }),
	closeMissingFolder: () => set({ missingFolder: null }),
	forceToolOpen: false,
	openForceTool: () => set({ forceToolOpen: true }),
	closeForceTool: () => set({ forceToolOpen: false }),
	projectPickerIntent: null,
	openProjectPicker: (intent = "switch") => set({ projectPickerIntent: intent }),
	closeProjectPicker: () => set({ projectPickerIntent: null }),
	btwRequest: null,
	openBtw: question => set({ btwRequest: question }),
	closeBtw: () => set({ btwRequest: null }),
	debugOpen: false,
	openDebug: () => set({ debugOpen: true }),
	closeDebug: () => set({ debugOpen: false }),
	liveOpen: false,
	openLive: () => set({ liveOpen: true }),
	closeLive: () => set({ liveOpen: false }),
	providerForm: null,
	providerFocus: null,
	openProviderConfig: editProvider => {
		set({ providerForm: { edit: editProvider ?? null } });
		get().openSettings("models");
	},
	closeProviderForm: () => set({ providerForm: null }),
	renameDialogOpen: false,
	openRenameDialog: () => set({ renameDialogOpen: true }),
	closeRenameDialog: () => set({ renameDialogOpen: false }),
	worktreeDialog: null,
	openWorktreeDialog: context => set({ worktreeDialog: context ?? {} }),
	closeWorktreeDialog: () => set({ worktreeDialog: null }),
	worktreeClosePrompt: null,
	openWorktreeClosePrompt: (tabId, options) =>
		set({ worktreeClosePrompt: { tabId, ...(options?.rejectIfBusy ? { rejectIfBusy: true } : {}) } }),
	closeWorktreeClosePrompt: () => set({ worktreeClosePrompt: null }),
	quickOpenOpen: false,
	openQuickOpen: () => set({ quickOpenOpen: true }),
	closeQuickOpen: () => set({ quickOpenOpen: false }),
	tabSwitcherOpen: false,
	tabOverviewOpen: false,
	armedCloseTab: null,
	armCloseTab: tabId => set({ armedCloseTab: { tabId } }),
	cancelCloseTab: () => set({ armedCloseTab: null }),
	sessionPickerOpen: false,
	openSessionPicker: () => set({ sessionPickerOpen: true }),
	closeSessionPicker: () => set({ sessionPickerOpen: false }),
	branchPickerOpen: false,
	openBranchPicker: () => set({ branchPickerOpen: true }),
	closeBranchPicker: () => set({ branchPickerOpen: false }),
	openSessionTree: () => get().openViewSheet("tree"),
	sessionSwitchPrompt: null as SessionInfo | null,
	requestSessionSwitch: session => set({ sessionSwitchPrompt: session }),
	closeSessionSwitch: () => set({ sessionSwitchPrompt: null }),
	modelRestorePrompt: null as { session: SessionInfo; missingModel: string } | null,
	requestModelRestore: prompt => set({ modelRestorePrompt: prompt }),
	closeModelRestore: () => set({ modelRestorePrompt: null }),
	closeSessionOverlays: () =>
		set({
			commandPaletteOpen: false,
			quickOpenOpen: false,
			tabSwitcherOpen: false,
			tabOverviewOpen: false,
			modelPickerOpen: false,
			modesOpen: false,
			importDialogOpen: false,
			copySelectorOpen: false,
			activeToolsOpen: false,
			shareSessionOpen: false,
			forceToolOpen: false,
			projectPickerIntent: null,
			btwRequest: null,
			debugOpen: false,
			liveOpen: false,
			renameDialogOpen: false,
			worktreeDialog: null,
			worktreeClosePrompt: null,
			armedCloseTab: null,
			// An editor with unsaved edits stays: the panel pins to the tab that owns it (PanelContainer). The Files editor
			// laid out as a split pane keeps its file too: the file is that pane's tab's, whatever the window focuses.
			...(get().fileEditDirty || get().filesPaneTabId !== null ? {} : CLOSED_FILE_VIEW),
			terminalExpanded: false,
			sessionPickerOpen: false,
			branchPickerOpen: false,
			sessionSwitchPrompt: null,
			modelRestorePrompt: null,
		}),
	setTheme: theme => set({ theme }),
	setFontSize: size => set({ fontSize: size }),
	setNotifications: enabled => set({ notifications: enabled }),
	setThinkingExpanded: enabled =>
		set(state =>
			state.thinkingExpanded === enabled
				? {}
				: { thinkingExpanded: enabled, thinkingExpandedSeq: state.thinkingExpandedSeq + 1 },
		),
	// The board is the work rail's disclosure, drawn while the side panel is closed (#48): a reveal closes the panel
	// (unless its Files editor holds edits), and the rail's board, mounting then, takes the reveal not yet shown.
	revealWorkBoard: tabId =>
		set({
			workBoardReveal: { tabId, seq: (get().workBoardReveal?.seq ?? 0) + 1, shown: false },
			...(get().panelVisible && !panelEditorDirty(get()) ? { panelVisible: false } : {}),
		}),
	setTranscriptDetail: detail => set({ transcriptDetail: detail }),
	keymapOverrides: {} as KeymapOverrides,
	keymapHydrated: false,
	hydrateKeymap: () => loadKeymap(PREFS_BOOT_RETRY_MS),
	setKeymapOverride: (actionId, chords) => {
		// Fresh object per mutation so subscribers (and App's compiled-map memo)
		// see a new reference; untouched overrides keep their identity.
		editKeymap(table => {
			const next = { ...table };
			if (chords.length === 0) delete next[actionId];
			else next[actionId] = chords;
			return next;
		});
	},
	resetKeymapOverrides: (table = {}) => editKeymap(() => table),
}));

/**
 * The docked sidebar's shown/hidden state is remembered (device-local pref `sidebarVisible`, mirrored for the boot
 * shell: `lib/sidebar-memory.ts`). A phone's or portrait tablet's drawer uses the same flag as its open state and
 * always starts closed, so while the shell is in drawer mode (`AppShell`'s `useDrawerSidebarSync`) nothing is saved:
 * the docked state comes back, and is saved again, when the window is wide enough to dock.
 */
let sidebarDrawerMode = false;

export function setSidebarDrawerMode(drawer: boolean): void {
	sidebarDrawerMode = drawer;
}

/** Whether the sidebar is a drawer right now (a saved docked state must not open it). */
export function isSidebarDrawerMode(): boolean {
	return sidebarDrawerMode;
}

useUiStore.subscribe((state, previous) => {
	if (state.sidebarVisible !== previous.sidebarVisible && !sidebarDrawerMode)
		writeSidebarVisible(state.sidebarVisible);
});
