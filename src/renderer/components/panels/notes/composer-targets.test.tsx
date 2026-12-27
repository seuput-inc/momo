import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { useTabsStore } from "../../../stores/tabs";
import { createDomRoot, mountWithI18n } from "../../../test-support/dom-fixture";
import { useComposerTargetItems } from "./composer-targets";

const { document, window, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });

const pick = vi.fn();
let items: ReturnType<typeof useComposerTargetItems> = [];

function Targets({ tabId }: { tabId: string }) {
	items = useComposerTargetItems(tabId, pick);
	return null;
}

it("offers notes to open sessions from bot Home and keeps creating sessions from a worker", async () => {
	const { container, root } = createDomRoot(document as unknown as Document, createRoot);
	useTabsStore.setState({
		activeTabId: "home",
		tabs: [
			{ id: "home", botChatId: "maple", cwd: "/bot", status: "ready", kind: "agent", unreadDone: false },
			{ id: "worker", openedBy: "home", cwd: "/repo", status: "ready", kind: "agent", unreadDone: false },
		],
	});
	try {
		await mountWithI18n(root, <Targets tabId="home" />);
		expect(items.map(item => item.id)).toEqual(["this", "tab:worker"]);
		for (const item of items) item.onSelect();
		expect(pick.mock.calls).toEqual([[{ tabId: "home" }], [{ tabId: "worker" }]]);
		await mountWithI18n(root, <Targets tabId="worker" />);
		expect(items.map(item => item.id)).toEqual(["this", "tab:home", "new"]);
		items.at(-1)?.onSelect();
		expect(pick).toHaveBeenLastCalledWith({ newSessionFrom: "worker" });
	} finally {
		await act(async () => root.unmount());
		container.remove();
		useTabsStore.setState({ tabs: [], activeTabId: null });
	}
});
