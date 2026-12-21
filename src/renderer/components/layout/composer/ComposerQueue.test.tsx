/** The inline queue, row actions and live announcements. */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, type Mock, vi } from "vitest";
import type { RpcQueuedMessage } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { useComposerStore } from "../../../stores/composer";
import { useMessagesStore } from "../../../stores/messages";
import { useQueueStore } from "../../../stores/queue";
import { useSessionStore } from "../../../stores/session";
import { flush, requestFrame } from "../../../test-support/clock";
import { ComposerQueue, ComposerQueueLive } from "./ComposerQueue";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = requestFrame;
interface TestElement {
	textContent: string | null;
	getAttribute(name: string): string | null;
	remove(): void;
	dispatchEvent(event: object): boolean;
	querySelector(selector: string): TestElement | null;
	querySelectorAll(selector: string): ArrayLike<TestElement>;
}

const ok = (data?: unknown) => ({ type: "response" as const, command: "x", success: true as const, data });

let container: TestElement;
let root: Root;
let queueMove: Mock;
let queueEdit: Mock;
let queueRemove: Mock;
let queueClear: Mock;
let command: Mock;
let getQueue: Mock;

async function click(element: TestElement): Promise<void> {
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});
	await flush();
}

function byLabel(label: string): TestElement {
	const element = document.querySelector(`button[aria-label="${label}"]`) as unknown as TestElement | null;
	if (!element) throw new Error(`missing button ${label}`);
	return element;
}

function toggle(): TestElement | null {
	return document.querySelector("[data-queue-toggle]") as unknown as TestElement | null;
}

function queued(id: string, text: string, extra: Partial<RpcQueuedMessage> = {}): RpcQueuedMessage {
	return { id, text, editable: true, timestamp: 1, ...extra };
}

/** The composer's focus hand-back, called once a control is gone with its row. */
let settled: Mock<() => void>;

async function mount(steering: RpcQueuedMessage[], followUp: RpcQueuedMessage[]): Promise<void> {
	settled = vi.fn();
	queueRemove = vi.fn(async () => ok({ removed: true }));
	queueMove = vi.fn(async () => ok({ lane: "steering", index: 0 }));
	queueEdit = vi.fn(async () => ok({ updated: true }));
	command = vi.fn(async () => ok({ held: true }));
	queueClear = vi.fn(async () => ok({ removed: 0 }));
	getQueue = vi.fn(async () => ok({ steering, followUp }));
	(window as unknown as Record<string, unknown>).omp = {
		rpc: {
			command,
			getQueue,
			queueEdit,
			queueMove,
			queueRemove,
			queueClear,
		},
	};
	useSessionStore.setState({ status: "ready" });
	useQueueStore.getState().setFromFrame({ steering, followUp });
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<ComposerQueue onSettled={settled} />
				<ComposerQueueLive />
			</I18nProvider>,
		);
	});
	await flush();
}

afterEach(async () => {
	await act(async () => root.unmount());
	container.remove();
	document.body.innerHTML = "";
	useQueueStore.getState().setFromFrame({ steering: [], followUp: [] });
	useQueueStore.setState({ moved: null });
	useComposerStore.getState().reset();
	useMessagesStore.getState().reset();
	useSessionStore.getState().reset();
	vi.restoreAllMocks();
});

