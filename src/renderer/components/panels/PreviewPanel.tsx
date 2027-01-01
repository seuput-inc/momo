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
	type LucideIcon,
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
import { lazy, type ReactNode, Suspense, useCallback, useEffect, useReducer, useRef, useState } from "react";
import {
	clampPreviewZoom,
	EMPTY_PREVIEW,
	PREVIEW_BROWSER_DOWNLOAD,
	PREVIEW_BROWSER_MISSING,
	PREVIEW_PROBLEM_LIMIT,
	PREVIEW_TAB_LIMIT,
	PREVIEW_VIEWPORTS,
	PREVIEW_ZOOM_MAX,
	PREVIEW_ZOOM_MIN,
	type PreviewColorScheme,
	type PreviewDevice,
	type PreviewFindResult,
	type PreviewNotice as PreviewNoticeState,
	type PreviewRequest,
	type PreviewState,
	type PreviewViewport,
	previewAddress,
	previewProblemCount,
	reducePreviewState,
} from "../../../shared/preview";
import { previewSearchUrl } from "../../../shared/preview-search";
import { useCompactShell } from "../../hooks/use-shell-mode";
import { hostTabCannotOpen, hostTabUrl } from "../../lib/host-ports";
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
	FindBar,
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
import { PreviewStart } from "./PreviewStart";
import { PreviewStreamView } from "./PreviewStreamView";
import { PreviewSuggestions, useAddressSuggestions } from "./PreviewSuggestions";
import { unwrapRpc, useLatest } from "./panel-hooks";
import { usePreviewLayout } from "./use-preview-layout";
import { usePreviewShown } from "./view-pane-shown";

const SCHEME_ICONS = { system: Monitor, light: Sun, dark: Moon } as const;
const VIEWPORT_ICONS = { fill: Maximize, phone: Smartphone, tablet: Tablet, laptop: Laptop } as const;
const AGENT_KEY = { reconnecting: "agent.reconnecting", attached: "agent.driving", waiting: "agent.waiting" } as const;
const RECONNECT_MS = { first: 1000, max: 30_000, giveUp: 10 * 60_000 } as const;
const PreviewProfilesDialog = lazy(() => import("./PreviewProfilesDialog"));

const addressHost = (url: string): string => {
	try {
		return new URL(url).host;
	} catch {
		return "";
	}
};

const releaseAgentRelay = (tabId: string) =>
	void sessionRuntime(tabId)
		?.command({ type: "browser_relay_stop" })
		.catch(() => {});

async function startAgentRelay(
	runtime: SessionRuntime,
	tabId: string,
	pageId: string,
	current: () => boolean,
	reconnect = false,
): Promise<void> {
	const relay = await unwrapRpc<Record<string, unknown>>(
		runtime.command({ type: "browser_relay_start" }),
		"browser_relay_start failed",
	);
	// The person may have switched pages or taken over while the backend started.
	// The old attempt must neither start the page nor stop a later grant.
	if (!current()) return;
	const target = { tabId, pageId, ...(reconnect ? { reconnect: true as const } : {}) };
	// If stop reaches the shell before start, it revokes this permit there too.
	const { agentPermit: permit } = await window.omp.preview.command({ action: "agentPrepare", ...target });
	if (!current()) return;
	if (typeof permit !== "number" || !Number.isSafeInteger(permit)) throw new Error("Missing Preview permit");
	const grant = { action: "agentStart", ...target, permit } as const;
	if (relay?.native === true) {
		await window.omp.preview.command({ ...grant, native: true });
		return;
	}
	if (!relay || typeof relay.url !== "string" || typeof relay.token !== "string")
		throw new Error("omp returned no browser relay endpoint");
	const url = "extensionUrl" in relay ? relay.extensionUrl : relay.url;
	if (typeof url !== "string") throw new Error("omp returned no preview extension endpoint");
	await window.omp.preview.command({ ...grant, url, token: relay.token });
}

