import {
	Blocks,
	BotMessageSquare,
	Brain,
	CalendarClock,
	Fingerprint,
	FolderOpen,
	HardDriveDownload,
	Keyboard,
	KeyRound,
	type LucideIcon,
	MonitorSmartphone,
	Palette,
	RefreshCw,
	ShieldCheck,
	SlidersHorizontal,
	Sparkles,
	Workflow,
	Wrench,
} from "lucide-react";
import { lazy, Suspense, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { SettingEntry, SidecarStatus } from "../../../shared/rpc-types";
import { useShellMode } from "../../hooks/use-shell-mode";
import { useBotsAvailable } from "../../lib/bots-source";
import { cx } from "../../lib/format";
import { useLang, useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { PLATFORM } from "../../lib/keymap";
import { LOCAL_DEVICE, showSettingsOf } from "../../lib/settings-device";
import { chromePlatform } from "../../lib/window-chrome";
import { type FocusedHost, useFocusedHost } from "../../stores/remote";
import { useSessionStore } from "../../stores/session";
import { useUiStore } from "../../stores/ui";
import {
	Banner,
	Button,
	EmptyState,
	ListRow,
	MasterDetailBack,
	PanelErrorBoundary,
	SearchField,
	useMasterDetail,
} from "../common";
import { HostScoped, ThisDeviceTag } from "../remote/HostScope";
import { AgentSection } from "./AgentSection";
import { AgentWorktreesRows } from "./AgentWorktreesRow";
import { AppearanceSection } from "./AppearanceSection";
import { BotsSection } from "./BotsSection";
import { ExtensionsSection } from "./ExtensionsSection";
import { GeneralSection } from "./GeneralSection";
import { KeyboardSection } from "./KeyboardSection";
import { LaunchProfileSection } from "./LaunchSettings";
import { MachineSetupSection } from "./MachineSetupSection";
import { MacPermissionRows } from "./MacPermissionRows";
import { MobileWebSection } from "./MobileWebSection";
import { MemorySection } from "./memory/MemorySection";
import { OtherExtensionIds } from "./OtherExtensionIds";
import { AdvancedSchemaSettings, OwnedSchemaSettings, ownedSchemaGroups } from "./OwnedSchemaSettings";
import { RemoteSection } from "./RemoteSection";
import { SchedulesSection } from "./SchedulesSection";
import { SchemaSection } from "./SchemaField";
import { SecuritySection } from "./SecuritySection";
import { SettingsDeviceSwitch } from "./SettingsDeviceSwitch";
import { SettingsRow, SettingsScopeProvider, SettingsSection } from "./SettingsLayout";
import { SshSection } from "./SshSection";
import { schemaSettingText } from "./schema-i18n";
import {
	CUSTOM_SCHEMA_EDITORS,
	EXTENSIONS_TABS,
	type ExtensionsTab,
	GUI_SEARCH_ITEMS,
	PLUGINS_TABS,
	type PluginsTab,
	resolveSettingsTarget,
	SECTION_SCOPE,
	SETTINGS_NAV,
	SETTINGS_SECTION_IDS,
	type SettingsSectionId,
} from "./settings-catalog";
import { SettingsDataProvider, useSettingsDataLoader } from "./settings-data";
import { SettingsNavigationProvider } from "./settings-navigation";
import { searchSettings } from "./settings-search";
import { SettingsErrorBanner, useAsyncRead } from "./shared";
import { UpdatesAdvancedFooter, UpdatesSection } from "./UpdatesSection";
import { WorkspaceSection } from "./WorkspaceSection";
import { WorktreeBranchPrefixRow } from "./WorktreeBranchPrefixRow";

const LazyAccountsSection = lazy(() =>
	import("./accounts/AccountsSection").then(m => ({ default: m.AccountsSection })),
);
const LazyEphemeralVmsSection = lazy(() =>
	import("./EphemeralVmsSection").then(m => ({ default: m.EphemeralVmsSection })),
);
const LazyOrchestrationSection = lazy(() =>
	import("./orchestration/OrchestrationSection").then(m => ({ default: m.OrchestrationSection })),
);

const SECTION_ICONS: Record<SettingsSectionId, LucideIcon> = {
	general: SlidersHorizontal,
	appearance: Palette,
	keyboard: Keyboard,
	accounts: KeyRound,
	orchestration: Workflow,
	permissions: ShieldCheck,
	devicePermissions: Fingerprint,
	agent: Sparkles,
	tools: Blocks,
	workspace: FolderOpen,
	memory: Brain,
	schedules: CalendarClock,
	bots: BotMessageSquare,
	connections: MonitorSmartphone,
	updates: HardDriveDownload,
	advanced: Wrench,
};

const AGENT_SECTIONS = new Set<SettingsSectionId>(["agent", "permissions", "tools", "advanced"]);
const LIST_SECTIONS: Partial<Record<SettingsSectionId, string>> = { keyboard: "settings.search.shortcuts" };

export function SettingsConnectionBanner(p: {
	status: SidecarStatus;
	error: string | null;
	busy: boolean;
	onRetry: () => void;
}) {
	const t = useT();
	const waiting = p.status === "starting" || p.status === "restarting";
	return (
		<Banner
			actions={
				waiting ? undefined : (
					<Button disabled={p.busy} icon={<RefreshCw />} onClick={p.onRetry} size="sm" variant="secondary">
						{t("common.retry")}
					</Button>
				)
			}
			live
			title={t(waiting ? "settings.connection.connecting" : "settings.connection.unavailable")}
			variant={waiting ? "info" : "warning"}
		>
			<span data-settings-connection-notice="true">
				{p.error ?? t(waiting ? "settings.connection.waiting" : "settings.connection.retryHint")}
			</span>
		</Banner>
	);
}

export function SettingsDeviceBanner({ host }: { host: FocusedHost }) {
	const t = useT();
	return (
		<div data-settings-device-banner={host.deviceId}>
			<Banner className="mb-3" compact>
				{t("settings.device.banner", { name: host.name ?? t("remote.tab.unknownDevice") })}
			</Banner>
		</div>
	);
}

export function SettingsPage() {
	const t = useT();
	const { lang } = useLang();
	const data = useSettingsDataLoader();
	const settingsTab = useUiStore(state => state.settingsTab);
	const sidecarStatus = useSessionStore(state => state.status);
	// A slow start's stderr tail is no failure: the connection row reads it as still starting.
	const sidecarError = useSessionStore(state => (state.sidecarSlow ? null : state.sidecarError));
	const target = resolveSettingsTarget(settingsTab);
	const focusedHost = useFocusedHost();
	const viewerPlatform = chromePlatform();
	const webHostPlatform = useAsyncRead(
		() =>
			viewerPlatform === "web" ? window.omp.system.info().then(info => info.platform) : Promise.resolve(undefined),
		[viewerPlatform],
	);
	const localPlatform = viewerPlatform === "web" ? webHostPlatform : viewerPlatform;
	const showDevicePermissions = (focusedHost ? focusedHost.platform : localPlatform) === "darwin";
	const section = target.section === "devicePermissions" && !showDevicePermissions ? "general" : target.section;
	const sub = section === target.section ? target.sub : undefined;
	const botsAvailable = useBotsAvailable();
	// An unreachable host's sections show its offline notice instead of the connection banners.
	const hostOffline = focusedHost !== undefined && !focusedHost.online;
	const agentSection = AGENT_SECTIONS.has(section) && !hostOffline;
	const [query, setQuery] = useState("");
	const [focusRowId, setFocusRowId] = useState<string | null>(null);
	const stacked = useShellMode() === "phone";
	// A phone shows the section list or one section (use-master-detail); the other shells show both.
	const [detailOpen, setDetailOpen] = useState(settingsTab !== "general");
	const seenTab = useRef(settingsTab);
	useEffect(() => {
		if (seenTab.current === settingsTab) return;
		seenTab.current = settingsTab;
		setDetailOpen(true);
	}, [settingsTab]);
	const contentRef = useRef<HTMLDivElement>(null);
	const searchRef = useRef<HTMLInputElement>(null);

	const navigate = useCallback((target: string, rowId?: string) => {
		useUiStore.getState().setSettingsSection(target);
		setQuery("");
		setFocusRowId(rowId ?? null);
		setDetailOpen(true);
	}, []);

	// The search waits for ⌘F (Ctrl+F) rather than grabbing focus on open: an
	// autofocused field greeted every visit, mouse ones included, with a lit
	// focus ring. `code`, not `key`: a Korean layout reports ⌘ㄹ.
	useEffect(() => {
		const onKey = (event: KeyboardEvent) => {
			if (event.code !== "KeyF" || event.altKey || event.shiftKey || event.isComposing) return;
			const mod = PLATFORM === "mac" ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
			if (!mod || document.querySelector('[role="dialog"]')) return;
			event.preventDefault();
			searchRef.current?.focus();
			searchRef.current?.select();
		};
		window.addEventListener("keydown", onKey);
		return () => window.removeEventListener("keydown", onKey);
	}, []);

	// Each section starts at its top (a phone mounts the page anew each time a section opens).
	// biome-ignore lint/correctness/useExhaustiveDependencies: a section change resets the scroll container.
	useLayoutEffect(() => {
		if (contentRef.current) contentRef.current.scrollTop = 0;
	}, [section, stacked, detailOpen]);

	// A narrow tablet's section bar is one row that scrolls sideways: keep the open section's chip in view.
	// biome-ignore lint/correctness/useExhaustiveDependencies: a section change moves the current chip.
	useEffect(() => {
		document
			.querySelector<HTMLElement>('.settings-nav [data-settings-section][aria-current="true"]')
			?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
	}, [section]);

	// Deep links and search results scroll to their row once it has rendered (schema rows arrive after load).
	// A `sub` that starts with `setting-` names a row id outright (`models:setting-providers.webSearch`).
	// biome-ignore lint/correctness/useExhaustiveDependencies: loadState re-runs the lookup when schema rows mount.
	useEffect(() => {
		const id =
			focusRowId ??
			(sub
				? sub.startsWith("setting-")
					? sub
					: (GUI_SEARCH_ITEMS.find(item => item.section === section && item.sub === sub)?.rowId ??
						Object.values(CUSTOM_SCHEMA_EDITORS).find(editor => editor.section === section && editor.sub === sub)
							?.rowId ??
						(section === "tools" ? "settings-tools-extensions" : `settings-${section}-${sub}`))
				: null);
		if (!id || query) return;
		const content = contentRef.current;
		if (!content) return;
		// Lazy sections and account-dependent rows can mount after both the frame and the schema read.
		let observer: MutationObserver | undefined;
		let layout: ResizeObserver | undefined;
		const reveal = () => {
			const target = document.getElementById(id);
			if (!target || !content.contains(target)) {
				if (!observer && typeof MutationObserver !== "undefined") {
					observer = new MutationObserver(reveal);
					observer.observe(content, { childList: true, subtree: true });
				}
				return;
			}
			observer?.disconnect();
			// A row folded under Advanced: open its disclosure first, or the scroll lands on nothing.
			for (let node = target.parentElement; node; node = node.parentElement)
				if (node.tagName === "DETAILS") node.setAttribute("open", "");
			// scrollIntoView also scrolls the overflow-hidden app root, lifting every pane off the bottom.
			const position = () => {
				const box = target.getBoundingClientRect();
				const top = content.scrollTop + box.top - content.getBoundingClientRect().top;
				const offset = focusRowId
					? (content.clientHeight - box.height) / 2
					: Number.parseFloat(getComputedStyle(target).scrollMarginTop) || 0;
				content.scrollTop = top - offset;
				return content.scrollTop;
			};
			let placedAt = position();
			// Model roles can fill in above Compare after Advanced opens. Follow that layout
			// while the highlight is visible, unless the person has scrolled away.
			const column = target.closest(".settings-column");
			if (column && typeof ResizeObserver !== "undefined") {
				layout = new ResizeObserver(() => {
					if (content.scrollTop !== placedAt || !content.contains(target)) layout?.disconnect();
					else placedAt = position();
				});
				layout.observe(column);
			}
			if (focusRowId) {
				// The focus lands a frame later; if the user already started typing
				// somewhere (a new search), taking focus would send their keystrokes
				// into this row's field instead.
				const active = document.activeElement;
				const typingElsewhere =
					active instanceof HTMLElement &&
					!target.contains(active) &&
					active.matches("input, textarea, select, [contenteditable='true']");
				if (!typingElsewhere) {
					target
						.querySelector<HTMLElement>("button:not([disabled]), input, select, textarea, [tabindex='0']")
						?.focus({ preventScroll: true });
				}
				setFocusRowId(null);
			}
			// Compositor-only highlight fade (global.css `[data-settings-target-highlight]`) for both search jumps and deep links.
			delete target.dataset.settingsTargetHighlight;
			void target.offsetWidth;
			target.dataset.settingsTargetHighlight = "";
			const clearHighlight = () => {
				layout?.disconnect();
				delete target.dataset.settingsTargetHighlight;
			};
			target.addEventListener("animationend", clearHighlight, { once: true });
		};
		const frame = requestAnimationFrame(reveal);
		return () => {
			cancelAnimationFrame(frame);
			layout?.disconnect();
			observer?.disconnect();
		};
	}, [focusRowId, section, sub, query, data.loadState, detailOpen]);

	// Other settings holds only the stock settings no other section owns: an omp that has none leaves an empty page,
	// so neither the list nor the search offers it (the page itself stays reachable while it is the open one).
	const advancedHidden =
		data.schema != null &&
		section !== "advanced" &&
		ownedSchemaGroups(data.schema, { section: "advanced" }).size === 0;
	const listPlaceholder = LIST_SECTIONS[section];
	const listSection = listPlaceholder !== undefined;
	// A page search shows its own results; on a phone the section list is where it is typed, so the shortcut list
	// filters in place only inside its own section.
	const filterInPlace = listSection && (!stacked || detailOpen);
	const results = useMemo(() => {
		if (!query.trim() || filterInPlace) return null;
		const tabs = data.schema?.tabs ?? [];
		return searchSettings({
			query,
			t,
			entries: data.sidecarReady ? (data.schema?.entries ?? []) : [],
			values: data.values,
			schemaTabLabel: tabId => {
				const key = `settings.tabs.${tabId}`;
				const translated = t(key);
				return translated === key ? (tabs.find(tab => tab.id === tabId)?.label ?? tabId) : translated;
			},
			schemaLabel: (entry: SettingEntry) => schemaSettingText(lang, entry.path)?.label ?? entry.label ?? entry.path,
			hiddenSections: SETTINGS_SECTION_IDS.filter(
				id => (id === "advanced" && advancedHidden) || (id === "devicePermissions" && !showDevicePermissions),
			),
		});
	}, [
		query,
		filterInPlace,
		data.schema,
		data.sidecarReady,
		data.values,
		lang,
		t,
		advancedHidden,
		showDevicePermissions,
	]);

	const sectionTitle = t(`settings.section.${section}`);
	const toolsTab: ExtensionsTab | PluginsTab =
		[...EXTENSIONS_TABS, ...PLUGINS_TABS].find(id => id === sub) ?? "skills";

	const open = detailOpen && results === null;
	const { showList, showDetail } = useMasterDetail(open, () => setDetailOpen(false));
	// Both sections use remote:accounts, which a paired web page cannot invoke, even for reads.
	const localAccountsOnly =
		showDetail &&
		results === null &&
		viewerPlatform === "web" &&
		(section === "accounts" || section === "orchestration");
	const host = localAccountsOnly ? undefined : focusedHost;
	const renderSection = () => {
		if (localAccountsOnly && focusedHost)
			return (
				<SettingsRow
					compactControl
					label={t("settings.device.switchLabel")}
					control={
						<Button
							data-settings-device={LOCAL_DEVICE}
							onClick={() => void showSettingsOf(undefined)}
							variant="secondary"
						>
							{t("hostScope.thisDevice")}
						</Button>
					}
				/>
			);
		const hostProps = { key: host?.deviceId ?? "local", device: host?.deviceId, deviceName: host?.name, sub };
		switch (section) {
			case "general":
				return <GeneralSection />;
			case "appearance":
				return <AppearanceSection />;
			case "keyboard":
				return <KeyboardSection query={query} />;
			case "accounts":
				return (
					<Suspense fallback={null}>
						<LazyAccountsSection {...hostProps} />
					</Suspense>
				);
			case "orchestration":
				return (
					<Suspense fallback={null}>
						<LazyOrchestrationSection {...hostProps} />
					</Suspense>
				);
			case "devicePermissions":
				return <MacPermissionRows key={host?.deviceId ?? "local"} device={host?.deviceId} />;
			case "permissions":
				return (
					<>
						<SchemaSection
							paths={["tools.approvalMode", "tools.approval", "secrets.enabled"]}
							title={t("settings.permissions.approval")}
						/>
						<SecuritySection />
						<AdvancedSchemaSettings section="permissions" />
					</>
				);
			case "agent":
				return <AgentSection />;
			case "tools":
				// Skills, MCP and plugins first; the stock tool knobs fold under Advanced.
				return (
					<>
						<SettingsSection id="settings-tools-extensions" title={t("settings.section.extensions")}>
							<ExtensionsSection onTabChange={tab => navigate(`tools:${tab}`)} query={query} tab={toolsTab} />
							<OtherExtensionIds />
						</SettingsSection>
						<AdvancedSchemaSettings
							id="settings-tools-tools"
							section="tools"
							title={t("settings.features.tools")}
						/>
					</>
				);
			case "workspace":
				return (
					<>
						<WorkspaceSection />
						<SettingsSection id="settings-workspace-worktrees" scope="app" title={t("settings.worktrees")}>
							<WorktreeBranchPrefixRow />
							<AgentWorktreesRows />
						</SettingsSection>
						<Suspense fallback={null}>
							<LazyEphemeralVmsSection />
						</Suspense>
						<AdvancedSchemaSettings section="workspace">
							<LaunchProfileSection />
						</AdvancedSchemaSettings>
					</>
				);
			case "memory":
				return <MemorySection sub={sub} />;
			case "schedules":
				return <SchedulesSection />;
			case "bots":
				return <BotsSection />;
			case "connections":
				return (
					<>
						<SettingsSection
							scope="app"
							id="settings-connections-remote"
							title={t("settings.connections.sharing")}
						>
							<RemoteSection />
						</SettingsSection>
						<HostScoped>
							<SettingsSection scope="host" id="settings-connections-ssh" title={t("settings.section.ssh")}>
								<SshSection />
							</SettingsSection>
						</HostScoped>
						<SettingsSection
							scope="app"
							id="settings-connections-mobile-web"
							title={t("settings.connections.mobileWeb")}
						>
							<MobileWebSection />
						</SettingsSection>
					</>
				);
			case "updates":
				return (
					<div className="space-y-6">
						<UpdatesSection />
						<MachineSetupSection />
						<UpdatesAdvancedFooter />
						<HostScoped>
							<AdvancedSchemaSettings scope="host" section="updates" />
						</HostScoped>
					</div>
				);
			case "advanced":
				return <OwnedSchemaSettings section="advanced" />;
		}
	};

	const searchField = (
		<SearchField
			label={t("settings.searchPlaceholder")}
			onKeyDown={event => {
				// The results sit past the section list: Enter opens the first one, ↓ goes to the list.
				if (isImeKeyEvent(event) || !results?.length) return;
				if (event.key === "Enter") {
					event.preventDefault();
					navigate(results[0].target, results[0].rowId);
				} else if (event.key === "ArrowDown") {
					event.preventDefault();
					document.querySelector<HTMLElement>("[data-settings-search-results] [data-search-key] button")?.focus();
				}
			}}
			onValueChange={setQuery}
			placeholder={listPlaceholder ? t(listPlaceholder) : t("settings.searchPlaceholder")}
			ref={searchRef}
			shortcut="⌘F"
			spellCheck={false}
			value={query}
		/>
	);
	const resultsList =
		results &&
		(results.length === 0 ? (
			<EmptyState size="sm" title={t("settings.noMatches")} />
		) : (
			<div className="flex flex-col gap-px" data-settings-search-results="true">
				{results.map(result => (
					<ListRow
						secondary={result.path ? `${result.location} · ${result.path}` : result.location}
						key={result.key}
						onClick={() => navigate(result.target, result.rowId)}
						rowProps={{ "data-search-key": result.key, "data-search-path": result.path }}
						title={result.title}
					/>
				))}
			</div>
		));

	return (
		<SettingsDataProvider value={data}>
			<SettingsNavigationProvider value={navigate}>
				<div className="settings-root flex h-full min-h-0 w-full flex-col">
					{!localAccountsOnly && <SettingsDeviceSwitch />}
					<div
						className="settings-page flex min-h-0 w-full flex-1 bg-(--sc-surface-canvas) text-(--sc-text)"
						data-settings-page="true"
						data-stacked={stacked ? "" : undefined}
					>
						{showList && (
							<nav
								aria-labelledby="settings-page-title"
								className="settings-nav flex shrink-0 flex-col gap-1.5 overflow-y-auto border-r border-(--sc-line) px-2 pt-3 pb-4"
							>
								<h1
									className="px-2 text-sc-lg font-semibold tracking-(--sc-tracking-tight) text-(--sc-text)"
									id="settings-page-title"
								>
									{t("settings.title")}
								</h1>
								<div data-settings-nav-search>{searchField}</div>
								{/* A phone types its search here, so its results replace the section list. */}
								{stacked && resultsList ? (
									<div data-settings-nav-results="true">
										<p className="px-2 pb-1 text-sc-md text-(--sc-text-muted)">
											{t("settings.search.count", { count: results?.length ?? 0 })}
										</p>
										{resultsList}
									</div>
								) : (
									SETTINGS_NAV.map(group => (
										<div key={group.id} role="group" aria-labelledby={`settings-nav-${group.id}`}>
											<div
												className="px-2 pt-2 pb-0.5 text-sc-xs font-medium text-(--sc-text-subtle)"
												data-settings-nav-heading
												id={`settings-nav-${group.id}`}
											>
												{t(`settings.navHeading.${group.id}`)}
											</div>
											{group.items
												.filter(
													id =>
														(id !== "advanced" || !advancedHidden) &&
														(id !== "bots" || botsAvailable) &&
														(id !== "devicePermissions" || showDevicePermissions),
												)
												.map(id => {
													const Icon = SECTION_ICONS[id];
													return (
														<ListRow
															buttonProps={{ "data-settings-section": id }}
															key={id}
															leading={<Icon aria-hidden />}
															meta={SECTION_SCOPE[id] === "app" ? <ThisDeviceTag compact /> : undefined}
															onClick={() => navigate(id)}
															// Search results replace the section: no row claims the page meanwhile.
															// A phone's list has no current section: the pushed page is it.
															selected={results === null && !stacked && id === section}
															size="sm"
															title={t(`settings.section.${id}`)}
															rowProps={{
																"data-settings-nav": id,
																"data-settings-scope": SECTION_SCOPE[id],
															}}
														/>
													);
												})}
										</div>
									))
								)}
							</nav>
						)}
						{showDetail && stacked && (
							<MasterDetailBack
								label={t("settings.title")}
								onBack={() => setDetailOpen(false)}
								title={results ? undefined : sectionTitle}
							/>
						)}
						{showDetail && (
							<div className="settings-content min-h-0 min-w-0 flex-1 overflow-y-auto" ref={contentRef}>
								<section aria-labelledby="settings-section-title" className="settings-column">
									{host && <SettingsDeviceBanner host={host} />}
									<header
										className={cx(
											"mb-3 flex min-h-11 items-center gap-2 border-b border-(--sc-line)",
											stacked && !host && !results && "sr-only",
										)}
									>
										<h2
											className={`text-sc-lg font-semibold tracking-(--sc-tracking-tight) text-(--sc-text)${stacked && !results ? " sr-only" : ""}`}
											id="settings-section-title"
										>
											{results ? t("settings.search.title") : sectionTitle}
										</h2>

										{results && (
											<p className="mt-0.5 text-sc-md break-keep text-(--sc-text-muted)">
												{t("settings.search.count", { count: results.length })}
											</p>
										)}
										{/* Whose settings these are only matters while the focused tab runs on a paired host. */}
										{!results && host && (
											<p
												className="mt-1 text-sc-md text-(--sc-text-muted)"
												data-settings-section-scope={SECTION_SCOPE[section]}
											>
												{SECTION_SCOPE[section] === "app" ? (
													<>
														<ThisDeviceTag />
														{/* Once for the section, not under each row a host's tabs ignore (reply language, profile). */}
														{section === "general" && (
															<span className="ml-2 break-keep" data-settings-host-note="true">
																{t("settings.gui.replyLanguageHost", {
																	name: host.name ?? t("remote.tab.unknownDevice"),
																})}
															</span>
														)}
													</>
												) : (
													<>
														{t(
															`settings.navGroup.${SECTION_SCOPE[section] === "host" ? "agent" : "system"}`,
														)}
														{SECTION_SCOPE[section] === "host" && host.name ? `: ${host.name}` : ""}
													</>
												)}
											</p>
										)}
									</header>
									{/* A phone's section list is behind the back button: the shortcut filter needs its field here. */}
									{stacked && listSection && <div className="mb-3">{searchField}</div>}
									{agentSection && !data.sidecarReady && (
										<SettingsConnectionBanner
											busy={data.sidecarBusy}
											error={sidecarError}
											onRetry={data.retry}
											status={sidecarStatus}
										/>
									)}
									{agentSection && data.sidecarReady && data.loadState === "error" && (
										<SettingsErrorBanner
											error={data.loadError ?? t("settings.schemaUnavailable")}
											live
											onRetry={data.retry}
											retryIcon={<RefreshCw />}
											retryVariant="secondary"
											title={t("settings.schemaLoadFailed")}
										/>
									)}
									{resultsList ? (
										resultsList
									) : (
										<div className="settings-sections">
											{listSection && query.trim() !== "" && (
												<div className="mb-4">
													<Button
														onClick={() => useUiStore.getState().setSettingsSection("general")}
														size="sm"
														variant="ghost"
													>
														{t("settings.search.everywhere", { query: query.trim() })}
													</Button>
												</div>
											)}
											<SettingsScopeProvider value={SECTION_SCOPE[section]}>
												{/* A section that fails on bad data shows its own error here, never takes the page down. */}
												<PanelErrorBoundary key={section}>
													{SECTION_SCOPE[section] === "host" && !localAccountsOnly ? (
														<HostScoped>{renderSection()}</HostScoped>
													) : (
														renderSection()
													)}
												</PanelErrorBoundary>
											</SettingsScopeProvider>
										</div>
									)}
								</section>
							</div>
						)}
					</div>
				</div>
			</SettingsNavigationProvider>
		</SettingsDataProvider>
	);
}
