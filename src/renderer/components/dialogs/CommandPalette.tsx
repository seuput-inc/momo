/**
 * Cmd+K command palette: ranks the declarative command registry and executes
 * typed UI affordances with two-Enter confirmation for guarded commands.
 * On the home repo page it finds that page's documents, and `>` brings the commands (use-home-palette.ts).
 */

import {
	Bot,
	BotMessageSquare,
	ChartColumn,
	ChevronRight,
	CircleHelp,
	Cpu,
	Folder,
	History,
	Layers,
	type LucideIcon,
	MessageSquare,
	PanelRight,
	Plug,
	Puzzle,
	Route,
	Search,
	Settings,
	Terminal,
	TriangleAlert,
	Wrench,
	X,
} from "lucide-react";
import { type KeyboardEvent as ReactKeyboardEvent, Suspense, useEffect, useId, useMemo, useRef, useState } from "react";
import type { AvailableCommand } from "../../../shared/rpc-types";
import { commandsFor } from "../../../shared/terminal-commands";
import { useBotHomeName } from "../../hooks/use-bot-home-name";
import { hydrateSession, hydrateTabSession } from "../../hooks/use-rpc-events";
import { useBotsAvailable } from "../../lib/bots-source";
import { lazyChunk } from "../../lib/chunk-load";
import {
	buildCommandMenu,
	type CommandAffordance,
	type CommandCategory,
	type CommandMenuItem,
	commandArgPrefill,
	commandGuard,
	createCommandContext,
	groupByCategory,
	prefillComposer,
} from "../../lib/command-registry";
import { enterNeedsConfirm, matchCommand, normalizeQuery, rankCommands } from "../../lib/command-search";
import { cx } from "../../lib/format";
import { useCurrentLang, useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { type TabRpc, useTabRpc } from "../../lib/tab-rpc";
import { createsBotChat, useBotsStore, useIsBotTab } from "../../stores/bots";
import { useModelStore } from "../../stores/model";
import { useSessionStore } from "../../stores/session";
import { useRuntimeTabId } from "../../stores/session-runtime-context";
import { useSettingsStore } from "../../stores/settings";
import { useTabsStore } from "../../stores/tabs";
import { ensureTerminalCommands, useTerminalCommandsStore } from "../../stores/terminal-commands";
import { toast, toastError } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { botPaletteItems, botTemplatePaletteItems } from "../bots/bot-palette";
import { Button, EmptyState, Kbd, KeyHints, OptionGroup, OptionRow, SearchField, Spinner } from "../common";
import { useHomePalette } from "../home-repo/use-home-palette";
import { PickerModal, RetryNotice, requireRpc, useSidecarLoader } from "./picker-shell";

// Part of the home repo page: other pages' palettes never load them.
const homeParts = () => import("../home-repo/HomePaletteParts");
const PaletteFilters = lazyChunk(() => homeParts().then(m => ({ default: m.PaletteFilters })));
const PalettePreview = lazyChunk(() => homeParts().then(m => ({ default: m.PalettePreview })));

const RECENT_KEY = "omp.palette.recent";
const RECENT_LIMIT = 5;
const UNBLOCKED_NAMES = new Set(["new-tab", "new-chat-tab", "close", "quit"]);

const sidecarBlocked = (item: CommandMenuItem, ready: boolean) =>
	!ready &&
	!UNBLOCKED_NAMES.has(item.name) &&
	(item.affordance.kind === "action" || item.affordance.kind === "toggle" || item.affordance.kind === "prompt");

function loadRecent(): string[] {
	try {
		return JSON.parse(localStorage.getItem(RECENT_KEY) || "[]") as string[];
	} catch {
		return [];
	}
}

function saveRecent(names: string[]) {
	try {
		localStorage.setItem(RECENT_KEY, JSON.stringify(names.slice(0, RECENT_LIMIT)));
	} catch {
		// Best-effort.
	}
}

const CATEGORY_ICON: Record<CommandCategory, LucideIcon> = {
	session: MessageSquare,
	agents: Bot,
	bots: BotMessageSquare,
	insights: ChartColumn,
	model: Cpu,
	providers: Plug,
	context: Layers,
	modes: Route,
	tools: Wrench,
	panel: PanelRight,
	workspace: Folder,
	extensions: Puzzle,
	settings: Settings,
	help: CircleHelp,
	other: Terminal,
};

function HighlightedLabel({ label, query }: { label: string; query: string }) {
	const needle = normalizeQuery(query).toLowerCase();
	const start = needle ? label.toLowerCase().indexOf(needle) : -1;
	if (start < 0) return label;
	const end = start + needle.length;
	return (
		<>
			{label.slice(0, start)}
			<mark className="bg-transparent text-(--sc-accent)">{label.slice(start, end)}</mark>
			{label.slice(end)}
		</>
	);
}

async function runAffordance(
	affordance: CommandAffordance,
	close: () => void,
	t: (key: string) => string,
	rpc: TabRpc,
) {
	if (affordance.kind === "submenu" || affordance.kind === "unavailable") return;
	close();
	if (affordance.kind === "picker" || affordance.kind === "window") return affordance.open();
	try {
		if (affordance.kind === "action") await affordance.run();
		else if (affordance.kind === "toggle") await affordance.set(!affordance.get());
		else {
			const res = await rpc.prompt(affordance.text.trim());
			if (!res.success) throw new Error(res.error);
		}
	} catch (error) {
		toastError({ title: t("palette.failed"), error });
	}
}

export function CommandPalette() {
	const tabRpc = useTabRpc();
	const tabId = useRuntimeTabId();
	const t = useT();
	const lang = useCurrentLang();
	const open = useUiStore(s => s.commandPaletteOpen);
	const close = useUiStore(s => s.closeCommandPalette);
	const isStreaming = useSessionStore(s => s.isStreaming);
	const fastModeEnabled = useModelStore(s => s.fastModeEnabled);
	const autoCompaction = useSettingsStore(s => s.autoCompaction);
	const autoRetry = useSettingsStore(s => s.autoRetry);
	const prewalkArmed = useSessionStore(s => s.prewalkArmed);
	const sidecarReady = useSessionStore(s => s.status) === "ready";

	const [typed, setQuery] = useState("");
	const [activeIndex, setActiveIndex] = useState(0);
	const [explicitSelection, setExplicitSelection] = useState(false);
	const [armed, setArmed] = useState<string | null>(null);
	const [recent, setRecent] = useState<string[]>(loadRecent);
	const [submenu, setSubmenu] = useState<CommandMenuItem | null>(null);
	const home = useHomePalette(open && !submenu, typed);
	const documents = home?.documents ?? null;
	const query = home ? home.query : typed;
	const inputRef = useRef<HTMLInputElement>(null);
	const listRef = useRef<HTMLDivElement>(null);
	const listboxId = useId();
	const {
		data: loadedCommands,
		setData: setAvailableCommands,
		loading,
		error: commandsError,
		retry: refreshCommands,
	} = useSidecarLoader<AvailableCommand[]>({
		open,
		ready: sidecarReady,
		notConnectedMessage: t("common.notConnected"),
		failMessage: t("palette.commandsFailed"),
		onOpen: () => {
			if (!sidecarReady) setAvailableCommands([]);
		},
		load: async () =>
			requireRpc<{ commands?: AvailableCommand[] } | undefined>(await tabRpc.getAvailableCommands())?.commands ?? [],
	});
	const availableCommands = loadedCommands ?? [];

	useEffect(() => {
		if (!open) return;
		setQuery("");
		setActiveIndex(0);
		setExplicitSelection(false);
		setArmed(null);
		setSubmenu(null);
		ensureTerminalCommands();
		requestAnimationFrame(() => inputRef.current?.focus());
	}, [open]);

	const savedCommands = useTerminalCommandsStore(s => s.commands);
	const commandTabId = useTabsStore(s => tabId ?? s.activeTabId);
	const commandTabCwd = useTabsStore(s => s.tabs.find(tab => tab.id === commandTabId)?.cwd);
	const terminalCommands = useMemo(
		() => (commandTabId ? { tabId: commandTabId, commands: commandsFor(savedCommands, commandTabCwd) } : undefined),
		[commandTabId, commandTabCwd, savedCommands],
	);
	const keymapOverrides = useUiStore(s => s.keymapOverrides);
	const botsAvailable = useBotsAvailable();
	const fixedTitle = Boolean(useBotHomeName());
	const botSession = useIsBotTab(commandTabId);
	const bots = useBotsStore(s => s.state.bots);
	const menuItems = useMemo(
		() => [
			...buildCommandMenu(
				createCommandContext(
					{
						fixedTitle,
						botSession,
						isStreaming,
						fastModeEnabled,
						autoCompaction,
						autoRetry,
						prewalkArmed,
						availableCommands,
						keymapOverrides,
						terminalCommands,
					},
					{ t, rpc: tabRpc, hydrateSession: () => (tabId ? hydrateTabSession(tabId) : hydrateSession()) },
				),
			).filter(item => !botSession || !createsBotChat(item.name)),
			...(botsAvailable ? botPaletteItems(bots, t) : []),
		],
		[
			fixedTitle,
			botSession,
			botsAvailable,
			bots,
			t,
			isStreaming,
			fastModeEnabled,
			autoCompaction,
			autoRetry,
			prewalkArmed,
			availableCommands,
			tabRpc,
			tabId,
			keymapOverrides,
			terminalCommands,
		],
	);

	const workingItems = useMemo(
		() =>
			submenu?.affordance.kind === "submenu"
				? submenu.affordance.items
				: query.trim() && botsAvailable
					? [...menuItems, ...botTemplatePaletteItems(t, lang)]
					: menuItems,
		[submenu, menuItems, query, botsAvailable, t, lang],
	);

	const results = useMemo(
		() => (documents ? [] : rankCommands(workingItems, query, recent)),
		[documents, workingItems, query, recent],
	);
	const topUnfiltered = !submenu && !documents && query.trim().length === 0;
	const grouped = useMemo(
		() => (topUnfiltered ? groupByCategory(results.map(r => r.item)) : null),
		[results, topUnfiltered],
	);
	const recentItems = useMemo(() => {
		if (!topUnfiltered) return [];
		const byName = new Map(menuItems.map(item => [item.name, item]));
		return recent.flatMap(name => byName.get(name) ?? []);
	}, [menuItems, recent, topUnfiltered]);
	const flatList = useMemo(
		() =>
			documents ?? (grouped ? [...recentItems, ...Array.from(grouped.values()).flat()] : results.map(r => r.item)),
		[documents, grouped, recentItems, results],
	);

	const resetSelection = () => {
		setActiveIndex(0);
		setExplicitSelection(false);
		setArmed(null);
	};

	const execute = (item: CommandMenuItem) => {
		if (documents) return void runAffordance(item.affordance, close, t, tabRpc);
		if (item.affordance.kind === "unavailable")
			return void toast({ variant: "warning", message: `${item.label}: ${item.affordance.reason}` });
		if (sidecarBlocked(item, sidecarReady))
			return void toast({ variant: "warning", message: `${item.label}: ${t("common.notConnected")}` });
		if (item.affordance.kind === "submenu") {
			setSubmenu(item);
			setQuery("");
			resetSelection();
			requestAnimationFrame(() => inputRef.current?.focus());
			return;
		}
		const nextRecent = [item.name, ...recent.filter(n => n !== item.name)].slice(0, RECENT_LIMIT);
		setRecent(nextRecent);
		saveRecent(nextRecent);
		const prefill = commandArgPrefill(item);
		if (prefill !== null) {
			close();
			prefillComposer(prefill);
			return;
		}
		void runAffordance(item.affordance, close, t, tabRpc);
	};

	const step = (delta: number) => {
		setExplicitSelection(true);
		setArmed(null);
		setActiveIndex(current => {
			for (let i = current + delta; i >= 0 && i < flatList.length; i += delta) {
				if (!sidecarBlocked(flatList[i], sidecarReady)) return i;
			}
			return current;
		});
	};

	const leaveSubmenu = () => {
		setSubmenu(null);
		setQuery("");
		resetSelection();
	};

	const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		if (isImeKeyEvent(event)) return;
		if (event.key === "ArrowDown" || event.key === "ArrowUp") {
			event.preventDefault();
			step(event.key === "ArrowDown" ? 1 : -1);
		} else if (event.key === "ArrowLeft" && submenu && query.length === 0) {
			event.preventDefault();
			leaveSubmenu();
		} else if (event.key === "Enter" && event.target === inputRef.current) {
			event.preventDefault();
			const item = flatList[activeIndex];
			if (!item) return;
			if (armed !== item.name && enterNeedsConfirm(commandGuard(item), matchCommand(query, item), explicitSelection))
				return setArmed(item.name);
			execute(item);
		}
	};

	const resultCount = flatList.length;
	// biome-ignore lint/correctness/useExhaustiveDependencies: `open` re-runs the clamp after the open-effect reset.
	useEffect(() => {
		setActiveIndex(current => {
			if (resultCount === 0) return 0;
			const clamped = Math.min(Math.max(current, 0), resultCount - 1);
			if (!sidecarBlocked(flatList[clamped], sidecarReady)) return clamped;
			const first = flatList.findIndex(item => !sidecarBlocked(item, sidecarReady));
			return first === -1 ? clamped : first;
		});
	}, [resultCount, flatList, open, sidecarReady]);

	useEffect(() => {
		listRef.current?.querySelector(`[data-palette-index="${activeIndex}"]`)?.scrollIntoView({ block: "nearest" });
	}, [activeIndex]);

	if (!open) return null;

	let flatIndex = -1;
	const activeItem = flatList[activeIndex];
	const look = documents && home ? home.lookOf(activeItem) : null;
	const armedMessage =
		armed && activeItem?.name === armed
			? t(commandGuard(activeItem) === "destructive" ? "palette.confirmDestructive" : "palette.confirmTurn")
			: "";
	const renderItem = (item: CommandMenuItem, categoryLabel?: string) => {
		const index = ++flatIndex;
		const isActive = index === activeIndex;
		const blocked = sidecarBlocked(item, sidecarReady);
		const disabled = item.affordance.kind === "unavailable" || blocked;
		const toggleOn = item.affordance.kind === "toggle" ? item.affordance.get() : null;
		const isArmed = isActive && armed === item.name;
		const detail = isArmed
			? armedMessage
			: disabled
				? item.affordance.kind === "unavailable"
					? item.affordance.reason
					: t("common.notConnected")
				: item.description;

		return (
			<OptionRow
				active={isActive}
				aria-disabled={disabled}
				data-active={isActive ? "true" : undefined}
				data-command-aliases={JSON.stringify(item.aliases ?? [])}
				data-command-kind={item.affordance.kind}
				data-command-name={item.name}
				data-palette-index={index}
				disabled={disabled}
				id={`${listboxId}-option-${index}`}
				key={item.name}
				onClick={() => execute(item)}
				onMouseMove={() => {
					if (index === activeIndex) return;
					setActiveIndex(index);
					setExplicitSelection(false);
					setArmed(null);
				}}
				pointerMoves
			>
				<span className="flex min-w-0 flex-1 flex-wrap items-baseline gap-x-2">
					<span className="max-w-full shrink-0 truncate text-sc-md font-medium text-(--sc-text)">
						<HighlightedLabel label={item.label} query={query} />
					</span>
					{toggleOn !== null && (
						<span
							className={cx(
								"shrink-0 text-sc-2xs font-medium",
								toggleOn ? "text-(--sc-success)" : "text-(--sc-text-subtle)",
							)}
						>
							{toggleOn ? t("palette.on") : t("palette.off")}
						</span>
					)}
					{detail && (
						<span
							className={cx(
								"min-w-0 text-sc-sm",
								isArmed ? "basis-full text-(--sc-warning)" : "flex-1 basis-32 truncate text-(--sc-text-muted)",
							)}
						>
							{detail}
						</span>
					)}
				</span>
				{isArmed && <TriangleAlert aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-warning)" />}
				{categoryLabel && <span className="shrink-0 text-sc-xs text-(--sc-text-subtle)">{categoryLabel}</span>}
				{item.shortcut && <Kbd shortcut={item.shortcut} />}
				{item.affordance.kind === "submenu" && (
					<ChevronRight aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
				)}
			</OptionRow>
		);
	};

	return (
		<PickerModal
			ariaLabel={t("palette.searchLabel")}
			footer={
				<>
					{look && (
						<Suspense fallback={<div className="omp-home-palette-preview" />}>
							<PalettePreview {...look} />
						</Suspense>
					)}
					<KeyHints
						hints={[
							{ keys: ["↑", "↓"], label: t("palette.hintMove") },
							{ keys: ["↵"], label: t("palette.hintRun") },
							...(submenu ? [{ keys: ["←"], label: t("palette.hintBack") }] : []),
							{ keys: ["⎋"], label: t("palette.hintClose") },
						]}
					/>
					<div aria-live="polite" className="sr-only" role="status">
						{armedMessage}
					</div>
				</>
			}
			header={
				<SearchField
					controlSize="lg"
					label={t("palette.searchLabel")}
					listbox={{
						id: listboxId,
						activeId: flatList.length > 0 ? `${listboxId}-option-${activeIndex}` : undefined,
					}}
					onValueChange={value => {
						setQuery(value);
						resetSelection();
					}}
					placeholder={
						submenu
							? t("palette.searchSubmenu", { name: submenu.label })
							: (home?.placeholder ?? t("palette.search"))
					}
					ref={inputRef}
					value={typed}
				/>
			}
			headerLeading={
				submenu && (
					<Button
						aria-label={`${t("palette.hintBack")}: ${submenu.label}`}
						className="gap-1 px-1.5 text-(--sc-accent) hover:text-(--sc-accent)"
						icon={<X aria-hidden />}
						onClick={leaveSubmenu}
						size="sm"
						variant="ghost"
					>
						{submenu.label}
					</Button>
				)
			}
			headerTrailing={loading && !documents && <Spinner size="sm" />}
			listboxId={listboxId}
			listClassName={cx("omp-command-list min-h-0 flex-1 overflow-y-auto p-1.5", grouped && "scroll-pt-9 pt-0")}
			listLabel={flatList.length > 0 ? t("palette.results") : undefined}
			listRef={listRef}
			onClose={submenu ? leaveSubmenu : close}
			onKeyDown={onKeyDown}
			open
			showEsc={false}
			showOptions={flatList.length > 0}
			subHeader={
				documents && home ? (
					<Suspense fallback={null}>
						<PaletteFilters
							nodes={home.nodes}
							onQuery={value => {
								setQuery(value);
								resetSelection();
								inputRef.current?.focus();
							}}
							query={typed}
						/>
					</Suspense>
				) : (
					commandsError !== null && (
						<RetryNotice
							className="border-b border-(--sc-line) px-3.5 py-1.5"
							failure={commandsError}
							onRetry={refreshCommands}
							retryIcon={undefined}
						/>
					)
				)
			}
		>
			{flatList.length === 0 && (documents || !loading) && (
				<EmptyState
					icon={<Search />}
					size="sm"
					title={
						documents && home
							? home.empty
							: t(workingItems.length === 0 ? "palette.noCommands" : "palette.noMatch")
					}
				/>
			)}
			{grouped ? (
				<>
					{recentItems.length > 0 && (
						<OptionGroup className="mb-1" icon={<History />} label={t("palette.recent")} sticky>
							{recentItems.map(item => renderItem(item))}
						</OptionGroup>
					)}
					{Array.from(grouped.entries()).map(([category, items]) => {
						const Icon = CATEGORY_ICON[category];
						return (
							<OptionGroup
								className="mb-1"
								icon={<Icon />}
								key={category}
								label={t(`category.${category}`)}
								sticky
							>
								{items.map(item => renderItem(item))}
							</OptionGroup>
						);
					})}
				</>
			) : (
				flatList.map(item => renderItem(item, submenu || documents ? undefined : t(`category.${item.category}`)))
			)}
		</PickerModal>
	);
}
