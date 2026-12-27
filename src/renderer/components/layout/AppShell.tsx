/**
 * App shell:
 *
 *   Sidebar | main area | Side panel
 *
 * The main area shows the open session (title bar, tabs, banners, transcript +
 * composer), a page tab of the strip (a bot group's room, a bot's page:
 * PageTabArea) beside the same session list, or one of the destination pages —
 * Agents, Insights, Settings — with the navigation rail still visible. Esc on a
 * page returns to the tab it stood over, selecting a session to that session;
 * the session view stays mounted underneath so its scroll position and composer
 * survive.
 *
 * The list and panel dock beside the session while it can keep 320 px. Narrower desktop windows use
 * the list drawer, then switch between panel and session in the same slot (side-widths.ts).
 */

import { ArrowLeft, Menu, PanelLeft, X } from "lucide-react";
import { type ComponentType, type ReactNode, Suspense, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useChatInspector } from "../../hooks/use-chat-inspector";
import { useOverlayPresence } from "../../hooks/use-overlay-presence";
import { usePanelFollowsWidth, usePanelRoom } from "../../hooks/use-panel-follows-width";
import { useCompactShell, useDrawerMode, useShellMode } from "../../hooks/use-shell-mode";
import { useBotsAvailable } from "../../lib/bots-source";
import { lazyChunk, loadChunk } from "../../lib/chunk-load";
import { activeComposerInput } from "../../lib/composer-focus";
import { loadDeferredChunk } from "../../lib/deferred-chunk";
import { useT } from "../../lib/i18n";
import { whenIdle } from "../../lib/idle";
import { actionShortcut } from "../../lib/keymap";
import { writePanelSide } from "../../lib/panel-memory";
import { settingsDeviceSwitching } from "../../lib/settings-device";
import { markChromePlatform, syncWindowControls } from "../../lib/window-chrome";
import { ensureBots } from "../../stores/bots";
import { usePageTabs } from "../../stores/page-tabs";
import { useSessionStore } from "../../stores/session";
import { tabPicks, useTabsStore } from "../../stores/tabs";
import { type PageDestination, setSidebarDrawerMode, showsPanel, showsStripTab, useUiStore } from "../../stores/ui";
import { webRuntime } from "../../web/runtime";
import { transcript } from "../chat/transcript-chunks";
import { preloadPromptList } from "../chat/viewport/ConversationNavigator";
import { preloadTranscriptFind } from "../chat/viewport/TranscriptFind";
import { Button, IconButton, InlineNotice, Skeleton, Tooltip } from "../common";
import { useFirstVisitTour } from "../onboarding/surface-tours";
import { preloadComposerPickers } from "./composer/ComposerPickers";
import { preloadComposerExtras, preloadComposerMenuViews } from "./composer/composer-extras";
import { PanelContainer, preloadPanelViews } from "./PanelContainer";
import { EdgeSwipeZone, SidebarDrawer } from "./SidebarDrawer";
import { StatusBar } from "./status-bar/StatusBar";
import { usePanelChoice, useSideFit } from "./use-side-widths";
// The session list's look stays on the first screen, where the list's own chunk (sidebar-chunk.ts) is not: 7.6 KB,
// one request less for a page that waits for the list, and the stylesheet keeps its place in the cascade.
import "../../styles/sidebar.css";
import { MailReentryNoticeGate } from "./MailReentryNoticeGate";
import { MissingFolderSheetHost } from "./MissingFolderSheetHost";
import { WebLinkStatus, WebSessionBar } from "./SessionChrome";
import { SplitWorkspace } from "./SplitWorkspace";
import { loadSidebar, useSidebar, useSidebarCustomizeHost, useSidebarRail } from "./sidebar-chunk";
import { TabHousekeeping } from "./TabHousekeeping";
import { UpdateBanner } from "./UpdateBanner";
import { ViewSheetHost } from "./ViewSheetHost";
import { WhatsNewCard } from "./WhatsNewCard";

