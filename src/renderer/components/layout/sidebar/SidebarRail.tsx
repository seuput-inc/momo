/**
 * The left side's first level: a 40 px icon rail beside the session list (Orca's app rail, stablyai/orca d75eb51,
 * `src/renderer/src/components/app-rail/AppRail.tsx`; adapted, THIRD_PARTY_NOTICES.txt). Top: Sessions (Orca's
 * Workspaces, which shows and hides the list), then the pages the list's nav cells opened (All sessions, Questions,
 * Agents, Schedules, Stats, Phone; hidden and overflow pages open from More). Foot: Settings and the Help
 * menu (Orca's account button holds both; Momo keeps Settings one press away). It stays while the list is hidden, so
 * the pages and the counts on them (the questions waiting, the sessions that need the person) are always in view.
 * One tab stop; the arrow keys, Home and End move within it (Orca's vertical toolbar). Lives in the session list's
 * chunk (sidebar-chunk.ts), never on a phone's first screen; a phone mounts the rail inside its open drawer.
 */
import { CircleHelp, Ellipsis, Layers, Settings } from "lucide-react";
import {
	type KeyboardEvent as ReactKeyboardEvent,
	type ReactNode,
	Suspense,
	useId,
	useLayoutEffect,
	useRef,
	useState,
} from "react";
import { lazyChunk } from "../../../lib/chunk-load";
import { useT } from "../../../lib/i18n";
import { actionKbd, ariaKeyShortcut } from "../../../lib/keymap";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { useUiStore } from "../../../stores/ui";
import { anchorFromEvent, ContextMenu, type ContextMenuAnchor, IconButton, MenuButton } from "../../common";
import { useListFocusHandoff } from "./list-focus-handoff";
import { SIDEBAR_NAV_ROWS, type SidebarNavRow, useOfferedNavRows } from "./SidebarNav";
import { useCustomizeSidebarItem, useHelpItems } from "./sidebar-help";
import {
	activateSessions,
	type DrawerScope,
	nextRailFocusIndex,
	type RailItemId,
	railActiveItem,
	SESSION_LIST_ID,
} from "./sidebar-rail";

// The figures are their own chunk, as in the list's nav cells: the rail's first frame never waits for them.
const BoardRailCount = lazyChunk(() =>
	import("../../board/board-counts").then(module => ({ default: module.BoardRailCount })),
);
const InboxRailCount = lazyChunk(() => import("./InboxCount").then(module => ({ default: module.InboxRailCount })));

const ITEM = "data-app-rail-item";
/** Every rail button, the Help menu's trigger (which carries no item mark) among them, in screen order. */
const BUTTONS = ".omp-app-rail-slot > button";
const itemOf = (element: Element): RailItemId => (element.getAttribute(ITEM) ?? "help") as RailItemId;

