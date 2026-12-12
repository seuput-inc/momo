import { parseHTML } from "linkedom";
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { PHONE_QUERY, TOUCH_QUERY } from "../../hooks/shell-queries";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { backLayerDepth } from "../../lib/back-layer";
import { I18nProvider } from "../../lib/i18n";
import { motionMs } from "../../lib/motion";
import { ModelValueSelect } from "../settings/ModelValueSelect";
import { ContextMenu } from "./ContextMenu";
import { Modal } from "./Modal";
import { Popover } from "./Popover";
import { Select } from "./Select";
import { Sheet } from "./Sheet";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
let root: Root | undefined;

async function pressEscape(isComposing = false): Promise<void> {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.assign(event, { key: "Escape", isComposing });
	await act(async () => {
		document.dispatchEvent(event);
	});
}

afterEach(async () => {
	await act(async () => {
		root?.unmount();
	});
	root = undefined;
	document.body.innerHTML = "";
	delete document.documentElement.dataset.platform;
	vi.restoreAllMocks();
	vi.unstubAllGlobals();
	resetShellModeForTests();
	vi.useRealTimers();
});

function expectChildPortal(root: HTMLElement | null | undefined, depth = 1) {
	expect(root?.parentElement).toBe(document.body);
	expect(root?.style.zIndex).toBe(`calc(var(--sc-z-popover) + ${depth})`);
}