function PreviewFind({ onClose }: { onClose: () => void }) {
	const t = useT();
	const tp = (k: string, p?: Record<string, string | number>) => t(`panel.preview.${k}`, p);
	const [query, setQuery] = useState("");
	const [result, setResult] = useState<PreviewFindResult | null>(null);
	const asked = useRef(0);
	const find = (step: -1 | 0 | 1, text: string) => {
		const ask = ++asked.current;
		if (!text) {
			setResult(null);
			return void window.omp.preview.page({ action: "findStop" }).catch(() => undefined);
		}
		window.omp.preview.page({ action: "find", query: text, step }).then(
			found => ask === asked.current && setResult(found),
			() => ask === asked.current && setResult(null),
		);
	};
	useEffect(() => () => void window.omp.preview.page({ action: "findStop" }).catch(() => undefined), []);
	return (
		<FindBar
			autoFocus
			canStep={Boolean(result?.total)}
			className="flex min-w-0 shrink-0 items-center gap-1 border-b border-(--sc-line) px-3 py-1.5"
			closeLabel={tp("findClose")}
			data-preview-find
			label={tp("findField")}
			nextLabel={tp("findNext")}
			onClose={onClose}
			onQuery={text => {
				setQuery(text);
				find(0, text);
			}}
			onStep={dir => find(dir, query)}
			previousLabel={tp("findPrevious")}
			query={query}
			status={
				!query
					? ""
					: result?.total
						? tp("findCount", { active: result.active, total: result.total })
						: tp("findNone")
			}
		/>
	);
}

function PreviewNoticeBanner({
	notice,
	tabCount,
	command,
}: {
	notice: PreviewNoticeState;
	tabCount: number;
	command: (request: PreviewRequest) => void;
}) {
	const t = useT();
	const tp = (k: string, p?: Record<string, string | number>) => t(`panel.preview.${k}`, p);
	const dismiss = () => command({ action: "dismissNotice" });
	if (notice.kind === "check") return <PreviewCheckNotice onDismiss={dismiss} problem={notice.problem} />;

	const banner = (
		body: ReactNode,
		actions?: ReactNode,
		variant?: "info" | "warning",
		attrs?: Record<string, true>,
	) => (
		<Banner actions={actions} live onDismiss={dismiss} variant={variant} {...attrs}>
			{body}
		</Banner>
	);
	const btn = (label: string, onClick: () => void, icon?: ReactNode, disabled?: boolean) => (
		<Button disabled={disabled} icon={icon} onClick={onClick} size="sm" variant="secondary">
			{label}
		</Button>
	);

	switch (notice.kind) {
		case "download":
			return banner(
				tp("download", { name: notice.filename }),
				btn(
					tp("external"),
					() => {
						openExternal(notice.url);
						dismiss();
					},
					<ExternalLink />,
				),
			);
		case "link":
			return banner(
				<span className="break-all" data-preview-link={notice.url}>
					{tp("link", { url: notice.url })}
				</span>,
				btn(
					tp("linkOpen"),
					() => {
						dismiss();
						command({ action: "newTab", url: notice.url });
					},
					<Plus />,
					tabCount >= PREVIEW_TAB_LIMIT,
				),
			);
		case "freed":
			return banner(tp("freed"), undefined, "info", { "data-preview-freed": true });
		default:
			return banner(
				tp(notice.kind === "slow" ? "slow" : "unresponsive"),
				btn(tp("reload"), () => command({ action: "reload" })),
				"warning",
			);
	}
}

