/**
 * ⇧⌘F session search: a typed query ranks titles and first prompts at once,
 * then the main-process transcript grep adds sessions that only mention it
 * in the conversation, each quoting the matching text. The grep's pending
 * state is visible, so an empty tail never reads as "nothing else matched".
 */

import { performance } from "node:perf_hooks";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SessionContentMatch, SessionInfo } from "../../../shared/ipc-types";
import { quietBots } from "../../dev-harness/fixture-quiet-bot";
import { I18nProvider, translate } from "../../lib/i18n";
import { LOCAL_DEVICE } from "../../lib/sidebar-memory";
import { useBotsStore } from "../../stores/bots";
import { useProjectOrigins } from "../../stores/project-origins";
import { useSessionStore } from "../../stores/session";
import { useSidebarProjects } from "../../stores/sidebar-projects";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { reportLatency } from "../../test-support/interaction-latency";
import { installPickerViewport } from "../../test-support/picker-viewport";
import { SessionPickerDialog } from "./SessionPickerDialog";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
installPickerViewport(HTMLElement.prototype, 48);
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});
(globalThis as Record<string, unknown>).requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

function session(id: string, title: string): SessionInfo {
	return {
		id,
		path: `/s/${id}.jsonl`,
		title,
		cwd: "/work/app",
		created: "2026-10-01T00:00:00.000Z",
		modified: "2026-10-02T00:00:00.000Z",
		messageCount: 4,
		size: 100,
		status: "complete",
		firstMessage: title,
	};
}

const SESSIONS = [session("a", "Queue retry design"), session("b", "Release notes")];
let pendingSearch: PromiseWithResolvers<SessionContentMatch[]> | null = null;
const search = vi.fn((_query: string, _scope: string): Promise<SessionContentMatch[]> => {
	pendingSearch = Promise.withResolvers<SessionContentMatch[]>();
	return pendingSearch.promise;
});
const list = vi.fn(async (_scope: string): Promise<SessionInfo[]> => SESSIONS);
Object.assign(window as unknown as Record<string, unknown>, {
	omp: { sessions: { list, search } },
});

let root: Root | null = null;

async function flush(ms = 0): Promise<void> {
	await act(async () => {
		await vi.advanceTimersByTimeAsync(ms);
	});
}

async function mount(): Promise<void> {
	useUiStore.getState().openSessionPicker();
	root = createRoot(document.body as unknown as globalThis.Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<SessionPickerDialog />
			</I18nProvider>,
		);
	});
	await flush();
}

function field() {
	const input = document.body.querySelector(
		`input[aria-label="${translate("sessionPicker.searchLabel")}"]`,
	) as unknown as Record<string, unknown>;
	const key = Object.getOwnPropertyNames(input).find(name => name.startsWith("__reactProps$"));
	const props = (key ? input[key] : {}) as { onChange?: (event: object) => void; onKeyDown?: (event: object) => void };
	return { input, props };
}

async function type(value: string): Promise<void> {
	const { input, props } = field();
	Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")?.set?.call(input, value);
	await act(async () => props.onChange?.({ target: input, currentTarget: input }));
}

/** The session rows (the create-worktree row at the end is not one). */
const rows = () =>
	Array.from(document.body.querySelectorAll('[role="option"]:not([data-session-picker-create])')).map(row =>
		(row.textContent ?? "").trim(),
	);

beforeEach(() => {
	vi.useFakeTimers();
});

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useUiStore.setState({ sessionPickerOpen: false });
	pendingSearch = null;
	search.mockClear();
	vi.useRealTimers();
});

