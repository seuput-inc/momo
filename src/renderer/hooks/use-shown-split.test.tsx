/**
 * One pane and the switcher where a split's panes cannot each have 320 px of the sessions' measured room
 * (`useSinglePane`, session-room.ts `splitFits`, by the tracks drawn), or before the divider's chunk is here; the split
 * itself is kept and comes back with the room.
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { splitForPlacement, splitTabIds } from "../../shared/split-layout";
import { resetSessionRoomForTests, setSessionRoom } from "../components/layout/session-room";
import { useTabsStore } from "../stores/tabs";
import { useUiStore } from "../stores/ui";
import { useShownSplit, useSinglePane } from "./use-shown-split";

/** Whether the session list's chunk, which carries the divider, is here (it is, but in the case that holds it back). */
const divider = vi.hoisted(() => ({ here: true }));
vi.mock("../components/layout/sidebar-chunk", () => ({ useSplitDivider: () => (divider.here ? () => null : null) }));

const { document, window, Event } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.IS_REACT_ACT_ENVIRONMENT = true;

let seen: { single: boolean; shown: string[] | null } | null = null;
function Probe() {
	const single = useSinglePane();
	const shown = useShownSplit();
	seen = { single, shown: shown ? splitTabIds(shown) : null };
	return null;
}

let root: Root | null = null;
/** The sessions' room SplitWorkspace measures: the window less the sides. */
async function mountAt(room: number) {
	setSessionRoom(room);
	const host = document.createElement("div");
	document.body.appendChild(host);
	root = createRoot(host as unknown as Element);
	await act(async () => root?.render(<Probe />));
}

async function resizeTo(room: number) {
	await act(async () => setSessionRoom(room));
}

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	seen = null;
	useTabsStore.setState({ split: null });
	useUiStore.setState({ paneExpanded: false });
	resetSessionRoomForTests();
});

describe("useSinglePane", () => {
	it("shows both panes while each has 320 px, one pane below that, and both again on the way back", async () => {
		useTabsStore.setState({ split: splitForPlacement("a", "b", "right") });
		// 645 = 2 × 320 + the 5 px divider: the narrowest room that draws both panes.
		await mountAt(645);
		expect(seen).toEqual({ single: false, shown: ["a", "b"] });
		await resizeTo(644);
		expect(seen).toEqual({ single: true, shown: null });
		// An 800 px window beside a 280 px list leaves 520: one pane and the switcher, the split kept.
		await resizeTo(520);
		expect(seen?.single).toBe(true);
		expect(useTabsStore.getState().split).not.toBeNull();
		await resizeTo(1160);
		expect(seen).toEqual({ single: false, shown: ["a", "b"] });
	});

	it("needs one pane's width for a stacked split and three panes' for three side by side", async () => {
		useTabsStore.setState({ split: splitForPlacement("a", "b", "bottom") });
		await mountAt(320);
		expect(seen?.single).toBe(false);
		const three = {
			axis: "columns" as const,
			ratio: 0.5,
			first: splitForPlacement("a", "b", "right"),
			second: { tabId: "c" },
		};
		await act(async () => useTabsStore.setState({ split: three }));
		await resizeTo(1294);
		expect(seen?.single).toBe(true);
		await resizeTo(1295);
		expect(seen?.single).toBe(false);
	});

	it("follows the split's ratio: a 20:80 split at 800 px shows one pane", async () => {
		useTabsStore.setState({ split: { ...splitForPlacement("a", "b", "right"), ratio: 0.2 } });
		await mountAt(800);
		expect(seen?.single).toBe(true);
		await act(async () => useTabsStore.setState({ split: splitForPlacement("a", "b", "right") }));
		expect(seen?.single).toBe(false);
	});

	it("shows one pane until the divider's chunk is here, so the divider pressed is always the real one", async () => {
		useTabsStore.setState({ split: splitForPlacement("a", "b", "right") });
		divider.here = false;
		try {
			await mountAt(1400);
			expect(seen).toEqual({ single: true, shown: null });
			divider.here = true;
			// The chunk lands: the next render reads it and draws the split.
			await resizeTo(1401);
			expect(seen).toEqual({ single: false, shown: ["a", "b"] });
		} finally {
			divider.here = true;
		}
	});

	it("never shows one pane for a window with no split", async () => {
		await mountAt(300);
		expect(seen).toEqual({ single: false, shown: null });
	});
});
