import {
	Bot,
	Files,
	GitBranch,
	GitCompareArrows,
	Globe,
	ListChecks,
	ListTodo,
	MessagesSquare,
	PanelRight,
	PanelsTopLeft,
	Puzzle,
	Settings2,
	Terminal,
	X,
} from "lucide-react";
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { RAIL_PX } from "../../../shared/boot-shell-geometry";
import type { SplitLeaf } from "../../../shared/split-layout";
import { useActiveTabRouteReady } from "../../hooks/use-active-tab-route";
import { useInspectorBot } from "../../hooks/use-chat-inspector";
import { useCompactShell, useDrawerMode, useShellInput, useShellMode } from "../../hooks/use-shell-mode";
import { useShownSplit } from "../../hooks/use-shown-split";
import { activeComposerInput } from "../../lib/composer-focus";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { actionShortcut } from "../../lib/keymap";
import { SessionRuntimeProvider, sessionRuntime } from "../../stores/session-runtime-context";
import { type PaneView, paneViewLeaf, useTabsStore } from "../../stores/tabs";
import { CLOSED_FILE_VIEW, type InspectorTab, useUiStore } from "../../stores/ui";
import { BotTabs } from "../bots/BotTabs";
import type { BotPageTab } from "../bots/bot-page";
import { Button, IconButton, PanelErrorBoundary, Sheet } from "../common";
import { PanelActionsContext } from "../panels/PanelChrome";
import type { DockedPanelShown } from "./DockedPanel";
import { PANEL_MIN_WIDTH, PANEL_MIN_WIDTH_TOUCH, panelWidthBesideSession } from "./panel-dock-width";
import { PanelViewSlot } from "./panel-view-slot";
import { loadSidebar, useDockedPanel } from "./sidebar-chunk";
import { PaneViewElsewhere, usePaneViewsActive } from "./split-panes";

export { preloadPanelViews } from "./panel-view-slot";

/** The panel closed with the focus inside it (its own close, a shortcut): the focus goes back to what opens it. */
function returnFocus(aside: HTMLElement | null): void {
	if (!aside?.contains(document.activeElement)) return;
	const toggle = document.querySelector<HTMLElement>('[data-tour="panel"]');
	const target = toggle && toggle.getClientRects().length > 0 ? toggle : activeComposerInput();
	target?.focus({ preventScroll: true });
}

/**
 * The docked column, the one element from the frame of the tap that opens it to its close. Its width rule and divider
 * (layout/DockedPanel.tsx) ride in the session list's chunk, which every layout that docks the list has before its
 * first frame (sidebar-chunk.ts); a phone, which never docks the panel, never loads it on its first screen. A drawer
 * layout that opens the panel before that chunk is here draws the column at its last width beside the session's
 * 320 px and the rail held left of it, following the window (`panelWidthBesideSession`), and asks for the chunk; the rule then joins the same
 * column, so its header and views (a focused button, an unsaved edit) are never drawn anew. Closing with the focus
 * inside gives it to the toggle (else the composer), at the start of the exit and, where reduced motion skips the
 * exit, as the column leaves.
 */
function DockSlot({ closing, children }: { closing: boolean; children: ReactNode }) {
	const t = useT();
	const Dock = useDockedPanel();
	const panelSide = useUiStore(s => s.panelSide);
	const routeReady = useActiveTabRouteReady();
	const [shown, setShown] = useState<DockedPanelShown | null>(null);
	const asideRef = useRef<HTMLElement>(null);
	const min = useShellInput() === "touch" ? PANEL_MIN_WIDTH_TOUCH : PANEL_MIN_WIDTH;
	// Out of the drawer's layout the rail's 40 px stand left of the sessions (AppShell holds them until its chunk).
	const leftFixed = useDrawerMode() ? 0 : RAIL_PX;
	useEffect(() => {
		if (!Dock) loadSidebar().catch(() => {});
	}, [Dock]);
	useLayoutEffect(() => {
		const aside = asideRef.current;
		return () => returnFocus(aside);
	}, []);
	useLayoutEffect(() => {
		if (closing) returnFocus(asideRef.current);
	}, [closing]);
	return (
		<aside
			ref={asideRef}
			aria-busy={!routeReady}
			aria-hidden={closing || undefined}
			aria-label={t("panel.title")}
			inert={closing}
			className={cx(
				"omp-inspector relative flex h-full shrink-0 flex-col border-(--sc-line) bg-(--sc-surface-sidebar)",
				panelSide === "left" ? "border-r" : "border-l",
				!routeReady && "pointer-events-none",
			)}
			data-closing={closing || undefined}
			data-dock-pending={Dock ? undefined : ""}
			data-docked="docked"
			data-expanded={shown?.expanded || undefined}
			data-side={panelSide}
			style={{ width: Dock && shown ? shown.width : panelWidthBesideSession(min, leftFixed) }}
		>
			{children}
			{Dock && <Dock show={setShown} />}
		</aside>
	);
}

