import { parseHTML } from "linkedom";
import { act, type ReactElement, useLayoutEffect, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { motionMs } from "../../lib/motion";
import { flushTimeout as flush } from "../../test-support/clock";
import { createDomRoot, mountWithI18n } from "../../test-support/dom-fixture";
import { Modal } from "./Modal";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

let activeElement: HTMLElement | null = null;
Object.defineProperty(document, "activeElement", {
	configurable: true,
	get: () => activeElement,
});

let container: HTMLElement;
let root: Root;

async function mount(element: ReactElement): Promise<void> {
	({ root, container } = createDomRoot(document, createRoot));
	await render(element);
}

function render(element: ReactElement): Promise<void> {
	return mountWithI18n(root, element);
}

async function pressEscape({ isComposing = false, keyCode = 27 } = {}): Promise<void> {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.defineProperties(event, {
		isComposing: { value: isComposing },
		key: { value: "Escape" },
		keyCode: { value: keyCode },
	});
	await act(async () => {
		document.dispatchEvent(event);
	});
	await flush();
}

afterEach(async () => {
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	document.body.innerHTML = "";
	activeElement = null;
	vi.restoreAllMocks();
});

describe("Modal", () => {
	it("names itself with a heading the dialog is labelled by", async () => {
		await mount(
			<Modal open onClose={() => {}} title="Model setup">
				<h3>Conversation</h3>
			</Modal>,
		);
		const dialog = document.querySelector("[role='dialog']");
		const heading = dialog?.querySelector("h2");
		expect(heading?.textContent).toBe("Model setup");
		expect(dialog?.getAttribute("aria-labelledby")).toBe(heading?.getAttribute("id"));
	});

	it("associates supporting copy with the dialog and retains it during exit", async () => {
		await mount(
			<Modal open onClose={() => {}} title="Handoff">
				<input />
			</Modal>,
		);
		const dialog = document.querySelector("[role='dialog']");
		const titleId = dialog?.getAttribute("aria-labelledby");
		expect(titleId).toBeTruthy();
		expect(document.getElementById(titleId ?? "")?.textContent).toBe("Handoff");
		await render(
			<Modal open={false} onClose={() => {}} title="Handoff">
				{null}
			</Modal>,
		);
		expect(document.getElementById(titleId ?? "")?.textContent).toBe("Handoff");
	});

	it("wraps Shift+Tab from Close to the last visible tab stop (#882)", async () => {
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});
		await mount(
			<Modal open onClose={() => {}} title="Previous chat">
				<button type="button" data-last>
					Retry
				</button>
				<button type="button" tabIndex={-1}>
					Off list
				</button>
				<div hidden>
					<button type="button">Hidden</button>
				</div>
				<button type="button" inert>
					Inert
				</button>
			</Modal>,
		);
		document.querySelector<HTMLElement>("[data-dialog-close]")!.focus();
		const event = Object.assign(new Event("keydown", { bubbles: true, cancelable: true }), {
			key: "Tab",
			shiftKey: true,
		});
		document.dispatchEvent(event);
		expect(activeElement === document.querySelector("[data-last]")).toBe(true);
	});

	it("registers focus and Escape when an initially closed dialog opens", async () => {
		const close = vi.fn();
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});
		await mount(
			<Modal open={false} onClose={close} title="Later">
				<input />
			</Modal>,
		);
		await render(
			<Modal open onClose={close} title="Later">
				<input />
			</Modal>,
		);
		expect(document.querySelector("[role='dialog']")?.contains(activeElement)).toBe(true);
		await pressEscape();
		expect(close).toHaveBeenCalledTimes(1);
	});

	it("closes on an Escape pressed as soon as the dialog is on screen, before any passive effect ran", async () => {
		// The listener used to wait for a passive effect, which runs after paint: an Escape pressed on the frame the
		// dialog first painted (a lazily loaded dialog, a busy page) was lost. A later sibling's layout effect runs
		// after the dialog committed and before any passive effect, which is that moment.
		const close = vi.fn();
		function PressEscapeNow() {
			useLayoutEffect(() => {
				const event = new Event("keydown", { bubbles: true, cancelable: true });
				Object.defineProperties(event, { key: { value: "Escape" }, keyCode: { value: 27 } });
				document.dispatchEvent(event);
			}, []);
			return null;
		}
		await mount(
			<>
				<Modal open onClose={close} title="Fast">
					<input />
				</Modal>
				<PressEscapeNow />
			</>,
		);
		expect(close).toHaveBeenCalledTimes(1);
	});

	it("leaves focus in a dialog that opened in the same commit as another one closed", async () => {
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});
		const swap = (first: boolean) => (
			<>
				<Modal open={first} onClose={() => {}} title="First">
					<button type="button">One</button>
				</Modal>
				<Modal open={!first} onClose={() => {}} title="Second">
					<button type="button">Two</button>
				</Modal>
			</>
		);
		await mount(swap(true));
		await render(swap(false));
		const second = [...document.querySelectorAll("[role='dialog']")].find(dialog =>
			dialog.textContent?.includes("Two"),
		);
		expect(second?.contains(activeElement)).toBe(true);
	});

	it("prevents a backdrop press from taking focus back from the opener", async () => {
		const close = vi.fn();
		await mount(
			<Modal open onClose={close} title="Preview">
				<input />
			</Modal>,
		);
		const press = new Event("mousedown", { bubbles: true, cancelable: true });
		document.querySelector("input")!.dispatchEvent(press);
		expect(press.defaultPrevented).toBe(false);
		expect(close).not.toHaveBeenCalled();
		const backdrop = new Event("mousedown", { bubbles: true, cancelable: true });
		document.querySelector(".omp-dialog-overlay")!.dispatchEvent(backdrop);
		expect(close).toHaveBeenCalledOnce();
		expect(backdrop.defaultPrevented).toBe(true);
	});

	it("focuses the dialog on open and restores the trigger on close", async () => {
		const trigger = document.createElement("button");
		document.body.appendChild(trigger);
		activeElement = trigger;
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});

		await mount(
			<Modal open onClose={() => {}} title="Dialog">
				<button type="button">Action</button>
			</Modal>,
		);

		expect(document.querySelector("[role='dialog']")?.contains(activeElement)).toBe(true);
		await render(
			<Modal open={false} onClose={() => {}} title="Dialog">
				<button type="button">Action</button>
			</Modal>,
		);
		expect(activeElement).toBe(trigger);
		trigger.remove();
	});

	it("opens on its first field, else its body's first control, and never on the header's close", async () => {
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});
		await mount(
			<Modal footer={<button type="button">Import</button>} onClose={() => {}} open title="Import">
				<button type="button">Filter</button>
				<input aria-label="Search" />
			</Modal>,
		);
		// Typing goes to the search field, even though a button comes first.
		expect(activeElement?.getAttribute("aria-label")).toBe("Search");
		await render(
			<Modal onClose={() => {}} open={false} title="Import">
				{null}
			</Modal>,
		);
		await flush();

		await render(
			<Modal footer={<button type="button">OK</button>} onClose={() => {}} open title="Notice">
				<button type="button">Details</button>
			</Modal>,
		);
		expect(activeElement?.textContent).toBe("Details");
	});

	it("never opens on a control the first key would change, and honours a marked or opted-out control", async () => {
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});
		await mount(
			<Modal onClose={() => {}} open title="Plan">
				<select aria-label="Profile">
					<option>Fast</option>
				</select>
				<button aria-checked="false" aria-label="Plan mode" role="switch" type="button" />
				<input aria-label="Agree" type="checkbox" />
				<button aria-pressed="false" type="button">
					Tests
				</button>
				<button type="button">Open file</button>
			</Modal>,
		);
		// A select's arrows and a switch's Space would change a value the person never chose to touch.
		expect(activeElement?.textContent).toBe("Open file");
		await render(
			<Modal onClose={() => {}} open={false} title="Plan">
				{null}
			</Modal>,
		);
		await flush();

		await render(
			<Modal onClose={() => {}} open title="Rename">
				<input aria-label="Search" data-dialog-nofocus />
				<button type="button">Details</button>
				<button data-dialog-autofocus type="button">
					Approve
				</button>
			</Modal>,
		);
		expect(activeElement?.textContent).toBe("Approve");
		await render(
			<Modal onClose={() => {}} open={false} title="Rename">
				{null}
			</Modal>,
		);
		await flush();

		await render(
			<Modal onClose={() => {}} open title="Rename">
				<input aria-label="Search" data-dialog-nofocus />
				<button type="button">Details</button>
			</Modal>,
		);
		expect(activeElement?.textContent).toBe("Details");
	});

	it("puts focus where its opener sat when the dialog's action removed it", async () => {
		const list = document.createElement("ul");
		for (const name of ["a", "b", "c"]) {
			const item = document.createElement("li");
			const button = document.createElement("button");
			button.textContent = `delete ${name}`;
			item.append(button);
			list.append(item);
		}
		document.body.appendChild(list);
		const opener = list.querySelectorAll("button")[1] as HTMLElement;
		activeElement = opener;
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});

		await mount(
			<Modal open onClose={() => {}} title="Delete">
				<button type="button">Delete</button>
			</Modal>,
		);
		// The confirmed delete takes the opener's row before the dialog closes.
		opener.closest("li")?.remove();
		await render(
			<Modal open={false} onClose={() => {}} title="Delete">
				<button type="button">Delete</button>
			</Modal>,
		);
		expect(activeElement?.textContent).toBe("delete c");

		// The last row gone too: the row before it takes focus.
		const last = activeElement as HTMLElement;
		await render(
			<Modal open onClose={() => {}} title="Delete">
				<button type="button">Delete</button>
			</Modal>,
		);
		last.closest("li")?.remove();
		await render(
			<Modal open={false} onClose={() => {}} title="Delete">
				<button type="button">Delete</button>
			</Modal>,
		);
		expect(activeElement?.textContent).toBe("delete a");
		list.remove();
	});

	it("skips hidden, inert and unfocusable rows when its removed opener's place is taken", async () => {
		const list = document.createElement("ul");
		for (const name of ["a", "b", "c", "d", "e"]) {
			const item = document.createElement("li");
			const button = document.createElement("button");
			button.textContent = `delete ${name}`;
			item.append(button);
			list.append(item);
		}
		list.children[2]?.setAttribute("hidden", "");
		list.children[3]?.setAttribute("data-css-hidden", "");
		document.body.appendChild(list);
		const opener = list.querySelectorAll("button")[1] as HTMLElement;
		activeElement = opener;
		// The browser refuses focus to a control hidden by CSS: focus stays where it was.
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			if (!this.closest("[data-css-hidden]")) activeElement = this;
		});

		await mount(
			<Modal open onClose={() => {}} title="Delete">
				<button type="button">Delete</button>
			</Modal>,
		);
		opener.closest("li")?.remove();
		await render(
			<Modal open={false} onClose={() => {}} title="Delete">
				<button type="button">Delete</button>
			</Modal>,
		);
		expect(activeElement?.textContent).toBe("delete e");
		list.remove();
	});

	it("leaves focus alone when the opener's whole layer went, never moving it into a portal such as a toast", async () => {
		const layer = document.createElement("div");
		const opener = document.createElement("button");
		opener.textContent = "customize";
		layer.append(opener);
		document.body.appendChild(layer);
		const toast = document.createElement("button");
		toast.textContent = "close toast";
		document.body.appendChild(toast);
		activeElement = opener;
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});

		await mount(
			<Modal open onClose={() => {}} title="Editor">
				<button type="button">Create</button>
			</Modal>,
		);
		// The gallery dialog that held the opener closed while the editor was open.
		layer.remove();
		await render(
			<Modal open={false} onClose={() => {}} title="Editor">
				<button type="button">Create</button>
			</Modal>,
		);
		expect(activeElement).not.toBe(toast);
		toast.remove();
	});

	it("gives a body that scrolls with nothing focusable a tab stop, and leaves a form's body alone", async () => {
		const tall = Object.getOwnPropertyDescriptors(HTMLElement.prototype);
		Object.defineProperties(HTMLElement.prototype, {
			clientHeight: { configurable: true, get: () => 200 },
			scrollHeight: {
				configurable: true,
				get(this: HTMLElement) {
					return this.classList.contains("omp-dialog-body") ? 900 : 200;
				},
			},
		});
		try {
			await mount(
				<Modal open onClose={() => {}} title="What's new">
					<p>Long notes</p>
				</Modal>,
			);
			expect(document.querySelector(".omp-dialog-body")?.getAttribute("tabindex")).toBe("0");
			await render(
				<Modal open onClose={() => {}} title="What's new">
					<input aria-label="Name" />
				</Modal>,
			);
			expect(document.querySelector(".omp-dialog-body")?.hasAttribute("tabindex")).toBe(false);
		} finally {
			for (const key of ["clientHeight", "scrollHeight"] as const) {
				const own = tall[key];
				if (own) Object.defineProperty(HTMLElement.prototype, key, own);
				else Reflect.deleteProperty(HTMLElement.prototype, key);
			}
		}
	});

	it("leaves focus to the tab change when the opener's session tab was switched away", async () => {
		// The workspace slot shows one session at a time: ⌃Tab's switcher closes over the new tab's pane, which took the
		// old one's place. Its transcript is no place near the old composer, and focusing it kept the new composer from
		// getting the next keystroke (composer-flows e2e).
		const slot = document.createElement("div");
		const oldPane = document.createElement("div");
		oldPane.setAttribute("data-tab-id", "tab-a");
		const opener = document.createElement("textarea");
		oldPane.append(opener);
		slot.append(oldPane);
		document.body.appendChild(slot);
		activeElement = opener;
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			activeElement = this;
		});

		await mount(
			<Modal open onClose={() => {}} title="Switch tab">
				<button type="button">Tab B</button>
			</Modal>,
		);
		const newPane = document.createElement("div");
		newPane.setAttribute("data-tab-id", "tab-b");
		const transcript = document.createElement("div");
		transcript.tabIndex = 0;
		newPane.append(transcript);
		oldPane.replaceWith(newPane);
		await render(
			<Modal open={false} onClose={() => {}} title="Switch tab">
				<button type="button">Tab B</button>
			</Modal>,
		);
		expect(activeElement).not.toBe(transcript);
		slot.remove();
	});

	it("closes only the topmost dialog for each Escape press", async () => {
		const closeBottom = vi.fn();
		const closeTop = vi.fn();

		function StackedDialogs() {
			const [bottomOpen, setBottomOpen] = useState(true);
			const [topOpen, setTopOpen] = useState(true);
			return (
				<>
					<Modal
						onClose={() => {
							closeBottom();
							setBottomOpen(false);
						}}
						open={bottomOpen}
						title="Bottom"
					>
						<button type="button">Bottom action</button>
					</Modal>
					<Modal
						onClose={() => {
							closeTop();
							setTopOpen(false);
						}}
						open={topOpen}
						title="Top"
					>
						<button type="button">Top action</button>
					</Modal>
				</>
			);
		}

		await mount(<StackedDialogs />);
		await pressEscape();
		expect(closeTop).toHaveBeenCalledTimes(1);
		expect(closeBottom).not.toHaveBeenCalled();
		expect(document.body.textContent).toContain("Bottom action");

		await pressEscape();
		expect(closeBottom).toHaveBeenCalledTimes(1);
	});

	it("ignores live IME composition but closes on a resolved Escape with legacy keyCode 229", async () => {
		const onClose = vi.fn();
		await mount(
			<Modal open onClose={onClose} title="Dialog">
				<input defaultValue="입력" />
			</Modal>,
		);

		await pressEscape({ isComposing: true, keyCode: 229 });
		expect(onClose).not.toHaveBeenCalled();

		await pressEscape({ keyCode: 229 });
		expect(onClose).toHaveBeenCalledTimes(1);
	});

	it("ignores Escape while a custom fullscreen dialog covers it", async () => {
		const onClose = vi.fn();
		await mount(
			<Modal open onClose={onClose} title="Underlay">
				<button type="button">Action</button>
			</Modal>,
		);
		const fullscreen = document.createElement("div");
		fullscreen.setAttribute("role", "dialog");
		document.body.appendChild(fullscreen);

		await pressEscape();
		expect(onClose).not.toHaveBeenCalled();

		fullscreen.remove();
		await pressEscape();
		expect(onClose).toHaveBeenCalledTimes(1);
	});

	it("fades out with the content it had while open, then unmounts", async () => {
		const close = vi.fn();
		await mount(
			<Modal onClose={close} open title="Delete group">
				<span>3 sessions</span>
			</Modal>,
		);
		// The payload that built this body clears on close, so the tree the parent
		// re-renders is empty. An exit that paints it would flash a blank panel.
		await render(
			<Modal onClose={close} open={false} title="Delete group">
				{null}
			</Modal>,
		);
		const panel = document.querySelector<HTMLElement>(".omp-dialog-panel");
		expect(panel?.textContent).toContain("3 sessions");
		expect(panel?.getAttribute("role")).toBe("presentation");

		await act(async () => {
			await new Promise(resolve => setTimeout(resolve, motionMs("med") + 20));
		});
		expect(document.querySelector(".omp-dialog-panel")).toBeNull();
	});
});
