/**
 * ContextMenu contract tests: items render, arrows navigate, Enter selects,
 * Escape closes, disabled items never fire. Same linkedom + react-dom harness
 * as LangSwitcher.test.tsx.
 */

import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TOUCH_QUERY } from "../../hooks/shell-queries";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { ContextMenu, type ContextMenuItem } from "./ContextMenu";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

interface TestElement {
	textContent: string | null;
	remove: () => void;
}

let container: TestElement;
let root: Root;

async function flush(): Promise<void> {
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(element);
	});
	await flush();
}

/** Drive the menu's own keydown and report what the handler claimed. */
async function menuKeyDown(key: string, altKey = false): Promise<{ prevented: boolean; stopped: boolean }> {
	const outcome = { prevented: false, stopped: false };
	if (key === "Escape") {
		const event = new Event("keydown", { bubbles: true, cancelable: true });
		Object.assign(event, { key });
		const stop = event.stopImmediatePropagation.bind(event);
		event.stopImmediatePropagation = () => {
			outcome.stopped = true;
			stop();
		};
		await act(async () => {
			document.dispatchEvent(event);
		});
		outcome.prevented = event.defaultPrevented;
		return outcome;
	}
	const menu = document.body.querySelector('[role="menu"]') as unknown as Record<string, unknown>;
	const propsKey = Object.getOwnPropertyNames(menu).find(name => name.startsWith("__reactProps$"));
	const props = propsKey
		? (menu[propsKey] as
				| {
						onKeyDown?: (event: {
							key: string;
							altKey: boolean;
							preventDefault(): void;
							stopPropagation(): void;
						}) => void;
				  }
				| undefined)
		: undefined;
	if (!props?.onKeyDown) throw new Error("menu onKeyDown not found");
	await act(async () =>
		props.onKeyDown?.({
			key,
			altKey,
			preventDefault: () => {
				outcome.prevented = true;
			},
			stopPropagation: () => {
				outcome.stopped = true;
			},
		}),
	);
	await flush();
	return outcome;
}

async function clickItem(label: string, altKey = false): Promise<void> {
	const button = [...document.body.querySelectorAll("button")].find(b => b.textContent?.includes(label));
	const record = button as unknown as Record<string, unknown>;
	const propsKey = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$"));
	const props = propsKey
		? (record[propsKey] as { onClick?: (event: { altKey: boolean; preventDefault(): void }) => void } | undefined)
		: undefined;
	if (!props?.onClick) throw new Error(`item onClick not found: ${label}`);
	await act(async () => props.onClick?.({ altKey, preventDefault: () => {} }));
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
});