/** A project session's views; the Work summary first, the view it opens on (`PROJECT_DEFAULT_VIEW`). */
const PROJECT_VIEWS = [
	{ id: "work", labelKey: "panel.inspector.work", icon: ListTodo },
	{ id: "files", labelKey: "panel.inspector.explorer", icon: Files },
	{ id: "agents", labelKey: "agents.title", icon: PanelsTopLeft },
	{ id: "diff", labelKey: "panel.inspector.sourceControl", icon: GitBranch },
	{ id: "checks", labelKey: "chat.work.copy.checks", icon: ListChecks },
] satisfies { id: InspectorTab; labelKey: string; icon: typeof Files }[];
/** A bot chat's views: the bot page's three tabs (`BotTabs`), each with the mark the phone's thumb bar draws. */
const BOT_VIEWS = [
	{ id: "bot-home", tab: "items", labelKey: "bots.pane.items", icon: ListTodo },
	{ id: "bot-chats", tab: "chats", labelKey: "bots.pane.chats", icon: MessagesSquare },
	{ id: "bot-settings", tab: "settings", labelKey: "bots.pane.settings", icon: Settings2 },
] satisfies { id: InspectorTab; tab: BotPageTab; labelKey: string; icon: typeof Files }[];
const AUX_VIEWS = [
	{ id: "terminal", labelKey: "panel.tabs.terminal", icon: Terminal },
	{ id: "preview", labelKey: "panel.tabs.preview", icon: Globe },
] as const;
const COMPACT_PROJECT_VIEWS = [
	PROJECT_VIEWS[0],
	AUX_VIEWS[0],
	{ id: "diff", labelKey: "panel.tabs.diff", icon: GitCompareArrows },
	AUX_VIEWS[1],
	{ id: "files", labelKey: "panel.tabs.files", icon: Files },
] as const;
/** Not one of the switchable views: a dragged or menu-opened subagent row puts it in the panel. */
const SUBAGENT_VIEW = { id: "subagent", labelKey: "panel.tabs.subagent", icon: Bot } as const;
/** Not one of the switchable views either: an approved plugin panel opened from Settings › Plugins. */
const PLUGIN_VIEW = { id: "plugin", labelKey: "panel.tabs.plugin", icon: Puzzle } as const;

