/**
 * The composer's run-state wiring: the Esc hint under the field (Esc again to stop), Stop busy while a stop is
 * in flight, the placeholder priority (blocked > editing queued > steer > idle), Edit queued, where the field holds a
 * queued message (out of stock's queue, held by the core) and Save / Cancel / Esc queue it back, and the queue the core
 * kept from an omp that went, which comes back into the restored tray and is never sent by itself.
 */
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RpcQueuedMessage } from "../../../../shared/rpc-types";
import type * as ShellMode from "../../../hooks/use-shell-mode";
import { resetHardwareKeyboardForTests } from "../../../lib/hardware-keyboard";
import { translate } from "../../../lib/i18n";
import { restoreAbortedQueue } from "../../../lib/messages";
import { useComposerStore } from "../../../stores/composer";
import { useExtensionUiStore } from "../../../stores/extension-ui";
import { useMessagesStore } from "../../../stores/messages";
import { useQueueStore } from "../../../stores/queue";
import { useSessionStore } from "../../../stores/session";
import {
	cleanup,
	findTextarea,
	flush,
	mount as mountInputArea,
	placeholder,
	press,
	propsOf,
	type QueueOptions,
	typeInto,
} from "./InputArea.test-harness";

/** The input the shell reports: touch (a phone or tablet) or none (the desktop). */
const input = vi.hoisted(() => ({ current: null as "touch" | null }));
vi.mock("../../../hooks/use-shell-mode", async importOriginal => ({
	...(await importOriginal<typeof ShellMode>()),
	useShellInput: () => input.current,
}));

const image = {
	content: { type: "image" as const, data: "AA==", mimeType: "image/png" },
	preview: "data:image/png;base64,AA==",
};

function fieldValue(): string {
	return findTextarea().value;
}

function button(label: string): Element | null {
	return document.querySelector(`button[aria-label="${label}"]`);
}

function queued(id: string, text: string): RpcQueuedMessage {
	return { id, text, editable: true, timestamp: 1 };
}

function mount(queue: QueueOptions = {}) {
	return mountInputArea({ queue });
}

beforeEach(() => {
	input.current = null;
	resetHardwareKeyboardForTests();
});

afterEach(cleanup);

describe("Esc and Stop in the composer", () => {
	it("takes a withdrawn steer back out of chat when Stop restores it", async () => {
		await mount({ streaming: true });
		await typeInto("please pause");
		await press("Enter");
		await flush();
		expect(useMessagesStore.getState().liveMessages).toMatchObject([{ optimistic: true, steering: true }]);
		await act(async () =>
			restoreAbortedQueue(useComposerStore.getState(), { steering: [{ text: "please pause" }], followUp: [] }),
		);
		expect(useComposerStore.getState().restoredQueue).toMatchObject([{ text: "please pause" }]);
		expect(useMessagesStore.getState().liveMessages).toEqual([]);
	});

	it("shows Press Esc again to stop while the first Esc of a stop waits, and drops it with an edit", async () => {
		await mount({ streaming: true });
		await typeInto("my draft");
		expect(document.querySelector("[data-stop-hint]")).toBeNull();
		await act(async () => useComposerStore.getState().armStop());
		expect(document.querySelector("[data-stop-hint]")?.textContent).toBe(
			"Press Esc again to stop the turn. Your draft stays.",
		);
		await typeInto("my draft!");
		expect(document.querySelector("[data-stop-hint]")).toBeNull();
	});

	it("keeps Stop busy and inert until the turn ends", async () => {
		await mount({ streaming: true });
		const stop = button("Stop");
		expect(stop?.hasAttribute("disabled")).toBe(false);
		await act(async () => useComposerStore.getState().setStopping(true));
		const busy = button("Stop");
		expect(busy?.hasAttribute("disabled")).toBe(true);
		expect(busy?.getAttribute("aria-busy")).toBe("true");
		await act(async () => useComposerStore.getState().setStopping(false));
		expect(button("Stop")?.hasAttribute("disabled")).toBe(false);
	});
});

describe("⌘↵ on an empty field", () => {
	it("steers the first follow-up into the running turn, as its row's Steer now does", async () => {
		const { prompt } = await mount({ streaming: true, followUp: [queued("f1", "first"), queued("f2", "second")] });
		const queueMove = vi.fn(async () => ({ type: "response", command: "queue_move", success: true }));
		Object.assign(window.omp.rpc, { queueMove });
		const result = await press("Enter", { metaKey: true });
		expect(result.prevented).toBe(true);
		await flush();
		expect(queueMove.mock.calls).toEqual([["f1", Number.MAX_SAFE_INTEGER, "steering"]]);
		expect(useQueueStore.getState().steering.map(item => item.id)).toEqual(["f1"]);
		expect(prompt).not.toHaveBeenCalled();
	});

	it("resumes what a Stop held once no turn runs, and plain Enter still does nothing", async () => {
		const { prompt } = await mount();
		await act(async () =>
			restoreAbortedQueue(useComposerStore.getState(), { steering: [{ text: "held one" }], followUp: [] }),
		);
		expect(useComposerStore.getState().restoredQueue).toHaveLength(1);
		await press("Enter");
		await flush();
		expect(prompt).not.toHaveBeenCalled();
		await press("Enter", { ctrlKey: true });
		await flush();
		expect(prompt).toHaveBeenCalledWith("held one", undefined, "followUp");
	});
});