describe("ContextMenu", () => {
	it("renders all items and fires onSelect on click", async () => {
		const onA = vi.fn();
		const onB = vi.fn();
		const items: ContextMenuItem[] = [
			{ id: "a", label: "Action A", onSelect: onA },
			{ id: "b", label: "Action B", onSelect: onB },
		];
		await mount(<ContextMenu items={items} x={10} y={10} onClose={() => {}} />);

		expect(document.body.textContent).toContain("Action A");
		expect(document.body.textContent).toContain("Action B");
		await clickItem("Action B");
		expect(onB).toHaveBeenCalledTimes(1);
		expect(onA).not.toHaveBeenCalled();
	});

	const TOOLTIP_ITEMS: ContextMenuItem[] = [
		{ id: "a", label: "Fork", tooltip: "Start a new session from this message", onSelect() {} },
		{ id: "b", label: "Rename", onSelect() {} },
		{ id: "c", label: "Delete", tooltip: "Remove it", disabled: true, disabledReason: "Running", onSelect: vi.fn() },
	];
	const menuItem = (label: string) =>
		[...document.body.querySelectorAll("[data-menu-item]")].find(item =>
			item.textContent?.startsWith(label),
		) as unknown as HTMLElement;
	const bubble = () => document.body.querySelector("[role=tooltip]")?.textContent ?? null;

	it("shows an item's tooltip on keyboard focus and a disabled item's reason on hover, never as a native title", async () => {
		vi.useFakeTimers();
		const matches = HTMLElement.prototype.matches;
		vi.spyOn(HTMLElement.prototype, "matches").mockImplementation(function (this: Element, selector: string) {
			return selector === ":focus-visible" || matches.call(this, selector);
		});
		try {
			await act(async () => {
				root = createRoot(document.body.appendChild(document.createElement("div")) as unknown as Element);
				root.render(<ContextMenu items={TOOLTIP_ITEMS} onClose={() => {}} x={10} y={10} />);
			});
			expect(document.body.querySelector("[data-menu-item][title]")).toBeNull();
			await act(async () => menuItem("Fork").dispatchEvent(new Event("focusin", { bubbles: true })));
			expect(bubble()).toBe("Start a new session from this message");
			await act(async () => menuItem("Fork").dispatchEvent(new Event("focusout", { bubbles: true })));
			await act(async () => menuItem("Rename").dispatchEvent(new Event("focusin", { bubbles: true })));
			expect(bubble()).toBeNull();
			const deleteItem = menuItem("Delete");
			expect(deleteItem.getAttribute("aria-disabled")).toBe("true");
			await act(async () => {
				const over = new Event("pointerover", { bubbles: true });
				Object.assign(over, { pointerType: "mouse" });
				deleteItem.dispatchEvent(over);
				vi.advanceTimersByTime(500);
			});
			expect(bubble()).toBe("Running");
			await act(async () => deleteItem.click());
			expect(TOOLTIP_ITEMS[2]?.onSelect).not.toHaveBeenCalled();
		} finally {
			vi.useRealTimers();
			vi.restoreAllMocks();
		}
	});

	it("writes an item's tooltip, or a disabled item's reason, as its last line in the touch sheet", async () => {
		document.documentElement.dataset.platform = "web";
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query === TOUCH_QUERY,
				addEventListener: () => {},
				removeEventListener: () => {},
			}),
		});
		resetShellModeForTests();
		try {
			await mount(<ContextMenu items={TOOLTIP_ITEMS} onClose={() => {}} x={10} y={10} />);
			expect(document.body.querySelector("[data-action-sheet]")).not.toBeNull();
			expect(menuItem("Fork").textContent).toBe("ForkStart a new session from this message");
			expect(menuItem("Rename").textContent).toBe("Rename");
			expect(menuItem("Delete").textContent).toBe("DeleteRunning");
		} finally {
			Reflect.deleteProperty(window, "matchMedia");
			Reflect.deleteProperty(document.documentElement.dataset, "platform");
			resetShellModeForTests();
		}
	});

	it("arrows navigate, Enter selects the active item", async () => {
		const onA = vi.fn();
		const onB = vi.fn();
		await mount(
			<ContextMenu
				items={[
					{ id: "a", label: "Action A", onSelect: onA },
					{ id: "b", label: "Action B", onSelect: onB },
				]}
				x={10}
				y={10}
				onClose={() => {}}
			/>,
		);

		await menuKeyDown("ArrowDown");
		await menuKeyDown("Enter");
		expect(onB).toHaveBeenCalledTimes(1);

		// Wrap-around: ArrowUp from the last item cycles back and selects A.
		await menuKeyDown("ArrowUp");
		await menuKeyDown("Enter");
		expect(onA).toHaveBeenCalledTimes(1);
	});

	it("tells an item whether Option/Alt was held when it was chosen, by click or Enter", async () => {
		const onSave = vi.fn();
		await mount(
			<ContextMenu items={[{ id: "a", label: "Save", onSelect: onSave }]} x={10} y={10} onClose={() => {}} />,
		);

		await clickItem("Save");
		await clickItem("Save", true);
		await menuKeyDown("Enter");
		await menuKeyDown("Enter", true);

		expect(onSave.mock.calls).toEqual([
			[{ altKey: false }],
			[{ altKey: true }],
			[{ altKey: false }],
			[{ altKey: true }],
		]);
	});

	it("Escape closes without selecting, and is claimed so the dialog behind stays open", async () => {
		const onClose = vi.fn();
		const onA = vi.fn();
		await mount(
			<ContextMenu items={[{ id: "a", label: "Action A", onSelect: onA }]} x={10} y={10} onClose={onClose} />,
		);

		const outcome = await menuKeyDown("Escape");
		expect(onClose).toHaveBeenCalledTimes(1);
		expect(onA).not.toHaveBeenCalled();
		// A settings window behind this menu listens for Escape on the same
		// document; without the claim one press closes both.
		expect(outcome.stopped).toBe(true);
	});

	it("puts focus where its opener sat when the chosen item removed the opener's row", async () => {
		const list = document.createElement("ul");
		for (const name of ["a", "b", "c"]) {
			const item = document.createElement("li");
			const button = document.createElement("button");
			button.textContent = `row ${name}`;
			item.append(button);
			list.append(item);
		}
		document.body.appendChild(list);
		let active: Element | null = list.querySelectorAll("button")[1] ?? null;
		const opener = active as HTMLElement;
		Object.defineProperty(document, "activeElement", { configurable: true, get: () => active });
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			active = this;
		});

		await mount(
			<ContextMenu items={[{ id: "remove", label: "Remove", onSelect: () => {} }]} x={0} y={0} onClose={() => {}} />,
		);
		// "Remove from sidebar" takes the row before the menu unmounts.
		opener.closest("li")?.remove();
		await act(async () => root.render(null));
		expect(active?.textContent).toBe("row c");
		list.remove();
		Reflect.deleteProperty(document, "activeElement");
	});

	it("stays open through clicks inside and closes on the next outside pointer press", async () => {
		const onClose = vi.fn();
		await mount(
			<ContextMenu items={[{ id: "a", label: "Action A", onSelect: () => {} }]} x={10} y={10} onClose={onClose} />,
		);

		const item = document.body.querySelector('[role="menu"] button');
		await act(async () => {
			item?.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
		});
		expect(onClose).not.toHaveBeenCalled();

		await act(async () => {
			document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
		});
		expect(onClose).toHaveBeenCalledTimes(1);
	});

	it("closes when the person scrolls what is under it or the window resizes, not on a scroll that was already under way", async () => {
		let now = 1000;
		const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
		const wheel = async (target: { dispatchEvent(event: Event): boolean } | null, at: number) => {
			now = at;
			await act(async () => {
				target?.dispatchEvent(new Event("wheel", { bubbles: true }));
			});
		};
		try {
			const item = [{ id: "a", label: "Action A", onSelect: () => {} }];
			// A scroll under way: its last event lands just before the right click opens the menu.
			await mount(<ContextMenu items={item} x={10} y={10} onClose={() => {}} />);
			await act(async () => root.unmount());
			await wheel(document.body, 960);
			now = 1000;
			const onClose = vi.fn();
			await mount(<ContextMenu items={item} x={10} y={10} onClose={onClose} />);
			// That trackpad's momentum keeps arriving: its tail never closes the menu.
			await wheel(document.body, 1040);
			await wheel(document.body, 1120);
			expect(onClose).not.toHaveBeenCalled();
			// Scrolling inside the menu (a long one) keeps it.
			await wheel(document.body.querySelector('[role="menu"] button'), 1500);
			expect(onClose).not.toHaveBeenCalled();
			// A new scroll gesture outside closes it.
			await wheel(document.body, 1800);
			expect(onClose).toHaveBeenCalledTimes(1);

			const onResizeClose = vi.fn();
			await act(async () => root.unmount());
			await mount(
				<ContextMenu
					items={[{ id: "a", label: "Action A", onSelect: () => {} }]}
					x={10}
					y={10}
					onClose={onResizeClose}
				/>,
			);
			await act(async () => {
				window.dispatchEvent(new Event("resize"));
			});
			expect(onResizeClose).toHaveBeenCalledTimes(1);
		} finally {
			clock.mockRestore();
		}
	});

	it("closes on a new outside scroll that starts right after it opened, with no scroll before it", async () => {
		let now = 50_000;
		const clock = vi.spyOn(performance, "now").mockImplementation(() => now);
		try {
			const onClose = vi.fn();
			await mount(
				<ContextMenu
					items={[{ id: "a", label: "Action A", onSelect: () => {} }]}
					x={10}
					y={10}
					onClose={onClose}
				/>,
			);
			now = 50_040;
			await act(async () => {
				document.body.dispatchEvent(new Event("wheel", { bubbles: true }));
			});
			expect(onClose).toHaveBeenCalledTimes(1);
		} finally {
			clock.mockRestore();
		}
	});

	it("the touch sheet stays through a scroll and a resize (an on-screen keyboard)", async () => {
		document.documentElement.dataset.platform = "web";
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query === TOUCH_QUERY,
				addEventListener: () => {},
				removeEventListener: () => {},
			}),
		});
		resetShellModeForTests();
		try {
			const onClose = vi.fn();
			await mount(<ContextMenu items={TOOLTIP_ITEMS} onClose={onClose} x={10} y={10} />);
			expect(document.body.querySelector("[data-action-sheet]")).not.toBeNull();
			await act(async () => {
				document.body.dispatchEvent(new Event("wheel", { bubbles: true }));
				window.dispatchEvent(new Event("resize"));
			});
			expect(onClose).not.toHaveBeenCalled();
		} finally {
			Reflect.deleteProperty(window, "matchMedia");
			Reflect.deleteProperty(document.documentElement.dataset, "platform");
			resetShellModeForTests();
		}
	});

	it("disabled items are skipped by navigation and never fire", async () => {
		const onA = vi.fn();
		const onB = vi.fn();
		await mount(
			<ContextMenu
				items={[
					{ id: "a", label: "Disabled A", disabled: true, disabledReason: "nope", onSelect: onA },
					{ id: "b", label: "Action B", onSelect: onB },
				]}
				x={10}
				y={10}
				onClose={() => {}}
			/>,
		);

		// Initial active index skips the disabled first item; Enter hits B.
		await menuKeyDown("Enter");
		expect(onB).toHaveBeenCalledTimes(1);
		expect(onA).not.toHaveBeenCalled();
	});

	it("lands the arrows on a disabled item that says why and skips one that does not; Enter there does nothing", async () => {
		const onSelect = vi.fn();
		const focused: string[] = [];
		vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: HTMLElement) {
			focused.push(this.textContent ?? "");
		});
		await mount(
			<ContextMenu
				items={[
					{ id: "a", label: "Open", onSelect },
					{ id: "b", label: "Hidden", disabled: true, onSelect },
					{ id: "c", label: "Delete", disabled: true, disabledReason: "Running", onSelect },
				]}
				onClose={() => {}}
				x={10}
				y={10}
			/>,
		);
		await menuKeyDown("ArrowDown");
		expect(focused.at(-1)).toBe("Delete");
		await menuKeyDown("Enter");
		expect(onSelect).not.toHaveBeenCalled();
		await menuKeyDown("ArrowDown");
		expect(focused.at(-1)).toBe("Open");
		vi.restoreAllMocks();
	});
});

