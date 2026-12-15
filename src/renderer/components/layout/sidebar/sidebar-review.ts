import { useMemo } from "react";
import type { AgentReviewItem } from "../../../../shared/agent-control";
import { useAgentReviewStore } from "../../../stores/agent-review";
import { reviewKey } from "./sidebar-family";

/** A child can open in another tab or window, so both lists look it up by computer and session file. */
export function useSidebarReviews() {
	const reviewByTab = useAgentReviewStore(s => s.byTab);
	const reviewOfPath = useMemo(() => {
		const index = new Map<string, AgentReviewItem>();
		for (const items of Object.values(reviewByTab)) {
			for (const item of items) {
				if (item.sessionPath) index.set(reviewKey(item.device, item.sessionPath), item);
			}
		}
		return index;
	}, [reviewByTab]);
	return { reviewByTab, reviewOfPath };
}