describe("SessionPickerDialog content search", () => {
	it("keeps a transcript-only hit for the previous chat and reads its journal (d7 #881)", async () => {
		const state = useBotsStore.getState().state;
		const bot = {
			...quietBots("/s/b.jsonl", true)[0]!,
			home: "/s/b.jsonl",
			sessions: ["/s/b.jsonl"],
			sessionAliases: { "/s/a.jsonl": "/s/b.jsonl" },
		};
		useBotsStore.setState({ state: { ...state, bots: [bot] } });
		const messages = vi.fn(async () => [
			{ role: "user", timestamp: 1, content: [{ type: "text", text: "The lost phrase in A" }] },
		]);
		Reflect.set(window.omp.sessions, "messages", messages);
		try {
			await mount();
			await type("lost phrase");
			await flush(250);
			await act(async () => pendingSearch?.resolve([{ path: "/s/a.jsonl", snippet: "…lost phrase…" }]));
			await flush();
			expect(rows()).toHaveLength(1);
			expect(rows()[0]).toContain("…lost phrase…");
			await act(async () => document.querySelector<HTMLElement>('[role="option"]')!.click());
			await act(() => vi.dynamicImportSettled());
			expect(messages).toHaveBeenCalledExactlyOnceWith("/s/a.jsonl", undefined);
			expect(document.querySelector("[data-board-peek-sheet]")?.textContent).toContain("The lost phrase in A");
			expect(document.querySelector("[data-board-open], [data-board-send]")).toBeNull();
		} finally {
			act(() => useBotsStore.setState({ state }));
			Reflect.deleteProperty(window.omp.sessions, "messages");
		}
	});

	it("ignores a late transcript hit after the query shrinks below the search threshold", async () => {
		await mount();
		await type("retry");
		await flush(250);
		expect(search).toHaveBeenCalledTimes(1);
		await type("q");
		await act(async () => pendingSearch?.resolve([{ path: "/s/b.jsonl", snippet: "stale" }]));
		expect(rows()).toHaveLength(1);
		expect(rows()[0]).toContain("Queue retry design");
	});

	it("cancels a pending transcript lookup on close", async () => {
		await mount();
		await type("retry");
		await act(async () => useUiStore.getState().closeSessionPicker());
		await flush(500);
		expect(search).not.toHaveBeenCalled();
	});

	it("adds transcript-only hits with the matching text after title hits", async () => {
		await mount();
		await type("retry");
		expect(rows()).toHaveLength(1);
		expect(rows()[0]).toContain("Queue retry design");

		await flush(250);
		expect(search).toHaveBeenCalledWith("retry", "global");
		expect(document.body.textContent).toContain(translate("sessionPicker.searchingContent"));

		await act(async () =>
			pendingSearch?.resolve([
				{ path: "/s/a.jsonl" },
				{ path: "/s/b.jsonl", snippet: "…we moved the retry into the queue worker…" },
			]),
		);
		await flush();
		expect(document.body.textContent).not.toContain(translate("sessionPicker.searchingContent"));
		expect(rows()).toHaveLength(2);
		expect(rows()[1]).toContain("Release notes");
		expect(rows()[1]).toContain("…we moved the retry into the queue worker…");
		expect(rows()[1]).toContain(translate("sessionPicker.contentMatch"));
	});
});

describe("SessionPickerDialog automatic titles", () => {
	it("finds a renamed session by its automatic title and shows both names", async () => {
		list.mockResolvedValueOnce([
			...SESSIONS,
			{ ...session("c", "Release prep"), autoTitle: "Fix the login redirect", firstMessage: "hi" },
		]);
		await mount();
		await type("login redirect");
		expect(rows()).toHaveLength(1);
		expect(rows()[0]).toContain("Release prep");
		expect(document.body.querySelector("[data-title-auto]")?.textContent).toBe("Fix the login redirect");
	});
});