function PanelHeader({ bare }: { bare?: boolean }) {
	const t = useT();
	const panelTab = useUiStore(s => s.panelTab);
	const setPanelTab = useUiStore(s => s.setPanelTab);
	const togglePanel = useUiStore(s => s.togglePanel);
	const bot = useInspectorBot();
	const compact = useCompactShell();
	const views = bot ? BOT_VIEWS : compact ? COMPACT_PROJECT_VIEWS : PROJECT_VIEWS;
	const current =
		panelTab === "subagent"
			? SUBAGENT_VIEW
			: panelTab === "plugin"
				? PLUGIN_VIEW
				: (views.find(view => view.id === panelTab) ??
					PROJECT_VIEWS.find(view => view.id === panelTab) ??
					AUX_VIEWS.find(view => view.id === panelTab) ??
					views[0]);
	// The pressed view icon beside it already names the view, so the title is said only to screen readers; it shows
	// where no icon says it (a phone's sheet, whose views are the tab bar under the thumb, and a subagent's transcript).
	const iconNamed = !bare && views.some(view => view.id === panelTab);
	const botTabs = bot && !bare;
	return (
		<div
			className="omp-panel-topbar drag-region relative flex min-h-(--sc-topbar-h) shrink-0 flex-wrap items-center gap-x-1 px-2"
			data-view-header={iconNamed || undefined}
		>
			<span
				className="min-w-0 truncate text-sc-sm font-medium text-(--sc-text)"
				data-panel-title=""
				title={iconNamed ? undefined : t(current.labelKey)}
			>
				<span className={iconNamed ? "sr-only" : undefined}>{t(current.labelKey)}</span>
			</span>
			{botTabs && (
				// The bot page's own strip, on the head's line: a column as wide as the head leaves, which the tabs fit into.
				<div className="@container/bot-tabs no-drag flex min-w-0 flex-1 flex-col self-end" data-bot-views="">
					<BotTabs
						activeId={BOT_VIEWS.find(view => view.id === panelTab)?.tab ?? null}
						bot={bot}
						className="border-b-0!"
						onChange={tab => setPanelTab(BOT_VIEWS.find(view => view.tab === tab)?.id ?? "bot-home")}
					/>
				</div>
			)}
			{!bare && !bot && (
				<div
					aria-label={t("panel.primaryViews")}
					className="no-drag flex shrink-0 items-center"
					data-panel-views=""
				>
					{/* The pressed view says its name beside its icon (the 5.2 panel head); a compact window keeps icons only. */}
					{views.map(view =>
						!compact ? (
							<Button
								key={view.id}
								aria-label={t(view.labelKey)}
								aria-pressed={view.id === panelTab}
								title={t(view.labelKey)}
								data-inspector-tab={view.id}
								icon={<view.icon />}
								onClick={() => setPanelTab(view.id)}
								size="sm"
								variant="ghost"
							>
								<span className={view.id === panelTab ? undefined : "sr-only"}>{t(view.labelKey)}</span>
							</Button>
						) : (
							<IconButton
								key={view.id}
								data-inspector-tab={view.id}
								icon={<view.icon />}
								label={t(view.labelKey)}
								aria-pressed={panelTab === view.id}
								onClick={() => setPanelTab(view.id)}
								size="sm"
							/>
						),
					)}
				</div>
			)}
			<IconButton
				className="no-drag ml-auto shrink-0"
				data-panel-close=""
				icon={bare ? <X /> : <PanelRight />}
				label={t("panel.close")}
				onClick={togglePanel}
				shortcut={actionShortcut("panel.toggle")}
				size="sm"
			/>
		</div>
	);
}

/** The phone's view switcher: the four views, at the bottom of the full-screen panel, where a thumb is. */
function PanelTabBar() {
	const t = useT();
	const panelTab = useUiStore(s => s.panelTab);
	const setPanelTab = useUiStore(s => s.setPanelTab);
	const views = useInspectorBot() ? BOT_VIEWS : COMPACT_PROJECT_VIEWS;
	return (
		<nav aria-label={t("panel.primaryViews")} className="omp-panel-tabbar" data-panel-tabbar="">
			{views.map(view => (
				// controls-ok: the phone's thumb bar; .omp-panel-tabbar draws each view button whole (icon over its word, 44 px)
				<button
					aria-current={panelTab === view.id ? "page" : undefined}
					data-inspector-tab={view.id}
					key={view.id}
					onClick={() => setPanelTab(view.id)}
					type="button"
				>
					<view.icon aria-hidden />
					<span>{t(view.labelKey)}</span>
				</button>
			))}
		</nav>
	);
}

const PANE_VIEWS_IN_PANEL: readonly string[] = ["files", "terminal", "preview"];
type ViewLeaf = SplitLeaf & { view: PaneView };

/**
 * The split pane that draws the panel's view instead of it: the Files editor while any split of the window holds it
 * (its draft lives in that pane, retained off screen), the Preview while a split on screen shows it (one native view
 * per window), the focused tab's terminals while a split on screen shows them. Null where pane views are off (a
 * phone, a portrait tablet: the panel's sheet shows every view, as before).
 */
function usePaneViewElsewhere(panelTab: string, tabId: string | null): ViewLeaf | null {
	const active = usePaneViewsActive();
	const split = useTabsStore(s => s.split);
	const rememberedSplits = useTabsStore(s => s.rememberedSplits);
	const shown = useShownSplit();
	if (!active || !PANE_VIEWS_IN_PANEL.includes(panelTab)) return null;
	const view = panelTab as PaneView;
	const leaf =
		view === "files"
			? paneViewLeaf({ split, rememberedSplits }, "files")
			: shown
				? paneViewLeaf(
						{ split: shown, rememberedSplits: [] },
						view,
						view === "terminal" ? (tabId ?? "") : undefined,
					)
				: undefined;
	return leaf?.view ? (leaf as ViewLeaf) : null;
}

