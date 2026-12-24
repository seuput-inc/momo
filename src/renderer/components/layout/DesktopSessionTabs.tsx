import { Columns2, FolderOpen, Info, MoreHorizontal } from "lucide-react";
import { type RefObject, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { type CloseScope, closeScopeKeys } from "../../../shared/split-layout";
import { useCurrentSessionTitle } from "../../hooks/use-current-session-title";
import { useTabListRows } from "../../hooks/use-tab-list-rows";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { combinedTitle } from "../../lib/session-title";
import { closeTabsInScope, dismissSelectedTabs, dismissStripTab } from "../../lib/tab-close";
import { useSessionStore } from "../../stores/session";
import { focusSessionTab, stripTabsOf, tabChipParts, useTabsStore } from "../../stores/tabs";
import { toast } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import {
	ContextMenu,
	type ContextMenuAnchor,
	type ContextMenuItem,
	IconButton,
	Popover,
	SessionTitle,
	type TabItem,
	Tabs,
} from "../common";
import { SessionBackendMark } from "./SessionBackendMark";
import { SessionIdentity, SessionRename, sessionCommands } from "./SessionControls";
import { StatusIcon, useSessionStatus } from "./SessionStatus";
import { OPENABLE_VIEWS, openViewBeside, PANE_VIEW_LABEL } from "./split-panes";
import { useStripGestures } from "./use-strip-gestures";

/**
 * The focused tab's close-scope items (Orca's tab bar: `useTabGroupCloseScopeCommands`): the other tabs, or those to
 * its left or right in the strip. A tab that needs its own decision (a live run, a worktree, unsent notes, unsaved Files
 * edits) stays, and a toast says how many did (`closeTabsInScope`).
 */
function closeScopeItems(t: ReturnType<typeof useT>, tabId: string): ContextMenuItem[] {
	const state = useTabsStore.getState();
	const order = stripTabsOf(state)
		.filter(tab => !tab.ghost)
		.map(tab => tab.id);
	const item = (id: string, scope: CloseScope, labelKey: string, separatorBefore = false): ContextMenuItem => ({
		id,
		label: t(labelKey),
		separatorBefore,
		disabled: closeScopeKeys(order, tabId, scope).length === 0,
		onSelect: () =>
			void closeTabsInScope(tabId, scope).then(kept => {
				if (kept > 0) toast({ variant: "info", message: t("tabs.closeOthersKept", { count: kept }) });
			}),
	});
	return [
		item("close-others", "others", "tabs.menu.closeOthers", true),
		item("close-left", "left", "tabs.menu.closeLeft"),
		item("close-right", "right", "tabs.menu.closeRight"),
	];
}

function ActiveSessionActions({
	trigger,
	home,
	selectionItem,
}: {
	trigger: RefObject<HTMLButtonElement | null>;
	home: boolean;
	selectionItem?: ContextMenuItem;
}) {
	const t = useT();
	const streaming = useSessionStore(s => s.isStreaming);
	const activeTabId = useTabsStore(s => s.activeTabId);
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	const [panel, setPanel] = useState<"rename" | "details" | null>(null);
	const closePanel = () => setPanel(null);
	const swallowClick = useRef(false);
	return (
		<>
			<IconButton
				aria-expanded={menu !== null}
				aria-haspopup="menu"
				className="shrink-0"
				data-session-tab-menu=""
				icon={<MoreHorizontal />}
				label={t("titlebar.actions")}
				onPointerDown={() => {
					swallowClick.current = menu !== null;
				}}
				onClick={event => {
					if (swallowClick.current) {
						swallowClick.current = false;
						return;
					}
					closePanel();
					const rect = event.currentTarget.getBoundingClientRect();
					setMenu({ x: rect.right, y: rect.bottom + 4 });
				}}
				ref={trigger}
				size="sm"
			/>
			{menu && (
				<ContextMenu
					{...menu}
					align="end"
					ariaLabel={t("titlebar.actions")}
					items={[
						...(selectionItem ? [selectionItem] : []),
						...sessionCommands(t, home ? undefined : () => setPanel("rename")),
						{
							id: "project",
							icon: FolderOpen,
							label: t("titlebar.switchProject"),
							disabled: streaming,
							disabledReason: t("titlebar.abortHint"),
							onSelect: () => useUiStore.getState().openProjectPicker(),
						},
						{ id: "details", icon: Info, label: t("titlebar.details"), onSelect: () => setPanel("details") },
						...OPENABLE_VIEWS.map((view, index) => ({
							id: `open-beside-${view}`,
							icon: Columns2,
							label: t("split.openBeside", { view: t(PANE_VIEW_LABEL[view]) }),
							separatorBefore: index === 0,
							onSelect: () => void openViewBeside(view),
						})),
						...(activeTabId ? closeScopeItems(t, activeTabId) : []),
					].map(item => ({
						...item,
						onSelect: () => {
							setMenu(null);
							item.onSelect();
						},
					}))}
					onClose={() => setMenu(null)}
				/>
			)}
			<Popover
				anchorRef={trigger}
				ariaLabel={t(panel === "rename" ? "titlebar.rename" : "titlebar.details")}
				className="w-80 [&_[data-auto-title-error]]:static"
				onClose={closePanel}
				open={panel !== null && !(home && panel === "rename")}
				placement="bottom-end"
			>
				{panel === "rename" && <SessionRename onDone={closePanel} />}
				{panel === "details" && (
					<div
						className="flex flex-col items-start gap-2 [&_[data-bot-banner]]:ml-0 [&_[data-bot-banner]]:inline-flex! [&_.truncate]:whitespace-normal [&_.truncate]:overflow-visible"
						data-session-tab-details=""
					>
						<span className="text-sc-md font-semibold">{t("titlebar.details")}</span>
						<SessionIdentity closeDetails={closePanel} />
					</div>
				)}
			</Popover>
		</>
	);
}

export function DesktopSessionTabs() {
	const t = useT();
	// The strip's tabs, the same array while they are the same objects: a background tab off the strip (an agent's
	// worker, a bot's chat) changing does not render the strip again.
	const stripTabs = useTabsStore(useShallow(stripTabsOf));
	const activeId = useTabsStore(s => s.activeTabId);
	const sessionId = useSessionStore(s => s.sessionId);
	const listedRowOf = useTabListRows();
	const runtimeTitle = useCurrentSessionTitle();
	const state = useSessionStatus();
	const trigger = useRef<HTMLButtonElement>(null);
	const { picked, drop, clearSelection, onTabClick, handlers } = useStripGestures(stripTabs, activeId);
	const [selectionMenu, setSelectionMenu] = useState<ContextMenuAnchor | null>(null);
	const closeSelected = picked.size > 1 ? t("tabs.menu.closeSelected", { count: picked.size }) : null;
	const selectionItem: ContextMenuItem | undefined = closeSelected
		? {
				id: "close-selected",
				label: closeSelected,
				onSelect: () => {
					setSelectionMenu(null);
					dismissSelectedTabs();
				},
			}
		: undefined;
	const active = stripTabs.find(tab => tab.id === activeId);
	const closable = stripTabs.some(tab => !tab.ghost && tab.id !== activeId);
	if (!active) return null;
	// A bot's home chat is `<bot> Home chat` in the strip, focused or not, from its listed row.
	const focusedTitle =
		active.ghost || (!sessionId && active.title) || listedRowOf(active)?.homeName
			? tabChipParts(active, stripTabs, listedRowOf)
			: runtimeTitle;
	return (
		<div
			className="no-drag flex min-w-0 max-w-full items-center gap-1"
			data-desktop-session-tabs=""
			{...handlers}
			onKeyDown={event => {
				if (event.key !== "ContextMenu" && !(event.key === "F10" && event.shiftKey)) return;
				if (!(event.target as HTMLElement).closest('[role="tab"][aria-selected="true"]')) return;
				event.preventDefault();
				trigger.current?.click();
			}}
		>
			<h1 className="sr-only" data-titlebar-heading="">
				{combinedTitle(focusedTitle)}
			</h1>
			<Tabs
				activeId={active.id}
				ariaLabel={t("sessionPicker.group.open")}
				className="min-w-0"
				compact
				itemIdAttr="data-session-tab"
				onChange={id => {
					clearSelection();
					void focusSessionTab(id);
				}}
				tabs={stripTabs.map((tab): TabItem => {
					const selected = tab.id === active.id;
					const grouped = picked.has(tab.id) ? closeSelected : null;
					const parts = selected ? focusedTitle : tabChipParts(tab, stripTabs, listedRowOf);
					const name = combinedTitle(parts);
					const item: TabItem = {
						id: tab.id,
						onClick: onTabClick,
						attrs: {
							"data-picked": grouped ? "" : undefined,
							"data-drop": drop?.id === tab.id ? (drop.after ? "after" : "before") : undefined,
						},
						className: cx(
							"max-w-56 select-none",
							grouped && "bg-(--sc-selection)! text-(--sc-text)! inset-ring inset-ring-(--sc-accent-border)",
							drop?.id === tab.id &&
								"after:pointer-events-none after:absolute after:inset-y-0 after:w-0.5 after:rounded-full after:bg-(--sc-accent)",
							drop?.id === tab.id && (drop.after ? "after:right-0" : "after:left-0"),
						),
						disabled: tab.ghost && !tab.opening,
						label: name,
						labelContent: (
							<span
								className="flex min-w-0 items-center gap-1"
								data-titlebar-session-name={selected ? "" : undefined}
							>
								<SessionBackendMark tab={tab} />
								<SessionTitle parts={parts} noTooltip />
							</span>
						),
						tooltip: selected ? `${name} · ${state.title}` : name,
						leading: selected ? <StatusIcon tone={state.tone} /> : undefined,
						trailing: (
							<>
								{grouped && <span className="sr-only">{grouped}</span>}
								{selected ? (
									<span
										aria-label={state.label}
										className="omp-titlebar-status sr-only"
										data-remote-reconnecting={state.lostDevice}
										data-tone={state.tone}
										role="status"
										title={state.title}
									>
										{state.label}
									</span>
								) : undefined}
							</>
						),
						keyshortcuts: selected && !tab.ghost ? "Shift+F10" : undefined,
						onContextMenu:
							grouped && !selected
								? event => {
										event.preventDefault();
										setSelectionMenu({
											x: event.clientX,
											y: event.currentTarget.getBoundingClientRect().bottom + 4,
										});
									}
								: selected && !tab.ghost
									? event => {
											event.preventDefault();
											trigger.current?.click();
										}
									: undefined,
					};
					return closable && (!tab.ghost || tab.opening)
						? {
								...item,
								closeLabel: grouped || t("tabOverview.close", { title: name }),
								onClose: () => {
									if (!dismissSelectedTabs(tab.id)) void dismissStripTab(tab.id);
								},
							}
						: item;
				})}
				variant="pills"
			/>
			{selectionMenu && selectionItem && (
				<ContextMenu
					{...selectionMenu}
					ariaLabel={t("titlebar.actions")}
					items={[selectionItem]}
					onClose={() => setSelectionMenu(null)}
				/>
			)}
			{!active.ghost && (
				<ActiveSessionActions
					key={`${active.id}:${sessionId ?? ""}`}
					trigger={trigger}
					selectionItem={selectionItem}
					home={Boolean(listedRowOf(active)?.homeName)}
				/>
			)}
		</div>
	);
}