describe("ComposerQueue", () => {
	it("hides the list while the queue is empty", async () => {
		await mount([], []);
		expect(toggle()).toBeNull();
	});

	it("clears only the visible rows when a steer in chat has the same text", async () => {
		await mount([queued("older", "same")], []);
		await act(async () => {
			useMessagesStore
				.getState()
				.appendLiveMessage({ role: "user", content: "same", optimistic: true, steering: true });
			useQueueStore.getState().setFromFrame({
				steering: [queued("older", "same"), queued("in-chat", "same")],
				followUp: [queued("later", "same")],
			});
		});
		expect(toggle()?.textContent).toContain("2 queued");
		await click(document.querySelector("[data-queue-clear]") as unknown as TestElement);
		expect(queueClear.mock.calls).toEqual([["followUp"]]);
		expect(queueRemove.mock.calls).toEqual([["older"]]);
		expect(useQueueStore.getState().steering.map(item => item.id)).toEqual(["in-chat"]);
	});

	it("shows the tab's queue as its hydrate and frames left it, reading nothing itself on mount", async () => {
		await mount([queued("s1", "steer")], []);
		expect(getQueue).not.toHaveBeenCalled();
		expect(toggle()?.textContent).toBe("Instructions (1)");
		await act(async () =>
			useQueueStore.getState().setFromFrame({ steering: [], followUp: [queued("f1", "one"), queued("f2", "two")] }),
		);
		expect(toggle()?.textContent).toContain("2 queued");
		expect(getQueue).not.toHaveBeenCalled();
	});

	it("shows new rows immediately and lets the header fold or expand the list", async () => {
		await mount([], []);
		await act(async () =>
			useQueueStore
				.getState()
				.setFromFrame({ steering: [queued("s1", "steer first")], followUp: [queued("f1", "follow later")] }),
		);
		expect(toggle()?.textContent).toBe("2 queued");
		expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
		expect(document.querySelectorAll("[data-queue-row]")).toHaveLength(2);
		await click(toggle()!);
		expect(document.querySelector("[data-queue-list]")).toBeNull();
		await click(toggle()!);
		expect(document.querySelectorAll("[data-queue-row]")).toHaveLength(2);
	});

	it("lists the numbered rows straight under the header, with no lane subheader", async () => {
		await mount([queued("s1", "steer first")], [queued("f1", "follow later"), queued("f2", "follow too")]);
		expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
		expect(document.querySelector("[data-lane-head]")).toBeNull();
		expect(document.querySelector("[data-lane-clear]")).toBeNull();
		expect(document.querySelector("[data-queue-policy]")).toBeNull();
		const list = document.querySelector("[data-queue-list]") as unknown as TestElement;
		expect(list.textContent).not.toContain("After this turn");
		expect(list.textContent).not.toContain("After next step");
		const rows = Array.from(document.querySelectorAll("[data-queue-row]")) as unknown as TestElement[];
		expect(rows.map(row => row.textContent?.slice(0, 2))).toEqual(["1.", "2.", "3."]);
		expect(rows.map(row => row.getAttribute("data-lane"))).toEqual(["steering", "followUp", "followUp"]);
		expect(document.querySelectorAll("[data-queue-clear]")).toHaveLength(1);
	});

	it("names every row action by the start of its message", async () => {
		const long = "Please also double check the retry budget in sync/worker.ts and keep the public API";
		await mount([queued("s1", "steer first")], [queued("f1", long)]);
		expect(byLabel("Edit: steer first")).toBeDefined();
		expect(byLabel("Remove: steer first")).toBeDefined();
		const name = `${long.slice(0, 39)}…`;
		expect(name).toHaveLength(40);
		expect(byLabel(`Send now: ${name}`)).toBeDefined();
		expect(byLabel(`Edit: ${name}`)).toBeDefined();
	});

	it("offers Send now on follow-ups only; a steer has no way into the follow-up lane", async () => {
		await mount([queued("s1", "steer first")], [queued("f1", "follow later")]);
		const [steerRow, followRow] = Array.from(
			document.querySelectorAll("[data-queue-row]"),
		) as unknown as TestElement[];
		expect(steerRow?.querySelector("[data-queue-primary]")).toBeNull();
		expect(followRow?.querySelector('[aria-label^="Send now"]')?.textContent).toBe("");
		await click(byLabel("Send now: follow later"));
		expect(queueMove).toHaveBeenCalledWith("f1", Number.MAX_SAFE_INTEGER, "steering");
		expect(useQueueStore.getState().steering.map(entry => entry.id)).toEqual(["s1", "f1"]);
	});

	it("keeps the selected follow-up queued while Stop is pending", async () => {
		await mount([], [queued("f1", "follow later")]);
		await act(async () => useComposerStore.getState().setStopping(true));
		const action = byLabel("Send now: follow later");
		expect(action.getAttribute("disabled")).not.toBeNull();
		await click(action);
		expect(queueMove).not.toHaveBeenCalled();
		await act(async () => useComposerStore.getState().setStopping(false));
		expect(action.getAttribute("disabled")).toBeNull();
	});

	it("deletes the chosen message directly and returns focus after the last one", async () => {
		await mount([], [queued("f1", "only follow")]);
		await click(byLabel("Remove: only follow"));
		expect(queueRemove).toHaveBeenCalledWith("f1");
		expect(settled).toHaveBeenCalledTimes(1);
	});

	it("shows the whole message when its text is clicked", async () => {
		await mount([], [queued("f1", "line one\nline two")]);
		const text = document.querySelector("[data-queue-row-text]") as unknown as TestElement;
		expect(text.getAttribute("aria-expanded")).toBe("false");
		await click(text);
		expect(text.getAttribute("aria-expanded")).toBe("true");
		await click(text);
		expect(text.getAttribute("aria-expanded")).toBe("false");
	});

	it("shows the upload name in the queue and edits its body without inserting the host path", async () => {
		const path = "/Library/Application Support/momo/web-uploads/id/report.xlsx";
		const text = `check @src/a.ts\n@"${path}"`;
		await mount([queued("s1", text)], []);
		expect(document.querySelector("[data-queue-row-text]")?.textContent).not.toContain("web-uploads");
		await click(byLabel("Edit: check @src/a.ts report.xlsx"));
		await flush();
		expect(useComposerStore.getState().draft).toBe("check @src/a.ts");
		expect(useComposerStore.getState().files).toEqual([path]);
		expect(useComposerStore.getState().editingQueued?.original).toBe(text);
		await act(async () => useComposerStore.getState().endEditQueued());
	});

	it("hands a message to the composer field on Edit, held by the core and out of stock's queue first", async () => {
		const image = { content: { type: "image" as const, data: "AA==", mimeType: "image/png" }, preview: "p" };
		useComposerStore.getState().setDraft("my draft");
		useComposerStore.getState().setImages([image]);
		useComposerStore.getState().setFiles(["notes.md"]);
		await mount([queued("s1", "queued text")], []);
		await click(byLabel("Edit: queued text"));
		await flush();
		// The unedited text cannot be delivered while it is edited: the core holds it, then stock's queue lets it go.
		const hold = command.mock.calls[0]?.[0] as { type: string; lane: string; text: string; token: string };
		expect(hold).toMatchObject({ type: "queue_hold", lane: "steering", text: "queued text" });
		expect(queueRemove).toHaveBeenCalledWith("s1");
		expect(command.mock.invocationCallOrder[0]).toBeLessThan(queueRemove.mock.invocationCallOrder[0]);
		const state = useComposerStore.getState();
		expect(state.editingQueued).toMatchObject({
			id: "s1",
			lane: "steering",
			original: "queued text",
			token: hold.token,
		});
		expect(state.editingQueued?.snapshot).toEqual({ draft: "my draft", files: ["notes.md"], pictureSlots: [image] });
		expect(state.files).toEqual([]);
		expect(state.draft).toBe("queued text");
		expect(state.images).toEqual([]);
		expect(settled).toHaveBeenCalledTimes(1);
		// The field is the editor now: no pill, no popover.
		expect(toggle()).toBeNull();
		expect(document.querySelector("[data-queue-list]")).toBeNull();
		await act(async () => useComposerStore.getState().endEditQueued());
		expect(useComposerStore.getState().draft).toBe("my draft");
		expect(useComposerStore.getState().files).toEqual(["notes.md"]);
		expect(useComposerStore.getState().images).toEqual([image]);
	});

	it("hands the field over at once, before the core answers, and gives the draft back when the message went meanwhile", async () => {
		useComposerStore.getState().setDraft("my draft");
		await mount([queued("s1", "queued text")], []);
		const { promise: answered, resolve } = Promise.withResolvers<unknown>();
		command.mockImplementationOnce(() => answered);
		queueRemove.mockImplementationOnce(async () => ok({ removed: false }));
		getQueue.mockImplementationOnce(async () => ok({ steering: [], followUp: [] }));
		await click(byLabel("Edit: queued text"));
		// What the person types next lands in the edit, never in a send beneath it (steer-send.e2e typed and pressed
		// Enter while the hold was on its way: the send went out, then the edit overwrote the field).
		const editing = useComposerStore.getState().editingQueued;
		expect(editing?.original).toBe("queued text");
		expect(useComposerStore.getState().draft).toBe("queued text");
		expect(queueRemove).not.toHaveBeenCalled();
		await act(async () => resolve(ok({ held: true })));
		await flush();
		expect(queueRemove).toHaveBeenCalledWith("s1");
		// Stock delivered it meanwhile: there is nothing to edit, and Save or Cancel would queue nothing.
		expect(await editing?.began).toBe(false);
		expect(useComposerStore.getState().editingQueued).toBeNull();
		expect(useComposerStore.getState().draft).toBe("my draft");
	});

	it("gives no Edit to a picture-only message and labels it with the picture count", async () => {
		const image = { type: "image" as const, data: "AA==", mimeType: "image/png" };
		await mount([], []);
		// The way a send into a running turn gets here: the renderer remembers the pictures for stock's "[Image]" chip.
		useQueueStore.getState().expectImages("[Image]", [image, image]);
		await act(async () =>
			useQueueStore
				.getState()
				.setFromFrame({ steering: [], followUp: [queued("f1", "[Image]", { editable: false })] }),
		);
		expect(document.querySelector('button[aria-label^="Edit"]')).toBeNull();
		const row = document.querySelector("[data-queue-row]") as unknown as TestElement;
		expect(row.textContent).toContain("Image only · 2");
		expect(row.querySelectorAll("[data-queue-images] img")).toHaveLength(1);
		expect(row.querySelector("[data-queue-images]")?.textContent).toContain("2 images");
	});

	it.each([
		["[Image #1]", 1, "Image only", false],
		["[Image #1]\n[Image #2]", 2, "Image only · 2", false],
		["look at [Image #1]", 1, "look at [Image #1]", true],
		["[Image #2]", 1, "[Image #2]", true],
		["[Image #1]", 0, "[Image #1]", true],
	] as const)("shows %s with %i pictures without changing the queued text", async (text, count, label, editable) => {
		await mount([], []);
		const image = { type: "image" as const, data: "AA==", mimeType: "image/png" };
		if (count) useQueueStore.getState().expectImages(text, Array(count).fill(image));
		await act(async () => useQueueStore.getState().setFromFrame({ steering: [], followUp: [queued("f1", text)] }));
		expect(document.querySelector("[data-queue-row-text]")?.textContent).toBe(label);
		expect(Boolean(document.querySelector('button[aria-label^="Edit"]'))).toBe(editable);
		expect(useQueueStore.getState().followUp[0].text).toBe(text);
	});

	it("clears both lanes", async () => {
		await mount([queued("s1", "one")], [queued("f1", "two")]);
		const clear = document.querySelector("[data-queue-clear]") as unknown as TestElement;
		await click(clear);
		expect(queueClear).toHaveBeenCalledWith("steering");
		expect(queueClear).toHaveBeenCalledWith("followUp");
		expect(settled).toHaveBeenCalledTimes(1);
	});

	it("tells where an edit landed: the pill reads Edited · now last and the row carries the note", async () => {
		await mount([], [queued("f1", "one"), queued("f2", "two")]);
		await act(async () =>
			useQueueStore.getState().noteMoved({ id: "f1", lane: "followUp", position: 2, count: 2, kind: "edit" }),
		);
		await flush();
		expect(toggle()?.textContent).toContain("2 queued");
		expect(document.querySelector("[data-queue-moved-note]")?.textContent).toBe(
			"Edited · now last in “After this turn”",
		);
		await act(async () =>
			useQueueStore.getState().noteMoved({ id: "f2", lane: "followUp", position: 2, count: 2, kind: "lane" }),
		);
		await flush();
		expect(document.querySelector("[data-queue-moved-note]")?.textContent).toBe(
			"Moved · now last in “After this turn”",
		);
		expect(toggle()?.textContent).toContain("2 queued");
	});
});

