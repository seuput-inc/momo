import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, expect, it, vi } from "vitest";
import type { MessagesStore } from "../stores/messages";
import { deleteSessionRuntime, sessionRuntimeStore } from "../stores/session-runtime-context";
import { ensureTabRuntime } from "../stores/tab-runtime";
import { useTabsStore } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import * as web from "../web/runtime";
import type { WsConnectionState } from "../web/ws-transport";
import * as chunks from "./chunk-load";
import { I18nProvider } from "./i18n";
import { loadWordFade, MarkdownRenderer, preloadRestoredMarkdown, prewarmMarkdown } from "./markdown";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
let root: Root | undefined;

afterEach(async () => {
	await act(async () => root?.unmount());
	document.body.replaceChildren();
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	vi.useRealTimers();
	deleteSessionRuntime("saved");
	useTabsStore.setState({ activeTabId: null, split: null });
	useUiStore.setState({ destination: "session" });
});

it("leaves a hidden transcript cold and keeps visible rows and streaming words through an offline boot", async () => {
	// A full-detail row loads the word fade even when the only content so far is a tool.
	await loadWordFade();
	vi.useFakeTimers();
	vi.stubGlobal("navigator", { serviceWorker: { controller: {} } });
	ensureTabRuntime("saved");
	sessionRuntimeStore<MessagesStore>("saved", "messages")?.setState({
		messages: [{ role: "user", content: [{ type: "text", text: "saved" }], timestamp: 1 }],
	});
	const connection = new Set<(state: WsConnectionState) => void>();
	vi.spyOn(web, "webRuntime").mockReturnValue({
		onConnectionState: listener => {
			connection.add(listener);
			return () => {
				connection.delete(listener);
			};
		},
	} as web.WebRuntime);
	const offline = Promise.withResolvers<never>();
	const load = vi.spyOn(chunks, "loadChunk").mockImplementationOnce(() => offline.promise);

	useTabsStore.setState({ activeTabId: "empty", split: null });
	await preloadRestoredMarkdown();
	expect(load).not.toHaveBeenCalled();
	useTabsStore.setState({
		split: { axis: "columns", ratio: 0.5, first: { tabId: "empty" }, second: { tabId: "saved" } },
	});
	useUiStore.setState({ destination: "board" });
	await preloadRestoredMarkdown();
	expect(load).not.toHaveBeenCalled();
	useUiStore.setState({ destination: "session" });
	const boot = preloadRestoredMarkdown();
	expect(load).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(100);
	await boot;

	const container = document.createElement("div");
	document.body.appendChild(container);
	root = createRoot(container as unknown as globalThis.Element);
	const rows = (tail: string) => (
		<I18nProvider>
			<MarkdownRenderer content={'**saved**\n<img src="https://example.com/x">'} userText />
			<MarkdownRenderer content={tail} streaming fadeFrom={0} />
		</I18nProvider>
	);
	await act(async () => root?.render(rows("streaming")));
	const original = [...container.querySelectorAll(".markdown-body")];
	expect(original).toHaveLength(2);
	expect(original[0].textContent).toContain("**saved**");
	expect(original[1].textContent).toBe("streaming");
	expect(container.querySelector("img")).toBeNull();
	expect(connection.size).toBe(1);
	prewarmMarkdown("older reply");
	expect(load).toHaveBeenCalledTimes(1);

	await act(async () => {
		offline.reject(new TypeError("Importing a module script failed."));
		root?.render(rows("**latest**"));
	});
	expect(original[1].textContent).toBe("**latest**");
	await act(async () => {
		for (const listener of connection) listener("open");
		await vi.dynamicImportSettled();
	});
	expect(load).toHaveBeenCalledTimes(2);
	expect(connection.size).toBe(0);
	expect(container.querySelector("img")).toBeNull();
	expect(container.querySelectorAll(".markdown-body")[0]).toBe(original[0]);
	expect(container.querySelectorAll(".markdown-body")[1]).toBe(original[1]);
	expect(original[0].querySelector("strong")?.textContent).toBe("saved");
	expect(original[1].querySelector("strong")?.textContent).toBe("latest");
	expect(original[1].querySelector("[data-word]")?.textContent).toBe("latest");
	expect(renderToStaticMarkup(<MarkdownRenderer content="**ready**" />)).toContain("<strong>ready</strong>");
});
