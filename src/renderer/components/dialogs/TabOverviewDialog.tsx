/**
 * ⇧⌘A tab overview: searchable list of open tabs (MRU or strip order) with
 * drag/button reordering and guarded close.
 */

import { ArrowDown, ArrowUp, X } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { useTabListRows } from "../../hooks/use-tab-list-rows";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { combinedTitle } from "../../lib/session-title";
import { performTabClose } from "../../lib/tab-close";
import { useTabHistoryStore } from "../../lib/tab-history";
import { tabSignalPresentation } from "../../lib/tab-signal";
import { focusSessionTab, type SessionTab, tabChipParts, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { EmptyState, IconButton, SearchField, SessionTitle, Tabs } from "../common";
import { PickerModal, usePickerNav } from "./picker-shell";

export function TabOverviewDialog() {
	const t = useT();
	const open = useUiStore(s => s.tabOverviewOpen);
	const tabs = useTabsStore(s => s.tabs);
	const listedRowOf = useTabListRows();
	const activeTabId = useTabsStore(s => s.activeTabId);
	const mru = useTabHistoryStore(s => s.mru);
	const [query, setQuery] = useState("");
	const [sort, setSort] = useState<"recent" | "order">("recent");
	const [dragging, setDragging] = useState<string | null>(null);
	const close = () => useUiStore.setState({ tabOverviewOpen: false });

	const partsOf = (tab: SessionTab) => tabChipParts(tab, tabs, listedRowOf);
	const labelOf = (tab: SessionTab) => combinedTitle(partsOf(tab));
	const rows = useMemo(() => {
		const base = sort === "recent" ? mru.flatMap(id => tabs.find(tab => tab.id === id) ?? []) : tabs;
		const listed = [...base, ...tabs.filter(tab => !base.includes(tab))];
		const needle = query.trim().toLowerCase();
		return needle
			? listed.filter(tab =>
					`${combinedTitle(tabChipParts(tab, tabs, listedRowOf))} ${tab.cwd}`.toLowerCase().includes(needle),
				)
			: listed;
	}, [sort, mru, tabs, query, listedRowOf]);
	const reorderable = sort === "order" && !query.trim();

	const pick = (tabId: string) => {
		close();
		void focusSessionTab(tabId);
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

	const move = (tab: SessionTab, delta: number) =>
		void useTabsStore.getState().moveTab(tab.id, tabs.indexOf(tab) + delta);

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
								if (dragging && dragging !== tab.id) void useTabsStore.getState().moveTab(dragging, position);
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
								<span className="block truncate text-sc-xs text-(--sc-text-muted)">{tab.cwd}</span>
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
											move(tab, delta);
										}}
										size="sm"
									/>
								))}
							<IconButton
								disabled={tabs.length < 2 || tabSignalPresentation(tab, false).running}
								icon={<X />}
								label={t("tabOverview.close", { title: labelOf(tab) })}
								onClick={e => {
									e.stopPropagation();
									performTabClose(tab);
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