describe("ComposerQueueLive", () => {
	/** The queue hydrates right after mount: the region stays quiet for the first moments. */
	beforeEach(() => {
		vi.useFakeTimers({ toFake: ["Date"] });
	});
	afterEach(() => {
		vi.useRealTimers();
	});
	const live = () => document.querySelector("[data-composer-live]") as unknown as TestElement;

	it("is one polite status region, empty until something happens", async () => {
		await mount([queued("s1", "one")], []);
		expect(document.querySelectorAll('[role="status"]')).toHaveLength(1);
		expect(live().getAttribute("aria-live")).toBe("polite");
		expect(live().textContent).toBe("");
	});

	it("says Queued (n) when a message joins and where an edited one landed", async () => {
		await mount([queued("s1", "one")], []);
		vi.advanceTimersByTime(850);
		await act(async () =>
			useQueueStore.getState().setFromFrame({ steering: [queued("s1", "one")], followUp: [queued("f1", "two")] }),
		);
		expect(live().textContent).toBe("Queued (2)");
		await act(async () =>
			useQueueStore.getState().noteMoved({ id: "f1", lane: "followUp", position: 1, count: 1, kind: "edit" }),
		);
		expect(live().textContent).toBe("Message moved to the end of After this turn");
	});

	it("says a Stop brought the queue back", async () => {
		await mount([queued("s1", "one")], []);
		vi.advanceTimersByTime(850);
		await act(async () => {
			useComposerStore.getState().holdRestored([{ lane: "steering", text: "one", images: [] }]);
		});
		expect(live().textContent).toBe("Stopped. 1 queued messages are back, nothing will send until you resume");
	});
});
