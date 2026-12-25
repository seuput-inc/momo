import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { RemoteState } from "../../../shared/ipc-types";
import type { EndedQuestion } from "../../../shared/items-v2";
import { I18nProvider, loadLocale, setLanguageOverride } from "../../lib/i18n";
import { resetSnapshotsForTest, snapshots } from "../../lib/snapshot-cache";
import { useRemoteStore } from "../../stores/remote";
import { QuestionHistory } from "./QuestionHistory";

const NOW = Date.now();
const ask = (key: string, minutes: number, extra: Partial<EndedQuestion> = {}): EndedQuestion =>
	({
		source: "ask",
		key,
		title: "Release",
		session: "/s/a.jsonl",
		question: { text: `Question ${key}`, options: ["Yes", "No"] },
		outcome: "answered",
		answer: "Yes",
		askedAt: NOW - minutes * 60_000 - 1000,
		at: NOW - minutes * 60_000,
		...extra,
	}) as EndedQuestion;

let root: Root;
let answers: Map<string | null, EndedQuestion[]>;
let changed: ((change: { device: string | null; reseed: boolean }) => void)[];
let itemsV2: ReturnType<typeof vi.fn>;
const initialRemote = useRemoteStore.getState();

const hosts = (...list: [string, "online" | "offline"][]) =>
	useRemoteStore.setState({
		state: {
			hosts: list.map(([deviceId, state]) => ({ deviceId, name: `Mac ${deviceId}`, state })),
			forgotten: [],
		} as unknown as RemoteState,
	});

beforeAll(() => loadLocale("en"));

beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body></body></html>");
	const stored = new Map<string, string>();
	const localStorage = {
		get length() {
			return stored.size;
		},
		key: (index: number) => [...stored.keys()][index] ?? null,
		getItem: (key: string) => stored.get(key) ?? null,
		setItem: (key: string, value: string) => void stored.set(key, value),
		removeItem: (key: string) => void stored.delete(key),
	};
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		localStorage,
		IS_REACT_ACT_ENVIRONMENT: true,
	}))
		vi.stubGlobal(key, value);
	Reflect.set(window, "localStorage", localStorage);
	resetSnapshotsForTest();
	setLanguageOverride("en");
	answers = new Map();
	changed = [];
	// Pages of 50 with the newest first, as a host gives them; a computer without rows is too old to know the question.
	itemsV2 = vi.fn(async (device: string | null, request: { before?: { number: number } }) => {
		const all = answers.get(device);
		if (!all) throw new Error("Invalid protocol 2 item query.");
		const from = request.before?.number ?? 0;
		const history = all.slice(from, from + 50);
		const next = from + 50 < all.length ? { at: history.at(-1)!.at, number: from + 50 } : null;
		return { protocol: 2, history, next };
	});
	Reflect.set(window, "omp", {
		bots: {
			itemsV2,
			onItemsV2Changed: (callback: (typeof changed)[number]) => {
				changed.push(callback);
				return () => {
					changed = changed.filter(entry => entry !== callback);
				};
			},
		},
	});
	root = createRoot(document.body as unknown as Element);
});

afterEach(async () => {
	await act(async () => root.unmount());
	useRemoteStore.setState(initialRemote, true);
	resetSnapshotsForTest();
	setLanguageOverride(null);
	vi.useRealTimers();
	vi.unstubAllGlobals();
});

const show = () =>
	act(async () =>
		root.render(
			<I18nProvider>
				<QuestionHistory />
			</I18nProvider>,
		),
	);
const rows = () => [...document.querySelectorAll("[data-history-row]")];
const keys = () => rows().map(entry => entry.getAttribute("data-history-row"));
const press = (element: Element | null | undefined) =>
	act(async () => {
		element?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});

