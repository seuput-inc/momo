import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";
import { type SessionSummary, unsavedSessionKey } from "../../../shared/session-summary";
import { I18nProvider } from "../../lib/i18n";
import type { TitleParts } from "../../lib/session-title";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../stores/hosted-sessions";
import { useProjectOrigins } from "../../stores/project-origins";
import { useSidebarPrefs } from "../../stores/sidebar-prefs";
import { useSidebarProjects } from "../../stores/sidebar-projects";
import { type SessionTab, tabDisplayParts, useTabsStore } from "../../stores/tabs";
import { PaneSwitcher, SplitPaneHeader } from "./SplitWorkspace";

/** What main says of the pane's session (its tab has no file yet: it is summarized under the tab). */
function summarize(fields: Partial<SessionSummary>): void {
	const summary: SessionSummary = {
		sessionPath: unsavedSessionKey("pane"),
		tabId: "pane",
		cwd: "/work",
		kind: "agent",
		status: "ready",
		agents: [],
		...fields,
	};
	useHostedSessionsStore.setState({ summaries: { [LOCAL_SUMMARIES]: { version: "test.1", sessions: [summary] } } });
}

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
let root: Root | undefined;
let container: globalThis.HTMLElement;
const tab: SessionTab = {
	id: "pane",
	kind: "agent",
	cwd: "/Users/test/Desktop/GitHub/omgdesk",
	title: "메인",
	status: "ready",
	unreadDone: false,
};

async function mount(shown: SessionTab = tab, parts: TitleParts = { title: "메인" }) {
	container = document.createElement("div") as unknown as globalThis.HTMLElement;
	document.body.appendChild(container as never);
	root = createRoot(container);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<SplitPaneHeader parts={parts} tab={shown} />
			</I18nProvider>,
		);
	});
}

afterEach(async () => {
	await act(async () => {
		root?.unmount();
	});
	root = undefined;
	container?.remove();
	useSidebarPrefs.setState({ groupAliases: {} });
	useProjectOrigins.getState().reset();
	useTabsStore.getState().reset();
	useHostedSessionsStore.setState({ summaries: {} });
});

describe("split pane breadcrumb", () => {
	it("shows muted project, title and the title-bar separator with cwd only in a tooltip", async () => {
		await mount();
		const project = container.querySelector(`[title="${tab.cwd}"]`);
		expect(project?.textContent).toBe("omgdesk");
		expect(project?.className).toContain("text-(--sc-text-muted)");
		expect(container.querySelector(".omp-titlebar-crumb-sep")).not.toBeNull();
		expect(container.textContent).toContain("메인");
		expect(container.textContent).not.toContain(tab.cwd);
		expect(container.querySelector("button")).not.toBeNull();
	});

	it("uses the same project alias as the title bar", async () => {
		useSidebarPrefs.setState({ groupAliases: { [tab.cwd]: "My project" } });
		await mount();
		expect(container.querySelector(`[title="${tab.cwd}"]`)?.textContent).toBe("My project");
	});

	it("names a paired host's project as the host does, never by this computer's alias for the same path", async () => {
		useSidebarPrefs.setState({ groupAliases: { [tab.cwd]: "My project" } });
		const layout = { pinnedGroups: [], pinnedSessions: [], archivedSessions: [], groupOrder: [], sessionOrder: {} };
		useSidebarProjects.setState({
			lists: {
				"dev-1": {
					projects: [],
					removed: [],
					worktrees: {},
					layout: { ...layout, groupAliases: { [tab.cwd]: "Host shop" } },
				},
			},
		});
		await mount({ ...tab, device: "dev-1" });
		expect(container.querySelector(`[title="${tab.cwd}"]`)?.textContent).toBe("Host shop");
		useSidebarProjects.setState({ lists: {} });
	});
});