describe("SessionPickerDialog listing", () => {
	it("finds every auto-closed review among 743 saved conversations", async () => {
		const catalog = Array.from({ length: 743 }, (_, i) => ({
			...session(String(i), i < 13 ? `Finished review ${i}` : `Other ${i}`),
			...(i < 13 ? { autoClosedChild: true, openedBySession: "/s/home.jsonl" } : {}),
		}));
		list.mockResolvedValueOnce(catalog);
		await mount();
		expect(document.querySelector('[role="option"]')?.getAttribute("aria-setsize")).toBe("743");
		for (let i = 0; i < 13; i++) {
			await type(`Finished review ${i}`);
			expect(rows().some(row => row.includes(`Finished review ${i}`))).toBe(true);
		}
	});

	const longList = () =>
		Array.from({ length: 2500 }, (_, i) => session(String(i), `${i % 2 === 0 ? "Orange" : "Violet"} task ${i}`));

	it("mounts only the viewport and keeps the keyboard target mounted across grouped results", async () => {
		list.mockResolvedValueOnce(longList());
		const previous = useTabsStore.getState().tabs;
		useTabsStore.setState({
			tabs: [
				{
					id: "open",
					cwd: "/work/app",
					status: "ready",
					sessionPath: "/s/1.jsonl",
					kind: "agent",
					unreadDone: false,
				},
			],
		});
		const highlighted = () =>
			document.getElementById(document.querySelector('[role="combobox"]')!.getAttribute("aria-activedescendant")!);
		const key = (key: string) => act(async () => field().props.onKeyDown?.({ key, preventDefault: () => {} }));
		try {
			await mount();
			expect(rows().length).toBeLessThan(50);
			expect(highlighted()?.textContent).toContain("Violet task 1");
			expect(highlighted()?.getAttribute("aria-setsize")).toBe("2500");
			await key("End");
			expect(highlighted()?.textContent).toContain("Violet task 2499");
			expect(highlighted()?.getAttribute("aria-posinset")).toBe("2500");
			await key("Home");
			expect(highlighted()?.textContent).toContain("Violet task 1");
			await type("orange task 2498");
			expect(rows()).toHaveLength(1);
			expect(highlighted()?.textContent).toContain("Orange task 2498");
		} finally {
			await act(async () => {
				useTabsStore.setState({ tabs: previous });
			});
		}
	});

	it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
		"times query changes in the mounted picker",
		async () => {
			list.mockResolvedValueOnce(longList());
			await mount();
			const samples: number[] = [];
			for (let i = -5; i < 100; i++) {
				const query = i % 2 === 0 ? "orange" : "violet";
				const start = performance.now();
				await type(query);
				if (i >= 0) samples.push(performance.now() - start);
				expect(rows()[0]?.toLowerCase()).toContain(query);
			}
			reportLatency("Session picker input to React commit, 2500 sessions", samples, 100);
		},
		60_000,
	);

	it("uses the registered name in project chips, filters and rows, including after a bot rename", async () => {
		const state = useBotsStore.getState().state;
		const cwd = "/fixture/.momo/bots/모모-2";
		const bot = { ...quietBots("/s/home.jsonl", true)[0]!, name: "모모", folder: cwd.normalize("NFD") };
		useBotsStore.setState({ state: { ...state, bots: [bot] } });
		try {
			list.mockResolvedValueOnce([
				{ ...session("home", "Home"), cwd },
				{ ...session("side", "Other chat"), cwd },
				{ ...session("repo", "Ordinary project"), cwd: "/work/website-2" },
			]);
			await mount();
			const chips = () => [...document.querySelectorAll<HTMLElement>('[data-session-picker-chip="project"]')];
			expect(chips().map(chip => chip.textContent)).toContain("모모");
			expect(rows().join(" ")).not.toContain("모모-2");
			expect(rows().join(" ")).toContain("website-2");
			const togglePaths = (label: string) =>
				act(async () => document.querySelector<HTMLElement>(`button[aria-label="${translate(label)}"]`)!.click());
			await togglePaths("sessionPicker.hidePaths");
			await togglePaths("sessionPicker.showPaths");
			expect(rows().join(" ")).toContain(cwd);
			await togglePaths("sessionPicker.hidePaths");
			act(() => useBotsStore.setState({ state: { ...state, bots: [{ ...bot, name: "Courier" }] } }));
			expect(rows().join(" ")).toContain("Courier");
			await type("Courier");
			expect(rows()).toHaveLength(2);
			await type("repo:courier");
			expect(rows()).toHaveLength(2);
			await type("");
			await act(async () =>
				chips()
					.find(chip => chip.textContent === "Courier")!
					.click(),
			);
			expect(rows()).toHaveLength(2);
			expect(rows().join(" ")).toContain("Other chat");
			expect(rows().join(" ")).not.toContain("Ordinary project");
		} finally {
			act(() => useBotsStore.setState({ state }));
		}
	});

	it("shows a registered bot and a moved project conversation, and drops the deleted bot", async () => {
		const state = useBotsStore.getState().state,
			lists = useSidebarProjects.getState().lists;
		const bot = { ...quietBots("/s/live.jsonl", true)[0]!, folder: "/managed/live" };
		useBotsStore.setState({ state: { ...state, bots: [bot] } });
		useSidebarProjects.setState({
			lists: { [LOCAL_DEVICE]: { projects: [], removed: [], worktrees: {}, botsRoot: "/managed" } },
		});
		try {
			list.mockResolvedValueOnce([
				{ ...session("live", "Live bot"), cwd: bot.folder, botChatId: bot.id },
				{ ...session("moved", "Moved conversation"), botChatId: "old" },
				{ ...session("gone", "Deleted bot"), cwd: "/managed/old", botChatId: "old" },
			]);
			await mount();
			expect(rows()).toHaveLength(2);
			expect(rows().join(" ")).toContain(translate("bots.chats.home"));
			expect(rows().join(" ")).not.toContain("Live bot");
			expect(rows().join(" ")).toContain("Moved conversation");
		} finally {
			await act(async () => {
				useBotsStore.setState({ state });
				useSidebarProjects.setState({ lists });
			});
		}
	});
	it("leaves out a session file with no conversation yet (stock's header-only new session)", async () => {
		const headerOnly: SessionInfo = { ...session("empty", ""), messageCount: 0, firstMessage: "", title: null };
		list.mockResolvedValueOnce([...SESSIONS, headerOnly]);
		await mount();
		expect(rows()).toHaveLength(2);
		expect(rows().join("\n")).toContain("Queue retry design");
		expect(rows().join("\n")).toContain("Release notes");
	});

	it("says up front that a session's worktree folder is gone, and opens it as a tab that explains or offers Restore", async () => {
		const removed: SessionInfo = {
			...session("w", "Worktree child"),
			cwd: "/Users/me/.omp/wt/gui-agent-abc123-540bd7d",
		};
		list.mockResolvedValueOnce([removed]);
		const openTab = vi.fn(async () => null);
		useTabsStore.setState({ openTab });
		// The focused session works in the project; the picked one recorded its own (removed) worktree.
		useSessionStore.setState({ cwd: "/work/app" });
		// No answer from git about the folder: the origin store records it as not a repository.
		useProjectOrigins.setState({ origins: { [removed.cwd]: null } });
		await mount();
		expect(rows()[0]).toContain(translate("sessionFolder.gone"));
		const row = document.body.querySelector('[role="option"]') as unknown as { click(): void };
		await act(async () => row.click());
		await flush();
		expect(openTab).toHaveBeenCalledWith({ sessionPath: removed.path, kind: "agent" });
	});
});