describe("QuestionHistory", () => {
	it("lists every computer's ended questions folded, and opens one to its choices and chat", async () => {
		answers.set(null, [ask("here/1", 1), ask("here/2", 9, { outcome: "withdrawn", answer: undefined })]);
		answers.set("a", [ask("a/1", 5)]);
		hosts(["a", "online"], ["old", "online"]);
		await show();
		expect(keys()).toEqual(["here/1", "a/1", "here/2"]);
		expect(rows()[1]?.textContent).toContain("Mac a");
		expect(rows()[2]?.textContent).toContain("Withdrawn");
		expect(document.querySelectorAll("[data-history-details]")).toHaveLength(0);
		expect(document.querySelectorAll('[aria-expanded="true"]')).toHaveLength(0);

		await press(rows()[1]?.querySelector("button"));
		expect(document.querySelectorAll("[data-history-details]")).toHaveLength(1);
		expect(rows()[1]?.querySelector('[data-history-option="picked"]')?.textContent).toBe("Yes");
		expect(rows()[1]?.querySelector("[data-history-open]")).not.toBeNull();
	});

	it("says who ended each question, folded and open, with the bot's name and reason or the owner's own words", async () => {
		answers.set(null, [
			ask("mine", 1, { answer: "Yes, but only at noon" }),
			ask("bot", 2, { outcome: "self_decided", decidedBy: "Cedar", answer: "The deadline came first" }),
			ask("agent", 3, { outcome: "self_decided", answer: "No" }),
			ask("back", 4, { outcome: "withdrawn", answer: "Settled elsewhere" }),
		]);
		await show();
		const by = () =>
			rows().map(entry => [...entry.querySelectorAll("[data-history-by]")].map(badge => badge.textContent));
		expect(by()).toEqual([["You answered"], ["Bot decided"], ["Bot decided"], ["Withdrawn"]]);
		for (const entry of rows()) await press(entry.querySelector("button"));
		expect(by()).toEqual([["You answered"], ["Bot decided"], ["Bot decided"], ["Withdrawn"]]);
		expect(rows().map(entry => entry.querySelector("[data-history-words]")?.textContent)).toEqual([
			"but only at noon",
			"CedarThe deadline came first",
			undefined,
			"Settled elsewhere",
		]);
		expect(rows()[2]?.querySelector('[data-history-option="picked"]')?.textContent).toBe("No");
	});

	it("shows nothing at all without history", async () => {
		answers.set(null, []);
		await show();
		expect(document.body.textContent).toBe("");
	});

	it("adds older rows on request, reading on only where the shown ones ran out", async () => {
		answers.set(
			null,
			Array.from({ length: 65 }, (_, index) => ask(`here/${index}`, index)),
		);
		await show();
		expect(rows()).toHaveLength(20);
		const more = () => document.querySelector("[data-history-more]");
		await press(more());
		expect(rows()).toHaveLength(40);
		expect(itemsV2).toHaveBeenCalledTimes(1);
		await press(more());
		expect(rows()).toHaveLength(60);
		expect(itemsV2).toHaveBeenCalledTimes(2);
		await press(more());
		expect(rows()).toHaveLength(65);
		expect(more()).toBeNull();
	});

	it("reads a computer again when its items change, and keeps the last rows of one that is away", async () => {
		answers.set(null, [ask("here/1", 5)]);
		answers.set("a", [ask("a/1", 6)]);
		hosts(["a", "online"]);
		await show();
		vi.useFakeTimers();
		answers.set("a", [ask("a/2", 1), ask("a/1", 6)]);
		itemsV2.mockClear();
		await act(async () => {
			for (const push of changed) {
				push({ device: "a", reseed: false });
				push({ device: "a", reseed: false });
			}
			await vi.advanceTimersByTimeAsync(300);
		});
		expect(itemsV2.mock.calls.map(call => call[0])).toEqual(["a"]);
		expect(keys()).toEqual(["a/2", "here/1", "a/1"]);
		vi.useRealTimers();

		// The page opens again while that computer is off: what it gave last is still in the list.
		snapshots().flush();
		await act(async () => root.unmount());
		hosts(["a", "offline"]);
		itemsV2.mockClear();
		root = createRoot(document.body as unknown as Element);
		await show();
		expect(itemsV2.mock.calls.map(call => call[0])).toEqual([null]);
		expect(keys()).toEqual(["a/2", "here/1", "a/1"]);
		// Unpaired, it takes its rows along.
		await act(async () => hosts());
		expect(keys()).toEqual(["here/1"]);
	});
});
