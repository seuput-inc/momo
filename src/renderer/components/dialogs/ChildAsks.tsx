/** Renders a hidden child session's blocking prompt card in its opener's ask dock. */
import { useEffect, useMemo, useState } from "react";
import { useT } from "../../lib/i18n";
import { TabRuntimeProvider } from "../../lib/tab-runtime-provider";
import { type ExtensionUiStore, useExtensionUiStore } from "../../stores/extension-ui";
import { onSessionRuntimesChange, sessionRuntimeStore } from "../../stores/session-runtime-context";
import { useTabsStore, visibleTabIds } from "../../stores/tabs";
import { ChildAskCard, isDialogRequest } from "./ExtensionDialog";
import { ForeignPrompt } from "./prompt/ask-dock";

function asksFor(tabId: string): boolean {
	const store = sessionRuntimeStore<ExtensionUiStore>(tabId, "extensionUi")?.getState();
	return (
		store?.pendingRequests.some(req => isDialogRequest(req) && !Object.hasOwn(store.loginRequestIds, req.id)) ?? false
	);
}

/** The first of `tabIds` whose session waits on a card of its own. */
export function useFirstAsking(tabIds: readonly string[]): string | null {
	const key = tabIds.join("\u0000");
	const [asking, setAsking] = useState<string | null>(null);
	useEffect(() => {
		const ids = key ? key.split("\u0000") : [];
		let stops: (() => void)[] = [];
		const read = () => setAsking(ids.find(asksFor) ?? null);
		const attach = () => {
			for (const stop of stops) stop();
			stops = ids.flatMap(id => {
				const store = sessionRuntimeStore<ExtensionUiStore>(id, "extensionUi");
				return store ? [store.subscribe(read)] : [];
			});
			read();
		};
		attach();
		const offRegistry = onSessionRuntimesChange(attach);
		return () => {
			offRegistry();
			for (const stop of stops) stop();
		};
	}, [key]);
	return asking;
}

export function useChildAsking(openerTabId: string): string | null {
	const children = useTabsStore(state => {
		const shown = visibleTabIds(state);
		return state.tabs
			.filter(tab => tab.openedBy === openerTabId && !shown.includes(tab.id))
			.map(tab => tab.id)
			.join("\n");
	});
	return useFirstAsking(useMemo(() => (children ? children.split("\n") : []), [children]));
}

export function ChildAsks({ openerTabId }: { openerTabId: string }) {
	const t = useT();
	const ownCard = useExtensionUiStore(state => state.pendingRequests.some(isDialogRequest));
	const asking = useChildAsking(openerTabId);
	const title = useTabsStore(state => {
		const tab = state.tabs.find(entry => entry.id === asking);
		return tab?.title || tab?.task || t("sidebar.untitled");
	});
	const foreign = useMemo(() => ({ dockTabId: openerTabId, from: title }), [openerTabId, title]);
	if (!asking || ownCard) return null;
	return (
		<ForeignPrompt.Provider value={foreign}>
			<TabRuntimeProvider tabId={asking}>
				<ChildAskCard />
			</TabRuntimeProvider>
		</ForeignPrompt.Provider>
	);
}