export function SidebarRail({
	drawer,
}: {
	drawer?: {
		items: { id: DrawerScope; label: string; icon: ReactNode }[];
		selected: DrawerScope | null;
		select: (scope: DrawerScope | null) => void;
	};
} = {}) {
	const t = useT();
	const destination = useUiStore(s => s.destination);
	const settingsTab = useUiStore(s => s.settingsTab);
	const listShown = useUiStore(s => s.sidebarVisible && (drawer !== undefined || s.destination === "session"));
	const keymapOverrides = useUiStore(s => s.keymapOverrides);
	const hidden = useSidebarFolds(s => s.navHidden);
	const offered = useOfferedNavRows();
	const [capacity, setCapacity] = useState(Infinity);
	const pages = offered.filter(row => hidden[row] !== true).slice(0, capacity);
	const overflow = offered.filter(row => !pages.includes(row));
	const customize = useCustomizeSidebarItem();
	const helpItems = useHelpItems();
	const active = drawer ? (drawer.selected ?? "sessions") : railActiveItem({ destination, settingsTab });
	const toolbar = useRef<HTMLDivElement>(null);
	// A 28 px button and 10 px gap per slot. Reserve Sessions, More, Settings and Help.
	useLayoutEffect(() => {
		if (!toolbar.current || typeof ResizeObserver === "undefined") return;
		const observer = new ResizeObserver(([entry]) => {
			setCapacity(Math.max(0, Math.floor((entry.contentRect.height + 10) / 38) - 4));
		});
		observer.observe(toolbar.current);
		return () => observer.disconnect();
	}, []);
	// Keep the focused item across a switch between drawer and dock.
	useListFocusHandoff(toolbar);
	const [lastFocused, setLastFocused] = useState<RailItemId | null>(null);
	const [menu, setMenu] = useState<{ row: SidebarNavRow; anchor: ContextMenuAnchor } | null>(null);
	const badgeId = useId();

	const moreActive = overflow.some(row => row === active);
	const rendered: RailItemId[] = [
		"sessions",
		...pages,
		"more",
		...(drawer?.items.map(item => item.id) ?? []),
		"settings",
		"help",
	];
	const tabStop: RailItemId =
		lastFocused && rendered.includes(lastFocused)
			? lastFocused
			: active && rendered.includes(active)
				? active
				: moreActive
					? "more"
					: "sessions";

	const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
		const items = [...(toolbar.current?.querySelectorAll<HTMLElement>(BUTTONS) ?? [])];
		const index = event.target instanceof HTMLElement ? items.indexOf(event.target) : -1;
		if (index === -1) return;
		const row = itemOf(items[index]);
		if (event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey)) {
			if (!(row in SIDEBAR_NAV_ROWS)) return;
			event.preventDefault();
			const rect = items[index].getBoundingClientRect();
			setMenu({ row: row as SidebarNavRow, anchor: { x: rect.right || 8, y: rect.top || 8 } });
			return;
		}
		const next = nextRailFocusIndex(event.key, index, items.length);
		if (next === null) return;
		event.preventDefault();
		items[next].focus();
	};

	const item = (id: RailItemId, label: string, icon: ReactNode, onClick: () => void, extra?: ReactNode) => {
		const page = id in SIDEBAR_NAV_ROWS ? SIDEBAR_NAV_ROWS[id as SidebarNavRow] : null;
		const shortcut =
			id === "agents"
				? actionKbd("agents.hub", keymapOverrides)
				: id === "settings"
					? actionKbd("settings", keymapOverrides)
					: id === "sessions" && !drawer
						? actionKbd("sidebar.toggle", keymapOverrides)
						: undefined;
		const controlsList = id === "sessions" || id.startsWith("device:") || id.startsWith("bot:");
		const counted = id === "board" || id === "questions";
		return (
			<span className="omp-app-rail-slot" key={id}>
				<IconButton
					{...{ [ITEM]: id }}
					aria-current={active === id ? "page" : undefined}
					aria-controls={controlsList && listShown ? SESSION_LIST_ID : undefined}
					aria-describedby={counted ? `${badgeId}-${id}` : undefined}
					aria-expanded={id === "sessions" && !drawer ? listShown : undefined}
					aria-keyshortcuts={shortcut ? ariaKeyShortcut(shortcut) : undefined}
					className="omp-app-rail-item"
					data-destination={page?.destination ?? (id === "settings" ? "settings" : undefined)}
					data-sidebar-nav-row={page ? id : undefined}
					icon={icon}
					label={label}
					onClick={onClick}
					onContextMenu={
						page ? event => setMenu({ row: id as SidebarNavRow, anchor: anchorFromEvent(event) }) : undefined
					}
					shortcut={shortcut}
					size="md"
					tabIndex={tabStop === id ? 0 : -1}
					tooltipSide="right"
				/>
				{extra}
			</span>
		);
	};

	return (
		<nav aria-label={t("sidebar.rail.label")} className="omp-app-rail" data-app-rail="">
			<div
				aria-label={t("sidebar.rail.tools")}
				aria-orientation="vertical"
				className="omp-app-rail-toolbar"
				onFocus={event => {
					const target = event.target;
					if (!(target instanceof HTMLElement) || !target.matches(BUTTONS)) return;
					const id = itemOf(target);
					if (rendered.includes(id)) setLastFocused(id);
				}}
				onKeyDownCapture={onKeyDown}
				ref={toolbar}
				role="toolbar"
			>
				<div className="omp-app-rail-group" data-sidebar-nav="">
					{item(
						"sessions",
						t("sidebar.rail.sessions"),
						<Layers />,
						drawer ? () => drawer.select(null) : activateSessions,
					)}
					{pages.map(row => {
						const { labelKey, icon: Icon, open } = SIDEBAR_NAV_ROWS[row];
						const badge =
							row === "board" ? (
								<Suspense fallback={null}>
									<BoardRailCount id={`${badgeId}-board`} />
								</Suspense>
							) : row === "questions" ? (
								<Suspense fallback={null}>
									<InboxRailCount id={`${badgeId}-questions`} />
								</Suspense>
							) : undefined;
						return item(row, t(labelKey), <Icon />, open, badge);
					})}
					<span className="omp-app-rail-slot">
						<MenuButton
							aria-current={moreActive ? "page" : undefined}
							className="omp-app-rail-item"
							data-app-rail-item="more"
							icon={<Ellipsis />}
							items={[
								...overflow.map(row => {
									const { labelKey, icon, open } = SIDEBAR_NAV_ROWS[row];
									return { id: row, label: t(labelKey), icon, onSelect: open };
								}),
								customize,
							]}
							label={t("panel.more")}
							side="right"
							tabIndex={tabStop === "more" ? 0 : -1}
							tooltipSide="right"
						/>
					</span>
				</div>
				{drawer && (
					<div className="omp-app-rail-group omp-drawer-scopes">
						{drawer.items.map(scope => item(scope.id, scope.label, scope.icon, () => drawer.select(scope.id)))}
					</div>
				)}
				<div className="omp-app-rail-group" data-sidebar-destinations="">
					{item("settings", t("destination.settings"), <Settings />, () => useUiStore.getState().openSettings())}
					<span className="omp-app-rail-slot">
						<MenuButton
							className="omp-app-rail-item"
							icon={<CircleHelp />}
							items={helpItems}
							label={t("help.menu")}
							side="above"
							tabIndex={tabStop === "help" ? 0 : -1}
							tooltipSide="right"
							variant="ghost"
						/>
					</span>
				</div>
			</div>
			{menu && (
				<ContextMenu
					ariaLabel={t("sidebar.pin.menu", { name: t(SIDEBAR_NAV_ROWS[menu.row].labelKey) })}
					items={[
						{
							id: "nav-hide",
							label: t("sidebar.nav.hide"),
							onSelect: () => {
								setMenu(null);
								useSidebarFolds.getState().setNavHidden(menu.row, true);
							},
						},
					]}
					onClose={() => setMenu(null)}
					x={menu.anchor.x}
					y={menu.anchor.y}
				/>
			)}
		</nav>
	);
}
