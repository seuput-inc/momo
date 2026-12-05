/**
 * The panes of a desktop split beyond a session's chat (Orca's tab-group split tree, stablyai/orca d75eb51,
 * `TabGroupSplitNodeTree.tsx` and `useTabGroupCloseScopeCommands.ts`, MIT): a tab's Files document, its terminals and its
 * Preview laid out beside the chats, each pane's menu (open a view beside it, close it or the panes around it, hand a
 * view back to the side panel), and the hosts that keep a pane's content alive while the tree around it changes.
 */
import { Columns2, Files, Globe, type LucideIcon, MoreHorizontal, Rows2, Terminal, X } from "lucide-react";
import { type DragEvent, type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
	type CloseScope,
	closeScopeKeys,
	findSplitLeaf,
	leafKey,
	type PaneView,
	type SplitLeaf,
	splitLeaves,
	splitTabIds,
} from "../../../shared/split-layout";
import { isDrawerMode } from "../../hooks/shell-queries";
import { useShellMode } from "../../hooks/use-shell-mode";
import { hideNativeDragImage } from "../../lib/drag-image";
import { cx } from "../../lib/format";
import { useT } from "../../lib/i18n";
import { combinedTitle, type TitleParts } from "../../lib/session-title";
import { SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { focusedPaneKey, paneViewLeaf, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { Button, ContextMenu, type ContextMenuAnchor, type ContextMenuItem, IconButton, SessionTitle } from "../common";
import { PanelActionsContext } from "../panels/PanelChrome";
import { ViewPaneShown } from "../panels/view-pane-shown";
import { PanelViewSlot } from "./panel-view-slot";

type Translate = ReturnType<typeof useT>;

export const PANE_VIEW_ICON: Record<PaneView, LucideIcon> = { files: Files, terminal: Terminal, preview: Globe };
export const PANE_VIEW_LABEL: Record<PaneView, string> = {
	files: "panel.tabs.files",
	terminal: "panel.tabs.terminal",
	preview: "panel.tabs.preview",
};
export const OPENABLE_VIEWS: readonly PaneView[] = ["files", "terminal", "preview"];

/**
 * Whether a split may hold a tab's views: everywhere the list docks. A phone or a portrait tablet (the drawer
 * layouts) shows one session at a time and its views in the side panel's sheet, as before.
 */
export function usePaneViewsActive(): boolean {
	return !isDrawerMode(useShellMode());
}

/** `omp:pane-drag` detail: a pane's header in flight (null when the drag ends). */
export interface PaneDrag {
	key: string;
	label: string;
}

/** A pane's title in a switcher or a drag chip: the view's name before its session's title. */
export function paneTitleParts(t: Translate, leaf: SplitLeaf, parts: TitleParts): TitleParts {
	return leaf.view ? { ...parts, title: `${t(PANE_VIEW_LABEL[leaf.view])} · ${parts.title}` } : parts;
}

/**
 * The menu of a pane of the split on screen: open one of its tab's views beside it (to the right, or below), close
 * it or the panes around it (others, to the left, to the right, in reading order), and hand a view back to the side
 * panel. Every close goes through `removePanes`, so the Files editor's unsaved edits ask first.
 */
export function paneMenuItems(t: Translate, leaf: SplitLeaf): ContextMenuItem[] {
	const store = useTabsStore.getState();
	const key = leafKey(leaf);
	const order = store.split ? splitLeaves(store.split).map(leafKey) : [key];
	const scoped = (scope: CloseScope) => closeScopeKeys(order, key, scope).length === 0;
	const open: ContextMenuItem[] = OPENABLE_VIEWS.filter(view => view !== leaf.view).flatMap(view => [
		{
			id: `open-right-${view}`,
			icon: Columns2,
			label: t("split.openRight", { view: t(PANE_VIEW_LABEL[view]) }),
			onSelect: () => void useTabsStore.getState().openPaneView(view, "right", leaf.tabId, key),
		},
		{
			id: `open-down-${view}`,
			icon: Rows2,
			label: t("split.openDown", { view: t(PANE_VIEW_LABEL[view]) }),
			onSelect: () => void useTabsStore.getState().openPaneView(view, "bottom", leaf.tabId, key),
		},
	]);
	const close: ContextMenuItem[] = [
		{
			id: "close-pane",
			icon: X,
			label: t("split.closePane"),
			separatorBefore: true,
			onSelect: () => void useTabsStore.getState().removePane(key),
		},
		{
			id: "close-others",
			label: t("split.closeOthers"),
			disabled: scoped("others"),
			onSelect: () => void useTabsStore.getState().closePanes(key, "others"),
		},
		{
			id: "close-left",
			label: t("split.closeLeft"),
			disabled: scoped("left"),
			onSelect: () => void useTabsStore.getState().closePanes(key, "left"),
		},
		{
			id: "close-right",
			label: t("split.closeRight"),
			disabled: scoped("right"),
			onSelect: () => void useTabsStore.getState().closePanes(key, "right"),
		},
	];
	const back: ContextMenuItem[] = leaf.view
		? [{ id: "show-in-panel", label: t("split.showInPanel"), onSelect: () => void showInPanel(leaf) }]
		: [];
	return [...open, ...close, ...back];
}

/**
 * Run a layout change that may wait on the Files editor's unsaved edits; when it does, "Discard" runs `retry` (the whole
 * request, the part after the layout change included) in place of the change alone. True when it waits.
 */
async function heldForDiscard(change: () => Promise<void>, retry: () => unknown): Promise<boolean> {
	const before = useUiStore.getState().pendingFileSwitch;
	await change();
	const held = useUiStore.getState().pendingFileSwitch;
	if (held === null || held === before) return false;
	useUiStore.getState().holdUntilDiscard(retry);
	return true;
}

/**
 * "Open {view} beside the session" (the session tab menu, the command palette): the focused tab's view moves into the
 * split beside the pane in focus, and the side panel, if it showed that view, closes (the view has one surface).
 */
export async function openViewBeside(view: PaneView): Promise<void> {
	const before = useTabsStore.getState().split;
	// Held by unsaved edits: once they are discarded the whole request runs again.
	if (
		await heldForDiscard(
			() => useTabsStore.getState().openPaneView(view, "right"),
			() => openViewBeside(view),
		)
	)
		return;
	// Nothing to move: the panel stays as it was.
	if (useTabsStore.getState().split === before) return;
	const ui = useUiStore.getState();
	if (ui.panelVisible && ui.panelTab === view) ui.togglePanel();
}

/**
 * Hand a view pane back to the side panel: the pane goes from the split on screen or a remembered one (its unsaved
 * edits ask first, and "Discard" finishes the hand-back) and the panel shows the view, of the pane's tab while that
 * tab is still on screen, else of the tab in focus.
 */
export async function showInPanel(leaf: SplitLeaf): Promise<void> {
	if (!leaf.view) return;
	const key = leafKey(leaf);
	const placed = (state: ReturnType<typeof useTabsStore.getState>) =>
		[state.split, ...state.rememberedSplits].some(split => split !== null && findSplitLeaf(split, key) !== undefined);
	if (
		await heldForDiscard(
			() => useTabsStore.getState().removePane(key),
			() => showInPanel(leaf),
		)
	)
		return;
	const after = useTabsStore.getState();
	// The pane could not go (main refused the view): the panel stays as it was.
	if (placed(after)) return;
	const onScreen = after.split ? splitTabIds(after.split).includes(leaf.tabId) : false;
	if (onScreen && after.activeTabId !== leaf.tabId) await after.switchTab(leaf.tabId);
	useUiStore.getState().setPanelTab(leaf.view);
}

export function PaneMenuButton({ leaf }: { leaf: SplitLeaf }) {
	const t = useT();
	const [menu, setMenu] = useState<ContextMenuAnchor | null>(null);
	return (
		<>
			<IconButton
				aria-expanded={menu !== null}
				aria-haspopup="menu"
				data-pane-menu=""
				icon={<MoreHorizontal />}
				label={t("split.paneMenu")}
				onClick={event => {
					const rect = event.currentTarget.getBoundingClientRect();
					setMenu({ x: rect.right, y: rect.bottom + 4 });
				}}
				size="sm"
			/>
			{menu && (
				<ContextMenu
					{...menu}
					align="end"
					ariaLabel={t("split.paneMenu")}
					items={paneMenuItems(t, leaf).map(item => ({
						...item,
						onSelect: modifiers => {
							setMenu(null);
							item.onSelect(modifiers);
						},
					}))}
					onClose={() => setMenu(null)}
				/>
			)}
		</>
	);
}

/** A pane's header is its handle: dragged onto another pane's edge it moves there (`movePane`). */
export function paneDragProps(key: string, label: string) {
	return {
		draggable: true,
		onDragStart: (event: DragEvent<HTMLElement>) => {
			// A drag from a control in the header (its menu, its close) is that control's, not the pane's.
			if ((event.target as HTMLElement).closest("button, input, textarea, [role='menu']")) {
				event.preventDefault();
				return;
			}
			event.dataTransfer.effectAllowed = "move";
			event.dataTransfer.setData("text/plain", label);
			hideNativeDragImage(event.dataTransfer);
			window.dispatchEvent(new CustomEvent<PaneDrag | null>("omp:pane-drag", { detail: { key, label } }));
		},
		onDragEnd: () => window.dispatchEvent(new CustomEvent<PaneDrag | null>("omp:pane-drag", { detail: null })),
	};
}

/**
 * The Files editor's unsaved edits are its pane's tab's: closing that tab, or the pane, asks first
 * (`closeRefusal`, `removePanes`) whatever tab the window focuses.
 */
function useFilesPaneOwnsEdits(tabId: string): void {
	const dirty = useUiStore(state => state.fileEditDirty);
	useEffect(() => {
		const ui = useUiStore.getState();
		if (dirty && ui.fileEditTabId !== tabId) ui.setFileEditTabId(tabId);
		else if (!dirty && ui.fileEditTabId === tabId) ui.setFileEditTabId(null);
	}, [dirty, tabId]);
}

function FilesPaneOwner({ tabId }: { tabId: string }) {
	useFilesPaneOwnsEdits(tabId);
	return null;
}

/** A tab's view as a pane: its header (view, session, menu, close) over the side panel's own view of that tab. */
export function ViewPane({
	leaf,
	parts,
	split,
	focused,
	shown = true,
}: {
	leaf: SplitLeaf & { view: PaneView };
	parts: TitleParts;
	split: boolean;
	focused: boolean;
	/** Its slot draws it (false: its host is kept off screen, the Files pane of a split not on screen). */
	shown?: boolean;
}) {
	const t = useT();
	const key = leafKey(leaf);
	const runtime = ensureTabRuntime(leaf.tabId);
	const [actions, setActions] = useState<HTMLDivElement | null>(null);
	const Icon = PANE_VIEW_ICON[leaf.view];
	const label = t(PANE_VIEW_LABEL[leaf.view]);
	return (
		<SessionRuntimeProvider runtime={runtime}>
			<section
				aria-label={t("split.viewPaneLabel", { view: label, title: combinedTitle(parts) })}
				className={cx(
					"omp-view-pane relative flex min-h-0 min-w-0 flex-col overflow-hidden bg-(--sc-surface-sidebar)",
					focused && split && "omp-session-pane--active",
				)}
				data-active={focused ? "true" : "false"}
				data-pane-key={key}
				data-pane-view={leaf.view}
				onPointerDownCapture={() => {
					if (!focused) void useTabsStore.getState().focusPane(key);
				}}
			>
				<header
					className="relative flex h-9 shrink-0 items-center gap-2 border-b border-(--sc-line) pr-1 pl-3 text-sc-sm"
					{...(split ? paneDragProps(key, `${label} · ${combinedTitle(parts)}`) : {})}
				>
					<Icon aria-hidden className="size-(--sc-icon-sm) shrink-0 text-(--sc-text-muted)" />
					<span className="flex min-w-0 flex-1 items-center gap-1" title={split ? t("split.dragPane") : undefined}>
						<span className="shrink-0 font-medium text-(--sc-text)">{label}</span>
						<span aria-hidden className="text-(--sc-text-subtle)">
							·
						</span>
						<SessionTitle parts={parts} titleClassName="text-(--sc-text-muted)" />
					</span>
					<div className="no-drag flex shrink-0 items-center gap-0.5" ref={setActions} />
					{split && <PaneMenuButton leaf={leaf} />}
					{split && (
						<IconButton
							icon={<X />}
							label={t("split.closePane")}
							onClick={() => void useTabsStore.getState().removePane(key)}
							size="sm"
						/>
					)}
				</header>
				{leaf.view === "files" && <FilesPaneOwner tabId={leaf.tabId} />}
				<div className="flex min-h-0 flex-1 flex-col overflow-hidden">
					<PanelActionsContext.Provider value={actions}>
						<ViewPaneShown.Provider value={shown}>
							<PanelViewSlot panelTab={leaf.view} subagent={null} />
						</ViewPaneShown.Provider>
					</PanelActionsContext.Provider>
				</div>
			</section>
		</SessionRuntimeProvider>
	);
}

/**
 * What the side panel shows in place of a view laid out in the split: that view is drawn by one surface at a time
 * (the Files editor's draft, the native Preview view, a terminal's screen), so the panel points to its pane and can
 * take it back.
 */
export function PaneViewElsewhere({ leaf }: { leaf: SplitLeaf & { view: PaneView } }) {
	const t = useT();
	const Icon = PANE_VIEW_ICON[leaf.view];
	return (
		<div
			className="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center"
			data-pane-elsewhere={leaf.view}
		>
			<Icon aria-hidden className="size-(--sc-icon-lg) text-(--sc-text-subtle)" />
			<p className="text-sc-sm text-(--sc-text-muted)">
				{t("split.inWorkspace", { view: t(PANE_VIEW_LABEL[leaf.view]) })}
			</p>
			<div className="flex flex-wrap items-center justify-center gap-2">
				<Button onClick={() => void useTabsStore.getState().focusPane(leafKey(leaf))} size="sm" variant="secondary">
					{t("split.goToPane")}
				</Button>
				<Button onClick={() => void showInPanel(leaf)} size="sm" variant="ghost">
					{t("split.showInPanel")}
				</Button>
			</div>
		</div>
	);
}

/** The focused element a host held as it was taken out of its slot, given back once it is placed again. */
const heldFocus = new WeakMap<HTMLElement, HTMLElement>();

/** One element per pane, kept while the pane is drawn (or retained), whatever slot of the tree holds it. */
export function useRetainedHosts(keys: readonly string[]): (key: string) => HTMLDivElement {
	const hosts = useRef(new Map<string, HTMLDivElement>());
	const kept = keys.join("\n");
	useEffect(() => {
		const live = new Set(kept.split("\n"));
		for (const key of hosts.current.keys()) if (!live.has(key)) hosts.current.delete(key);
	}, [kept]);
	return key => {
		let host = hosts.current.get(key);
		if (!host) {
			host = document.createElement("div");
			host.className =
				"relative grid h-full min-h-0 w-full min-w-0 grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)]";
			host.dataset.paneHost = key;
			hosts.current.set(key, host);
		}
		return host;
	};
}

/**
 * Where a pane's host sits in the tree: the content (a session's transcript and draft, a Files edit, a terminal's
 * screen) is rendered once into the host and the host moves between slots, so moving a pane, splitting beside it or
 * folding the split to one pane never draws it anew (Orca's retained panes). The focus it held comes back with it.
 */
export function PaneSlot({ host, children }: { host: HTMLDivElement; children?: ReactNode }) {
	const holder = useRef<HTMLDivElement>(null);
	useLayoutEffect(() => {
		const element = holder.current;
		if (!element) return;
		element.appendChild(host);
		const focus = heldFocus.get(host);
		heldFocus.delete(host);
		if (focus?.isConnected && host.contains(focus) && document.activeElement !== focus)
			focus.focus({ preventScroll: true });
		return () => {
			const active = document.activeElement;
			if (active instanceof HTMLElement && host.contains(active)) heldFocus.set(host, active);
			if (host.parentNode === element) element.removeChild(host);
		};
	}, [host]);
	return (
		<>
			<div
				className="grid min-h-0 min-w-0 [grid-area:1/1] grid-cols-[minmax(0,1fr)] grid-rows-[minmax(0,1fr)]"
				ref={holder}
			/>
			{children}
		</>
	);
}

/**
 * "Discard" on the confirm a close or a layout change raised: the Files editor's edits are gone, so what waited goes
 * ahead. A tab's close (`holdTabClose`) and any layout change (`holdUntilDiscard`: a pane's close, Exit split view, a
 * drop, Files handed to another tab, Show in side panel) wait here, where the workspace always is, so one held while
 * the side panel is shut still happens.
 */
export function useDiscardFollowUps(): void {
	const discardedForTabClose = useUiStore(s => s.discardedForTabClose);
	const discardedRetry = useUiStore(s => s.discardedRetry);
	useEffect(() => {
		if (discardedForTabClose === null) return;
		useUiStore.setState({ discardedForTabClose: null });
		void useTabsStore.getState().closeTab(discardedForTabClose);
	}, [discardedForTabClose]);
	useEffect(() => {
		if (discardedRetry === null) return;
		useUiStore.setState({ discardedRetry: null });
		void discardedRetry();
	}, [discardedRetry]);
}

/**
 * A file opened while the Files editor is a pane (`ui.filesPaneWanted`): that pane shows it. A pane of the split on
 * screen comes into view where the window draws one pane at a time; one in a split remembered off screen hands the
 * editor back to the side panel, which the open already turned to Files (`ui.ts` `filesShown`).
 */
export function useFilesPaneWanted(single: boolean): void {
	const wanted = useUiStore(s => s.filesPaneWanted);
	const answered = useRef(wanted);
	useEffect(() => {
		if (wanted === answered.current) return;
		answered.current = wanted;
		const tabs = useTabsStore.getState();
		const files = paneViewLeaf(tabs, "files");
		if (!files) return;
		const key = leafKey(files);
		if (!tabs.split || !findSplitLeaf(tabs.split, key)) {
			void tabs.releaseFilesPane();
			return;
		}
		if (single && focusedPaneKey(tabs) !== key) void tabs.focusPane(key);
	}, [wanted, single]);
}