describe("the field's placeholder, by priority", () => {
	it("invites a message during a run and restores the idle prompt afterwards", async () => {
		await mount({ streaming: true });
		expect(placeholder()).toBe(translate("input.placeholder.streaming"));
		await act(async () => useSessionStore.setState({ isStreaming: false }));
		expect(placeholder()).not.toBe(translate("input.placeholder.streaming"));
	});

	it("puts a pending question above everything, a queued edit above the lane", async () => {
		await mount({ streaming: true, steering: [queued("s1", "queued text")] });
		await act(async () =>
			useComposerStore
				.getState()
				.beginEditQueued({ id: "s1", lane: "steering", text: "", token: "k1", began: Promise.resolve(true) }),
		);
		expect(placeholder()).toBe("Edit the queued message…");
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "q1",
				method: "input",
				title: "Which file?",
			}),
		);
		expect(placeholder()).toBe("Answer above, or add an instruction…");
	});
});

describe("Edit queued", () => {
	/** The core's hold of the edited message: `queue_hold` with text holds it, without lets it go. */
	const holds = () =>
		vi
			.mocked(window.omp.rpc.command)
			.mock.calls.map(([command]) => command)
			.filter(command => command.type === "queue_hold");

	async function mountEditing(streaming = true, began = Promise.resolve(true)) {
		const spies = await mount({ streaming, steering: [queued("s1", "queued text")] });
		await act(async () => {
			useComposerStore.getState().setDraft("my draft");
			useComposerStore.getState().setImages([image]);
			// The row's Edit held the message in the core and took it out of stock's queue (ComposerQueue.test.tsx).
			useQueueStore.getState().setFromFrame({ steering: [], followUp: [] });
			useComposerStore.getState().beginEditQueued({
				id: "s1",
				lane: "steering",
				text: "queued text",
				token: "k1",
				began,
			});
		});
		return spies;
	}

	it("puts the message in the field under a banner, with Send as a check", async () => {
		await mountEditing();
		expect(fieldValue()).toBe("queued text");
		const banner = document.querySelector("[data-queue-edit-banner]");
		expect(banner?.textContent).toContain("Edit queued");
		expect(banner?.textContent).toContain("Saves as last in “After next step”");
		expect(button("Save queued message")).not.toBeNull();
		expect(button("Send")).toBeNull();
		// The pill gives way to the editor.
		expect(document.querySelector("[data-queue-toggle]")).toBeNull();
	});

	it("stays open while stock's queue no longer lists the message: it is held, nothing delivered it", async () => {
		const { prompt } = await mountEditing();
		await typeInto("better text");
		await act(async () => useQueueStore.getState().setFromFrame({ steering: [], followUp: [] }));
		expect(useComposerStore.getState().editingQueued).not.toBeNull();
		expect(prompt).not.toHaveBeenCalled();
	});

	it("on Esc restores the exact draft and pictures and queues the original back in its lane", async () => {
		const { prompt } = await mountEditing();
		await typeInto("changed my mind");
		const result = await press("Escape");
		expect(result).toEqual({ prevented: true, stopped: true });
		expect(useComposerStore.getState().editingQueued).toBeNull();
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().images).toEqual([image]);
		await flush();
		expect(prompt).toHaveBeenCalledTimes(1);
		expect(prompt).toHaveBeenCalledWith("queued text", undefined, "steer");
		expect(holds()).toEqual([{ type: "queue_hold", token: "k1" }]);
		expect(document.querySelector("[data-queue-edit-banner]")).toBeNull();
		expect(fieldValue()).toBe("my draft");
	});

	it("after an Esc that came before the core answered, queues the original only once it is out of stock's queue, and keeps the pill away until then", async () => {
		const { promise: began, resolve } = Promise.withResolvers<boolean>();
		const { prompt } = await mountEditing(true, began);
		// Another message still waits, so the pill could show; it waits until the original is queued again.
		await act(async () => useQueueStore.getState().setFromFrame({ steering: [queued("s2", "other")], followUp: [] }));
		await press("Escape");
		await flush();
		expect(fieldValue()).toBe("my draft");
		expect(prompt).not.toHaveBeenCalled();
		expect(document.querySelector("[data-queue-toggle]")).toBeNull();
		await act(async () => resolve(true));
		await flush();
		expect(prompt).toHaveBeenCalledWith("queued text", undefined, "steer");
		expect(document.querySelector("[data-queue-toggle]")).not.toBeNull();
	});

	it("holds a Save's new words in the restored tray when the edit never began (stock delivered the message meanwhile)", async () => {
		const { promise: began, resolve } = Promise.withResolvers<boolean>();
		const { prompt } = await mountEditing(true, began);
		await typeInto("better text");
		await press("Enter");
		await act(async () => resolve(false));
		await flush();
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().restoredQueue.map(({ lane, text }) => ({ lane, text }))).toEqual([
			{ lane: "steering", text: "better text" },
		]);
	});

	it("queues nothing on a Cancel whose edit never began: the original never left stock's queue, or went", async () => {
		const { promise: began, resolve } = Promise.withResolvers<boolean>();
		const { prompt } = await mountEditing(true, began);
		await press("Escape");
		await act(async () => resolve(false));
		await flush();
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().restoredQueue).toEqual([]);
	});

	it("on Cancel after the turn ended holds the original in the restored tray instead of starting a turn", async () => {
		const { prompt } = await mountEditing(false);
		const cancel = document.querySelector("[data-queue-edit-cancel]");
		await act(async () => propsOf(cancel).onClick?.({}));
		await flush();
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().images).toEqual([image]);
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().restoredQueue.map(({ lane, text }) => ({ lane, text }))).toEqual([
			{ lane: "steering", text: "queued text" },
		]);
		expect(holds()).toEqual([{ type: "queue_hold", token: "k1" }]);
	});

	it("saves on Enter: the edited text is queued in the message's lane and the draft comes back", async () => {
		const { prompt } = await mountEditing();
		await typeInto("better text");
		const result = await press("Enter");
		expect(result.prevented).toBe(true);
		await flush();
		expect(prompt).toHaveBeenCalledTimes(1);
		expect(prompt).toHaveBeenCalledWith("better text", undefined, "steer");
		expect(holds()).toEqual([{ type: "queue_hold", token: "k1" }]);
		expect(useComposerStore.getState().editingQueued).toBeNull();
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().images).toEqual([image]);
		// The send's answer came before stock's queue frame (separate channels): the chip still says where it landed.
		await act(async () =>
			useQueueStore
				.getState()
				.setFromFrame({ steering: [queued("s2", "other"), queued("s3", "better text")], followUp: [] }),
		);
		expect(useQueueStore.getState().moved).toEqual({
			id: "s3",
			lane: "steering",
			position: 2,
			count: 2,
			kind: "edit",
		});
	});

	it("queues the unchanged text back on Enter", async () => {
		const { prompt } = await mountEditing();
		await press("Enter");
		await flush();
		expect(prompt).toHaveBeenCalledWith("queued text", undefined, "steer");
		expect(useComposerStore.getState().draft).toBe("my draft");
	});

	it("never saves an emptied message", async () => {
		const { prompt } = await mountEditing();
		await typeInto("   ");
		await press("Enter");
		expect(prompt).not.toHaveBeenCalled();
		expect(useComposerStore.getState().editingQueued).not.toBeNull();
	});

	it("keeps ↑ for the caret instead of recalling history over the edit", async () => {
		await mountEditing();
		const result = await press("ArrowUp");
		expect(result.prevented).toBe(false);
		expect(fieldValue()).toBe("queued text");
	});

	it("on a touch keyboard Enter is a newline and the check button saves", async () => {
		input.current = "touch";
		const { prompt } = await mountEditing();
		await typeInto("better text");
		const result = await press("Enter");
		expect(result.prevented).toBe(false);
		expect(prompt).not.toHaveBeenCalled();
		const save = button("Save queued message");
		await act(async () => propsOf(save).onClick?.({ preventDefault: () => {} }));
		await flush();
		expect(prompt).toHaveBeenCalledWith("better text", undefined, "steer");
		expect(useComposerStore.getState().draft).toBe("my draft");
	});
});

