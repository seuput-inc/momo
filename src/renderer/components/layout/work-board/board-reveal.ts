import { useEffect, useRef, useState } from "react";
import { useRuntimeTabId } from "../../../stores/session-runtime-context";
import { useTabsStore } from "../../../stores/tabs";
import { useUiStore } from "../../../stores/ui";

/**
 * The reveal this pane has still to show (`revealWorkBoard`: the composer chip's or the dock's "show the run"), as a
 * figure that moves once per reveal meant for this pane's tab; 0 before any. The store closes the side panel for a
 * reveal, so one this mount has not shown yet (`shown`) is taken when it mounts.
 */
export function useBoardReveal(): number {
	const reveal = useUiStore(state => state.workBoardReveal);
	const runtimeTabId = useRuntimeTabId();
	const activeTabId = useTabsStore(state => state.activeTabId);
	const tabId = runtimeTabId ?? activeTabId;
	const [shown, setShown] = useState(0);
	const seenReveal = useRef(reveal && !reveal.shown ? 0 : (reveal?.seq ?? 0));
	useEffect(() => {
		if (!reveal || reveal.seq === seenReveal.current) return;
		seenReveal.current = reveal.seq;
		if (reveal.tabId !== null && reveal.tabId !== tabId) return;
		setShown(reveal.seq);
		if (!reveal.shown) useUiStore.setState({ workBoardReveal: { ...reveal, shown: true } });
	}, [reveal, tabId]);
	return shown;
}