const LegacyPeerRequests = lazyChunk(() => import("../bots/LegacyPeerRequests"));
// A tip row decides once per launch; its own chunk keeps it off a phone's first screen.
const FeatureTipCard = lazyChunk(() => import("./FeatureTipCard").then(m => ({ default: m.FeatureTipCard })));
/** What page tabs show, and the bar a page without the strip has over them: loaded with the window's first one. */
const PageTabArea = lazyChunk(() => import("./PageTabArea").then(m => ({ default: m.PageTabArea })));
/**
 * The pages once their chunk has loaded (the idle preload in AppShell, or the pointer reaching their button first):
 * rendered directly, never through lazy()'s suspend and the ~300 ms Suspense throttle behind it. Both preload and cold navigation use the same loader.
 */
const loadedPages: Partial<Record<PageDestination, ComponentType>> = {};
const PAGE_LOADERS: Record<PageDestination, () => Promise<ComponentType>> = {
	agents: () => import("../agents/AgentsPage").then(m => m.AgentsPage),
	board: () => import("../board/BoardPage").then(m => m.BoardPage),
	questions: () => import("../bots/QuestionInbox").then(m => m.QuestionInbox),
	insights: () => import("../insights/InsightsPage").then(m => m.InsightsPage),
	settings: () => import("../settings/SettingsPage").then(m => m.SettingsPage),
};

function QuestionInbox() {
	const t = useT();
	const [Page, setPage] = useState<ComponentType | null>(null);
	const [retry, setRetry] = useState<(() => void) | null>(null);
	useEffect(
		() =>
			loadDeferredChunk({
				load: PAGE_LOADERS.questions,
				onLoaded: page => setPage(() => page),
				onFailed: again => setRetry(() => again),
				canRetryOnInteraction: () => false,
				start: "now",
			}),
		[],
	);
	return Page ? (
		<Page />
	) : retry ? (
		<InlineNotice
			live
			tone="danger"
			title={t("common.loadFailed")}
			action={
				<Button
					onClick={() => {
						setRetry(null);
						retry();
					}}
				>
					{t("common.retry")}
				</Button>
			}
		/>
	) : (
		<PageFrameSkeleton />
	);
}

function lazyPage(destination: PageDestination) {
	return lazyChunk(async () => ({ default: await PAGE_LOADERS[destination]() }));
}
const COLD_PAGES: Record<PageDestination, ComponentType> = {
	agents: lazyPage("agents"),
	board: lazyPage("board"),
	questions: QuestionInbox,
	insights: lazyPage("insights"),
	settings: lazyPage("settings"),
};

/** A preload that fails is the open's to retry (lazyChunk); the chip reports a chunk that never loads. */
function preloadPage(destination: PageDestination): Promise<void> {
	return PAGE_LOADERS[destination]().then(
		page => {
			loadedPages[destination] = page;
		},
		() => {},
	);
}

/** The button a pointer, a finger or the keyboard reaches for before it clicks: its page (or the panel's views) loads then. */
function preloadForIntent(target: EventTarget | null): void {
	const element = target instanceof Element ? target : null;
	const destination = element
		?.closest(":is([data-sidebar-nav], [data-sidebar-destinations]) [data-destination]")
		?.getAttribute("data-destination");
	if (
		destination === "agents" ||
		destination === "board" ||
		destination === "questions" ||
		destination === "insights" ||
		destination === "settings"
	) {
		if (!loadedPages[destination]) void preloadPage(destination);
		return;
	}
	if (element?.closest('[data-tour="panel"], [data-rail-pin]')) void preloadPanelViews();
	// The composer's `@` sessions, paste links and pickers, before the first `@`, ⌃R or + menu lands.
	else if (element?.closest("[data-composer-input]")) {
		void preloadComposerExtras();
		void preloadComposerMenuViews();
		void preloadComposerPickers();
	} else if (element?.closest("[data-prompt-list]")) void preloadPromptList();
}
/** How long a paired web page lets its first screen settle before the idle preloads start. */
const WEB_PRELOAD_DELAY_MS = 5000;
/** The longest an idle moment may take to come: every page is ready well before anyone opens one. */
const IDLE_PRELOAD_TIMEOUT_MS = 3000;

