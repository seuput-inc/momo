import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { sessionRun } from "../../lib/session-run";
import { deleteSessionRuntime } from "../../stores/session-runtime-context";
import { createTabRuntime } from "../../stores/tab-runtime";
import { useToastStore } from "../../stores/toast";
import { applyModelSelection } from "../../stores/turn-selection";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import { SessionPeekSheet } from "./SessionPeekSheet";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const tab = { id: "peek", kind: "agent", cwd: "/repo", status: "ready", unreadDone: false } as const;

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
			<SessionPeekSheet
				card={{
					key: "peek",
					tab,
					sessionPath: "/repo/test",
					cwd: tab.cwd,
					chat: false,
					lane: "idle",
					run: sessionRun(undefined),
					agents: 0,
					at: 1,
				}}
				title={{ title: "Test" }}
				onOpen={vi.fn()}
				onClose={vi.fn()}
			/>,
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