function SidePanelViews({ actionRef }: { actionRef: (element: HTMLDivElement | null) => void }) {
	const panelTab = useUiStore(s => s.panelTab);
	const panelSubagent = useUiStore(s => s.panelSubagent);
	const panelPlugin = useUiStore(s => s.panelPlugin);
	const activeTabId = useTabsStore(s => s.activeTabId);
	const fileEditDirty = useUiStore(s => s.fileEditDirty);
	const fileEditTabId = useUiStore(s => s.fileEditTabId);
	// Unsaved edits in the Files editor belong to the tab whose file they are. A click into another pane (or a
	// session pick) moves the focus without losing them: the panel stays on that tab until the edits end, then
	// closes its file view like any other session switch.
	useEffect(() => {
		const ui = useUiStore.getState();
		if (fileEditDirty) {
			if (ui.fileEditTabId === null) ui.setFileEditTabId(activeTabId);
			return;
		}
		const owner = ui.fileEditTabId;
		if (owner === null) return;
		// The Files editor laid out as a split pane keeps its own file and owner (split-panes.tsx).
		if (ui.filesPaneTabId !== null) return;
		ui.setFileEditTabId(null);
		if (owner !== activeTabId) useUiStore.setState(CLOSED_FILE_VIEW);
	}, [fileEditDirty, activeTabId]);
	const elsewhere = usePaneViewElsewhere(panelTab, activeTabId);
	const pinned = fileEditDirty && panelTab === "files" && !elsewhere ? sessionRuntime(fileEditTabId) : null;
	const views = (
		<div className="flex min-h-0 flex-1 flex-col overflow-hidden">
			{panelTab !== "terminal" && panelTab !== "preview" && !elsewhere && (
				<div
					className="flex min-h-(--sc-control-md) shrink-0 items-center justify-end gap-1 border-b border-(--sc-line) px-2 py-1 empty:hidden"
					data-panel-actions
					ref={actionRef}
				/>
			)}
			<PanelErrorBoundary
				key={
					panelTab === "subagent"
						? `subagent:${panelSubagent?.tabId}:${panelSubagent?.agentId}`
						: panelTab === "plugin"
							? `plugin:${activeTabId ?? "no-tab"}:${panelPlugin?.plugin}:${panelPlugin?.id}`
							: `${pinned?.tabId ?? activeTabId ?? "no-tab"}:${panelTab}`
				}
			>
				{elsewhere ? (
					<PaneViewElsewhere leaf={elsewhere} />
				) : (
					<PanelViewSlot panelTab={panelTab} plugin={panelPlugin} subagent={panelSubagent} />
				)}
			</PanelErrorBoundary>
		</div>
	);
	// Always wrapped, so pinning to the editing tab changes the context value and never the tree (which would remount the editor).
	const runtime = pinned ?? sessionRuntime(activeTabId);
	return runtime ? <SessionRuntimeProvider runtime={runtime}>{views}</SessionRuntimeProvider> : views;
}

/**
 * Side panel: contextual session detail with primary views and secondary tools.
 * Docked beside the sessions (non-modal, resizable) at every window width, a split view's included, as Orca keeps its
 * right sidebar: it never covers a session (PanelDock.tsx, side-widths.ts). Only a phone (`data-shell="phone"`, under
 * 600 px, a width Orca's desktop window never reaches) shows it as a full-screen sheet.
 *
 * `closing`: the panel was closed and only plays its exit (AppShell keeps it mounted for the exit token); a docked
 * panel slides out inert, the phone's sheet closes on its own exit.
 */
export function PanelContainer({ closing = false }: { closing?: boolean }) {
	const t = useT();
	const togglePanel = useUiStore(s => s.togglePanel);
	const routeReady = useActiveTabRouteReady();
	const shellMode = useShellMode();
	const [actionsTarget, setActionsTarget] = useState<HTMLDivElement | null>(null);
	const views = (
		<PanelActionsContext.Provider value={actionsTarget}>
			<SidePanelViews actionRef={setActionsTarget} />
		</PanelActionsContext.Provider>
	);

	// A phone: the whole screen, views switched from a tab bar under the thumb.
	if (shellMode === "phone") {
		return (
			<Sheet
				bodyClassName="flex flex-col"
				header={<PanelHeader bare />}
				kind="panel"
				onClose={togglePanel}
				open={!closing}
				placement="full"
				title={t("panel.title")}
			>
				<div
					className={cx("flex min-h-0 flex-1 flex-col", !routeReady && "pointer-events-none")}
					aria-busy={!routeReady}
				>
					{views}
				</div>
				<PanelTabBar />
			</Sheet>
		);
	}

	return (
		<DockSlot closing={closing}>
			<PanelHeader />
			{views}
		</DockSlot>
	);
}