describe("ContextMenu placement", () => {
	/** A 200×240 menu whose pop-in scale(0.95) still shrinks its bounding box at mount. */
	function stubLayout(): () => void {
		const proto = HTMLElement.prototype as unknown as Record<string, unknown>;
		const saved = ["offsetWidth", "offsetHeight", "getBoundingClientRect"].map(
			key => [key, Object.getOwnPropertyDescriptor(proto, key)] as const,
		);
		Object.defineProperty(proto, "offsetWidth", { configurable: true, get: () => 200 });
		Object.defineProperty(proto, "offsetHeight", { configurable: true, get: () => 240 });
		Object.defineProperty(proto, "getBoundingClientRect", {
			configurable: true,
			value: () => ({ width: 190, height: 228, left: 0, top: 0, right: 190, bottom: 228 }),
		});
		Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
		Object.defineProperty(window, "innerHeight", { configurable: true, value: 900 });
		return () => {
			for (const [key, descriptor] of saved) {
				if (descriptor) Object.defineProperty(proto, key, descriptor);
				else Reflect.deleteProperty(proto, key);
			}
		};
	}

	function menuBox(): { left: string; top: string } {
		const menu = document.body.querySelector('[role="menu"]') as unknown as { style: { left: string; top: string } };
		return { left: menu.style.left, top: menu.style.top };
	}

	it("sizes from the layout box, so an end-aligned menu never runs past the window edge", async () => {
		const restore = stubLayout();
		try {
			await mount(
				<ContextMenu
					align="end"
					items={[{ id: "a", label: "A", onSelect() {} }]}
					onClose={() => {}}
					x={1396}
					y={40}
				/>,
			);
			expect(menuBox()).toEqual({ left: "1196px", top: "40px" });
		} finally {
			restore();
		}
	});

	it("opens above its trigger when there is no room below instead of covering it", async () => {
		const restore = stubLayout();
		try {
			await mount(
				<ContextMenu
					above={862}
					items={[{ id: "a", label: "A", onSelect() {} }]}
					onClose={() => {}}
					x={20}
					y={892}
				/>,
			);
			expect(menuBox()).toEqual({ left: "20px", top: "622px" });
		} finally {
			restore();
		}
	});
});