describe("split pane header automatic title", () => {
	it("shows a paired host's tab name with the automatic title its TAB_STATUS carried, muted beside it", async () => {
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "remote",
			cwd: "/host/work",
			status: "ready",
			device: "dev-1",
			title: "Release prep",
			autoTitle: "Fix login bug",
		});
		const remote = useTabsStore.getState().tabs.find(entry => entry.id === "remote") as SessionTab;
		const parts = tabDisplayParts(remote, useTabsStore.getState().tabs, undefined, "Untitled");
		await mount(remote, parts);
		const header = container.querySelector("header");
		expect(header?.querySelector("[data-title-name]")?.textContent).toBe("Release prep");
		expect(header?.querySelector("[data-title-auto]")?.textContent).toContain("Fix login bug");

		await act(async () => root?.unmount());
		container.remove();
		useTabsStore.getState().applyTabStatus({
			kind: "agent",
			tabId: "remote",
			cwd: "/host/work",
			status: "ready",
			device: "dev-1",
			autoTitle: null,
		});
		const cleared = useTabsStore.getState().tabs.find(entry => entry.id === "remote") as SessionTab;
		await mount(cleared, tabDisplayParts(cleared, useTabsStore.getState().tabs, undefined, "Untitled"));
		expect(container.querySelector("header [data-title-auto]")).toBeNull();
	});
});

describe("split pane header working title", () => {
	const light = () => container.querySelector("header [data-working]");

	it("shimmers a running session's own title, with no border light and no spinner", async () => {
		summarize({ status: "running" });
		await mount();
		expect(light()?.getAttribute("data-working")).toBe("turn");
		expect(light()?.classList.contains("omp-live-text")).toBe(true);
		expect(container.querySelector("header .omp-live-edge")).toBeNull();
		expect(container.querySelector("[role='status']")).toBeNull();
		expect(container.querySelector("header")?.getAttribute("data-pane-running")).toBe("true");
	});

	it("leaves idle and failed headers unlit, tints a waiting one still; starting keeps the spinner", async () => {
		for (const fields of [{ status: "ready" as const }, { status: "error" as const }]) {
			summarize(fields);
			await mount();
			expect(light()).toBeNull();
			await act(async () => root?.unmount());
			container.remove();
		}
		summarize({ status: "running", ask: "input" });
		await mount();
		expect(light()?.getAttribute("data-working")).toBe("waiting");
		expect(container.querySelector("header")?.getAttribute("data-pane-running")).not.toBe("true");
		await act(async () => root?.unmount());
		container.remove();
		summarize({ status: "starting" });
		await mount();
		expect(light()).toBeNull();
		expect(container.querySelector("[role='status']")).not.toBeNull();
	});

	it("says what the session's summary says, not what the tab it was handed holds", async () => {
		// The tab still reads running and waiting; the computer running it says it restarts: no question, a spinner.
		summarize({ status: "restarting", ask: "input" });
		await mount({ ...tab, status: "running", awaitingInput: "input" });
		expect(light()).toBeNull();
		expect(container.querySelector("[role='status']")).not.toBeNull();
		expect(container.querySelector("header")?.getAttribute("data-pane-running")).not.toBe("true");
	});
});

describe("pane switcher", () => {
	it("marks the pane on screen as the group's current item, never as a pressed toggle", async () => {
		container = document.createElement("div") as unknown as globalThis.HTMLElement;
		document.body.appendChild(container as never);
		root = createRoot(container);
		const picked: string[] = [];
		await act(async () => {
			root?.render(
				<I18nProvider>
					<PaneSwitcher
						activeTabId="b"
						ids={["a", "b"]}
						labelFor={id => ({ title: `pane ${id}`, ...(id === "b" ? { auto: "auto b" } : {}) })}
						onPick={id => picked.push(id)}
					/>
				</I18nProvider>,
			);
		});
		const buttons = [...container.querySelectorAll(".omp-pane-switcher > button")];
		expect(buttons.map(button => button.getAttribute("aria-current"))).toEqual([null, "true"]);
		expect(container.querySelector("[aria-pressed]")).toBeNull();
		await act(async () => {
			buttons[0].dispatchEvent(new Event("click", { bubbles: true }));
		});
		expect(picked).toEqual(["a"]);
		expect(buttons[1]?.querySelector("[data-title-auto]")?.textContent).toContain("auto b");
		expect(buttons[0]?.querySelector("[data-title-auto]")).toBeNull();
	});
});
