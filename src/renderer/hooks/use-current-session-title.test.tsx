/**
 * One session, one name: the title bar and Insights read the attached
 * session's name through this hook, and it must agree with the sidebar row
 * (stored title, else the first prompt), not stop at "New session".
 */

import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SessionInfo } from "../../shared/ipc-types";
import { I18nProvider, translate } from "../lib/i18n";
import { combinedTitle } from "../lib/session-title";
import { useSessionStore } from "../stores/session";
import { useTabsStore } from "../stores/tabs";
import * as botHome from "./use-bot-home-name";
import { useCurrentSessionTitle } from "./use-current-session-title";

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

function row(overrides: Partial<SessionInfo>): SessionInfo {
	return {
		path: "/work/s1.jsonl",
		id: "s1",
		title: null,
		cwd: "/work",
		created: "2026-01-01T00:00:00Z",
		modified: "2026-01-01T00:00:00Z",
		messageCount: 2,
		size: 10,
		status: "complete",
		firstMessage: "",
		...overrides,
	};
}

let listed: SessionInfo[] = [];
(window as unknown as { omp: unknown }).omp = {
	sessions: {
		list: vi.fn(async () => listed),
		listShared: async () => ({ version: "test.1", sessions: listed }),
		delete: vi.fn(async () => {}),
		rename: vi.fn(async () => {}),
	},
	events: { onSessionsChanged: vi.fn(() => () => {}) },
};

function Probe() {
	return <span data-testid="title">{combinedTitle(useCurrentSessionTitle())}</span>;
}

let root: Root;
let container: { remove: () => void };

async function titleFor(
	sessionName: string | null,
	rowOverrides: Partial<SessionInfo> | null,
	autoTitle: string | null = null,
	sessionId = "s1",
): Promise<string> {
	listed = rowOverrides ? [row(rowOverrides)] : [];
	useSessionStore.setState({ status: "ready", sessionId, sessionName, autoTitle });
	container = document.createElement("div") as never;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<Probe />
			</I18nProvider>,
		);
	});
	await act(async () => {
		await new Promise<void>(resolve => setTimeout(resolve, 0));
	});
	return document.querySelector('[data-testid="title"]')?.textContent ?? "missing";
}

afterEach(async () => {
	await act(async () => {
		root.unmount();
	});
	container.remove();
	vi.restoreAllMocks();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
});

describe("useCurrentSessionTitle", () => {
	it.each([
		[null, "Maple Home chat"],
		["첫 인사", "Maple Home chat"],
	])("names a bot home with session name %s", async (name, expected) => {
		vi.spyOn(botHome, "useBotHomeName").mockReturnValue("Maple");
		expect(await titleFor(name, { firstMessage: "shell output" }, "Generated")).toBe(expected);
	});

	it("falls back to the first prompt, as the sidebar row does", async () => {
		expect(await titleFor(null, { firstMessage: "Build the Tally app" })).toBe("Build the Tally app");
	});

	it("prefers the session's own name, then the stored title", async () => {
		expect(await titleFor("Tally", { title: "Stored", firstMessage: "Build" })).toBe("Tally");
		await act(async () => {
			root.unmount();
		});
		container.remove();
		expect(await titleFor(null, { title: "Stored", firstMessage: "Build" })).toBe("Stored");
	});

	it("names a session that is not indexed yet New session, and an indexed blank one Untitled", async () => {
		expect(await titleFor(null, null)).toBe(translate("sidebar.newSession"));
		await act(async () => {
			root.unmount();
		});
		container.remove();
		expect(await titleFor("  ", {})).toBe(translate("sidebar.untitled"));
	});

	it("keeps the name of the row it was opened from until the session says its id", async () => {
		const tab = { id: "t1", cwd: "/work", status: "starting", kind: "agent", unreadDone: false } as const;
		useTabsStore.setState({ tabs: [{ ...tab, sessionPath: "/work/s1.jsonl" }], activeTabId: "t1" });
		expect(await titleFor(null, { firstMessage: "Build the Tally app" }, null, "")).toBe("Build the Tally app");
		await act(async () => root.unmount());
		container.remove();
		// Another tab's session never lends its name.
		useTabsStore.setState({ tabs: [{ ...tab, sessionPath: "/work/s2.jsonl" }], activeTabId: "t1" });
		expect(await titleFor(null, { firstMessage: "Build the Tally app" }, null, "")).toBe(
			translate("sidebar.newSession"),
		);
	});

	it("puts the automatic title beside the name the session holds, from the store", async () => {
		expect(await titleFor("Tally", { title: "Stored", firstMessage: "Build" }, "Fix login bug")).toBe(
			"Tally · Fix login bug",
		);
	});

	it("puts a row's automatic title beside its stored title when the session holds no name yet", async () => {
		expect(await titleFor(null, { title: "Stored", autoTitle: "Fix login bug", firstMessage: "Build" })).toBe(
			"Stored · Fix login bug",
		);
	});

	it("shows the name alone when the automatic title says the same, and never beside a first prompt", async () => {
		expect(await titleFor("Tally", { title: "Tally" }, "Tally")).toBe("Tally");
		await act(async () => {
			root.unmount();
		});
		container.remove();
		expect(await titleFor(null, { title: null, autoTitle: "Fix login bug", firstMessage: "Build" })).toBe("Build");
	});
});