function PreviewSurfaceMessage({
	state,
	onReload,
	canInstall,
}: {
	state: PreviewState;
	onReload: () => void;
	/** The Preview is this computer's own, so a browser installed here is the one it runs. */
	canInstall: boolean;
}) {
	const t = useT();
	if (state.error?.includes(PREVIEW_BROWSER_MISSING))
		return (
			<div className="p-4" data-preview-browser-missing role="alert">
				<EmptyState
					actions={
						<>
							{canInstall && (
								<Button onClick={() => openExternal(PREVIEW_BROWSER_DOWNLOAD)} size="sm" variant="primary">
									{t("panel.preview.browserMissing.get")}
								</Button>
							)}
							<Button onClick={onReload} size="sm" variant="secondary">
								{t("common.retry")}
							</Button>
						</>
					}
					description={t("panel.preview.browserMissing.body")}
					icon={<Globe />}
					size="sm"
					title={t("panel.preview.browserMissing.title")}
				/>
			</div>
		);
	const refused = Boolean(state.error && /CONNECTION_REFUSED/.test(state.error));
	const host = state.error ? addressHost(state.url) : "";
	const title = state.crashed
		? t("panel.preview.crashed")
		: state.retrying && refused && host
			? t("panel.preview.notRunning", { host })
			: t("panel.preview.failed");
	const description =
		!state.crashed && state.retrying
			? t(refused ? "panel.preview.waitingForServer" : "panel.preview.waiting")
			: undefined;
	return (
		<div className="p-4" role="alert">
			<EmptyState
				actions={
					<Button onClick={onReload} size="sm" variant="secondary">
						{t(state.crashed ? "panel.preview.restore" : "common.retry")}
					</Button>
				}
				description={description}
				icon={<Globe />}
				size="sm"
				title={title}
			/>
			{!state.crashed && state.error && <ErrorDetail className="break-words" error={state.error} />}
		</div>
	);
}

type MenuExtra = Partial<Omit<ContextMenuItem, "id" | "label" | "icon" | "onSelect">>;

