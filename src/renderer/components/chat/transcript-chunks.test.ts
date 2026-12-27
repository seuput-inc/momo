import { afterEach, expect, it, vi } from "vitest";
import type { MessagesStore } from "../../stores/messages";
import { deleteSessionRuntime, sessionRuntimeStore } from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import * as web from "../../web/runtime";
import * as tools from "../tools/tool-loader";
import { customMessageCard, preloadRestoredTranscript, transcript } from "./transcript-chunks";

afterEach(() => {
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	vi.useRealTimers();
	deleteSessionRuntime("saved");
	useTabsStore.setState({ activeTabId: null, split: null });
	useUiStore.setState({ destination: "session" });
});

it("warms only visible saved sessions and requests only the renderers they need, in parallel", async () => {
	ensureTabRuntime("saved");
	const messages = sessionRuntimeStore<MessagesStore>("saved", "messages");
	const body = vi.spyOn(transcript, "preload");
	const cards = vi.spyOn(customMessageCard, "preload");
	const registry = vi.spyOn(tools, "preloadToolRegistry");
	useTabsStore.setState({ activeTabId: "saved", split: null });
	await preloadRestoredTranscript();
	expect(body).not.toHaveBeenCalled();
	messages?.setState({ messages: [{ role: "user", content: "Saved question", timestamp: 1 }] });
	useTabsStore.setState({ activeTabId: "empty" });
	await preloadRestoredTranscript();
	useTabsStore.setState({
		split: { axis: "columns", ratio: 0.5, first: { tabId: "empty" }, second: { tabId: "saved" } },
	});
	useUiStore.setState({ destination: "board" });
	await preloadRestoredTranscript();
	expect(body).not.toHaveBeenCalled();
	useUiStore.setState({ destination: "session" });
	const held = Promise.withResolvers<never>();
	body.mockImplementationOnce(() => held.promise);
	const ready = preloadRestoredTranscript();
	expect(body).toHaveBeenCalledTimes(1);
	expect(cards).not.toHaveBeenCalled();
	expect(registry).not.toHaveBeenCalled();
	held.reject(new Error("dropped link"));
	await ready;

	messages?.setState({
		messages: [
			{ role: "custom", customType: "advisor", content: "Note", timestamp: 2 },
			{
				role: "assistant",
				content: [{ type: "toolCall", id: "t", name: "bash", arguments: { command: "pwd" } }],
				timestamp: 3,
			},
		],
	});
	vi.useFakeTimers();
	vi.stubGlobal("navigator", { serviceWorker: { controller: {} } });
	vi.spyOn(web, "webRuntime").mockReturnValue({} as web.WebRuntime);
	const offline = Promise.withResolvers<never>();
	for (const load of [body, cards, registry]) load.mockImplementationOnce(() => offline.promise);
	const waiting = preloadRestoredTranscript();
	expect(body).toHaveBeenCalledTimes(2);
	expect(cards).toHaveBeenCalledTimes(1);
	expect(registry).toHaveBeenCalledTimes(1);
	await vi.advanceTimersByTimeAsync(100);
	await waiting;
	offline.reject(new Error("offline"));
});
