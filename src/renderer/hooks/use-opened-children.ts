import { useEffect, useMemo } from "react";
import { useShallow } from "zustand/react/shallow";
import {
	isOpenedChild,
	type OpenedChildCounts,
	type OpenedChildRow,
	openedChildCounts,
	openedChildRows,
} from "../components/layout/work-board/opened-children";
import { ensureAgentReviewSubscription, useAgentReviewItems } from "../stores/agent-review";
import { ensureClosedChildren, useClosedChildrenStore } from "../stores/closed-children";
import { useRemoteStore } from "../stores/remote";
import { type SessionTab, useTabsStore } from "../stores/tabs";

const NONE: readonly OpenedChildRow[] = [];
const NO_TABS: readonly SessionTab[] = [];

/**
 * The sessions `tabId`'s agent opened, as rows (`openedChildRows`). Reads the stores the sidebar already fills (tabs,
 * the review queue main pushes on every child's activity, the closed list); nothing polls.
 */
export function useOpenedChildren(tabId: string | null): {
	rows: readonly OpenedChildRow[];
	counts: OpenedChildCounts;
} {
	// The parent's tab and the tabs it opened, the same array while they are the same objects: another tab's status
	// changing (a worker of another session, a background chat) renders nothing that reads these rows (the title bar's
	// status, the window title).
	const family = useTabsStore(
		useShallow(state => {
			const parent = tabId ? state.tabs.find(tab => tab.id === tabId) : undefined;
			return parent ? [parent, ...state.tabs.filter(tab => isOpenedChild(tab, parent))] : NO_TABS;
		}),
	);
	const review = useAgentReviewItems(tabId);
	const closed = useClosedChildrenStore(state => state.rows);
	const hosts = useRemoteStore(state => state.state?.hosts);
	useEffect(() => {
		ensureAgentReviewSubscription();
		ensureClosedChildren();
	}, []);
	return useMemo(() => {
		const [parent] = family;
		const rows = parent
			? openedChildRows({
					parent,
					tabs: family,
					review: new Map(review.map(item => [item.tabId, item])),
					closed,
					deviceName: id => hosts?.find(host => host.deviceId === id)?.name ?? id,
				})
			: NONE;
		return { rows, counts: openedChildCounts(rows) };
	}, [family, review, closed, hosts]);
}