describe("SessionPickerDialog extras", () => {
	it("ends with a row that starts a worktree by the typed name, past the operators", async () => {
		useUiStore.setState({ worktreeDialog: null });
		await mount();
		await type("repo:nowhere fix-login");
		expect(rows()).toHaveLength(0);
		const create = document.body.querySelector("[data-session-picker-create]") as unknown as {
			textContent: string;
			click(): void;
		};
		expect(create.textContent).toContain("fix-login");
		await act(async () => create.click());
		expect(useUiStore.getState()).toMatchObject({ sessionPickerOpen: false, worktreeDialog: { name: "fix-login" } });
	});

	it("lists only the sessions a tab here holds under the Open in a tab chip", async () => {
		useTabsStore.setState({
			tabs: [{ id: "t1", cwd: "/work", status: "ready", sessionPath: "/s/a.jsonl", unreadDone: false } as never],
		});
		await mount();
		expect(rows()).toHaveLength(2);
		const chip = document.body.querySelector('[data-session-picker-chip="open"]') as unknown as { click(): void };
		await act(async () => chip.click());
		expect(rows()).toHaveLength(1);
		expect(document.body.querySelector("[data-session-picker-open]")).not.toBeNull();
		await act(async () => {
			useTabsStore.setState({ tabs: [] });
		});
	});
});
