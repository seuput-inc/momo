/**
 * ⇧⌘A tab overview: searchable list of open tabs (MRU or strip order), the page tabs (a bot group's room, a bot's
 * page) among them, with drag/button reordering and guarded close.
 */

import { ArrowDown, ArrowUp, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useTabListRows } from "../../hooks/use-tab-list-rows";
import { useBotFolderName } from "../../lib/bot-folder-name";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { combinedTitle } from "../../lib/session-title";
import { moveStripItems } from "../../lib/strip-move";
import { closePageTab, focusStripItem } from "../../lib/strip-tabs";
import { performTabClose } from "../../lib/tab-close";
import { useTabHistoryStore } from "../../lib/tab-history";
import { tabSignalPresentation } from "../../lib/tab-signal";
import { isPageTab, mergeStrip, type StripItem, usePageTabs } from "../../stores/page-tabs";
import { tabChipParts, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { EmptyState, IconButton, SearchField, SessionTitle, Tabs } from "../common";
import { usePageTabTitles } from "../layout/page-tab-name";
import { PickerModal, usePickerNav } from "./picker-shell";

export function TabOverviewDialog() {
	const t = useT();
	const open = useUiStore(s => s.tabOverviewOpen);
	const sessions = useTabsStore(s => s.tabs);
	const pages = usePageTabs();
	const pageTitles = usePageTabTitles();
	const tabs = mergeStrip(sessions, pages.tabs, pages.order);
	const listedRowOf = useTabListRows();
	const nameOfBot = useBotFolderName();
	const activeSession = useTabsStore(s => s.activeTabId);
	const activeTabId = useUiStore(s => s.pageTab) ?? activeSession;
	const mru = useTabHistoryStore(s => s.mru);
	const [query, setQuery] = useState("");
	const [sort, setSort] = useState<"recent" | "order">("recent");
	const [dragging, setDragging] = useState<string | null>(null);
	const close = () => useUiStore.setState({ tabOverviewOpen: false });

	const partsOf = (tab: StripItem) =>
		isPageTab(tab) ? (pageTitles.get(tab.id) ?? { title: "" }) : tabChipParts(tab, sessions, listedRowOf);
	const labelOf = (tab: StripItem) => combinedTitle(partsOf(tab));
	const base = sort === "recent" ? mru.flatMap(id => tabs.find(tab => tab.id === id) ?? []) : tabs;
	const listed = [...base, ...tabs.filter(tab => !base.includes(tab))];
	const needle = query.trim().toLowerCase();
	const rows = needle
		? listed.filter(tab => {
				const folder = isPageTab(tab) ? "" : `${tab.cwd} ${nameOfBot(tab.cwd, tab.device) ?? ""}`;
				return `${labelOf(tab)} ${folder}`.toLowerCase().includes(needle);
			})
		: listed;
	const reorderable = sort === "order" && !query.trim();

	const pick = (tabId: string) => {
		close();
		void focusStripItem(tabId);
	};

	const nav = usePickerNav({
		open,
		count: rows.length,
		onSelect: i => {
			const tab = rows[i];
			if (tab) pick(tab.id);
		},
	});

	// biome-ignore lint/correctness/useExhaustiveDependencies: reset on close so reopening starts clean.
	useEffect(() => {
		if (!open) {
			setQuery("");
			nav.setActiveIndex(0);
		}
	}, [open]);

	/** Puts `id` at `position` of the list: after the tab there when it comes from its left, else before it. */
	const moveTo = (id: string, position: number) => {
		const target = tabs[position];
		if (target) void moveStripItems(new Set([id]), target.id, tabs.findIndex(tab => tab.id === id) < position);
	};

	return (
		<PickerModal
			ariaLabel={t("tabOverview.title")}
			header={
				<SearchField
					{...nav.searchProps(query, setQuery, { label: t("tabOverview.search"), resetOnChange: true })}
				/>
			}
			listLabel={t("tabOverview.title")}
			nav={nav}
			onClose={close}
			open={open}
			showOptions={rows.length > 0}
			subHeader={
				<div className="flex items-center justify-between gap-3 px-4 pt-3">
					<span className="text-sc-xs text-(--sc-text-muted)">
						{sort === "order" ? t("tabOverview.orderHint") : null}
					</span>
					<Tabs
						activeId={sort}
						ariaLabel={t("tabOverview.sort")}
						compact
						onChange={id => setSort(id === "order" ? "order" : "recent")}
						tabs={[
							{ id: "recent", label: t("tabOverview.recent") },
							{ id: "order", label: t("tabOverview.order") },
						]}
						variant="segmented"
					/>
				</div>
			}
			wrapperAttr={{ "data-tab-overview": "" }}
		>
			{rows.length === 0 ? (
				<EmptyState size="sm" title={t("tabOverview.noMatch", { query })} />
			) : (
				rows.map((tab, index) => {
					const position = tabs.indexOf(tab);
					return (
						<div
							aria-selected={index === nav.activeIndex}
							className={`group flex min-h-10 items-center gap-2.5 rounded-(--sc-radius-md) px-2.5 py-1 ${
								index === nav.activeIndex ? "bg-(--sc-selected)" : "hover:bg-(--sc-hover)"
							} ${dragging === tab.id ? "opacity-50" : ""}`}
							data-option-index={index}
							data-tab-id={tab.id}
							draggable={reorderable}
							id={nav.optionId(index)}
							key={tab.id}
							onClick={() => pick(tab.id)}
							onDragEnd={() => setDragging(null)}
							onDragOver={e => {
								if (!reorderable || !dragging) return;
								e.preventDefault();
								e.dataTransfer.dropEffect = "move";
							}}
							onDragStart={e => {
								e.dataTransfer.effectAllowed = "move";
								e.dataTransfer.setData("text/plain", tab.id);
								setDragging(tab.id);
							}}
							onDrop={e => {
								e.preventDefault();
								if (dragging && dragging !== tab.id) moveTo(dragging, position);
								setDragging(null);
							}}
							onKeyDown={e => !isImeKeyEvent(e) && e.key === "Enter" && pick(tab.id)}
							onMouseEnter={() => nav.setActiveIndex(index)}
							role="option"
							tabIndex={-1}
						>
							<span className="w-6 shrink-0 text-right text-sc-xs text-(--sc-text-muted) tabular-nums">
								{position < 9 ? position + 1 : ""}
							</span>
							<span className="min-w-0 flex-1">
								<SessionTitle
									className="text-sc-md"
									parts={partsOf(tab)}
									titleClassName="font-medium text-(--sc-text)"
								/>
								{!isPageTab(tab) && (
									<span className="block truncate text-sc-xs text-(--sc-text-muted)">
										{nameOfBot(tab.cwd, tab.device) ?? tab.cwd}
									</span>
								)}
							</span>
							{tab.id === activeTabId && (
								<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{t("tabSwitcher.current")}</span>
							)}
							{reorderable &&
								([-1, 1] as const).map(delta => (
									<IconButton
										disabled={delta < 0 ? position === 0 : position === tabs.length - 1}
										icon={delta < 0 ? <ArrowUp /> : <ArrowDown />}
										key={delta}
										label={t(delta < 0 ? "tabOverview.moveUp" : "tabOverview.moveDown", {
											tab: labelOf(tab),
										})}
										onClick={e => {
											e.stopPropagation();
											moveTo(tab.id, position + delta);
										}}
										size="sm"
									/>
								))}
							<IconButton
								disabled={!isPageTab(tab) && (sessions.length < 2 || tabSignalPresentation(tab, false).running)}
								icon={<X />}
								label={t("tabOverview.close", { title: labelOf(tab) })}
								onClick={e => {
									e.stopPropagation();
									if (!isPageTab(tab)) performTabClose(tab);
									// Unsaved edits: the tab comes into view with its question.
									else if (!closePageTab(tab.id)) close();
								}}
								size="sm"
							/>
						</div>
					);
				})
			)}
		</PickerModal>
	);
}
