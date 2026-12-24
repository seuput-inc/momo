/** ⌃⇥ MRU tab switcher overlay; releasing ⌃ or pressing Enter focuses the chosen tab. */

import { useEffect, useId, useState } from "react";
import { create } from "zustand";
import { useTabListRows } from "../../hooks/use-tab-list-rows";
import { useT } from "../../lib/i18n";
import { isImeKeyEvent } from "../../lib/ime";
import { focusStripItem } from "../../lib/strip-tabs";
import { useTabHistoryStore } from "../../lib/tab-history";
import { usePageTabs } from "../../stores/page-tabs";
import { tabChipParts, useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { Modal, OptionRow, SessionTitle } from "../common";
import { usePageTabTitles } from "../layout/page-tab-name";

export const useTabSwitcherStore = create<{ step: 1 | -1 }>()(() => ({ step: 1 }));
const initialPick = (count: number, step: 1 | -1) => (step > 0 ? Math.min(1, count - 1) : count - 1);
const closeTabSwitcher = () => useUiStore.setState({ tabSwitcherOpen: false });

export function TabSwitcher() {
	const t = useT();
	const open = useUiStore(state => state.tabSwitcherOpen);
	const step = useTabSwitcherStore(state => state.step);
	const tabs = useTabsStore(state => state.tabs);
	const listedRowOf = useTabListRows();
	const mru = useTabHistoryStore(state => state.mru);
	const pageTitles = usePageTabTitles();
	const ordered = mru.flatMap(id => {
		const tab = tabs.find(entry => entry.id === id);
		const parts = tab ? tabChipParts(tab, tabs, listedRowOf) : pageTitles.get(id);
		return parts ? { id, parts } : [];
	});
	const activeTabId = useTabsStore(state => state.activeTabId);
	const current = useUiStore(state => state.pageTab) ?? activeTabId;
	const [moved, setMoved] = useState<number | null>(null);
	const index = moved ?? initialPick(ordered.length, step);
	const listId = useId();

	useEffect(() => {
		if (!open) setMoved(null);
	}, [open]);

	useEffect(() => {
		const commit = () => {
			if (!useUiStore.getState().tabSwitcherOpen) return;
			const target = document.querySelector<HTMLElement>(`#${CSS.escape(listId)} [aria-selected="true"]`);
			closeTabSwitcher();
			const liveTabs = [...useTabsStore.getState().tabs, ...usePageTabs.getState().tabs];
			const order = useTabHistoryStore.getState().mru.filter(id => liveTabs.some(tab => tab.id === id));
			const tabId = target?.dataset.tabId ?? order[initialPick(order.length, useTabSwitcherStore.getState().step)];
			if (tabId) void focusStripItem(tabId);
		};
		const onKeyDown = (event: KeyboardEvent) => {
			if (!useUiStore.getState().tabSwitcherOpen) return;
			const count = Number(document.getElementById(listId)?.dataset.count ?? 0);
			if (count === 0) return;
			const move = (delta: number) => {
				event.preventDefault();
				event.stopPropagation();
				setMoved(
					current =>
						((current ?? initialPick(count, useTabSwitcherStore.getState().step)) + delta + count) % count,
				);
			};
			if (event.key === "Tab") move(event.shiftKey ? -1 : 1);
			else if (event.key === "ArrowDown" || event.key === "ArrowUp") move(event.key === "ArrowDown" ? 1 : -1);
			else if (event.key === "Enter" && !isImeKeyEvent(event)) {
				event.preventDefault();
				commit();
			}
		};
		const onKeyUp = (event: KeyboardEvent) => {
			if (event.key === "Control") commit();
		};
		window.addEventListener("keydown", onKeyDown, true);
		window.addEventListener("keyup", onKeyUp, true);
		return () => {
			window.removeEventListener("keydown", onKeyDown, true);
			window.removeEventListener("keyup", onKeyUp, true);
		};
	}, [listId]);

	return (
		<Modal
			ariaLabel={t("tabSwitcher.title")}
			bodyClassName="p-1.5"
			chromeless
			onClose={closeTabSwitcher}
			open={open}
			placement="top"
			size="sm"
		>
			<div aria-label={t("tabSwitcher.title")} data-count={ordered.length} id={listId} role="listbox">
				{ordered.map((tab, position) => (
					<OptionRow
						active={position === index}
						data-tab-id={tab.id}
						key={tab.id}
						onClick={() => {
							closeTabSwitcher();
							void focusStripItem(tab.id);
						}}
						onMouseEnter={() => setMoved(position)}
						size="sm"
					>
						<SessionTitle className="flex-1 text-sc-md text-(--sc-text)" parts={tab.parts} />
						{tab.id === current && (
							<span className="shrink-0 text-sc-xs text-(--sc-text-muted)">{t("tabSwitcher.current")}</span>
						)}
					</OptionRow>
				))}
			</div>
		</Modal>
	);
}