describe("nested overlay layers", () => {
	it.each(["Escape", "back", "short viewport", "choice"])(
		"a short phone select closes before its sheet via %s",
		async path => {
			vi.useFakeTimers();
			document.documentElement.dataset.platform = "web";
			vi.stubGlobal("history", { pushState: () => {}, back: () => {} });
			vi.stubGlobal("matchMedia", (query: string) => ({
				matches: query === PHONE_QUERY || query === TOUCH_QUERY,
				addEventListener: () => {},
				removeEventListener: () => {},
			}));
			vi.stubGlobal("innerWidth", 390);
			vi.stubGlobal("innerHeight", 844);
			let focused: HTMLElement | null = null;
			vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
				focused = this;
			});
			Object.defineProperty(document, "activeElement", { configurable: true, get: () => focused });
			// linkedom has no layout. Give the two rows and the panel padding a real footprint.
			Object.defineProperties(HTMLElement.prototype, {
				offsetHeight: { configurable: true, value: 90 },
				offsetWidth: { configurable: true, value: 240 },
			});
			const cancel = vi.fn();
			const changes: string[] = [];
			const host = document.createElement("div");
			document.body.append(host);
			root = createRoot(host);
			try {
				await act(async () =>
					root?.render(
						<I18nProvider>
							<Popover ariaLabel="Run" anchorRef={{ current: host }} open onClose={cancel}>
								<Select
									aria-label="Effort"
									defaultValue="low"
									onChange={event => changes.push(event.currentTarget.value)}
									options={[
										{ label: "Low", value: "low" },
										{ label: "High", value: "high" },
									]}
								/>
							</Popover>
						</I18nProvider>,
					),
				);
				const trigger = document.querySelector("select")!;
				const short = path === "short viewport";
				const top = short ? 103 : 630;
				Object.defineProperty(trigger, "getBoundingClientRect", {
					value: () => ({ left: 0, right: 4, top, bottom: top + 36 }),
				});
				await act(async () => trigger.click());
				const child = document.querySelector<HTMLElement>("[role=dialog][aria-label=Effort]")!;
				expectChildPortal(child.parentElement);
				expect(child.querySelectorAll("[role=radio]")).toHaveLength(2);
				expect(child.hasAttribute("data-phone-dropdown")).toBe(!short);
				if (!short) {
					expect(child.style.left).toBe("8px");
					expect(child.style.top).toBe("534px");
				} else expect(child.querySelector("[data-sheet-handle]")).not.toBeNull();
				expect(backLayerDepth()).toBe(2);
				if (path === "choice") {
					// linkedom supplies only a getter for select.value.
					Object.defineProperty(trigger, "value", { writable: true, value: trigger.value });
					await act(async () => child.querySelector<HTMLButtonElement>('[data-choice="high"]')!.click());
				} else if (path === "back") await act(async () => window.dispatchEvent(new Event("popstate")));
				else await pressEscape();
				expect(changes).toEqual(path === "choice" ? ["high"] : []);
				expect(backLayerDepth()).toBe(1);
				expect(cancel).not.toHaveBeenCalled();
				expect(focused).toBe(trigger);
				await pressEscape();
				expect(cancel).toHaveBeenCalledTimes(1);
			} finally {
				Reflect.deleteProperty(document, "activeElement");
				Reflect.deleteProperty(HTMLElement.prototype, "offsetHeight");
				Reflect.deleteProperty(HTMLElement.prototype, "offsetWidth");
			}
		},
	);

	it.each(["phone", "desktop"])("places the model picker above its Run popover on %s", async mode => {
		vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => callback(0));
		document.documentElement.dataset.platform = "web";
		vi.stubGlobal("history", { pushState: () => {}, back: () => {} });
		vi.stubGlobal("matchMedia", (query: string) => ({
			matches: mode === "phone" && query === PHONE_QUERY,
			addEventListener: () => {},
			removeEventListener: () => {},
		}));
		const closeRun = vi.fn();
		const closePicker = vi.fn();
		const anchorRef = { current: document.createElement("button") };
		function Run() {
			const [open, setOpen] = useState(false);
			return (
				<Popover anchorRef={anchorRef} ariaLabel="Run" open onClose={closeRun}>
					<button type="button" onClick={() => setOpen(true)}>
						Worker
					</button>
					<Modal ariaLabel="Worker" chromeless open={open} onClose={closePicker} size="picker-compact">
						<ModelValueSelect
							value=""
							onCommit={() => {}}
							groups={[{ label: "Models", options: [{ value: "model-one" }] }]}
						/>
					</Modal>
				</Popover>
			);
		}
		const container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () => {
			root?.render(
				<I18nProvider>
					<Run />
				</I18nProvider>,
			);
		});
		const parent = document.querySelector<HTMLElement>('[aria-label="Run"]');
		expect(Boolean(parent?.closest("[data-action-sheet]"))).toBe(mode === "phone");
		await act(async () => parent?.querySelector("button")?.click());
		const picker = document.querySelector<HTMLElement>(".omp-dialog-overlay");
		expectChildPortal(picker);
		await act(async () => picker?.querySelector<HTMLButtonElement>('[aria-haspopup="listbox"]')?.click());
		expectChildPortal(document.querySelector('[role="listbox"]')?.parentElement, 2);
		await pressEscape();
		expect(document.querySelector('[role="listbox"]')).toBeNull();
		expect(closePicker).not.toHaveBeenCalled();
		await pressEscape();
		expect(closePicker).toHaveBeenCalledTimes(1);
		expect(closeRun).not.toHaveBeenCalled();
	});

	it.each(["Sheet", "Modal"] as const)("closes a dropdown before its containing %s", async parent => {
		vi.useFakeTimers();
		vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => setTimeout(() => callback(0), 0));
		const close = vi.fn();
		function Harness() {
			const [open, setOpen] = useState(true);
			const Parent = parent === "Sheet" ? Sheet : Modal;
			return (
				<Parent
					open={open}
					onClose={() => {
						close();
						setOpen(false);
					}}
					title="Settings"
				>
					<ModelValueSelect
						ariaLabel="Choose model"
						value=""
						onCommit={() => {}}
						groups={[{ label: "Models", options: [{ value: "model-one" }] }]}
					/>
				</Parent>
			);
		}
		const container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () => {
			root?.render(
				<I18nProvider>
					<Harness />
				</I18nProvider>,
			);
		});
		await act(async () => {
			document.querySelector<HTMLButtonElement>('button[aria-label="Choose model"]')?.click();
		});
		expect(document.querySelector('[role="listbox"]')).not.toBeNull();
		expectChildPortal(document.querySelector('[role="listbox"]')?.parentElement);
		await pressEscape(true);
		expect(document.querySelector('[role="listbox"]')).not.toBeNull();
		expect(close).not.toHaveBeenCalled();
		await pressEscape();
		expect(document.querySelector('[role="listbox"]')).toBeNull();
		expect(document.querySelector('[role="dialog"]')).not.toBeNull();
		expect(close).not.toHaveBeenCalled();
		await pressEscape();
		expect(close).toHaveBeenCalledTimes(1);
	});

	it.each(["menu", "popover"] as const)("closes a %s before its containing Sheet", async kind => {
		vi.useFakeTimers();
		const close = vi.fn();
		function Harness() {
			const [childOpen, setChildOpen] = useState(false);
			const [open, setOpen] = useState(true);
			const [anchor, setAnchor] = useState<HTMLElement | null>(null);
			return (
				<Sheet
					title="Settings"
					open={open}
					onClose={() => {
						close();
						setOpen(false);
					}}
				>
					<button
						type="button"
						onClick={event => {
							setAnchor(event.currentTarget);
							setChildOpen(true);
						}}
					>
						Open layer
					</button>
					{kind === "menu" && childOpen && (
						<ContextMenu
							x={0}
							y={0}
							onClose={() => setChildOpen(false)}
							items={[{ id: "action", label: "Action", onSelect: () => {} }]}
						/>
					)}
					{kind === "popover" && (
						<Popover
							open={childOpen}
							anchorRef={{ current: anchor }}
							onClose={() => setChildOpen(false)}
							ariaLabel="Details"
						>
							<button type="button">Action</button>
						</Popover>
					)}
				</Sheet>
			);
		}
		const container = document.createElement("div");
		document.body.append(container);
		root = createRoot(container);
		await act(async () => {
			root?.render(
				<I18nProvider>
					<Harness />
				</I18nProvider>,
			);
		});
		await act(async () => {
			Array.from(document.querySelectorAll("button"))
				.find(button => button.textContent === "Open layer")
				?.click();
		});
		expect(document.body.textContent).toContain("Action");
		expectChildPortal(document.querySelector(kind === "menu" ? '[role="menu"]' : '[aria-label="Details"]'));
		await pressEscape();
		await act(async () => vi.advanceTimersByTime(motionMs("instant") + 20));
		expect(document.body.textContent).not.toContain("Action");
		expect(close).not.toHaveBeenCalled();
		await pressEscape();
		expect(close).toHaveBeenCalledTimes(1);
	});
});