const PAGE_LABEL_KEY: Record<PageDestination, string> = {
	agents: "destination.agents",
	board: "destination.board",
	questions: "inbox.title",
	insights: "destination.insights",
	settings: "destination.settings",
};

/**
 * Settings, from the preloaded module when there is one. Through lazy() the
 * first open suspends even with the chunk already loaded, and React holds the
 * revealed page back behind the fallback for its Suspense throttle (~300 ms).
 * Picked once per mount (keyed by the destination: each page is its own mount), so a preload landing while the page is open never
 * remounts it.
 */
function DestinationPage({ destination }: { destination: PageDestination }): ReactNode {
	const [Page] = useState<ComponentType>(() => loadedPages[destination] ?? COLD_PAGES[destination]);
	return (
		<div className="omp-page-in flex min-h-0 flex-1 flex-col">
			<Page />
		</div>
	);
}

/**
 * What a page is before its chunk lands (only when the click beat every preload): its frame, still, in the
 * page's own layout (a nav column and rows), so the page replaces it without moving anything.
 */
function PageFrameSkeleton() {
	const t = useT();
	return (
		<div
			aria-label={t("common.loading")}
			className="flex min-h-0 flex-1 gap-8 px-8 py-6"
			data-testid="page-skeleton"
			role="status"
		>
			<div aria-hidden className="flex w-52 shrink-0 flex-col gap-2">
				{[70, 56, 64, 48, 60, 52].map((width, index) => (
					<Skeleton className="h-7" key={index} style={{ width: `${width}%` }} />
				))}
			</div>
			<div aria-hidden className="flex min-w-0 max-w-2xl flex-1 flex-col gap-4">
				<Skeleton className="h-6 w-1/3" />
				{[92, 78, 86, 64, 80].map((width, index) => (
					<Skeleton className="h-4" key={index} style={{ width: `${width}%` }} />
				))}
			</div>
		</div>
	);
}

/** Thin bar above a destination page: window drag area, sidebar toggle, back to the session. */
function PageTopBar({ showSidebarToggle }: { showSidebarToggle: boolean }) {
	const t = useT();
	const toggleSidebar = useUiStore(s => s.toggleSidebar);
	const shellMode = useShellMode();
	const drawer = useDrawerMode();
	const leavePage = useUiStore(s => s.leavePage);
	// A phone keeps the page's own back control (MasterDetailBack) in this one row: the menu, the page's back
	// button and title in the slot, and the way out to the session as an icon at the right.
	if (shellMode === "phone")
		return (
			<div className="omp-topbar drag-region flex h-(--sc-topbar-h) shrink-0 items-center gap-1 px-3">
				{showSidebarToggle && (
					<IconButton
						className="no-drag"
						icon={<Menu />}
						label={t("titlebar.toggleSidebar")}
						onClick={toggleSidebar}
						shortcut={actionShortcut("sidebar.toggle")}
					/>
				)}
				<div className="no-drag flex min-w-0 flex-1 items-center gap-1" data-page-topbar-slot />
				<WebLinkStatus />
				<IconButton
					className="no-drag"
					icon={<X />}
					label={t("shell.backToSession")}
					onClick={leavePage}
					shortcut="⎋"
				/>
			</div>
		);
	return (
		<div className="omp-topbar drag-region flex h-(--sc-topbar-h) shrink-0 items-center gap-1 px-3">
			{showSidebarToggle && (
				<IconButton
					className="no-drag"
					icon={drawer ? <Menu /> : <PanelLeft />}
					label={t("titlebar.toggleSidebar")}
					onClick={toggleSidebar}
					shortcut={actionShortcut("sidebar.toggle")}
				/>
			)}
			<Tooltip content={t("shell.backToSession")} describe={false} shortcut="⎋" side="bottom">
				<Button
					className="no-drag font-normal text-(--sc-text-secondary) hover:text-(--sc-text)"
					icon={<ArrowLeft />}
					onClick={leavePage}
					size="sm"
					variant="ghost"
				>
					{t("shell.backToSession")}
				</Button>
			</Tooltip>
			<WebLinkStatus />
		</div>
	);
}

