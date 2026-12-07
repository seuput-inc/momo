import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import type { Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot } from "../../../../shared/bots";
import { I18nProvider } from "../../../lib/i18n";

const { document, window, Element, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Element,
	Event,
	HTMLElement,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
Reflect.set(window, "omp", { prefs: { get: vi.fn(async () => undefined), set: vi.fn(async () => {}) } });

// The sheet's parts are their own tests' (WorkBoard, BotInspectorHome, WorkSummaryPanel): here only what the one
// sheet holds, in which order, and what a tap on a board row does to it.
const seen = vi.hoisted(() => ({ board: [] as { sheet: string | undefined; pane: boolean }[] }));
vi.mock("../work-board/WorkBoard", () => ({
	BoardMeters: ({ sheet }: { sheet?: boolean }) => <div data-part="meters" data-sheet={String(sheet)} />,
	WorkBoard: ({ pane, sheet }: { pane: HTMLElement; sheet?: string }) => {
		seen.board.push({ sheet, pane: pane.classList.contains("omp-session-pane") });
		return (
			<div data-part="board">
				<button className="omp-work-board-fold" data-row="fold" type="button" />
				<button className="omp-work-board-row" data-row="leads" type="button" />
				<button className="omp-work-board-row" data-board-expands="" data-row="expands" type="button" />
			</div>
		);
	},
}));
vi.mock("../../bots/BotInspectorHome", () => ({
	BotInspectorHome: (props: { bot: Bot; sheet?: boolean; sheetHead?: ReactNode; sheetWork?: ReactNode }) => (
		<div data-part="home" data-sheet={String(props.sheet)}>
			{props.sheetHead}
			<div data-part="workers" />
			{props.sheetWork}
			<div data-part="items" />
		</div>
	),
}));
vi.mock("../../panels/WorkSummaryPanel", () => ({ WorkSummaryPanel: () => <div data-part="work-view" /> }));
vi.mock("../../common", () => ({
	Sheet: (props: { open: boolean; title: string; kind: string; children: ReactNode }) =>
		props.open ? (
			<div data-sheet-kind={props.kind} data-title={props.title}>
				{props.children}
			</div>
		) : null,
}));

const { createRoot } = await import("react-dom/client");
const { default: WorkRailSheet } = await import("./WorkRailSheet");

let root: Root;
let host: HTMLElement;
const onClose = vi.fn();

async function mount(bot: Bot | undefined): Promise<void> {
	host = document.createElement("section") as unknown as HTMLElement;
	host.className = "omp-session-pane";
	document.body.appendChild(host as never);
	root = createRoot(host as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<WorkRailSheet bot={bot} onClose={onClose} open pane={host} />
			</I18nProvider>,
		);
	});
}

const parts = () => [...host.querySelectorAll("[data-part]")].map(part => part.getAttribute("data-part"));
const tap = (row: string) => act(async () => host.querySelector<HTMLElement>(`[data-row="${row}"]`)?.click());

afterEach(async () => {
	await act(async () => root?.unmount());
	host?.remove();
	seen.board = [];
	onClose.mockClear();
});

describe("the phone's one work sheet (#121)", () => {
	it("reads a project session as the meters, the board's zones, then the Work view", async () => {
		await mount(undefined);
		expect(parts()).toEqual(["meters", "board", "work-view"]);
		expect(host.querySelector('[data-part="meters"]')?.getAttribute("data-sheet")).toBe("true");
		expect(seen.board.at(-1)).toEqual({ sheet: "session", pane: true });
		expect(host.querySelector("[data-sheet-kind]")?.getAttribute("data-title")).toBe("Work");
	});

	it("reads a bot's chat as its Home, the meters over it and the board's zones under its Workers", async () => {
		await mount({ id: "momo", name: "Momo" } as Bot);
		expect(parts()).toEqual(["home", "meters", "workers", "board", "items"]);
		expect(host.querySelector('[data-part="home"]')?.getAttribute("data-sheet")).toBe("true");
		expect(seen.board.at(-1)).toEqual({ sheet: "bot", pane: true });
		expect(host.querySelector("[data-sheet-kind]")?.getAttribute("data-title")).toBe("Momo");
	});

	it("gives way to a board row that leads elsewhere; a zone's fold and a row that opens in place keep it", async () => {
		await mount(undefined);
		await tap("fold");
		await tap("expands");
		expect(onClose).not.toHaveBeenCalled();
		await tap("leads");
		expect(onClose).toHaveBeenCalledOnce();
	});
});