export function PreviewPanel() {
	const t = useT();
	const tp = (k: string, p?: Record<string, string | number>) => t(`panel.preview.${k}`, p);
	useFirstVisitTour("preview");
	const tabId = useRuntimeTabId();
	const runtime = useSessionRuntime();
	const tab = useTabsStore(s => s.tabs.find(item => item.id === (tabId ?? s.activeTabId)));
	const remote = Boolean(tab?.device);
	const worktree = tab?.worktree?.path ?? null;
	const requested = useUiStore(s => s.previewUrl);
	const latest = useToolsStore(latestBashPreviewUrl);
	const visible = usePreviewShown();
	const [state, dispatch] = useReducer(reducePreviewState, EMPTY_PREVIEW);
	const [input, setInput] = useState(requested ?? latest ?? "");
	const [invalid, setInvalid] = useState(false);
	const surface = useRef<HTMLDivElement>(null);
	const web = chromePlatform() === "web";
	const urlInput = useRef<HTMLInputElement>(null);
	useEffect(ensurePreviewNavigation, []);
	const { home, search } = usePreviewNavigationStore();
	const addressOf = (text: string) => previewAddress(text, q => previewSearchUrl(q, search));
	const address = addressOf(input);
	/** A server on the paired host's own loopback, which opens here only through its stand-in. */
	const onHost = (url: string) => remote && hostTabCannotOpen(url);
	const [problemsOpen, setProblemsOpen] = useState(false);
	const problemsAnchor = useRef<HTMLButtonElement>(null);
	const [agentStarting, setAgentStarting] = useState(false);
	const [findOpen, setFindOpen] = useState(false);
	const [device, setDevice] = useState<PreviewDevice | null>(null);
	const [typing, setTyping] = useState(false);
	const [profilesOpen, setProfilesOpen] = useState(false);
	const [allVisualsOpen, setAllVisualsOpen] = useState(false);

	const command = useCallback((request: PreviewRequest) => {
		void window.omp.preview.command(request).catch(error => dispatch({ loading: false, error: String(error) }));
	}, []);
	const hostTab = remote ? (tab?.id ?? null) : null;
	const shownFor = useLatest(hostTab);
	const load = useCallback(
		(url: string) => {
			if (!hostTab || !hostTabCannotOpen(url)) return command({ action: "load", url });
			hostTabUrl(hostTab, url).then(
				here => {
					if (shownFor.current !== hostTab) return;
					setInput(here);
					command({ action: "load", url: here });
				},
				(error: unknown) => {
					if (shownFor.current === hostTab) toastError({ title: t("panel.preview.start.remoteFailed"), error });
				},
			);
		},
		[command, hostTab, shownFor, t],
	);
	const openUrl = (url: string) => {
		setDevice(null);
		setInput(url);
		setTyping(false);
		setInvalid(false);
		load(url);
	};
	const newTab = (profile?: string) =>
		command({ action: "newTab", ...(home && !onHost(home) ? { url: home } : {}), ...(profile ? { profile } : {}) });

	const suggestions = useAddressSuggestions(input, typing, openUrl);
	const agentTab = useLatest(state.agent?.tabId ?? null);
	const consent = useRef(0);
	const pending = useRef<SessionRuntime | null>(null);
	const cancelStart = useCallback(() => {
		consent.current++;
		if (pending.current) {
			void pending.current.command({ type: "browser_relay_stop" }).catch(() => {});
			pending.current = null;
			setAgentStarting(false);
		}
	}, []);
	useEffect(() => {
		if (!runtime || !tabId) return;
		const page = state.activeTab;
		return () => {
			// Starting from an empty Preview can publish its first page and grant together.
			if (page || !agentTab.current) cancelStart();
		};
	}, [tabId, state.activeTab, runtime, cancelStart, agentTab]);
	const takeOver = useCallback(() => {
		const owner = agentTab.current;
		void window.omp.preview.command({ action: "agentStop" }).catch(() => {});
		if (owner && !pending.current) releaseAgentRelay(owner);
		cancelStart();
	}, [agentTab, cancelStart]);

	const letAgentIn = async () => {
		if (!tabId || !runtime) return;
		const attempt = ++consent.current;
		pending.current = runtime;
		setAgentStarting(true);
		try {
			await startAgentRelay(runtime, tabId, state.activeTab, () => consent.current === attempt);
		} catch (error) {
			if (consent.current !== attempt) return;
			releaseAgentRelay(tabId);
			toastError({ title: tp("agent.failed"), error });
		} finally {
			if (consent.current === attempt) {
				pending.current = null;
				setAgentStarting(false);
			}
		}
	};

	const reconnecting = Boolean(tabId && state.agent?.reconnecting && state.agent.tabId === tabId);
	useEffect(() => {
		if (!reconnecting || !tabId || !runtime) return;
		let stopped = false;
		const grant = consent.current;
		let timer: ReturnType<typeof setTimeout> | undefined;
		const giveUpAt = Date.now() + RECONNECT_MS.giveUp;
		const current = () => !stopped && consent.current === grant;
		const attempt = (wait: number) => {
			timer = setTimeout(() => {
				if (!current()) return;
				startAgentRelay(runtime, tabId, state.activeTab, current, true).catch(() => {
					if (current()) Date.now() >= giveUpAt ? takeOver() : attempt(Math.min(wait * 2, RECONNECT_MS.max));
				});
			}, wait);
		};
		attempt(RECONNECT_MS.first);
		return () => {
			stopped = true;
			clearTimeout(timer);
		};
	}, [reconnecting, tabId, runtime, takeOver, state.activeTab]);

	useEffect(() => window.omp.preview.onState(dispatch), []);
	const previousTab = useRef(tabId);
	const initialUrlChosen = useRef(false);
	const lastRequested = useRef<string | null>(null);
	useEffect(() => {
		if (previousTab.current !== tabId) {
			previousTab.current = tabId;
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
		load(url);
	}, [requested, latest, tabId, command, load, agentTab]);

	const startUrl = useLatest(Boolean(requested ?? latest));
	useEffect(() => {
		if (tabId && !remote) command({ action: "restoreVisuals", tabId, show: !startUrl.current });
	}, [tabId, remote, command, startUrl]);

	const pendingVisuals = usePreviewVisualsStore(s => (tabId ? s.pending[tabId] : undefined));
	useEffect(() => {
		if (!tabId || remote || !pendingVisuals?.length) return;
		for (const visualId of usePreviewVisualsStore.getState().take(tabId))
			command({ action: "showVisual", tabId, visualId });
	}, [pendingVisuals, tabId, remote, command]);

	const feedback = usePreviewFeedback(state, tabId);
	const shownTab = useRef("");
	useEffect(() => {
		const switched = shownTab.current !== "" && shownTab.current !== state.activeTab;
		shownTab.current = state.activeTab;
		if (switched || state.url) {
			setInput(state.url);
			setInvalid(false);
		}
	}, [state.url, state.activeTab]);

	useEffect(() => {
		if (state.url && !state.loading) noteDevServerLoad(state.url, state.error);
	}, [state.url, state.loading, state.error]);

	const agentOwner = useRef<string | null>(null);
	useEffect(() => {
		const owner = state.agent?.tabId ?? null;
		if (agentOwner.current && !owner) releaseAgentRelay(agentOwner.current);
		agentOwner.current = owner;
	}, [state.agent?.tabId]);

	usePreviewLayout(surface, web, visible && !device && Boolean(state.url) && !state.error && !state.crashed, command);
	useEffect(
		() => () => {
			if (agentTab.current) releaseAgentRelay(agentTab.current);
			void window.omp.preview.command({ action: "dispose" }).catch(() => undefined);
		},
		[agentTab],
	);

	const agentHere = agentStarting || (state.agent !== null && state.agent.tabId === tabId);
	const agentWebOnly = state.session === "visual" && !agentHere;
	const agentProps = {
		label: tp(agentHere ? "agent.takeOver" : "agent.allow"),
		disabled: !agentHere && (!runtime || !tabId || agentWebOnly),
		disabledReason: agentWebOnly ? tp("agent.webOnly") : undefined,
	};
	const runAgent = () => (agentHere ? takeOver() : void letAgentIn());
	const externalProps = { label: tp("external"), disabled: !address || onHost(address) };
	const runExternal = () => address && openExternal(address);
	const compact = useCompactShell();
	const pageReady = Boolean(state.url) && !state.crashed;
	const zoomTo = (zoom: number) => command({ action: "zoom", zoom: clampPreviewZoom(zoom) });
	const percent = `${Math.round(state.zoom * 100)}%`;
	const savePdf = async () => {
		try {
			const saved = await window.omp.preview.savePdf();
			if (saved) toast({ variant: "success", title: tp("savedPdf"), message: saved });
		} catch (error) {
			toastError({ title: tp("savePdfFailed"), error });
		}
	};

	const mi = (
		id: string,
		key: string,
		icon: LucideIcon | undefined,
		onSelect: () => void,
		extra?: MenuExtra,
	): ContextMenuItem => ({ id, label: tp(key), icon, onSelect, ...extra });
	const cmd = (action: "hardReload" | "zoomIn" | "zoomOut") => () => command({ action });
	const dis = { disabled: !pageReady };
	const pageItems: ContextMenuItem[] = [
		...(compact
			? [
					{ id: "agent", icon: Bot, onSelect: runAgent, ...agentProps },
					{ id: "external", icon: ExternalLink, onSelect: () => void runExternal(), ...externalProps },
				]
			: []),
		mi("new-tab", "newTab", Plus, () => newTab(), {
			disabled: state.tabs.length >= PREVIEW_TAB_LIMIT,
			separatorBefore: true,
		}),
		mi("home", "home", House, () => home && openUrl(home), {
			disabled: !home,
			disabledReason: home ? undefined : tp("homeUnset"),
		}),
		mi("hard-reload", "hardReload", RefreshCcw, cmd("hardReload"), dis),
		mi("find", "find", Search, () => setFindOpen(true), dis),
		...(web
			? []
			: [
					mi("devtools", "devtools", SquareCode, () => command({ action: "devtools", open: !state.devtools }), {
						checked: state.devtools,
						disabled: !pageReady && !state.devtools,
					}),
					mi("profiles", "profiles.menu", UserRound, () => setProfilesOpen(true)),
				]),
		mi("all-visuals", "visual.all", GalleryVerticalEnd, () => setAllVisualsOpen(true), {
			disabled: remote || !tabId,
		}),
		mi("comment-element", "feedback.element", MousePointerClick, () => feedback.pick("element"), {
			...dis,
			separatorBefore: true,
		}),
		mi("comment-region", "feedback.region", SquareDashed, () => feedback.pick("region"), dis),
		mi("css-variables", "feedback.variables", SlidersHorizontal, feedback.openVariables, dis),
		mi("zoom-in", "zoomIn", ZoomIn, cmd("zoomIn"), {
			disabled: !pageReady || state.zoom >= PREVIEW_ZOOM_MAX,
			separatorBefore: true,
		}),
		mi("zoom-out", "zoomOut", ZoomOut, cmd("zoomOut"), { disabled: !pageReady || state.zoom <= PREVIEW_ZOOM_MIN }),
		{ id: "zoom-reset", label: tp("zoomReset", { percent }), disabled: state.zoom === 1, onSelect: () => zoomTo(1) },
		...(Object.keys(PREVIEW_VIEWPORTS) as PreviewViewport[]).map((vp, i) =>
			mi(
				`viewport-${vp}`,
				`viewport.${vp}`,
				VIEWPORT_ICONS[vp],
				() => command({ action: "viewport", viewport: vp }),
				{ checked: state.viewport === vp, separatorBefore: i === 0 },
			),
		),
		...(["system", "light", "dark"] as const).map((scheme: PreviewColorScheme, i) =>
			mi(
				`scheme-${scheme}`,
				`scheme.${scheme}`,
				SCHEME_ICONS[scheme],
				() => command({ action: "colorScheme", scheme }),
				{ checked: state.colorScheme === scheme, ...dis, separatorBefore: i === 0 },
			),
		),
		mi("save-pdf", "savePdf", FileDown, () => void savePdf(), {
			disabled: !pageReady || state.loading,
			separatorBefore: true,
		}),
	];

	const navButtons = [
		["back", tp("back"), <ArrowLeft key="l" />, !state.canGoBack, "back"],
		["forward", tp("forward"), <ArrowRight key="r" />, !state.canGoForward, "forward"],
		[
			"reload",
			tp(state.loading ? "stop" : "reload"),
			state.loading ? <Square key="s" /> : <RotateCw key="c" />,
			!state.url,
			state.loading ? "stop" : "reload",
		],
	] as const;

	const problemsText = () =>
		state.problems.map(p => `[${p.level}] ${p.message}${p.source ? ` (${p.source}:${p.line})` : ""}`).join("\n");
	const agentPhase = state.agent?.reconnecting ? "reconnecting" : state.agent?.attached ? "attached" : "waiting";

	return (
		<div className="flex h-full min-h-0 min-w-0 flex-col" data-preview-panel>
			<form
				className="flex min-h-(--sc-space-10) min-w-0 shrink-0 items-center gap-1 border-b border-(--sc-line) px-3 py-2"
				onSubmit={e => {
					e.preventDefault();
					setTyping(false);
					const url = addressOf(input);
					setInvalid(!url);
					if (url) {
						setDevice(null);
						load(url);
					}
				}}
			>
				{navButtons.map(([key, label, icon, disabled, action]) => (
					<IconButton
						disabled={disabled}
						icon={icon}
						key={key}
						label={label}
						onClick={() => command({ action })}
						size="sm"
					/>
				))}
				{state.profile && (
					<span
						className="flex max-w-28 min-w-0 shrink-0 items-center gap-1 rounded-(--sc-radius-sm) bg-(--sc-accent-soft) px-1.5 text-sc-xs text-(--sc-text)"
						data-preview-profile-badge={state.profile.id}
						title={tp("profiles.badge", { name: state.profile.name })}
					>
						<UserRound aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
						<span className="truncate">{state.profile.name}</span>
					</span>
				)}
				<input
					aria-invalid={invalid}
					aria-label={tp("url")}
					{...suggestions.fieldProps}
					autoCapitalize="none"
					className="h-(--sc-control-sm) min-w-0 flex-1 rounded-(--sc-radius-sm) border border-(--sc-line-strong) bg-(--sc-surface-input) px-2 text-sc-sm text-(--sc-text) focus-visible:outline-(length:--sc-focus-width) focus-visible:outline-(--sc-focus-ring)"
					inputMode="url"
					onBlur={() => setTyping(false)}
					onChange={e => {
						setInput(e.target.value);
						setInvalid(false);
						setTyping(true);
					}}
					onKeyDown={e => void suggestions.onKeyDown(e)}
					placeholder={tp("placeholder")}
					ref={urlInput}
					spellCheck={false}
					value={input}
				/>
				<div className="flex shrink-0 items-center">
					{state.zoom !== 1 && (
						<Button
							aria-label={tp("zoomReset", { percent })}
							className="tabular-nums"
							data-preview-zoom
							onClick={() => zoomTo(1)}
							size="sm"
							variant="ghost"
						>
							{percent}
						</Button>
					)}
					{state.problems.length > 0 && (
						<Button
							aria-expanded={problemsOpen}
							aria-haspopup="dialog"
							aria-label={tp("problems", { count: previewProblemCount(state.problems.length) })}
							className="tabular-nums"
							data-preview-problems
							icon={<AlertTriangle />}
							onClick={() => setProblemsOpen(o => !o)}
							ref={problemsAnchor}
							size="sm"
							variant="ghost"
						>
							{previewProblemCount(state.problems.length)}
						</Button>
					)}
					{!compact && (
						<IconButton {...agentProps} icon={<Bot />} onClick={runAgent} pressed={agentHere} size="sm" />
					)}
					<MenuButton align="end" icon={<MoreHorizontal />} items={pageItems} label={tp("more")} size="sm" />
					{!compact && (
						<IconButton {...externalProps} icon={<ExternalLink />} onClick={() => void runExternal()} size="sm" />
					)}
				</div>
			</form>
			<PreviewSuggestions onOpen={openUrl} suggestions={suggestions} />
			<Popover
				anchorRef={problemsAnchor}
				ariaLabel={tp("problemsTitle")}
				className="w-96 max-w-[calc(100vw-2rem)] p-3"
				onClose={() => setProblemsOpen(false)}
				open={problemsOpen && state.problems.length > 0}
				placement="bottom-end"
			>
				<div className="flex items-start gap-2 pb-2">
					<div className="min-w-0 flex-1">
						<div className="text-sc-md font-semibold text-(--sc-text)">{tp("problemsTitle")}</div>
						{state.problems.length >= PREVIEW_PROBLEM_LIMIT && (
							<p className="text-sc-xs text-(--sc-text-muted)">
								{tp("problemsCapped", { count: PREVIEW_PROBLEM_LIMIT })}
							</p>
						)}
					</div>
					<CopyButton label={tp("problemsCopy")} size="sm" text={problemsText} />
					<Button
						onClick={() => {
							command({ action: "clearProblems" });
							setProblemsOpen(false);
						}}
						size="sm"
						variant="secondary"
					>
						{t("common.clear")}
					</Button>
				</div>
				<ol className="max-h-[50vh] overflow-y-auto border-t border-(--sc-line)" data-preview-problem-list>
					{state.problems.map((p, i) => (
						<li
							className="flex gap-2 border-b border-(--sc-line) py-1.5 text-sc-xs"
							key={`${i}:${p.message.slice(0, 40)}`}
						>
							{p.level === "error" ? (
								<XCircle aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0 text-(--sc-danger)" />
							) : (
								<AlertTriangle aria-hidden className="mt-px size-(--sc-icon-sm) shrink-0 text-(--sc-warning)" />
							)}
							<span className="sr-only">{tp(p.level === "error" ? "problemError" : "problemWarning")}</span>
							<div className="min-w-0 flex-1">
								<div className="whitespace-pre-wrap break-words font-mono text-(--sc-text)">{p.message}</div>
								{p.source && (
									<div className="truncate text-(--sc-text-muted)" title={p.source}>
										{p.source}:{p.line}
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
						ariaLabel={tp("tabs")}
						className="min-w-0 flex-1"
						compact
						data-preview-tabs
						onChange={id => command({ action: "selectTab", id })}
						tabs={state.tabs.map(pt => {
							const title = pt.title || pt.url || tp("newTab");
							return {
								id: pt.id,
								label: title,
								leading: pt.loading ? (
									<Spinner size="sm" />
								) : pt.profile ? (
									<UserRound aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-accent)" />
								) : (
									<Globe aria-hidden className="size-(--sc-icon-sm) shrink-0" />
								),
								tooltip: pt.profile
									? `${tp("profiles.badge", { name: pt.profile })} · ${pt.url || title}`
									: pt.url || title,
								attrs: {
									"data-preview-tab": pt.id,
									...(pt.profile ? { "data-preview-tab-profile": pt.profile } : {}),
								},
								className: "max-w-48 min-w-24",
								onClose: () => command({ action: "closeTab", id: pt.id }),
								closeLabel: tp("closeTab", { title }),
							};
						})}
						variant="pills"
					/>
					<IconButton
						disabled={state.tabs.length >= PREVIEW_TAB_LIMIT}
						icon={<Plus />}
						label={tp("newTab")}
						onClick={() => newTab()}
						size="sm"
					/>
				</div>
			)}
			{state.agent && (
				<div
					className="flex min-w-0 shrink-0 items-center gap-2 border-b border-(--sc-line) bg-(--sc-accent-soft) px-3 py-1.5 text-sc-xs text-(--sc-text)"
					data-preview-agent={agentPhase}
					role="status"
				>
					<StatusDot
						decorative
						pulse={state.agent.attached}
						ring={!state.agent.attached}
						size="md"
						tone="working"
					/>
					<span className="min-w-0 flex-1 break-words">
						{tp(AGENT_KEY[agentPhase])}
						{state.agent.lastAction && (
							<span className="block truncate font-mono text-(--sc-text-muted)" data-preview-agent-action>
								{state.agent.lastAction}
							</span>
						)}
					</span>
					<Button onClick={takeOver} size="sm" variant="secondary">
						{tp("agent.takeOver")}
					</Button>
				</div>
			)}
			<PreviewFeedbackBar command={command} feedback={feedback} pageReady={pageReady} state={state} tabId={tabId} />
			{findOpen && pageReady && <PreviewFind onClose={() => setFindOpen(false)} />}
			<div
				className="min-h-(--sc-space-6) truncate px-3 py-1 text-sc-xs text-(--sc-text-muted)"
				data-preview-status
				role="status"
				title={state.hoverUrl || state.title}
			>
				{state.loading ? (
					<span className="flex items-center gap-1.5">
						<Spinner size="sm" />
						{tp("loading")}
					</span>
				) : state.hoverUrl ? (
					<span className="font-mono" data-preview-hover-url>
						{state.hoverUrl}
					</span>
				) : (
					state.title
				)}
			</div>
			{invalid && (
				<p className="px-3 text-sc-sm text-(--sc-danger)" role="alert">
					{tp("invalid")}
				</p>
			)}
			{state.notice && (
				<div className="shrink-0 px-3 pb-2">
					<PreviewNoticeBanner command={command} notice={state.notice} tabCount={state.tabs.length} />
				</div>
			)}
			<div className="relative min-h-0 flex-1" data-preview-surface ref={surface}>
				{device ? (
					<PreviewDeviceScreen active={visible} device={device} onClose={() => setDevice(null)} />
				) : state.crashed || state.error ? (
					<PreviewSurfaceMessage canInstall={!web} onReload={() => command({ action: "reload" })} state={state} />
				) : !state.url ? (
					<PreviewStart
						home={home}
						onDevice={setDevice}
						onEnterUrl={() => urlInput.current?.focus()}
						onOpen={openUrl}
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
					onClose={() => setAllVisualsOpen(false)}
					onOpen={visualId => command({ action: "openVisual", tabId, visualId })}
					open={allVisualsOpen}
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
						onOpenTab={p => {
							setProfilesOpen(false);
							newTab(p ?? undefined);
						}}
						open
					/>
				</Suspense>
			)}
		</div>
	);
}