/**
 * Selecting a session (another tab, a switch in place, a new session) returns
 * from a destination page to the session view. A tab's first session arriving
 * (sessionId "" → id once get_state lands, after the sidecar reports ready) is
 * startup, not a selection: a page the user opened meanwhile stays open. So does
 * the Settings page while its device pills move the focus to another device's tab.
 * A page tab is a tab of its own, so it stays while the session under it changes by
 * itself (last run's tab adopted, a closed tab's neighbour, a chat that rotates):
 * only a session the person picked takes its place.
 * Returns the unsubscribe.
 */
export function leavePageOnSessionSelect(): () => void {
	let picks = tabPicks();
	const leave = () => {
		if (useUiStore.getState().destination !== "session" && !settingsDeviceSwitching())
			useUiStore.getState().closeDestination();
	};
	const unsubscribeUi = useUiStore.subscribe((next, previous) => {
		if (next.pageTab !== previous.pageTab || next.destination !== previous.destination) picks = tabPicks();
	});
	const unsubscribeTabs = useTabsStore.subscribe((next, previous) => {
		if (next.activeTabId === previous.activeTabId) return;
		const picked = tabPicks() !== picks;
		picks = tabPicks();
		if (picked || useUiStore.getState().destination !== "tab") leave();
	});
	const unsubscribeSession = useSessionStore.subscribe((next, previous) => {
		if (useUiStore.getState().destination === "tab") return;
		if (previous.sessionId !== "" && next.sessionId !== previous.sessionId) leave();
	});
	return () => {
		unsubscribeUi();
		unsubscribeTabs();
		unsubscribeSession();
	};
}

/**
 * Focus follows the main area. The session view is hidden, not unmounted, while
 * a page shows, so whatever had focus there (usually the composer) drops it at
 * once: until the page takes focus a frame later (a frame a hidden or occluded
 * window may not draw for seconds) a key would still reach the hidden composer,
 * whose Esc claims the keystroke the page's Esc needs. Opening a page lands
 * focus on the page itself, and going back returns it to where it was (else the
 * active pane's composer). Focus the user already moved elsewhere (a sidebar row,
 * a dialog) is left alone. Returns the unsubscribe.
 */
export function followPageFocus(page: () => HTMLElement | null): () => void {
	let returnTo: HTMLElement | null = null;
	let frame = 0;
	const unsubscribe = useUiStore.subscribe((next, previous) => {
		if (next.destination === previous.destination) return;
		if (previous.destination === "session") {
			const active = document.activeElement;
			returnTo = active instanceof HTMLElement && active !== document.body ? active : null;
			if (returnTo?.closest("[data-session-view]")) returnTo.blur();
		}
		cancelAnimationFrame(frame);
		// After React commits the page (or reveals the session view again).
		frame = requestAnimationFrame(() => {
			const active = document.activeElement;
			const lost = !active || active === document.body;
			if (next.destination !== "session") {
				const section = page();
				if (section && (lost || !section.contains(active))) section.focus({ preventScroll: true });
				return;
			}
			const target = returnTo;
			returnTo = null;
			if (!lost) return;
			const back = target?.isConnected && target.getClientRects().length > 0 ? target : activeComposerInput();
			back?.focus();
		});
	});
	return () => {
		cancelAnimationFrame(frame);
		unsubscribe();
	};
}

/**
 * Phone and portrait tablet keep the session list in a drawer: `sidebarVisible` is its open state, so it starts
 * closed, and the docked state the window had comes back when the width does (a tablet turned to landscape).
 * Returns whether the store matches `drawer` yet: the drawer mounts only after the layout effect closed the
 * sidebar (still before paint), so it never opens for a frame, pushes a history entry and takes it back.
 */
