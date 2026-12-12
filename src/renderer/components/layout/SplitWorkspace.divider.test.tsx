/**
 * A split's divider never takes a pane under its 320 px (SplitWorkspace.tsx `SplitBranch`, SplitDivider.tsx
 * `ratioLimits`): the drag stops at the limit while the pointer is held, the keys stop at it on the last step, and the
 * divider announces the range it can take at the width the split is drawn (the sessions' room, each side its share).
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { splitForPlacement } from "../../../shared/split-layout";
import { I18nProvider } from "../../lib/i18n";
import { useTabsStore } from "../../stores/tabs";
import { SplitBranch } from "./SplitWorkspace";
import { loadSidebar } from "./sidebar-chunk";

const { document, window, Event, HTMLElement } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.IS_REACT_ACT_ENVIRONMENT = true;

/** The split drawn 800 px wide: the sessions' room SplitWorkspace measures, and its grid's box for a drag. */
const WIDTH = 800;
beforeAll(async () => {
	// The divider rides in the session list's chunk, which a layout showing a split has before its first frame.
	await loadSidebar();
	Object.defineProperty(HTMLElement.prototype, "getBoundingClientRect", {
		configurable: true,
		value: () => ({ left: 0, top: 0, width: WIDTH, height: 600, right: WIDTH, bottom: 600 }),
	});
});

let root: Root | null = null;
afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	document.body.innerHTML = "";
	useTabsStore.setState({ split: null, activeTabId: null });
});

/** The split as the store holds it: a key or drag's ratio comes back through the store, as in the window. */
function Tree() {
	const node = useTabsStore(state => state.split);
	return node ? (
		<SplitBranch
			node={node}
			path={[]}
			renderPane={tabId => <section data-pane={tabId} />}
			room={{ width: WIDTH, height: 600 }}
		/>
	) : null;
}

async function mountSplit(ratio: number, placement: "right" | "bottom" = "right") {
	const split = { ...splitForPlacement("a", "b", placement), ratio };
	useTabsStore.setState({ split, activeTabId: "a" });
	const host = document.createElement("div");
	document.body.appendChild(host);
	root = createRoot(host as unknown as Element);
	await act(async () =>
		root?.render(
			<I18nProvider>
				<Tree />
			</I18nProvider>,
		),
	);
	return document.querySelector('[role="separator"]') as unknown as HTMLElement;
}

const press = async (target: HTMLElement, key: string) => {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.defineProperty(event, "key", { value: key });
	await act(async () => {
		target.dispatchEvent(event);
	});
};

describe("SplitBranch's divider at 800 px", () => {
	it("stops a stacked pane at the send row limit and announces the same range", async () => {
		const divider = await mountSplit(0.4, "bottom");
		expect(divider.getAttribute("aria-valuemin")).toBe("37");
		expect(divider.getAttribute("aria-valuemax")).toBe("63");
		await press(divider, "ArrowUp");
		expect(useTabsStore.getState().split).toMatchObject({ ratio: 220 / 595 });
	});

	it("announces only the ratios that leave both panes 320 px (40–60 of 795 px shared)", async () => {
		const divider = await mountSplit(0.5);
		expect(divider.getAttribute("aria-valuemin")).toBe("40");
		expect(divider.getAttribute("aria-valuemax")).toBe("60");
	});

	it("stops the keys at the limit on the last step and moves no further", async () => {
		const divider = await mountSplit(0.5);
		const ratio = () => (useTabsStore.getState().split as { ratio: number }).ratio;
		await press(divider, "ArrowRight");
		expect(ratio()).toBeCloseTo(0.55, 10);
		await press(divider, "ArrowRight");
		expect(ratio()).toBeCloseTo(475 / 795, 10);
		await press(divider, "ArrowRight");
		expect(ratio()).toBeCloseTo(475 / 795, 10);
		await press(divider, "ArrowLeft");
		await press(divider, "ArrowLeft");
		await press(divider, "ArrowLeft");
		await press(divider, "ArrowLeft");
		expect(ratio()).toBeCloseTo(320 / 795, 10);
	});

	it("gives a nested split its share of the room: its own panes' 320 px set the outer limit", async () => {
		const half = splitForPlacement("a", "b", "right");
		useTabsStore.setState({ split: { axis: "columns", ratio: 0.5, first: half, second: { tabId: "c" } } });
		const host = document.createElement("div");
		document.body.appendChild(host);
		root = createRoot(host as unknown as Element);
		await act(async () =>
			root?.render(
				<I18nProvider>
					<Tree />
				</I18nProvider>,
			),
		);
		const [outer, inner] = Array.from(document.querySelectorAll('[role="separator"]')) as unknown as HTMLElement[];
		// 800 px cannot hold three 320 px panes: neither divider has a ratio to move to.
		expect(outer.getAttribute("aria-valuemin")).toBe(outer.getAttribute("aria-valuemax"));
		expect(inner.getAttribute("aria-valuemin")).toBe(inner.getAttribute("aria-valuemax"));
	});

	it("holds a drag at the limit while the pointer is down, so no pane is drawn under 320 px", async () => {
		const divider = (await mountSplit(0.5)) as HTMLElement & {
			setPointerCapture: () => void;
			releasePointerCapture: () => void;
		};
		divider.setPointerCapture = vi.fn();
		divider.releasePointerCapture = vi.fn();
		const pointer = (type: string, clientX: number) => {
			const event = new Event(type, { bubbles: true, cancelable: true });
			Object.defineProperties(event, {
				clientX: { value: clientX },
				clientY: { value: 0 },
				pointerId: { value: 1 },
			});
			divider.dispatchEvent(event);
		};
		const grid = divider.parentElement as HTMLElement;
		await act(async () => {
			pointer("pointerdown", 400);
			// The review's 20:80 drag: held at 320 px for the narrow side.
			pointer("pointermove", 160);
		});
		const first = Number.parseFloat(/minmax\(0, ([\d.]+)fr\)/.exec(grid.getAttribute("style") ?? "")?.[1] ?? "0");
		expect((WIDTH - 5) * first).toBeGreaterThanOrEqual(320 - 1e-9);
		await act(async () => pointer("pointerup", 160));
		expect((useTabsStore.getState().split as { ratio: number }).ratio).toBeCloseTo(320 / 795, 10);
	});
});
