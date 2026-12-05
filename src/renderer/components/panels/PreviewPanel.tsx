import {
	AlertTriangle,
	ArrowLeft,
	ArrowRight,
	Bot,
	ExternalLink,
	FileDown,
	GalleryVerticalEnd,
	Globe,
	House,
	Laptop,
	Maximize,
	Monitor,
	Moon,
	MoreHorizontal,
	MousePointerClick,
	Plus,
	RefreshCcw,
	RotateCw,
	Search,
	SlidersHorizontal,
	Smartphone,
	Square,
	SquareCode,
	SquareDashed,
	Sun,
	Tablet,
	UserRound,
	XCircle,
	ZoomIn,
	ZoomOut,
} from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useReducer, useRef, useState } from "react";
import {
	clampPreviewZoom,
	EMPTY_PREVIEW,
	PREVIEW_PROBLEM_LIMIT,
	PREVIEW_TAB_LIMIT,
	PREVIEW_VIEWPORTS,
	PREVIEW_ZOOM_MAX,
	PREVIEW_ZOOM_MIN,
	type PreviewColorScheme,
	type PreviewDevice,
	type PreviewRequest,
	type PreviewViewport,
	previewAddress,
	previewProblemCount,
	reducePreviewState,
} from "../../../shared/preview";
import { previewSearchUrl } from "../../../shared/preview-search";
import { useCompactShell } from "../../hooks/use-shell-mode";
import { hostTabCannotOpen } from "../../lib/host-ports";
import { useT } from "../../lib/i18n";
import { openExternal } from "../../lib/open-external";
import { latestBashPreviewUrl } from "../../lib/preview-browser";
import { chromePlatform } from "../../lib/window-chrome";
import { noteDevServerLoad } from "../../stores/dev-server-answers";
import { ensurePreviewNavigation, usePreviewNavigationStore } from "../../stores/preview-navigation";
import { usePreviewVisualsStore } from "../../stores/preview-visuals";
import {
	type SessionRuntime,
	sessionRuntime,
	useRuntimeTabId,
	useSessionRuntime,
} from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { toast, toastError } from "../../stores/toast";
import { useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import {
	Banner,
	Button,
	type ContextMenuItem,
	CopyButton,
	EmptyState,
	ErrorDetail,
	IconButton,
	MenuButton,
	Popover,
	Spinner,
	StatusDot,
	Tabs,
} from "../common";
import { useFirstVisitTour } from "../onboarding/surface-tours";
import { PreviewAuthDialog } from "./PreviewAuth";
import { PreviewCheckNotice } from "./PreviewCheckNotice";
import { PreviewDeviceScreen } from "./PreviewDevice";
import { AllVisualsDialog, PreviewFeedbackBar, usePreviewFeedback } from "./PreviewFeedback";
import { PreviewFind } from "./PreviewFind";
import { PreviewStart } from "./PreviewStart";
import { PreviewStreamView } from "./PreviewStreamView";
import { PreviewSuggestions, useAddressSuggestions } from "./PreviewSuggestions";
import { usePreviewLayout } from "./use-preview-layout";
import { usePreviewShown } from "./view-pane-shown";

const SCHEME_ICONS = { system: Monitor, light: Sun, dark: Moon } as const;

/** Persistent profiles' management: loaded only when the person opens it. */
const PreviewProfilesDialog = lazy(() => import("./PreviewProfilesDialog"));

/** `host:port` of an address, for the line that says nothing runs there yet; "" when it has none. */
function addressHost(url: string): string {
	try {
		return new URL(url).host;
	} catch {
		return "";
	}
}

const VIEWPORT_ICONS = { fill: Maximize, phone: Smartphone, tablet: Tablet, laptop: Laptop } as const;

/** Stop `tabId`'s relay so its browser tool falls back to its configured browser (best effort: the tab may be gone). */
function releaseAgentRelay(tabId: string): void {
	void sessionRuntime(tabId)
		?.command({ type: "browser_relay_stop" })
		.catch(() => {});
}

/** A host tab's agent whose link dropped is let in again 1 s after the drop, doubling to 30 s, for up to 10 min. */
const AGENT_RECONNECT_FIRST_MS = 1000;
const AGENT_RECONNECT_MAX_MS = 30_000;
const AGENT_RECONNECT_GIVE_UP_MS = 10 * 60_000;

/** Start `tabId`'s relay in its omp (`browser_relay_start`) and let its agent drive this panel's page. */
async function startAgentRelay(runtime: SessionRuntime, tabId: string): Promise<void> {
	const response = await runtime.command({ type: "browser_relay_start" });
	if (!response.success) throw new Error(response.error ?? "browser_relay_start failed");
	const relay: unknown = response.data;
	if (
		!relay ||
		typeof relay !== "object" ||
		!("url" in relay) ||
		typeof relay.url !== "string" ||
		!("token" in relay) ||
		typeof relay.token !== "string"
	) {
		throw new Error("omp returned no browser relay endpoint");
	}
	const url = "extensionUrl" in relay ? relay.extensionUrl : relay.url;
	if (typeof url !== "string") throw new Error("omp returned no preview extension endpoint");
	await window.omp.preview.command({ action: "agentStart", tabId, url, token: relay.token });
}
export function PreviewPanel() {
	const t = useT();
	useFirstVisitTour("preview");
	const tabId = useRuntimeTabId();
	const runtime = useSessionRuntime();
	const remote = useTabsStore(s => Boolean(s.tabs.find(tab => tab.id === (tabId ?? s.activeTabId))?.device));
	const worktree = useTabsStore(s => s.tabs.find(tab => tab.id === (tabId ?? s.activeTabId))?.worktree?.path ?? null);
	const requested = useUiStore(s => s.previewUrl);
	const latest = useToolsStore(latestBashPreviewUrl);
	// A pane of the split shows it while it is drawn, whatever the side panel shows (view-pane-shown.ts).
	const visible = usePreviewShown();
	const [state, dispatch] = useReducer(reducePreviewState, EMPTY_PREVIEW);
	const [input, setInput] = useState(requested ?? latest ?? "");
	const [invalid, setInvalid] = useState(false);
	const surface = useRef<HTMLDivElement>(null);
	// A web page (phone, tablet) shows the host's offscreen page as streamed frames instead of a native view.
	const web = chromePlatform() === "web";
	const urlInput = useRef<HTMLInputElement>(null);
	useEffect(ensurePreviewNavigation, []);
	const home = usePreviewNavigationStore(s => s.home);
	const search = usePreviewNavigationStore(s => s.search);
	/** What the address field opens: an address, the chosen engine's search for plain words, null for a refused scheme. */
	const addressOf = (text: string) => previewAddress(text, query => previewSearchUrl(query, search));
	const address = addressOf(input);
	// A paired host's tab opens this computer's loopback only through its servers' stand-ins (`lib/host-ports.ts`).
	const remoteBlocked = remote && hostTabCannotOpen(address ?? "");
	const [problemsOpen, setProblemsOpen] = useState(false);
	const problemsAnchor = useRef<HTMLButtonElement>(null);
	const [agentStarting, setAgentStarting] = useState(false);
	const [findOpen, setFindOpen] = useState(false);
	/** A running device whose screen shows in place of the page (Orca's emulator pane). */
	const [device, setDevice] = useState<PreviewDevice | null>(null);
	/** The person types into the address field: its suggestions show until they open something or leave it. */
	const [typing, setTyping] = useState(false);
	const command = useCallback((request: PreviewRequest) => {
		void window.omp.preview.command(request).catch(error => dispatch({ loading: false, error: String(error) }));
	}, []);
	/** Open `url` from a suggestion or the start page, as the address field's Enter would. */
	const openUrl = (url: string) => {
		setDevice(null);
		setInput(url);
		setTyping(false);
		setInvalid(false);
		if (!(remote && hostTabCannotOpen(url))) command({ action: "load", url });
	};
	/**
	 * A new tab opens the home page when one is set (a paired host's tab only where it can reach it); with `profile`, in
	 * that persistent profile instead of the temporary default.
	 */
	const newTab = (profile?: string) =>
		command({
			action: "newTab",
			...(home && !(remote && hostTabCannotOpen(home)) ? { url: home } : {}),
			...(profile ? { profile } : {}),
		});
	const [profilesOpen, setProfilesOpen] = useState(false);
	const suggestions = useAddressSuggestions(input, typing, openUrl);
	const agentTab = useRef<string | null>(null);
	agentTab.current = state.agent?.tabId ?? null;
	/** Take the page back from the agent: close its connection here, then stop its tab's relay. */
	const takeOver = useCallback(() => {
		const owner = agentTab.current;
		void window.omp.preview.command({ action: "agentStop" }).catch(() => {});
		if (owner) releaseAgentRelay(owner);
	}, []);
	const letAgentIn = async () => {
		if (!tabId || !runtime) return;
		setAgentStarting(true);
		try {
			await startAgentRelay(runtime, tabId);
		} catch (error) {
			releaseAgentRelay(tabId);
			toastError({ title: t("panel.preview.agent.failed"), error });
		} finally {
			setAgentStarting(false);
		}
	};
	// The paired link under this tab's agent dropped and the host stopped its relay (main's `holdForLink`): let the
	// agent in again on the same page, 1 s after the drop and doubling to 30 s, until the link answers; after
	// `AGENT_RECONNECT_GIVE_UP_MS` the page is taken back. Take over, another page or tab ends it (the state changes).
	const reconnecting = Boolean(tabId && state.agent?.reconnecting && state.agent.tabId === tabId);
	useEffect(() => {
		if (!reconnecting || !tabId || !runtime) return;
		let stopped = false;
		let timer: ReturnType<typeof setTimeout> | undefined;
		const giveUpAt = Date.now() + AGENT_RECONNECT_GIVE_UP_MS;
		const attempt = (wait: number) => {
			timer = setTimeout(() => {
				startAgentRelay(runtime, tabId).catch(() => {
					if (stopped) return;
					if (Date.now() >= giveUpAt) takeOver();
					else attempt(Math.min(wait * 2, AGENT_RECONNECT_MAX_MS));
				});
			}, wait);
		};
		attempt(AGENT_RECONNECT_FIRST_MS);
		return () => {
			stopped = true;
			clearTimeout(timer);
		};
	}, [reconnecting, tabId, runtime, takeOver]);
	useEffect(() => window.omp.preview.onState(dispatch), []);
	const previousTab = useRef(tabId);
	const initialUrlChosen = useRef(false);
	const lastRequested = useRef<string | null>(null);
	useEffect(() => {
		if (previousTab.current !== tabId) {
			previousTab.current = tabId;
			// Disposing the page ends any agent's hold on it; its tab's relay goes too.
			if (agentTab.current) releaseAgentRelay(agentTab.current);
			command({ action: "dispose" });
			dispatch(EMPTY_PREVIEW);
			initialUrlChosen.current = false;
			lastRequested.current = null;
		}
		if (requested === lastRequested.current && initialUrlChosen.current) return;
		const url = requested ?? latest;
		if (!url) return;
		initialUrlChosen.current = true;
		lastRequested.current = requested;
		setInput(url);
		setInvalid(false);
		if (!(remote && hostTabCannotOpen(url))) command({ action: "load", url });
	}, [requested, latest, remote, tabId, command]);
	// C135: the tab's visuals come back as preview tabs (the first one shown when no address was asked for),
	// and the ones the agent shows while this panel is up open at once.
	const startUrl = useRef(false);
	startUrl.current = Boolean(requested ?? latest);
	useEffect(() => {
		if (tabId && !remote) command({ action: "restoreVisuals", tabId, show: !startUrl.current });
	}, [tabId, remote, command]);
	const pendingVisuals = usePreviewVisualsStore(s => (tabId ? s.pending[tabId] : undefined));
	useEffect(() => {
		if (!tabId || remote || !pendingVisuals?.length) return;
		for (const visualId of usePreviewVisualsStore.getState().take(tabId))
			command({ action: "showVisual", tabId, visualId });
	}, [pendingVisuals, tabId, remote, command]);
	const feedback = usePreviewFeedback(state, tabId);
	const [allVisualsOpen, setAllVisualsOpen] = useState(false);
	// Show the shown tab's address: on a tab switch even an empty one, otherwise as the page navigates.
	const shownTab = useRef("");
	useEffect(() => {
		const switched = shownTab.current !== "" && shownTab.current !== state.activeTab;
		shownTab.current = state.activeTab;
		if (switched || state.url) {
			setInput(state.url);
			setInvalid(false);
		}
	}, [state.url, state.activeTab]);
	// A dev server that stopped answering marks the bash card's link that opened it (`dev-server-answers.ts`).
	useEffect(() => {
		if (state.url && !state.loading) noteDevServerLoad(state.url, state.error);
	}, [state.url, state.loading, state.error]);
	// Main lets go of the agent when another preview tab is shown or its page closes; stop that tab's relay too.
	const agentOwner = useRef<string | null>(null);
	useEffect(() => {
		const owner = state.agent?.tabId ?? null;
		if (agentOwner.current && !owner) releaseAgentRelay(agentOwner.current);
		agentOwner.current = owner;
	}, [state.agent?.tabId]);
	usePreviewLayout(
		surface,
		web,
		visible && !device && !remoteBlocked && Boolean(state.url) && !state.error && !state.crashed,
		command,
	);
	useEffect(
		() => () => {
			if (agentTab.current) releaseAgentRelay(agentTab.current);
			void window.omp.preview.command({ action: "dispose" }).catch(() => undefined);
		},
		[],
	);
	const agentHere = state.agent !== null && state.agent.tabId === tabId;
	const agentWebOnly = state.session === "visual" && !agentHere;
	const agentDisabled = !runtime || agentStarting || agentWebOnly;
	// A phone's or a narrow window's row keeps back, forward and reload beside the address; the agent and the
	// browser go into ⋯, as Orca's browser row keeps one tool and ⋯ (browser-chrome-toolbar.tsx:35).
	const compact = useCompactShell();
	const pageReady = Boolean(state.url) && !state.crashed && !remoteBlocked;
	const zoomTo = (zoom: number) => command({ action: "zoom", zoom: clampPreviewZoom(zoom) });
	const percent = `${Math.round(state.zoom * 100)}%`;
	const savePdf = async () => {
		try {
			const saved = await window.omp.preview.savePdf();
			if (saved) toast({ variant: "success", title: t("panel.preview.savedPdf"), message: saved });
		} catch (error) {
			toastError({ title: t("panel.preview.savePdfFailed"), error });
		}
	};
	const rowItems: ContextMenuItem[] = compact
		? [
				{
					id: "agent",
					label: t(agentHere ? "panel.preview.agent.takeOver" : "panel.preview.agent.allow"),
					icon: Bot,
					disabled: agentDisabled,
					disabledReason: agentWebOnly ? t("panel.preview.agent.webOnly") : undefined,
					onSelect: () => (agentHere ? takeOver() : void letAgentIn()),
				},
				{
					id: "external",
					label: t("panel.preview.external"),
					icon: ExternalLink,
					disabled: !address || remoteBlocked,
					onSelect: () => {
						if (address) openExternal(address);
					},
				},
			]
		: [];
	const pageItems: ContextMenuItem[] = [
		...rowItems,
		{
			id: "new-tab",
			label: t("panel.preview.newTab"),
			icon: Plus,
			disabled: state.tabs.length >= PREVIEW_TAB_LIMIT,
			separatorBefore: true,
			onSelect: () => newTab(),
		},
		{
			id: "home",
			label: t("panel.preview.home"),
			icon: House,
			disabled: !home || (remote && hostTabCannotOpen(home)),
			disabledReason: home ? undefined : t("panel.preview.homeUnset"),
			onSelect: () => {
				if (home) openUrl(home);
			},
		},
		{
			id: "hard-reload",
			label: t("panel.preview.hardReload"),
			icon: RefreshCcw,
			disabled: !pageReady,
			onSelect: () => command({ action: "hardReload" }),
		},
		{
			id: "find",
			label: t("panel.preview.find"),
			icon: Search,
			disabled: !pageReady,
			onSelect: () => setFindOpen(true),
		},
		// Chromium's DevTools dock under the shown page (a native view, so never on a paired web page).
		...(web
			? []
			: [
					{
						id: "devtools",
						label: t("panel.preview.devtools"),
						icon: SquareCode,
						checked: state.devtools,
						disabled: !pageReady && !state.devtools,
						onSelect: () => command({ action: "devtools", open: !state.devtools }),
					} satisfies ContextMenuItem,
					// Persistent profiles are this computer's own window's (a paired page is refused by main too).
					{
						id: "profiles",
						label: t("panel.preview.profiles.menu"),
						icon: UserRound,
						onSelect: () => setProfilesOpen(true),
					} satisfies ContextMenuItem,
				]),
		{
			id: "all-visuals",
			label: t("panel.preview.visual.all"),
			icon: GalleryVerticalEnd,
			disabled: remote || !tabId,
			onSelect: () => setAllVisualsOpen(true),
		},
		{
			id: "comment-element",
			label: t("panel.preview.feedback.element"),
			icon: MousePointerClick,
			disabled: !pageReady,
			separatorBefore: true,
			onSelect: () => feedback.pick("element"),
		},
		{
			id: "comment-region",
			label: t("panel.preview.feedback.region"),
			icon: SquareDashed,
			disabled: !pageReady,
			onSelect: () => feedback.pick("region"),
		},
		{
			id: "css-variables",
			label: t("panel.preview.feedback.variables"),
			icon: SlidersHorizontal,
			disabled: !pageReady,
			onSelect: feedback.openVariables,
		},
		{
			id: "zoom-in",
			label: t("panel.preview.zoomIn"),
			icon: ZoomIn,
			disabled: !pageReady || state.zoom >= PREVIEW_ZOOM_MAX,
			separatorBefore: true,
			onSelect: () => command({ action: "zoomIn" }),
		},
		{
			id: "zoom-out",
			label: t("panel.preview.zoomOut"),
			icon: ZoomOut,
			disabled: !pageReady || state.zoom <= PREVIEW_ZOOM_MIN,
			onSelect: () => command({ action: "zoomOut" }),
		},
		{
			id: "zoom-reset",
			label: t("panel.preview.zoomReset", { percent }),
			disabled: state.zoom === 1,
			onSelect: () => zoomTo(1),
		},
		...(Object.keys(PREVIEW_VIEWPORTS) as PreviewViewport[]).map(
			(viewport, index): ContextMenuItem => ({
				id: `viewport-${viewport}`,
				label: t(`panel.preview.viewport.${viewport}`),
				icon: VIEWPORT_ICONS[viewport],
				checked: state.viewport === viewport,
				separatorBefore: index === 0,
				onSelect: () => command({ action: "viewport", viewport }),
			}),
		),
		...(["system", "light", "dark"] as const).map(
			(scheme: PreviewColorScheme, index): ContextMenuItem => ({
				id: `scheme-${scheme}`,
				label: t(`panel.preview.scheme.${scheme}`),
				icon: SCHEME_ICONS[scheme],
				checked: state.colorScheme === scheme,
				disabled: !pageReady,
				separatorBefore: index === 0,
				onSelect: () => command({ action: "colorScheme", scheme }),
			}),
		),
		{
			id: "save-pdf",
			label: t("panel.preview.savePdf"),
			icon: FileDown,
			disabled: !pageReady || state.loading,
			separatorBefore: true,
			onSelect: () => void savePdf(),
		},
	];
	const problemsText = () =>
		state.problems
			.map(
				problem =>
					`[${problem.level}] ${problem.message}${problem.source ? ` (${problem.source}:${problem.line})` : ""}`,
			)
			.join("\n");
	return (
		<div className="flex h-full min-h-0 min-w-0 flex-col" data-preview-panel>
			<form
				className="flex min-h-(--sc-space-10) min-w-0 shrink-0 items-center gap-1 border-b border-(--sc-line) px-3 py-2"
				onSubmit={event => {
					event.preventDefault();
					setTyping(false);
					const url = addressOf(input);
					setInvalid(!url);
					if (url && !remoteBlocked) {
						setDevice(null);
						command({ action: "load", url });
					}
				}}
			>
				<IconButton
					label={t("panel.preview.back")}
					icon={<ArrowLeft />}
					size="sm"
					disabled={!state.canGoBack || remoteBlocked}
					onClick={() => command({ action: "back" })}
				/>
				<IconButton
					label={t("panel.preview.forward")}
					icon={<ArrowRight />}
					size="sm"
					disabled={!state.canGoForward || remoteBlocked}
					onClick={() => command({ action: "forward" })}
				/>
				<IconButton
					label={t(state.loading ? "panel.preview.stop" : "panel.preview.reload")}
					icon={state.loading ? <Square /> : <RotateCw />}
					size="sm"
					disabled={!state.url || remoteBlocked}
					onClick={() => command({ action: state.loading ? "stop" : "reload" })}
				/>
				{/* The shown page keeps its sign-ins in a persistent profile; a temporary page shows nothing here. */}
				{state.profile && (
					<span
						className="flex max-w-28 min-w-0 shrink-0 items-center gap-1 rounded-(--sc-radius-sm) bg-(--sc-accent-soft) px-1.5 text-sc-xs text-(--sc-text)"
						data-preview-profile-badge={state.profile.id}
						title={t("panel.preview.profiles.badge", { name: state.profile.name })}
					>
						<UserRound aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
						<span className="truncate">{state.profile.name}</span>
					</span>
				)}
				<input
					aria-label={t("panel.preview.url")}
					aria-invalid={invalid}
					{...suggestions.fieldProps}
					ref={urlInput}
					inputMode="url"
					autoCapitalize="none"
					spellCheck={false}
					className="h-(--sc-control-sm) min-w-0 flex-1 rounded-(--sc-radius-sm) border border-(--sc-line-strong) bg-(--sc-surface-input) px-2 text-sc-sm text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
					value={input}
					placeholder={t("panel.preview.placeholder")}
					onBlur={() => setTyping(false)}
					onChange={event => {
						setInput(event.target.value);
						setInvalid(false);
						setTyping(true);
					}}
					onKeyDown={event => void suggestions.onKeyDown(event)}
				/>
				<div className="flex shrink-0 items-center">
					{state.zoom !== 1 && (
						<Button
							aria-label={t("panel.preview.zoomReset", { percent })}
							size="sm"
							variant="ghost"
							className="tabular-nums"
							data-preview-zoom
							onClick={() => zoomTo(1)}
						>
							{percent}
						</Button>
					)}
					{state.problems.length > 0 && (
						<Button
							ref={problemsAnchor}
							aria-label={t("panel.preview.problems", { count: previewProblemCount(state.problems.length) })}
							aria-expanded={problemsOpen}
							aria-haspopup="dialog"
							icon={<AlertTriangle />}
							size="sm"
							variant="ghost"
							className="tabular-nums"
							data-preview-problems
							onClick={() => setProblemsOpen(open => !open)}
						>
							{previewProblemCount(state.problems.length)}
						</Button>
					)}
					{!compact && (
						<IconButton
							label={t(agentHere ? "panel.preview.agent.takeOver" : "panel.preview.agent.allow")}
							disabledReason={agentWebOnly ? t("panel.preview.agent.webOnly") : undefined}
							icon={<Bot />}
							size="sm"
							pressed={agentHere}
							disabled={agentDisabled}
							onClick={() => (agentHere ? takeOver() : void letAgentIn())}
						/>
					)}
					<MenuButton
						align="end"
						icon={<MoreHorizontal />}
						items={pageItems}
						label={t("panel.preview.more")}
						size="sm"
					/>
					{!compact && (
						<IconButton
							label={t("panel.preview.external")}
							icon={<ExternalLink />}
							size="sm"
							disabled={!address || remoteBlocked}
							onClick={() => {
								if (address) openExternal(address);
							}}
						/>
					)}
				</div>
			</form>
			<PreviewSuggestions suggestions={suggestions} onOpen={openUrl} />
			<Popover
				anchorRef={problemsAnchor}
				ariaLabel={t("panel.preview.problemsTitle")}
				className="w-96 max-w-[calc(100vw-2rem)] p-3"
				onClose={() => setProblemsOpen(false)}
				open={problemsOpen && state.problems.length > 0}
				placement="bottom-end"
			>
				<div className="flex items-start gap-2 pb-2">
					<div className="min-w-0 flex-1">
						<div className="text-sc-md font-semibold text-(--sc-text)">{t("panel.preview.problemsTitle")}</div>
						{state.problems.length >= PREVIEW_PROBLEM_LIMIT && (
							<p className="text-sc-xs text-(--sc-text-muted)">
								{t("panel.preview.problemsCapped", { count: PREVIEW_PROBLEM_LIMIT })}
							</p>
						)}
					</div>
					<CopyButton label={t("panel.preview.problemsCopy")} size="sm" text={problemsText} />
					<Button
						size="sm"
						variant="secondary"
						onClick={() => {
							command({ action: "clearProblems" });
							setProblemsOpen(false);
						}}
					>
						{t("common.clear")}
					</Button>
				</div>
				<ol className="max-h-[50vh] overflow-y-auto border-t border-(--sc-line)" data-preview-problem-list>
					{state.problems.map((problem, index) => (
						<li
							// Rows only append, or all drop at once, so a position names one problem while it shows.
							key={`${index}:${problem.message.slice(0, 40)}`}
							className="flex gap-2 border-b border-(--sc-line) py-1.5 text-sc-xs"
						>
							{problem.level === "error" ? (
								<XCircle aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0 text-(--sc-danger)" />
							) : (
								<AlertTriangle aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0 text-(--sc-warning)" />
							)}
							<span className="sr-only">
								{t(problem.level === "error" ? "panel.preview.problemError" : "panel.preview.problemWarning")}
							</span>
							<div className="min-w-0 flex-1">
								<div className="whitespace-pre-wrap break-words font-mono text-(--sc-text)">
									{problem.message}
								</div>
								{problem.source && (
									<div className="truncate text-(--sc-text-muted)" title={problem.source}>
										{problem.source}:{problem.line}
									</div>
								)}
							</div>
						</li>
					))}
				</ol>
			</Popover>
			{state.tabs.length > 1 && (
				<div className="flex min-w-0 shrink-0 items-center gap-1 border-b border-(--sc-line) px-2 py-1">
					<Tabs
						activeId={state.activeTab ?? ""}
						ariaLabel={t("panel.preview.tabs")}
						className="min-w-0 flex-1"
						compact
						data-preview-tabs
						onChange={id => command({ action: "selectTab", id })}
						tabs={state.tabs.map(tab => {
							const title = tab.title || tab.url || t("panel.preview.newTab");
							return {
								id: tab.id,
								label: title,
								leading: tab.loading ? (
									<Spinner size="sm" />
								) : tab.profile ? (
									<UserRound aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
								) : (
									<Globe aria-hidden className="size-(--sc-icon-sm) shrink-0" />
								),
								tooltip: tab.profile
									? `${t("panel.preview.profiles.badge", { name: tab.profile })} · ${tab.url || title}`
									: tab.url || title,
								attrs: {
									"data-preview-tab": tab.id,
									...(tab.profile ? { "data-preview-tab-profile": tab.profile } : {}),
								},
								className: "max-w-48 min-w-24",
								onClose: () => command({ action: "closeTab", id: tab.id }),
								closeLabel: t("panel.preview.closeTab", { title }),
							};
						})}
						variant="pills"
					/>
					<IconButton
						label={t("panel.preview.newTab")}
						icon={<Plus />}
						size="sm"
						disabled={state.tabs.length >= PREVIEW_TAB_LIMIT}
						onClick={() => newTab()}
					/>
				</div>
			)}
			{state.agent && (
				<div
					className="flex min-w-0 shrink-0 items-center gap-2 border-b border-(--sc-line) bg-(--sc-accent-soft) px-3 py-1.5 text-sc-xs text-(--sc-text)"
					data-preview-agent={
						state.agent.reconnecting ? "reconnecting" : state.agent.attached ? "attached" : "waiting"
					}
					role="status"
				>
					<StatusDot
						decorative
						ring={!state.agent.attached}
						size="md"
						tone="working"
						pulse={state.agent.attached}
					/>
					<span className="min-w-0 flex-1 break-words">
						{t(
							state.agent.reconnecting
								? "panel.preview.agent.reconnecting"
								: state.agent.attached
									? "panel.preview.agent.driving"
									: "panel.preview.agent.waiting",
						)}
						{state.agent.lastAction && (
							<span className="block truncate font-mono text-(--sc-text-muted)" data-preview-agent-action>
								{state.agent.lastAction}
							</span>
						)}
					</span>
					<Button size="sm" variant="secondary" onClick={takeOver}>
						{t("panel.preview.agent.takeOver")}
					</Button>
				</div>
			)}
			<PreviewFeedbackBar state={state} feedback={feedback} command={command} tabId={tabId} pageReady={pageReady} />
			{findOpen && pageReady && <PreviewFind onClose={() => setFindOpen(false)} />}
			<div
				className="min-h-(--sc-space-6) truncate px-3 py-1 text-sc-xs text-(--sc-text-muted)"
				role="status"
				data-preview-status
				title={state.hoverUrl || state.title}
			>
				{state.loading ? (
					<span className="flex items-center gap-1.5">
						<Spinner size="sm" />
						{t("panel.preview.loading")}
					</span>
				) : state.hoverUrl ? (
					// Orca's link status bubble: the address under the pointer, where the title otherwise shows.
					<span className="font-mono" data-preview-hover-url>
						{state.hoverUrl}
					</span>
				) : (
					state.title
				)}
			</div>
			{invalid && (
				<p role="alert" className="px-3 text-sc-sm text-(--sc-danger)">
					{t("panel.preview.invalid")}
				</p>
			)}
			{state.notice && (
				<div className="shrink-0 px-3 pb-2">
					{state.notice.kind === "download" ? (
						<Banner
							live
							onDismiss={() => command({ action: "dismissNotice" })}
							actions={
								<Button
									size="sm"
									variant="secondary"
									icon={<ExternalLink />}
									onClick={() => {
										if (state.notice?.kind === "download") openExternal(state.notice.url);
										command({ action: "dismissNotice" });
									}}
								>
									{t("panel.preview.external")}
								</Button>
							}
						>
							{t("panel.preview.download", { name: state.notice.filename })}
						</Banner>
					) : state.notice.kind === "link" ? (
						<Banner
							live
							onDismiss={() => command({ action: "dismissNotice" })}
							actions={
								<Button
									size="sm"
									variant="secondary"
									icon={<Plus />}
									disabled={state.tabs.length >= PREVIEW_TAB_LIMIT}
									onClick={() => {
										if (state.notice?.kind !== "link") return;
										const { url } = state.notice;
										command({ action: "dismissNotice" });
										command({ action: "newTab", url });
									}}
								>
									{t("panel.preview.linkOpen")}
								</Button>
							}
						>
							<span className="break-all" data-preview-link={state.notice.url}>
								{t("panel.preview.link", { url: state.notice.url })}
							</span>
						</Banner>
					) : state.notice.kind === "check" ? (
						<PreviewCheckNotice
							problem={state.notice.problem}
							onDismiss={() => command({ action: "dismissNotice" })}
						/>
					) : state.notice.kind === "freed" ? (
						<Banner live variant="info" data-preview-freed onDismiss={() => command({ action: "dismissNotice" })}>
							{t("panel.preview.freed")}
						</Banner>
					) : (
						<Banner
							live
							variant="warning"
							onDismiss={() => command({ action: "dismissNotice" })}
							actions={
								<Button size="sm" variant="secondary" onClick={() => command({ action: "reload" })}>
									{t("panel.preview.reload")}
								</Button>
							}
						>
							{t(state.notice.kind === "slow" ? "panel.preview.slow" : "panel.preview.unresponsive")}
						</Banner>
					)}
				</div>
			)}
			<div ref={surface} className="relative min-h-0 flex-1" data-preview-surface>
				{device ? (
					<PreviewDeviceScreen active={visible} device={device} onClose={() => setDevice(null)} />
				) : remoteBlocked ? (
					<EmptyState icon={<Globe />} size="sm" title={t("panel.preview.remote")} />
				) : state.crashed ? (
					<div role="alert" className="p-4">
						<EmptyState
							icon={<Globe />}
							size="sm"
							title={t("panel.preview.crashed")}
							actions={
								<Button size="sm" variant="secondary" onClick={() => command({ action: "reload" })}>
									{t("panel.preview.restore")}
								</Button>
							}
						/>
					</div>
				) : state.error ? (
					<div role="alert" className="p-4">
						<EmptyState
							icon={<Globe />}
							size="sm"
							title={
								state.retrying && /CONNECTION_REFUSED/.test(state.error) && addressHost(state.url)
									? t("panel.preview.notRunning", { host: addressHost(state.url) })
									: t("panel.preview.failed")
							}
							description={
								state.retrying
									? t(
											/CONNECTION_REFUSED/.test(state.error)
												? "panel.preview.waitingForServer"
												: "panel.preview.waiting",
										)
									: undefined
							}
							actions={
								<Button size="sm" variant="secondary" onClick={() => command({ action: "reload" })}>
									{t("common.retry")}
								</Button>
							}
						/>
						<ErrorDetail className="break-words" error={state.error} />
					</div>
				) : !state.url ? (
					<PreviewStart
						home={home}
						onEnterUrl={() => urlInput.current?.focus()}
						onOpen={openUrl}
						onDevice={setDevice}
						remote={remote}
						tabId={tabId}
						worktree={worktree}
					/>
				) : web ? (
					<PreviewStreamView active={visible} tab={state.activeTab} />
				) : null}
			</div>
			{tabId && (
				<AllVisualsDialog
					open={allVisualsOpen}
					onClose={() => setAllVisualsOpen(false)}
					onOpen={visualId => command({ action: "openVisual", tabId, visualId })}
				/>
			)}
			<PreviewAuthDialog
				auth={state.auth}
				onAnswer={(id, answer) => command({ action: "authAnswer", id, ...(answer ?? {}) })}
			/>
			{profilesOpen && (
				<Suspense fallback={null}>
					<PreviewProfilesDialog
						onClose={() => setProfilesOpen(false)}
						onOpenTab={profile => {
							setProfilesOpen(false);
							newTab(profile ?? undefined);
						}}
						open
					/>
				</Suspense>
			)}
		</div>
	);
}