export function useDrawerSidebarSync(drawer: boolean): boolean {
	const docked = useRef<boolean | null>(null);
	const [syncedFor, setSyncedFor] = useState<boolean | null>(null);
	useLayoutEffect(() => {
		setSidebarDrawerMode(drawer);
		if (drawer) {
			if (docked.current === null) docked.current = useUiStore.getState().sidebarVisible;
			useUiStore.setState({ sidebarVisible: false });
		} else if (docked.current !== null) {
			useUiStore.setState({ sidebarVisible: docked.current });
			docked.current = null;
		}
		// A desktop window never synced anything: keep `null`, so its first render stays its only one.
		setSyncedFor(previous => (previous === null && !drawer ? null : drawer));
	}, [drawer]);
	return syncedFor === drawer;
}

/**
 * Entering the phone's layout (`sheet`): an open side panel would turn into a full-screen sheet over the session the
 * person never asked for, so it closes. Every wider layout keeps it docked and open as it was, whatever the width.
 */
export function usePanelClosedEnteringSheet(sheet: boolean): void {
	useEffect(() => {
		if (!sheet) return;
		const ui = useUiStore.getState();
		if (ui.panelVisible) ui.togglePanel();
	}, [sheet]);
}

export function AppShell({ desktopChrome }: { desktopChrome: boolean }) {
	const t = useT();
	const destination = useUiStore(s => s.destination);
	const sidebarVisible = useUiStore(s => s.sidebarVisible);
	const panelVisible = useUiStore(s => s.panelVisible);
	const besideChat = useUiStore(showsPanel);
	const panelSide = useUiStore(s => s.panelSide);
	// Keeps `html[data-shell]` and the keyboard, long-press and back-gesture listeners alive for the whole page.
	const shellMode = useShellMode();
	const drawer = useDrawerMode();
	const compact = useCompactShell();
	useChatInspector(compact);
	// Start the bot item feeds even in phone drawer mode where `Sidebar` is unmounted until opened (#233).
	const botsAvailable = useBotsAvailable();
	useEffect(() => {
		if (botsAvailable) ensureBots();
	}, [botsAvailable]);
	// Count a panel that will come back with the session, too. Returning from Settings via
	// Sessions must not reset a just-opened drawer when the panel mounts.
	const panelWidth = usePanelChoice();
	const fit = useSideFit(panelVisible ? { panel: panelWidth } : undefined);
	const narrowDrawer = shellMode === null && fit.listDrawer;
	const drawerReady = useDrawerSidebarSync(drawer || narrowDrawer);
	const Sidebar = useSidebar();
	const SidebarRail = useSidebarRail();
	const CustomizeHost = useSidebarCustomizeHost();
	// A list loaded before the first render (sidebar-chunk.ts) is drawn from the first frame on; otherwise a drawer's
	// loads once the page idles, or at the first touch or key (the ☰ tap among them), and a load that failed is tried
	// again at the next one. What asked to open the drawer meanwhile is taken back on a failure, so the next ☰ opens it
	// rather than closes it.
	useEffect(() => {
		if (!drawer) {
			loadSidebar().catch(() => {});
			return;
		}
		return loadDeferredChunk({
			load: loadSidebar,
			onLoaded: () => {},
			onFailed: () => useUiStore.setState({ sidebarVisible: false }),
			start: "idle",
		});
	}, [drawer]);
	const onSession = destination === "session";
	// Mounted from the first page tab on: a bot's page keeps its unsaved edits behind the other tabs.
	const [pageTabSeen, setPageTabSeen] = useState(false);
	if (destination === "tab" && !pageTabSeen) setPageTabSeen(true);
	// A page tab keeps the session list beside it; a destination page takes the list's room.
	const onPage = !showsStripTab({ destination });
	// The shell's own tour: nav rows, search, sessions, status bar, side panel (on the session view).
	useFirstVisitTour("shell", onSession);
	const panelOpen = besideChat && panelVisible;
	// A very narrow desktop alternates between the session and its panel. Keep the mounted
	// panel (including any unsaved editor) in place across the threshold.
	const panelSheet = shellMode === "phone";
	const solo = shellMode === null && fit.panelSolo;
	const panelDocked = panelOpen && !panelSheet && !solo;
	// A closed panel stays mounted for its exit: a docked one slides out (`fast`), a sheet closes on its own (`med`).
	const panel = useOverlayPresence(panelOpen, panelSheet ? "med" : "fast");

	useLayoutEffect(() => {
		markChromePlatform();
	}, []);
	// The paired browser's theme-color follows the surface at the top-right.
	useEffect(syncWindowControls, []);

	usePanelClosedEnteringSheet(panelSheet);
	// The next start draws its first frame, and the boot shell before it, with the panel on this side.
	useEffect(() => writePanelSide(panelSide), [panelSide]);
	// Wide: the panel shows by itself; narrowed, it steps aside and comes back when there is room again.
	const panelSinceLaunch = usePanelFollowsWidth(usePanelRoom(shellMode), panelOpen);

	useEffect(leavePageOnSessionSelect, []);
	const hasPageTabs = usePageTabs(s => s.tabs.length > 0);
	useEffect(() => {
		if (!hasPageTabs) return;
		let stop: (() => void) | null = () => {};
		void loadChunk(() => import("../../lib/page-tab-keeper")).then(
			keeper => {
				const off = keeper.installPageTabs();
				// All closed before it loaded: it wrote that down, and is done.
				if (stop) stop = off;
				else off();
			},
			() => {},
		);
		return () => {
			stop?.();
			stop = null;
		};
	}, [hasPageTabs]);
	const pageRef = useRef<HTMLElement>(null);
	const tabRef = useRef<HTMLElement>(null);
	useEffect(
		() => followPageFocus(() => (useUiStore.getState().destination === "tab" ? tabRef.current : pageRef.current)),
		[],
	);
	// Settings opened ~300 ms after ⌘, (see SettingsDestination). Load its chunk
	// (~460 KB) in an idle moment after startup, so the first open renders it
	// directly; the same specifier as the lazy() above, so both resolve to one
	// module record. The side panel's views likewise (a web page has not loaded
	// them yet; the desktop already has, PanelContainer). A paired web page waits
	// WEB_PRELOAD_DELAY_MS first: its first screen idles while the socket answers,
	// and a preload in those gaps took the phone's link and CPU from it.
	useEffect(() => {
		let cancelIdle = () => {};
		const timer = setTimeout(
			() => {
				cancelIdle = whenIdle(() => {
					// A paired page preloads right after its computer answered, never on a link that only looks open: a module
					// load cannot be aborted, and six of them sent on a dead route the page had not noticed yet held all of
					// WebKit's connections to the computer, so it never reconnected (phone-reconnect, nightly 42205990273). A
					// dynamic import that failed in an outage also stays failed for the page's life. A preload that lands after
					// an unmount only fills the module cache.
					void (webRuntime()?.linkAnswered() ?? Promise.resolve()).then(() => {
						for (const page of ["settings", "agents", "insights"] as const) void preloadPage(page);
						void preloadPanelViews().catch(() => {});
						void preloadComposerExtras();
						void preloadComposerPickers();
						// Find reads unmounted rows through MessageBubble. Leave that code cold on an empty Home.
						if (transcript.current()) {
							void preloadTranscriptFind();
							void preloadPromptList();
						}
					});
				}, IDLE_PRELOAD_TIMEOUT_MS);
			},
			document.documentElement.dataset.platform === "web" ? WEB_PRELOAD_DELAY_MS : 0,
		);
		return () => {
			clearTimeout(timer);
			cancelIdle();
		};
	}, []);

	// Esc on a page goes back to the session, unless something on the page
	// (a search field, a menu) or an overlay already used the keystroke.
	useEffect(() => {
		if (!onPage) return;
		const onKey = (event: KeyboardEvent) => {
			if (event.key !== "Escape" || event.defaultPrevented || event.isComposing) return;
			if (document.querySelector('[role="dialog"], [role="menu"]')) return;
			useUiStore.getState().leavePage();
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, [onPage]);

	return (
		// The shell over the desktop status bar (Orca's 24 px bar under the whole window; none on a phone or tablet page).
		<div className="flex min-h-0 min-w-0 flex-1 flex-col">
			<div
				className="omp-shell flex min-h-0 min-w-0 flex-1"
				// The docked panel's side as a mark, never asked as `:has(> .omp-inspector)`: a `:has()` on this root made
				// every node streaming output inserted restyle the shell's matching descendants (has-anchors.test.ts).
				data-panel={panelDocked ? panelSide : undefined}
				data-panel-solo={(solo && panel.mounted) || undefined}
				data-sidebar={sidebarVisible && !onPage && !drawer && !narrowDrawer ? "docked" : "hidden"}
				onFocusCapture={event => preloadForIntent(event.target)}
				onPointerOverCapture={event => preloadForIntent(event.target)}
				onTouchStartCapture={event => preloadForIntent(event.target)}
			>
				{drawer ? (
					drawerReady && (
						<>
							<SidebarDrawer />
							<EdgeSwipeZone />
						</>
					)
				) : SidebarRail && Sidebar ? (
					// Two levels where the list docks (Orca's app rail and list): the rail always, the list as left.
					<>
						<SidebarRail />
						{!onPage &&
							(narrowDrawer
								? drawerReady && <SidebarDrawer desktop />
								: sidebarVisible && <Sidebar desktopChrome={desktopChrome} rail />)}
					</>
				) : (
					// The rail's 40 px held until its chunk lands (a page widened out of the drawer before it): the
					// sessions never move over for it, as the boot shell's rail holds them before the first frame.
					<div aria-hidden className="omp-app-rail" data-rail-pending="" />
				)}
				{panel.mounted && panelSide === "left" && (
					<PanelContainer closing={panel.closing} sinceLaunch={panelSinceLaunch} />
				)}

				<main
					inert={solo && panelOpen}
					aria-label={t("shell.main")}
					className="omp-workspace-main relative flex min-w-0 flex-1 flex-col"
				>
					<div className={onSession ? "flex min-h-0 flex-1 flex-col" : "hidden"} data-session-view>
						{!desktopChrome && <WebSessionBar />}
						<TabHousekeeping />
						<UpdateBanner />
						<MailReentryNoticeGate />
						<WhatsNewCard />
						<Suspense fallback={null}>
							<FeatureTipCard />
						</Suspense>
						<SplitWorkspace />
					</div>
					{pageTabSeen && (
						<section
							aria-labelledby="page-tab-name"
							className={destination === "tab" ? "flex min-h-0 min-w-0 flex-1 flex-col outline-none" : "hidden"}
							data-destination={destination === "tab" ? "tab" : undefined}
							ref={tabRef}
							tabIndex={-1}
						>
							<Suspense fallback={<PageFrameSkeleton />}>
								<PageTabArea desktopChrome={desktopChrome} />
							</Suspense>
						</section>
					)}
					{onPage && destination !== "tab" && destination !== "session" && (
						<section
							aria-label={t(PAGE_LABEL_KEY[destination])}
							className="mr-2 mb-2 flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden rounded-(--sc-radius-lg) border border-(--sc-line) bg-(--sc-surface-canvas) outline-none"
							data-destination={destination}
							ref={pageRef}
							tabIndex={-1}
						>
							{!desktopChrome && <PageTopBar showSidebarToggle={drawer && !sidebarVisible} />}
							<Suspense fallback={<PageFrameSkeleton />}>
								<DestinationPage destination={destination} key={destination} />
							</Suspense>
						</section>
					)}
				</main>

				{panel.mounted && panelSide === "right" && (
					<PanelContainer closing={panel.closing} sinceLaunch={panelSinceLaunch} />
				)}
				<ViewSheetHost />
				{/* Beside the rail and the drawer alike: an open Customize sidebar survives a switch between them. */}
				{CustomizeHost && <CustomizeHost />}
				<MissingFolderSheetHost />
			</div>
			{!webRuntime() && (
				<Suspense fallback={null}>
					<LegacyPeerRequests />
				</Suspense>
			)}
			<StatusBar sessionStats={desktopChrome} />
		</div>
	);
}