describe("the queue kept from an omp that went", () => {
	it("comes back into the restored tray once, and nothing is sent by itself", async () => {
		const { prompt, rpcCommand } = await mount({
			held: { steering: [{ text: "first" }], followUp: [{ text: "later" }] },
		});
		await flush();
		const takes = rpcCommand.mock.calls.filter(([command]) => command.type === "queue_take_held");
		expect(takes).toHaveLength(1);
		expect(useComposerStore.getState().restoredQueue.map(({ lane, text, kept }) => ({ lane, text, kept }))).toEqual([
			{ lane: "steering", text: "first", kept: true },
			{ lane: "followUp", text: "later", kept: true },
		]);
		expect(document.querySelector("[data-restored-queue]")?.textContent).toContain(
			translate("composerQueue.pausedKept"),
		);
		expect(prompt).not.toHaveBeenCalled();
		const rpc = window.omp.rpc;
		expect(rpc.followUp).not.toHaveBeenCalled();
		expect(rpc.steer).not.toHaveBeenCalled();
		// The omp comes back after another loss: the core has nothing left to offer, the tray keeps what it holds.
		await act(async () => useSessionStore.setState({ status: "restarting" }));
		await act(async () => useSessionStore.setState({ status: "ready" }));
		await flush();
		expect(rpcCommand.mock.calls.filter(([command]) => command.type === "queue_take_held")).toHaveLength(2);
		expect(useComposerStore.getState().restoredQueue).toHaveLength(2);
		expect(prompt).not.toHaveBeenCalled();
	});
});
