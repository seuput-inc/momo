import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { translate } from "../../lib/i18n";
import { sessionRun } from "../../lib/session-run";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import {
	deleteSessionRuntime,
	SessionRuntimeProvider,
	setFocusedSessionRuntime,
} from "../../stores/session-runtime-context";
import { createTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { applyModelSelection } from "../../stores/turn-selection";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import type { BoardCard } from "./board-cards";
import { SessionPeekSheet } from "./SessionPeekSheet";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const tab = { id: "peek", kind: "agent", cwd: "/repo", status: "ready", unreadDone: false } as const;

const card: BoardCard = {
	key: "peek",
	sessionPath: "/s/A.jsonl",
	cwd: tab.cwd,
	chat: false,
	lane: "idle",
	run: sessionRun(undefined),
	agents: 0,
	at: 1,
};

afterEach(() => {
	deleteSessionRuntime(tab.id);
	useToastStore.setState({ toasts: [] });
	Reflect.deleteProperty(window, "omp");
});

it.each([true, false])("waits for the peek tab's model selection before sending (accepted=%s)", async accepted => {
	const commandForTab = vi.fn(async () => ({ success: true }));
	Reflect.set(window, "omp", { rpc: { commandForTab }, sessions: { messages: async () => [] } });
	createTabRuntime(tab.id);
	const { root, container } = createDomRoot(document, createRoot);
	const receipt = Promise.withResolvers<boolean>();
	try {
		await mountWithI18n(
			root,
			<SessionPeekSheet card={{ ...card, tab }} title={{ title: "Test" }} onOpen={vi.fn()} onClose={vi.fn()} />,
		);
		const input = document.querySelector<HTMLInputElement>("[data-board-send]")!;
		const props = Object.keys(input).find(key => key.startsWith("__reactProps$"))!;
		const type = (value: string) => act(async () => Reflect.get(input, props).onChange({ target: { value } }));
		await type("keep");
		expect(input.value).toBe("keep");
		const selection = applyModelSelection(tab.id, () => receipt.promise);
		const submit = () => dispatch(input.closest("form")!, new Event("submit", { bubbles: true, cancelable: true }));
		await submit();
		expect(commandForTab).not.toHaveBeenCalled();
		if (accepted) await type("next draft");
		await act(async () => {
			receipt.resolve(accepted);
			await selection;
		});
		if (!accepted) {
			expect(commandForTab).not.toHaveBeenCalled();
			expect(input.value).toBe("keep");
			await applyModelSelection(tab.id, async () => true);
			await submit();
		}
		expect(commandForTab).toHaveBeenCalledOnce();
		expect(commandForTab.mock.calls[0]).toMatchObject([
			tab.id,
			{ type: "prompt", message: "keep", streamingBehavior: "steer" },
			undefined,
		]);
		expect(input.value).toBe(accepted ? "next draft" : "");
	} finally {
		await act(async () => {
			receipt.resolve(false);
			root.unmount();
		});
		container.remove();
	}
});

it.each([
	["previous", false],
	["previous", true],
	["board", false],
	["board", true],
] as const)(
	"never retries a stored %s failure on the active tab (streaming=%s, #881)",
	async (surface, isStreaming) => {
		const commandForTab = vi.fn(async () => ({ success: true }));
		const command = vi.fn(async () => ({ success: true }));
		const messages = vi.fn(async () => [
			{ role: "user", content: "Earlier prompt", timestamp: 1 },
			{
				role: "assistant",
				content: [
					{ type: "toolCall", id: "edit", name: "edit", arguments: { path: "example.ts" } },
					{
						type: "toolCall",
						id: "install",
						name: "momo_app",
						arguments: { action: "extensions.install_mcp", args: { name: "test" } },
					},
				],
			},
			{
				role: "toolResult",
				toolCallId: "edit",
				toolName: "edit",
				content: "Updated",
				details: { diff: "+1 example" },
			},
			{ role: "toolResult", toolCallId: "install", toolName: "momo_app", content: "needs a sign-in" },
			{ role: "bashExecution", command: "echo earlier", running: true, timestamp: 2 },
			{
				role: "assistant",
				content: "[note](local://note)\n\n```sh\necho earlier\n```",
				timestamp: 3,
				stopReason: "error",
				errorMessage: "Request timed out",
			},
		]);
		Reflect.set(window, "omp", { rpc: { commandForTab, command }, sessions: { messages } });
		const active = createTabRuntime(tab.id);
		const { tabs, activeTabId } = useTabsStore.getState();
		useTabsStore.setState({ tabs: [{ ...tab, sessionPath: "/s/B.jsonl" }], activeTabId: tab.id });
		setFocusedSessionRuntime(tab.id);
		useMessagesStore.setState({ messages: [{ role: "user", content: "Only B", timestamp: 3 }] });
		useSessionStore.setState({ isStreaming, sessionId: "B", status: "ready" });
		const { root, container } = createDomRoot(document, createRoot);
		try {
			await mountWithI18n(
				root,
				<SessionRuntimeProvider runtime={active}>
					{surface === "board" ? (
						<SessionPeekSheet card={card} title={{ title: "A" }} onClose={vi.fn()} onOpen={vi.fn()} />
					) : (
						<SessionPeekSheet card={{ sessionPath: card.sessionPath }} title={{ title: "A" }} onClose={vi.fn()} />
					)}
				</SessionRuntimeProvider>,
			);
			expect(messages).toHaveBeenCalledExactlyOnceWith("/s/A.jsonl", undefined);
			const sheet = document.querySelector('[data-board-peek-sheet="/s/A.jsonl"]')!;
			expect(sheet.textContent).toContain("Earlier prompt");
			const error = sheet.querySelector(".omp-message-error")!;
			expect(error.textContent).toContain(translate("turnError.timeout.title"));
			const retry = [...error.querySelectorAll("button")].find(
				button => button.textContent === translate("turnError.action.retry"),
			);
			if (retry) await dispatch(retry, new Event("click", { bubbles: true }));
			const changes = sheet.querySelector('[data-work-finding="changes"]')!;
			await dispatch(changes, new Event("click", { bubbles: true }));
			expect(commandForTab).not.toHaveBeenCalled();
			expect(command).not.toHaveBeenCalled();
			expect(retry).toBeUndefined();
			expect(sheet.textContent).toContain("note");
			expect(sheet.querySelector('a[href="local://note"]')).toBeNull();
			expect(sheet.querySelector('[data-tool-call-id="edit"]')).toBeTruthy();
			expect(sheet.querySelector('[data-tool-call-id="install"]')).toBeTruthy();
			expect(sheet.querySelector('[data-run-bot-cards], [data-bot-card="toolsAdded"]')).toBeNull();
			expect(error.textContent).not.toContain(translate("turnError.action.changeModel"));
			expect(sheet.querySelector(`[aria-label="${translate("chat.branchFromHere")}"]`)).toBeNull();
			expect(sheet.querySelector(`[aria-label="${translate("addToChat.label")}"]`)).toBeNull();
			expect(sheet.querySelector(`[aria-label="${translate("codeblock.runInTerminal")}"]`)).toBeNull();
			expect(sheet.querySelector(".omp-execution-turn button")).toBeNull();
			expect(sheet.querySelector(`[aria-label="${translate("chat.copyMessage")}"]`)).toBeTruthy();
		} finally {
			await act(async () => root.unmount());
			useTabsStore.setState({ tabs, activeTabId });
			container.remove();
		}
	},
);
