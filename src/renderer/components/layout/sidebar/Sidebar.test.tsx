/**
 * Sidebar integration contracts: sessions-first layout (project switcher,
 * New session, filter, sessions by project, Agents/Insights/Settings + help
 * footer), Code/Work lanes, first-class global chats, project group context
 * menu (8 items), session row context menu (11 items), archive/restore,
 * move to project, pinned-first ordering,
 * per-session busy gates, status as icon + text, and tab-first opening (an
 * untouched empty tab is replaced instead of left behind).
 */

import { readFileSync, writeFileSync } from "node:fs";
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, type Mock, onTestFinished, vi } from "vitest";
import { type AgentReviewItem, wrapAgentMessage } from "../../../../shared/agent-control";
import type { Bot, Room } from "../../../../shared/bots";
import { codedError } from "../../../../shared/ipc-error-codes";
import {
	type HostView,
	type OmpApi,
	type RemoteState,
	type SessionInfo,
	THIS_COMPUTER_PATH_TAB,
} from "../../../../shared/ipc-types";
import type { ItemSummary } from "../../../../shared/items-v2";
import { TAILSCALE_HINT_AFTER_MS } from "../../../../shared/link-notice";
import { type SessionSummary, unsavedSessionKey } from "../../../../shared/session-summary";
import { type RailPin, readSidebarPrefs, sidebarPatch } from "../../../../shared/sidebar-prefs";
import type {
	SidebarLayout,
	SidebarProjectsApi,
	SidebarProjectsRequest,
	SidebarProjectsState,
} from "../../../../shared/sidebar-projects";
import { CHATS_ORDER_KEY } from "../../../../shared/sidebar-rows";
import { PHONE_QUERY, TOUCH_QUERY } from "../../../hooks/shell-queries";
import { resetShellModeForTests } from "../../../hooks/use-shell-mode";
import { useTabListRows } from "../../../hooks/use-tab-list-rows";
import { useWorkspaceRecency } from "../../../hooks/use-workspace-recency";
import { useBotsFeature } from "../../../lib/bots-source";
import { DEVICE_COLORS } from "../../../lib/device-color";
import { formatTimeAgo } from "../../../lib/format";
import { I18nProvider, translate } from "../../../lib/i18n";
import { resetLastReadForTest } from "../../../lib/last-read";
import { cacheDeviceOrder, LOCAL_DEVICE, readCachedDeviceOrder } from "../../../lib/sidebar-memory";
import { useAgentReviewStore } from "../../../stores/agent-review";
import { useBotsStore } from "../../../stores/bots";
import { useBotsView } from "../../../stores/bots-view";
import { useClosedChildrenStore } from "../../../stores/closed-children";
import { useComposerStore } from "../../../stores/composer";
import { LOCAL_SUMMARIES, useHostedSessionsStore } from "../../../stores/hosted-sessions";
import { useMessagesStore } from "../../../stores/messages";
import { useNewTasksStore } from "../../../stores/new-tasks";
import { useProjectOrigins } from "../../../stores/project-origins";
import { useQueueStore } from "../../../stores/queue";
import { useRemoteStateSync, useRemoteStore } from "../../../stores/remote";
import { useSessionStore } from "../../../stores/session";
import { useSessionLinksStore } from "../../../stores/session-links";
import { resetSessionListFeeds, sessionListFeed } from "../../../stores/session-list";
import { useSessionPortsStore } from "../../../stores/session-ports";
import { deleteSessionRuntime, setFocusedSessionRuntime } from "../../../stores/session-runtime-context";
import { resetSessionTargetsForTest } from "../../../stores/session-targets";
import { useSidebarFolds } from "../../../stores/sidebar-folds";
import { useSidebarPrefs } from "../../../stores/sidebar-prefs";
import { useSidebarProjects } from "../../../stores/sidebar-projects";
import { askSidebar, openProjectDialog, useSidebarRequest } from "../../../stores/sidebar-request";
import { useSidebarSubagentsStore } from "../../../stores/sidebar-subagents";
import { ensureTabRuntime } from "../../../stores/tab-runtime";
import { useTabsStore } from "../../../stores/tabs";
import { useToastStore } from "../../../stores/toast";
import { useUiStore } from "../../../stores/ui";
import { flush, requestFrame } from "../../../test-support/clock";
import { setWebPwa, type WebPwa } from "../../../web/pwa";
import * as web from "../../../web/runtime";
import type { WsConnectionState } from "../../../web/ws-transport";
import { BotChats } from "../../bots/BotChats";
import { openBotPage } from "../../bots/bot-page";
import * as botView from "../../bots/bot-view";
import { botHandoffs, handoff } from "../../bots/test-bot-handoffs";
import { shouldSuppressTranscriptContextMenu } from "../../chat/ChatStream";
import { loadSidebar } from "../sidebar-chunk";
import { TabHousekeeping } from "../TabHousekeeping";
import * as handoffHooks from "./list-focus-handoff";
import { Sidebar } from "./Sidebar";
import { SidebarProjectSection } from "./SidebarProjectSection";
import { resetSidebarCustomizeForTests, SidebarCustomizeHost } from "./sidebar-customize";

// The list's chunk is here before a docked list's first frame, a split's divider with it (a split waits for it).
beforeAll(async () => {
	await loadSidebar();
});

const { document, window, Event, HTMLElement, Node } = parseHTML("<html><body></body></html>");

const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
globals.requestAnimationFrame = requestFrame;
(HTMLElement.prototype as unknown as { select: () => void }).select = () => {};

interface TestElement {
	textContent: string | null;
	className: string;
	firstChild: { textContent: string | null } | null;
	remove: () => void;
	getAttribute: (name: string) => string | null;
	querySelector: (selector: string) => TestElement | null;
	querySelectorAll: (selector: string) => TestElement[];
}

interface MockOmp {
	remote: { setDeviceSectionOrder: Mock<OmpApi["remote"]["setDeviceSectionOrder"]> };
	sidecar: {
		defaultWorkspace: Mock<(device?: string) => Promise<string>>;
		selectProject: Mock<() => Promise<string | null>>;
		setProject: Mock<(cwd: string) => Promise<boolean>>;
	};
	sessions: {
		list: Mock<(scope: string, device?: string) => Promise<SessionInfo[]>>;
		/** The feed's read: answered by `list` (a test sets that), so its calls say which lists were read. */
		listShared: (device?: string) => Promise<{ version: string; sessions: SessionInfo[] }>;
		delete: Mock<(path: string) => Promise<void>>;
		stop: Mock<(path: string, device?: string) => Promise<void>>;
		rename: Mock<(path: string, name: string) => Promise<void>>;
		search: Mock<(query: string, scope: string) => Promise<string[]>>;
		openInNewWindow: Mock<(payload: { sessionPath?: string }) => Promise<boolean>>;
		move: Mock<(path: string, cwd: string) => Promise<string>>;
		links: Mock<(command: { type: string }, device?: string) => Promise<unknown>>;
	};
	events: {
		onSessionsChanged: Mock<() => () => void>;
		onTabStatus: Mock<() => () => void>;
		onMenuAction: Mock<() => () => void>;
		onSessionLinksChanged: Mock<() => () => void>;
	};
	tabs: {
		list: Mock<() => Promise<unknown[]>>;
		spawn: Mock<(payload: unknown) => Promise<{ tabId: string; cwd?: string } | null>>;
		openBotChat: Mock<
			(
				botId: string,
				sessionPath?: string | null,
			) => Promise<{ tabId: string | null; refusal?: string; ownerTabId?: string } | null>
		>;
		setActive: Mock<(tabId: string) => Promise<boolean>>;
		close: Mock<(tabId: string) => Promise<boolean>>;
		getSessionOwner: Mock<(path: string) => Promise<null>>;
	};
	prefs: {
		get: Mock<(key: string) => Promise<unknown>>;
		set: Mock<(key: string, value: unknown) => Promise<void>>;
		updateSidebar: Mock<(change: unknown) => Promise<void>>;
	};
	system: {
		showOpenDialog: Mock<(filters?: unknown, options?: unknown) => Promise<string[] | null>>;
		revealPath: Mock<(path: string) => Promise<{ ok: boolean }>>;
		openPath: Mock<(path: string) => Promise<{ ok: boolean }>>;
		openExternal: Mock<(url: string) => Promise<void>>;
	};
	rpc: Record<string, Mock<(...args: unknown[]) => Promise<unknown>>>;
	/** This computer's project list as main keeps it (src/main/sidebar-projects.ts), per device. */
	sidebarProjects: {
		lists: Record<string, SidebarProjectsState>;
		command: Mock<(request: SidebarProjectsRequest, device?: string) => Promise<SidebarProjectsState>>;
		onState: Mock<SidebarProjectsApi["onState"]>;
	};
}

type StudioSessions = (device: string) => SessionInfo[];

function installMockOmp(sessionList: SessionInfo[], studioSessions?: StudioSessions): MockOmp {
	const omp: MockOmp = {
		remote: { setDeviceSectionOrder: vi.fn<OmpApi["remote"]["setDeviceSectionOrder"]>(async () => {}) },
		sidecar: {
			defaultWorkspace: vi.fn(async () => "/default/work"),
			selectProject: vi.fn(async () => null),
			setProject: vi.fn(async () => true),
		},
		sessions: {
			list: vi.fn(async () => sessionList),
			listShared: async device => ({
				version: "test.1",
				sessions: await (device === undefined ? omp.sessions.list("global") : omp.sessions.list("global", device)),
			}),
			delete: vi.fn(async () => {}),
			stop: vi.fn(async () => {}),
			rename: vi.fn(async () => {}),
			search: vi.fn(async () => []),
			openInNewWindow: vi.fn(async () => true),
			move: vi.fn(async (path: string, cwd: string) => `${cwd}/${path.slice(path.lastIndexOf("/") + 1)}`),
			links: vi.fn(async () => ({})),
		},
		events: {
			onSessionsChanged: vi.fn(() => () => {}),
			onTabStatus: vi.fn(() => () => {}),
			onMenuAction: vi.fn(() => () => {}),
			onSessionLinksChanged: vi.fn(() => () => {}),
		},
		tabs: {
			list: vi.fn(async () => []),
			spawn: vi.fn(async payload => ({
				tabId: "t-new",
				...((payload as { defaultWorkspace?: boolean }).defaultWorkspace ? { cwd: "/default/work" } : {}),
			})),
			openBotChat: vi.fn(async (_botId, sessionPath) => {
				const held = sessionPath
					? useTabsStore.getState().tabs.find(tab => tab.sessionPath === sessionPath && !tab.device)
					: undefined;
				return held ? { tabId: null, refusal: "owned", ownerTabId: held.id } : { tabId: "t-new" };
			}),
			setActive: vi.fn(async () => true),
			close: vi.fn(async () => true),
			getSessionOwner: vi.fn(async () => null),
		},
		prefs: {
			get: vi.fn(async () => null),
			set: vi.fn(async () => {}),
			updateSidebar: vi.fn(async () => {}),
		},
		system: {
			showOpenDialog: vi.fn(async () => null),
			revealPath: vi.fn(async () => ({ ok: true })),
			openPath: vi.fn(async () => ({ ok: true })),
			openExternal: vi.fn(async () => undefined),
		},
		rpc: new Proxy({} as MockOmp["rpc"], {
			get: (target, prop) => {
				if (!(prop in target)) {
					(target as Record<string | symbol, unknown>)[prop] = vi.fn(async () => ({
						type: "response",
						command: "mock",
						success: true,
						data: {},
					}));
				}
				return (target as Record<string | symbol, unknown>)[prop];
			},
		}),
		sidebarProjects: {
			lists: {},
			command: vi.fn(async (request, device) => {
				const lists = omp.sidebarProjects.lists;
				const key = device ?? "local";
				const list: SidebarProjectsState = lists[key] ?? { projects: [], removed: [], worktrees: {} };
				if (request.action === "layout" && list.layout)
					lists[key] = {
						...list,
						layout: { ...list.layout, ...sidebarPatch(readSidebarPrefs(list.layout), request.change) },
					};
				if (request.action === "add" && !list.projects.some(entry => entry.path === request.path))
					lists[key] = {
						...list,
						projects: [...list.projects, { path: request.path, addedAt: 1 }],
						removed: list.removed.filter(entry => entry !== request.path),
						worktrees: list.worktrees,
					};
				if (request.action === "remove")
					lists[key] = {
						...list,
						projects: list.projects.filter(entry => entry.path !== request.path),
						removed: [...list.removed, request.path],
						worktrees: list.worktrees,
					};
				return lists[key] ?? list;
			}),
			onState: vi.fn(() => () => {}),
		},
	};
	if (studioSessions) {
		omp.sessions.list.mockImplementation(async (_scope, device) =>
			device === "dev-studio" ? studioSessions(device) : sessionList,
		);
	}
	(window as unknown as { omp: MockOmp }).omp = omp;
	return omp;
}

/** A session's summary as its computer's main builds it (`session-summaries.ts`). */
function summary(sessionPath: string, fields: Partial<SessionSummary> = {}): SessionSummary {
	return {
		sessionPath,
		tabId: `tab:${sessionPath}`,
		cwd: sessionPath.slice(0, sessionPath.lastIndexOf("/")),
		kind: "agent",
		status: "ready",
		agents: [],
		...fields,
	};
}

/** One computer's summaries as main last pushed them (`device` absent: this computer's). */
function setSummaries(sessions: SessionSummary[], device?: string): void {
	useHostedSessionsStore.setState(state => ({
		summaries: { ...state.summaries, [device ?? LOCAL_SUMMARIES]: { version: "test.1", sessions } },
	}));
}

function session(path: string, cwd: string, overrides: Partial<SessionInfo> = {}): SessionInfo {
	return {
		path,
		id: path,
		title: `Session ${path}`,
		cwd,
		created: "2026-01-01T00:00:00Z",
		modified: "2026-01-01T00:00:00Z",
		messageCount: 3,
		size: 100,
		status: "complete",
		firstMessage: "hello",
		...overrides,
	};
}

let container: TestElement;
let root: Root;

async function mount(element: ReactElement): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(<I18nProvider>{element}</I18nProvider>);
	});
	await flush();
}

// These fixtures only read the final rows. Expand all groups in one React update.
async function expandWorkspaceGroups(): Promise<void> {
	await act(async () => {
		for (const header of container.querySelectorAll('[data-workspace-group] button[aria-expanded="false"]'))
			(header as unknown as HTMLButtonElement).click();
	});
}

/** Drive a React onClick/onContextMenu prop on an element. */
async function fire(element: Element | TestElement | null, prop: "onClick" | "onContextMenu"): Promise<void> {
	if (!element) throw new Error("fire: element is null");
	const record = element as unknown as Record<string, unknown>;
	const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
	const props = propsKey ? (record[propsKey] as Record<string, (event: unknown) => void> | undefined) : undefined;
	const handler = props?.[prop];
	if (!handler) throw new Error(`fire: ${prop} not found on element`);
	await act(async () =>
		handler({
			stopPropagation: () => {},
			preventDefault: () => {},
			clientX: 20,
			clientY: 30,
			currentTarget: element,
		}),
	);
	await flush();
}

type DragProp = "onDragStart" | "onDragOver" | "onDragLeave" | "onDrop" | "onDragEnd";

/** Drive a native drag handler of a row; resolves to whether the row accepted the drag (called preventDefault). */
async function drag(element: Element | TestElement | null, prop: DragProp): Promise<boolean> {
	if (!element) throw new Error("drag: element is null");
	const record = element as unknown as Record<string, unknown>;
	const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
	const props = propsKey ? (record[propsKey] as Record<string, (event: unknown) => void> | undefined) : undefined;
	const handler = props?.[prop];
	if (!handler) throw new Error(`drag: ${prop} not found on element`);
	let accepted = false;
	await act(async () =>
		handler({
			stopPropagation: () => {},
			preventDefault: () => {
				accepted = true;
			},
			dataTransfer: { effectAllowed: "", dropEffect: "", setDragImage() {}, setData() {} },
			currentTarget: element,
			relatedTarget: null,
		}),
	);
	await flush();
	return accepted;
}

function menuItemLabels(): string[] {
	return [...document.body.querySelectorAll('[role="menu"] button')].map(b => (b.textContent ?? "").trim());
}

/** The open context menu's item whose label contains `label`. */
function menuItem(label: string): Element {
	const item = [...document.body.querySelectorAll('[role="menu"] button')].find(button =>
		(button.textContent ?? "").includes(label),
	);
	if (!item) throw new Error(`menu item "${label}" missing`);
	return item;
}

/** Confirm the open project Delete dialog; `alsoSessions` ticks its opt-in box first (off every time it opens). */
async function confirmProjectDelete(alsoSessions = false): Promise<void> {
	if (alsoSessions) {
		const box = document.body.querySelector('[role="dialog"] input[type="checkbox"]');
		if (!box) throw new Error("project delete: opt-in box missing");
		await act(async () =>
			reactProps<{ onChange: (event: { target: { checked: boolean } }) => void }>(box).onChange({
				target: { checked: true },
			}),
		);
	}
	await fire(
		[...document.body.querySelectorAll('[role="dialog"] button')].find(
			button => (button.textContent ?? "").trim() === "Delete",
		) as unknown as Element,
		"onClick",
	);
}

/** Open a session row's ⋯ menu, the row's only action button. */
async function openRowMenu(row: Element | TestElement | null | undefined): Promise<void> {
	await fire(row?.querySelector("[data-sidebar-row-menu]") ?? null, "onClick");
}

/**
 * Right-click `element` at (`x`, `y`) through its React `onContextMenu`, as the WebView delivers it; resolves to whether
 * the handler took the event (`preventDefault`), which is what keeps WebKit's own Reload / Inspect Element menu away.
 */
async function rightClick(element: Element | TestElement | null | undefined, x: number, y: number): Promise<boolean> {
	if (!element) throw new Error("rightClick: element is null");
	const handler = reactProps<{ onContextMenu?: (event: unknown) => void }>(element).onContextMenu;
	if (!handler) throw new Error("rightClick: no onContextMenu on the row");
	let prevented = false;
	await act(async () =>
		handler({
			stopPropagation: () => {},
			preventDefault: () => {
				prevented = true;
			},
			clientX: x,
			clientY: y,
			currentTarget: element,
		}),
	);
	await flush();
	return prevented;
}

/** Press the context-menu key on `element` through its React `onKeyDown`; resolves to whether the handler took it. */
async function menuKey(element: Element | TestElement | null | undefined): Promise<boolean> {
	if (!element) throw new Error("menuKey: element is null");
	const handler = reactProps<{ onKeyDown?: (event: unknown) => void }>(element).onKeyDown;
	if (!handler) throw new Error("menuKey: no onKeyDown on the element");
	let prevented = false;
	await act(async () =>
		handler({
			key: "ContextMenu",
			shiftKey: false,
			altKey: false,
			stopPropagation: () => {},
			preventDefault: () => {
				prevented = true;
			},
			currentTarget: { getBoundingClientRect: () => ({ left: 40, bottom: 60 }) },
		}),
	);
	await flush();
	return prevented;
}

/** Where the open popover menu stands (its inline left/top, set from the anchor and kept inside the window). */
function openMenuAt(): { left: string; top: string } {
	const menu = document.body.querySelector('[role="menu"]') as unknown as HTMLElement | null;
	if (!menu) throw new Error("no open menu");
	return { left: menu.style.left, top: menu.style.top };
}

/** Escape on the document, as the open menu listens for it. */
async function pressEscape(): Promise<void> {
	const event = new Event("keydown", { bubbles: true, cancelable: true });
	Object.assign(event, { key: "Escape" });
	await act(async () => {
		document.dispatchEvent(event);
	});
	await flush();
}

/** A clipboard whose writes the test reads. */
function stubClipboard(): Mock<(text: string) => Promise<void>> {
	const writeText = vi.fn(async (_text: string) => {});
	Object.defineProperty(globalThis.navigator, "clipboard", { configurable: true, value: { writeText } });
	return writeText;
}

/** The React props of a rendered element, to drive handlers `fire` does not cover. */
function reactProps<T>(element: Element | TestElement): T {
	const record = element as unknown as Record<string, unknown>;
	const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
	if (!propsKey) throw new Error("reactProps: React props missing");
	return record[propsKey] as T;
}

/** Type `name` into the open rename input (prefilled with `current`) and commit it on blur. */
async function commitRenameInput(current: string, name: string): Promise<void> {
	const input = container.querySelector(`input[value="${current}"]`);
	if (!input) throw new Error(`rename input for "${current}" missing`);
	const props = reactProps<{
		onChange: (event: { target: { value: string } }) => void;
		onBlur: (event: { currentTarget: { value: string } }) => void;
	}>(input);
	await act(async () => {
		props.onChange({ target: { value: name } });
	});
	await act(async () => {
		props.onBlur({ currentTarget: { value: name } });
	});
	await flush();
}

// Give each render an empty, usable store. In Node, reading the locale otherwise
// throws for every translated label in every row.
beforeEach(() => {
	const storage = new Map<string, string>();
	vi.stubGlobal("localStorage", {
		getItem: (key: string) => storage.get(key) ?? null,
		setItem: (key: string, value: string) => storage.set(key, value),
		removeItem: (key: string) => storage.delete(key),
	});
});

afterEach(async () => {
	// Customize sidebar's sheet is one open state for the whole page (sidebar-customize.tsx): every test starts closed.
	resetSidebarCustomizeForTests();
	resetSessionListFeeds();
	if (root) {
		await act(async () => {
			root.unmount();
		});
	}
	container?.remove();
	vi.unstubAllGlobals();
	document.body.innerHTML = "";
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	useComposerStore.getState().reset();
	useMessagesStore.getState().reset();
	useQueueStore.setState({ steering: [], followUp: [] });
	useSidebarSubagentsStore.setState({
		expanded: new Set(),
		hidden: new Set(),
		present: new Set(),
		reveal: null,
	});
	useSidebarPrefs.getState().reset();
	useSidebarProjects.getState().reset();
	useSessionLinksStore.getState().reset();
	resetLastReadForTest();
	useSidebarFolds.getState().reset();
	useAgentReviewStore.getState().reset();
	useClosedChildrenStore.getState().reset();
	useBotsView.getState().reset();
	useBotsStore.getState().reset();
	useProjectOrigins.getState().reset();
	useRemoteStore.getState().reset();
	useHostedSessionsStore.setState({
		summaries: {},
		held: [],
		heldRevision: 0,
		remoteOpened: [],
		remoteOpenedRevision: 0,
	});
	useUiStore.setState({
		panelVisible: false,
		sessionPickerOpen: false,
		commandPaletteOpen: false,
		destination: "session",
		missingFolder: null,
	});
});

const LIST = [
	session("/work/alpha/one.jsonl", "/work/alpha", {
		created: "2026-01-02T00:00:00Z",
		modified: "2026-01-02T00:00:00Z",
	}),
	session("/work/alpha/two.jsonl", "/work/alpha", {
		created: "2026-01-01T00:00:00Z",
		modified: "2026-01-01T00:00:00Z",
	}),
	session("/work/beta/three.jsonl", "/work/beta", {
		created: "2026-01-03T00:00:00Z",
		modified: "2026-01-03T00:00:00Z",
	}),
];

function seedStores(): void {
	useSessionStore.setState({ isStreaming: false });
	// The focused tab names the session it shows: the tab list is what marks a row current.
	useTabsStore.setState({
		tabs: [
			{
				id: "t0",
				cwd: "/work/alpha",
				sessionId: "attached-id",
				status: "ready",
				kind: "agent",
				unreadDone: false,
			},
		],
		activeTabId: "t0",
		bundles: new Map(),
	});
}

function applyHosts(hosts: HostView[]): void {
	useRemoteStore.getState().apply({
		tailnet: "ready",
		host: {
			enabled: false,
			name: "laptop",
			port: null,
			addresses: [],
			listenError: null,
			peers: [],
			keepAwake: true,
			keepingAwake: false,
			usedBy: [],
		},
		hosts,
		forgotten: [],
	});
}

function pairHost(state: HostView["state"], ...others: HostView[]): void {
	applyHosts([{ deviceId: "dev-studio", name: "studio", state }, ...others]);
}

function SidebarWithWorkspaceRecency() {
	useWorkspaceRecency();
	return <Sidebar />;
}

/** The row element (ListRow root) whose title contains `text`. */
function rowFor(text: string): Element {
	const row = [...document.querySelectorAll(".omp-sidebar-session-row")].find(element =>
		(element.textContent ?? "").includes(text),
	);
	if (!row) throw new Error(`row not found: ${text}`);
	return row;
}

/**
 * What a row says of its work: "turn" or "background" (the working arc in its leading status lane), else what its age
 * slot shows: "waiting" (the waiting token), "age" (the time since it last did something) or null.
 */
function slotOf(row: Element): string | null {
	const arc = row.querySelector("[data-status-lane] [data-session-working]");
	if (arc) {
		expect(arc.querySelector(".omp-working-arc")).not.toBeNull();
		return arc.getAttribute("data-session-working");
	}
	const end = row.querySelector("[data-sidebar-row-end]") ?? row;
	if (end.querySelector(".omp-sidebar-approval")) return "waiting";
	return end.querySelector("time") ? "age" : null;
}

/** The row's main button (the click target that opens the session). */
function rowButton(text: string): Element {
	return rowFor(text).querySelector("button") as Element;
}

function groupToggle(cwd: string): Element {
	return container.querySelector(`[data-workspace-group="${cwd}"] button[aria-expanded]`) as unknown as Element;
}

describe("Sidebar menus and pinned ordering", () => {
	it("leads with the nav rows, the Bots section (once the bots feature is available), and ends with Settings and a help menu", async () => {
		useBotsFeature.setState({ available: false });
		installMockOmp(LIST);
		seedStores();
		// AppShell hosts Customize sidebar's sheet beside the list (sidebar-customize.tsx).
		await mount(
			<>
				<Sidebar />
				<SidebarCustomizeHost />
			</>,
		);
		const nav = container.querySelector("[data-sidebar-nav]");
		const navRows = () =>
			[...container.querySelectorAll("[data-sidebar-nav-row]")].map(row => row.getAttribute("data-sidebar-nav-row"));
		expect(navRows()).toEqual(["board", "questions", "stats"]);
		expect(container.querySelector("[data-sidebar-bots]")).toBeNull();
		await act(async () => useBotsFeature.setState({ available: true }));
		// No Bots nav row, as in Orca: the section pinned atop the lists is where bots are.
		expect(navRows()).toEqual(["board", "questions", "stats"]);
		const list = container.querySelector('[data-tour="sessions"]');
		const first = list?.querySelector("[data-sidebar-bots], [data-workspace-group]");
		expect(first?.getAttribute("data-sidebar-bots")).not.toBeNull();
		const bots = container.querySelector("[data-sidebar-bots]");
		expect(bots?.querySelector('[aria-label="New bot"]')).not.toBeNull();
		expect(bots?.textContent).toBe("Bots");
		// Once the bots are read and there is none, the section offers the first one.
		await act(async () => useBotsStore.setState({ live: true }));
		expect(bots?.querySelector("[data-bots-empty]")?.textContent).toBe("No bots yetNew botTemplates");
		// The last run's list already says so, and the rows below never move when this run's arrives (#1040).
		await act(async () => useBotsStore.setState({ known: true, live: false }));
		expect(bots?.querySelector("[data-bots-empty]")).not.toBeNull();
		await act(async () => useBotsStore.setState({ known: false }));
		expect(bots?.querySelector("[data-bots-empty]")).toBeNull();
		// There is no page of bots to open: the whole header folds the section.
		expect(container.querySelector("[data-destination='bots']")).toBeNull();
		await fire(container.querySelector("[data-sidebar-bots-toggle]"), "onClick");
		expect(container.querySelector("[data-sidebar-bots-toggle]")?.getAttribute("aria-expanded")).toBe("false");
		await fire(container.querySelector("[data-sidebar-bots-toggle]"), "onClick");
		await act(async () => useBotsFeature.setState({ available: false }));
		await fire(container.querySelector('[data-sidebar-destinations] [aria-label="Help"]'), "onClick");
		await fire(menuItem("Customize sidebar…"), "onClick");
		for (const row of ["agents", "schedules", "phone"]) {
			const toggle = document.body.querySelector(`#sidebar-nav-${row}`);
			expect(toggle?.getAttribute("aria-checked")).toBe("false");
			await fire(toggle, "onClick");
		}
		await fire(document.body.querySelector("[data-dialog-close]"), "onClick");
		// The Agents shortcut is the cell's tooltip and aria-keyshortcuts: a half-width cell has no room for it.
		expect(nav?.textContent).not.toContain("⌥A");
		expect(container.querySelector('[data-sidebar-nav-row="agents"]')?.getAttribute("aria-keyshortcuts")).toBe(
			"Alt+A",
		);

		await fire(container.querySelector('[data-sidebar-nav-row="questions"]'), "onClick");
		expect(useUiStore.getState().destination).toBe("questions");
		await fire(container.querySelector('[data-sidebar-nav-row="stats"]'), "onClick");
		expect(useUiStore.getState().destination).toBe("insights");
		expect(container.querySelector('[data-sidebar-nav-row="stats"]')?.getAttribute("aria-current")).toBe("page");
		await fire(container.querySelector('[data-sidebar-nav-row="schedules"]'), "onClick");
		expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "schedules" });
		expect(container.querySelector('[data-sidebar-nav-row="schedules"]')?.getAttribute("aria-current")).toBe("page");
		await fire(container.querySelector('[data-sidebar-nav-row="phone"]'), "onClick");
		expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "connections:mobile-web" });
		await fire(container.querySelector('[data-sidebar-nav-row="agents"]'), "onClick");
		expect(useUiStore.getState().destination).toBe("agents");

		// A row's menu hides it from this device's sidebar; Customize sidebar shows it again.
		await fire(container.querySelector('[data-sidebar-nav-row="stats"]'), "onContextMenu");
		expect(menuItemLabels()).toEqual(["Hide from sidebar"]);
		await fire(menuItem("Hide from sidebar"), "onClick");
		expect(navRows()).toEqual(["board", "questions", "agents", "schedules", "phone"]);

		const footer = container.querySelector("[data-sidebar-destinations]");
		expect(
			[...(footer?.querySelectorAll("button[data-destination]") ?? [])].map(button =>
				button.getAttribute("data-destination"),
			),
		).toEqual(["settings"]);
		expect(footer?.textContent).toContain("⌘,");
		await fire(footer?.querySelector('[data-destination="settings"]') ?? null, "onClick");
		expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "general" });

		// Help: shortcuts, palette, what Momo can do, what's new, feedback, about, then Customize sidebar.
		await fire(footer?.querySelector('[aria-label="Help"]') ?? null, "onClick");
		expect(menuItemLabels().map(label => label.replace(/⌘.*$/, ""))).toEqual([
			"Keyboard shortcuts",
			"Command palette",
			"What Momo can do",
			"What's new",
			"Send feedback",
			"About Momo",
			"Customize sidebar…",
		]);
		const shortcuts = [...document.body.querySelectorAll('[role="menu"] button')].find(button =>
			(button.textContent ?? "").includes("Keyboard shortcuts"),
		);
		await fire(shortcuts as Element, "onClick");
		expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "keyboard" });
		// Customize sidebar opens its own sheet, not Settings; its nav switch shows the hidden row again.
		await fire(footer?.querySelector('[aria-label="Help"]') ?? null, "onClick");
		await fire(menuItem("Customize sidebar…"), "onClick");
		expect(document.body.querySelector("[data-sidebar-pins]")).not.toBeNull();
		expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "keyboard" });
		await fire(document.body.querySelector("#sidebar-nav-stats"), "onClick");
		expect(navRows()).toEqual(["board", "questions", "agents", "schedules", "stats", "phone"]);
	});

	it("pins only the usage block by default (it draws nothing without a subscription account); other pinned ones sit above the destinations in a fixed order and open their view", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const footer = container.querySelector("[data-sidebar-destinations]");
		expect(footer?.querySelectorAll("[data-rail-pin]")).toHaveLength(0);
		const pin = (railPin: RailPin) => act(async () => useSidebarPrefs.getState().toggleRailPin(railPin));
		await pin("jobs");
		await pin("files");
		expect(useSidebarPrefs.getState().railPins).toEqual(["usage", "files", "jobs"]);
		expect(omp.prefs.updateSidebar).toHaveBeenCalledWith({ op: "set-rail-pin", pin: "jobs", pinned: true });
		const pinned = [...(footer?.querySelectorAll("[data-rail-pin]") ?? [])].map(row => [
			row.getAttribute("data-rail-pin"),
			(row.textContent ?? "").trim(),
		]);
		expect(pinned).toEqual([
			["files", "Files"],
			["jobs", "Background tasks"],
		]);

		await act(async () => useUiStore.setState({ destination: "insights", panelVisible: false }));
		await fire(footer?.querySelector('[data-rail-pin="files"]') ?? null, "onClick");
		expect(useUiStore.getState()).toMatchObject({ destination: "session", panelVisible: true, panelTab: "files" });

		// A pin the nav rows replaced (Agents, Stats, Schedules) stays stored as the core keeps it and draws nothing.
		await pin("schedules");
		expect(footer?.querySelector('[data-rail-pin="schedules"]')).toBeNull();
		await pin("files");
		expect(useSidebarPrefs.getState().railPins).toEqual(["usage", "jobs", "schedules"]);
	});

	it("Help › Customize sidebar opens a sheet whose switches pin and unpin; a pinned row's menu unpins", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		// AppShell hosts Customize sidebar's sheet beside the list (sidebar-customize.tsx).
		await mount(
			<>
				<Sidebar />
				<SidebarCustomizeHost />
			</>,
		);
		const footer = container.querySelector("[data-sidebar-destinations]");
		expect(document.body.querySelector("[data-sidebar-pins]")).toBeNull();

		await fire(footer?.querySelector('[aria-label="Help"]') ?? null, "onClick");
		await fire(menuItem("Customize sidebar…"), "onClick");
		// P2-15: the modal dialog title has no trailing menu ellipsis ("…").
		const dialogHeading = document.body.querySelector('[role="dialog"] h2')?.textContent?.trim();
		expect(dialogHeading).toBe("Customize sidebar");
		expect(dialogHeading).not.toMatch(/(\.\.\.|…)$/);
		// A desktop window's usage block is the status bar's, so its sheet offers no usage switch (a phone's does).
		const switchFor = (pin: string) => document.body.querySelector(`#sidebar-pin-${pin}`);
		expect(document.body.querySelector("#sidebar-nav-questions")?.getAttribute("aria-checked")).toBe("true");
		expect(switchFor("usage")).toBeNull();
		expect(switchFor("files")?.getAttribute("aria-checked")).toBe("false");

		await fire(switchFor("files"), "onClick");
		expect(useSidebarPrefs.getState().railPins).toEqual(["usage", "files"]);
		expect(omp.prefs.updateSidebar).toHaveBeenCalledWith({ op: "set-rail-pin", pin: "files", pinned: true });
		expect(switchFor("files")?.getAttribute("aria-checked")).toBe("true");
		expect(footer?.querySelector('[data-rail-pin="files"]')).not.toBeNull();

		await fire(footer?.querySelector('[data-rail-pin="files"]') ?? null, "onContextMenu");
		expect(menuItemLabels()).toEqual(["Unpin from sidebar", "Customize sidebar…"]);
		await fire(menuItem("Unpin from sidebar"), "onClick");
		expect(useSidebarPrefs.getState().railPins).toEqual(["usage"]);
		expect(footer?.querySelector('[data-rail-pin="files"]')).toBeNull();
	});

	it("opens the command palette from the header and selecting a session returns from a page", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSessionStore.setState({ isStreaming: true });
		await mount(<Sidebar />);

		await fire(container.querySelector('button[data-command-center-entry="true"]'), "onClick");
		expect(useUiStore.getState().commandPaletteOpen).toBe(true);

		await act(async () => useUiStore.getState().openInsights("usage"));
		await fire(rowButton("Session /work/alpha/one"), "onClick");
		expect(useUiStore.getState().destination).toBe("session");
		expect(omp.tabs.spawn).toHaveBeenCalled();
	});

	it("keeps the command palette button in the search row of a desktop window", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar desktopChrome />);

		expect(container.querySelectorAll('button[data-command-center-entry="true"]')).toHaveLength(1);
		await fire(
			container.querySelector('aside [data-sidebar-header-row] button[data-command-center-entry="true"]'),
			"onClick",
		);
		expect(useUiStore.getState().commandPaletteOpen).toBe(true);
	});

	it("filters the session list inline by title or project", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const field = container.querySelector('input[aria-label="Filter sessions"]') as unknown as Element;
		const record = field as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
		const props = record[propsKey as string] as { onChange: (event: { target: { value: string } }) => void };
		await act(async () => props.onChange({ target: { value: "three" } }));
		await flush();

		// The match lives in a collapsed (non-current) project: a filter shows it anyway.
		const rows = [...document.querySelectorAll(".omp-sidebar-session-row")].map(row => row.textContent ?? "");
		expect(rows).toHaveLength(1);
		expect(rows[0]).toContain("Session /work/beta/three");

		await act(async () => props.onChange({ target: { value: "nothing-matches" } }));
		await flush();
		expect(container.textContent).toContain("No matching sessions");
	});

	it("shows a renamed session as `name · automatic title` beside plain rows, and the filter finds it by either", async () => {
		installMockOmp([
			...LIST,
			session("/work/alpha/renamed.jsonl", "/work/alpha", {
				title: "Release prep",
				autoTitle: "Fix the login redirect",
				created: "2026-01-04T00:00:00Z",
				modified: "2026-01-04T00:00:00Z",
			}),
		]);
		seedStores();
		await mount(<Sidebar />);

		const renamed = rowFor("Release prep");
		expect(renamed.querySelector("[data-title-name]")?.textContent).toBe("Release prep");
		expect(renamed.querySelector("[data-title-auto]")?.textContent).toContain("Fix the login redirect");
		expect(renamed.querySelector("button")?.getAttribute("title")).toContain("Release prep · Fix the login redirect");
		expect(rowFor("Session /work/alpha/one.jsonl").querySelector("[data-title-auto]")).toBeNull();

		const field = container.querySelector('input[aria-label="Filter sessions"]') as unknown as Element;
		const props = reactProps<{ onChange: (event: { target: { value: string } }) => void }>(field);
		await act(async () => props.onChange({ target: { value: "login redirect" } }));
		await flush();
		const rows = [...document.querySelectorAll(".omp-sidebar-session-row")].map(row => row.textContent ?? "");
		expect(rows).toHaveLength(1);
		expect(rows[0]).toContain("Release prep");
	});

	it("goes from the filter into the list: ↓ to its first row, Enter to the first session it matches", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		const field = container.querySelector('input[aria-label="Filter sessions"]') as unknown as Element;
		const props = reactProps<{
			onChange: (event: { target: { value: string } }) => void;
			onKeyDown: (event: { key: string; nativeEvent: { isComposing: boolean }; preventDefault: () => void }) => void;
		}>(field);
		await act(async () => props.onChange({ target: { value: "three" } }));
		await flush();
		const focused: Element[] = [];
		for (const item of container.querySelectorAll("[data-roving-item]"))
			Object.assign(item, { focus: () => focused.push(item as unknown as Element) });
		const press = async (key: string) => {
			const preventDefault = vi.fn();
			await act(async () => props.onKeyDown({ key, nativeEvent: { isComposing: false }, preventDefault }));
			return preventDefault;
		};

		expect(await press("ArrowDown")).toHaveBeenCalled();
		expect(focused[0]).toBe(container.querySelector("[data-roving-item]"));
		expect(await press("Enter")).toHaveBeenCalled();
		expect(focused[1]).toBe(rowButton("Session /work/beta/three"));
	});

	it.each([
		{ files: [], kept: false },
		{ files: ["plan.xlsx"], kept: true },
	])(
		"opens a pick at once and leaves the blank tab only when it has attachments (files: $files)",
		async ({ files, kept }) => {
			const omp = installMockOmp(LIST);
			useTabsStore.setState({
				tabs: [
					{ id: "t0", cwd: "/work/alpha", status: "starting", kind: "agent", unreadDone: false, unstarted: true },
				],
				activeTabId: "t0",
				bundles: new Map(),
			});
			ensureTabRuntime("t0");
			setFocusedSessionRuntime("t0");
			useComposerStore.getState().setFiles(files);
			const answer = Promise.withResolvers<{ tabId: string }>();
			omp.tabs.spawn.mockReturnValueOnce(answer.promise);
			await mount(
				<>
					<Sidebar />
					<TabHousekeeping />
				</>,
			);

			await fire(rowButton("Session /work/alpha/one"), "onClick");
			// Main has not answered: the row is selected and the tab stands beside the blank one (#1009).
			const picked = useTabsStore.getState().activeTabId as string;
			expect(picked).not.toBe("t0");
			expect(omp.tabs.spawn).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ sessionPath: "/work/alpha/one.jsonl", tabId: picked }),
			);
			expect(rowButton("Session /work/alpha/one").getAttribute("aria-current")).toBe("true");
			await act(async () => answer.resolve({ tabId: picked }));
			await flush();
			expect(omp.rpc.switchSession).not.toHaveBeenCalled();
			expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(kept ? ["t0", picked] : [picked]);
		},
	);

	it("keeps both picks made in a row over a blank tab, the last one on screen", async () => {
		const omp = installMockOmp(LIST);
		omp.tabs.spawn.mockImplementation(async payload => ({ tabId: (payload as { tabId: string }).tabId }));
		useTabsStore.setState({
			tabs: [{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false, unstarted: true }],
			activeTabId: "t0",
			bundles: new Map(),
		});
		ensureTabRuntime("t0");
		setFocusedSessionRuntime("t0");
		await mount(
			<>
				<Sidebar />
				<TabHousekeeping />
			</>,
		);
		await fire(rowButton("Session /work/alpha/one"), "onClick");
		await fire(rowButton("Session /work/alpha/two"), "onClick");
		await flush();
		const { tabs, activeTabId } = useTabsStore.getState();
		expect(tabs.map(tab => tab.sessionPath)).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);
		expect(activeTabId).toBe(tabs[1]?.id);
	});

	it("opens a pick beside a saved session the tab switched to whose transcript has not landed yet", async () => {
		const omp = installMockOmp(LIST);
		// The switch answered and main names the saved file (no longer `unstarted`), but the replacement runtime's
		// hydration has not committed: its stores still read like the empty tab it was.
		useSessionStore.setState({ sessionId: "", cwd: "/work/alpha", isStreaming: false, messageCount: 0 });
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/one.jsonl",
					sessionId: "one",
					unstarted: false,
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		await mount(<Sidebar />);

		await fire(rowButton("Session /work/alpha/two"), "onClick");
		await flush();
		expect(omp.rpc.switchSession).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).toHaveBeenCalledWith(expect.objectContaining({ sessionPath: "/work/alpha/two.jsonl" }));
	});

	it("keeps sessions and projects in place when one is opened", async () => {
		installMockOmp(LIST);
		useSessionStore.setState({ sessionId: "", cwd: "/neutral", isStreaming: false });
		useTabsStore.setState({
			tabs: [{ id: "chat", cwd: "/neutral", status: "ready", kind: "chat", unreadDone: false }],
			activeTabId: "chat",
			bundles: new Map(),
		});
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<SidebarWithWorkspaceRecency />);
		// Non-active workspaces start collapsed and render no rows; expand alpha
		// so its session order is inspectable.
		await fire(groupToggle("/work/alpha"), "onClick");

		const workspaceOrder = () =>
			[...container.querySelectorAll("[data-workspace-group]")].map(element =>
				(element as unknown as Element).getAttribute("data-workspace-group"),
			);
		const alphaSessionOrder = () =>
			[...container.querySelectorAll('[data-session-group="/work/alpha"] .omp-sidebar-session-row')].map(
				element => element.textContent ?? "",
			);

		expect(workspaceOrder()).toEqual(["/work/beta", "/work/alpha"]);
		expect(alphaSessionOrder()[0]).toContain("Session /work/alpha/two");

		await act(async () => {
			useTabsStore.setState({
				tabs: [
					{
						id: "agent",
						cwd: "/work/alpha",
						sessionPath: "/work/alpha/two.jsonl",
						status: "ready",
						kind: "agent",
						unreadDone: false,
					},
				],
				activeTabId: "agent",
			});
		});
		await flush();

		// Opening alpha's older session must not reorder anything: order follows
		// real activity, not the last click.
		expect(workspaceOrder()).toEqual(["/work/beta", "/work/alpha"]);
		expect(alphaSessionOrder()[0]).toContain("Session /work/alpha/two");
		expect(alphaSessionOrder()[1]).toContain("Session /work/alpha/one");
	});

	it("orders sessions by creation, oldest first, not by the activity that rewrites their file", async () => {
		// two.jsonl was created earlier but streamed last: its modified time is the newest.
		installMockOmp([
			session("/work/alpha/one.jsonl", "/work/alpha", {
				created: "2026-01-02T00:00:00Z",
				modified: "2026-01-02T00:00:00Z",
			}),
			session("/work/alpha/two.jsonl", "/work/alpha", {
				created: "2026-01-01T00:00:00Z",
				modified: "2026-02-01T00:00:00Z",
			}),
		]);
		seedStores();
		await mount(<Sidebar />);
		const rows = [...container.querySelectorAll('[data-session-group="/work/alpha"] .omp-sidebar-session-row')]
			.map(element => element.textContent ?? "")
			.filter(text => text.includes("Session /work/alpha/"));
		expect(rows[0]).toContain("Session /work/alpha/two");
		expect(rows[1]).toContain("Session /work/alpha/one");
	});

	it("draws a task being made below its project's sessions, where its session will land (#257)", async () => {
		installMockOmp([
			session("/work/alpha/one.jsonl", "/work/alpha", { created: "2026-01-01T00:00:00Z" }),
			session("/work/alpha/two.jsonl", "/work/alpha", { created: "2026-01-02T00:00:00Z" }),
		]);
		seedStores();
		useNewTasksStore.setState({
			tasks: {
				fresh: {
					id: "fresh",
					request: {
						baseCwd: "/work/alpha",
						worktree: true,
						name: "fresh",
						baseRef: "HEAD",
						prompt: "",
						files: [],
					},
					steps: [{ id: "create", state: "running" }],
					status: "running",
					name: "fresh",
					startedAt: Date.now(),
				},
			},
		});
		onTestFinished(() => useNewTasksStore.getState().reset());
		await mount(<Sidebar />);
		const group = container.querySelector('[data-session-group="/work/alpha"]');
		const rows = [...(group?.querySelectorAll(".omp-sidebar-session-row, [data-new-task]") ?? [])].map(element =>
			element.getAttribute("data-new-task") !== null ? "task" : (element.textContent ?? ""),
		);
		// The stored rows oldest first, the open tab's live row after them, the task being made last.
		expect(rows).toHaveLength(4);
		expect(rows[0]).toContain("Session /work/alpha/one");
		expect(rows[1]).toContain("Session /work/alpha/two");
		expect(rows[3]).toBe("task");
	});

	it("keeps one header line, its search, the list's options and the project folder button, with chats after the projects in one list", async () => {
		const omp = installMockOmp([
			...LIST,
			session("/work/chat-1.jsonl", "/work/chat-home", { kind: "chat", firstMessage: "chat one" }),
		]);
		useSessionStore.setState({ sessionId: "chat", cwd: "/work/alpha", isStreaming: false });
		useTabsStore.setState({
			tabs: [{ id: "chat", cwd: "/work/alpha", status: "ready", kind: "chat", unreadDone: false }],
			activeTabId: "chat",
			bundles: new Map(),
		});
		await mount(<Sidebar />);

		const headerRow = () => container.querySelector("[data-sidebar-header-row]");
		const rowControls = () =>
			[...(headerRow()?.querySelectorAll("input, button") ?? [])].map(
				element => element.getAttribute("aria-label") ?? "",
			);
		// No Code/Chat switch: one search over every session, the list's options, then the project folder button.
		expect(container.querySelector('[role="tablist"]')).toBeNull();
		expect(rowControls()).toEqual([
			translate("sidebar.filter"),
			translate("sidebar.options.label"),
			translate("sidebar.project.newFolder"),
		]);
		expect(headerRow()?.querySelector("input")?.getAttribute("placeholder")).toBe(
			translate("sidebar.filterPlaceholder"),
		);
		const controls = container.querySelector(".omp-sidebar-controls")?.textContent ?? "";
		expect(controls).not.toContain(translate("sidebar.newSession"));

		// Projects first, then the Chats section, in the same list.
		const list = container.querySelector('[data-tour="sessions"]');
		const firstProject = list?.querySelector("[data-workspace-group]");
		const chats = list?.querySelector('[data-sidebar-chats="local"]');
		expect(firstProject).not.toBeNull();
		expect(chats?.textContent).toContain(translate("sidebar.chats"));
		expect(chats?.textContent).toContain("Session /work/chat-1");
		const order = [...(list?.querySelectorAll("[data-workspace-group], [data-sidebar-chats]") ?? [])];
		expect(order.at(-1)).toBe(chats);

		// The Chats section's own button starts a chat.
		await fire(chats?.querySelector("[data-sidebar-new-chat]") ?? null, "onClick");
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith(
			expect.objectContaining({ kind: "chat", sessionPath: undefined }),
		);
		// Its fold is remembered.
		await fire(chats?.querySelector("[data-sidebar-chats-toggle]") ?? null, "onClick");
		expect(useSidebarFolds.getState().chats.local).toBe(true);
		expect(container.querySelector('[data-sidebar-chats="local"] [data-chat-lane]')).toBeNull();
	});

	it("shows status as an icon plus text only when there is something to say", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const rows = [...document.querySelectorAll(".omp-sidebar-session-row")];
		const indexedRows = rows.filter(row => row.getAttribute("data-live") === null);
		expect(indexedRows.length).toBeGreaterThan(0);
		// Completed sessions carry a relative time, no colored bar and no status noise.
		expect(rows.every(row => row.querySelector(".omp-signal-light") === null)).toBe(true);
		expect(indexedRows.every(row => row.querySelector("time") !== null)).toBe(true);
		expect(rows.every(row => !(row.textContent ?? "").includes("Running"))).toBe(true);
	});

	it("keeps the current session and every open tab's session listed before the index has them", async () => {
		installMockOmp(LIST);
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/gamma", status: "ready", kind: "agent", title: "Audit session", unreadDone: false },
				{
					id: "t1",
					cwd: "/work/beta",
					status: "running",
					kind: "agent",
					sessionId: "bg-id",
					sessionPath: "/work/beta/bg.jsonl",
					title: "Background run",
					unreadDone: false,
				},
				{ id: "t2", cwd: "/work/delta", status: "ready", kind: "agent", title: "Finished run", unreadDone: true },
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		// Tabs t0 and t2 have no session file yet: main summarizes them by tab.
		setSummaries([
			summary("/work/beta/bg.jsonl", { cwd: "/work/beta", tabId: "t1", status: "running" }),
			summary(unsavedSessionKey("t0"), { cwd: "/work/gamma", tabId: "t0" }),
			summary(unsavedSessionKey("t2"), { cwd: "/work/delta", tabId: "t2" }),
		]);
		await mount(<Sidebar />);

		expect(container.textContent).not.toContain("No code sessions yet");
		const current = rowFor("Audit session");
		expect(current.getAttribute("data-active")).toBe("true");
		expect(current.getAttribute("data-live")).toBe("true");
		// No transcript on disk yet: nothing to rename or delete.
		expect(current.querySelector('[aria-label="Delete session"]')).toBeNull();

		// Open tabs in other projects keep their project expanded and say what they're doing.
		expect(rowFor("Background run").textContent).toContain("Running");
		expect(container.querySelector('[data-session-group="/work/beta"]')?.textContent).toContain(
			"Session /work/beta/three",
		);
		const finished = rowFor("Finished run");
		expect(finished.querySelector("[data-sidebar-done]")).not.toBeNull();
		// An unseen finish marks the row too, which bolds its title; a running row is not unseen.
		expect(finished.hasAttribute("data-unseen")).toBe(true);
		expect(rowFor("Background run").hasAttribute("data-unseen")).toBe(false);
		expect(finished.textContent).toContain("Run completed");

		// A tab's row with no file yet navigates and closes; file actions stay out of its menu, and diagnostics is one
		// item (the tab holds the session) that names its Option/Alt variant.
		await fire(current, "onContextMenu");
		const labels = menuItemLabels();
		expect(labels[0]).toBe("Close session");
		expect(labels.at(-1)).toContain("Save diagnostic bundle");
		expect(labels.at(-1)).toContain("⌥ anonymized");
		expect(labels.filter(label => label.includes("diagnostic"))).toHaveLength(1);
		for (const fileAction of ["Open in new window", "Rename", "Pin to top", "Delete", "Show in folder"]) {
			expect(labels.some(label => label.includes(fileAction))).toBe(false);
		}
	});

	it("outlines the row of a session made current from outside the list, once", async () => {
		installMockOmp(LIST);
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/gamma", status: "ready", kind: "agent", title: "Audit session", unreadDone: false },
				{ id: "t2", cwd: "/work/delta", status: "ready", kind: "agent", title: "Next run", unreadDone: false },
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		setSummaries([
			summary(unsavedSessionKey("t0"), { cwd: "/work/gamma", tabId: "t0" }),
			summary(unsavedSessionKey("t2"), { cwd: "/work/delta", tabId: "t2" }),
		]);
		await mount(<Sidebar />);
		expect(container.querySelector("[data-reveal]")).toBeNull();
		// The tab overview or a tab shortcut picks the other session: its row is outlined, the one left is not.
		await act(async () => useTabsStore.setState({ activeTabId: "t2" }));
		expect(rowFor("Next run").hasAttribute("data-reveal")).toBe(true);
		expect(rowFor("Audit session").hasAttribute("data-reveal")).toBe(false);
		// A press in the list (WebKit focuses no button on a click) then picks the first: that row is not outlined.
		const list = rowFor("Audit session").closest("[data-sidebar-held-back], [role='group']") as unknown as Record<
			string,
			unknown
		>;
		const propsKey = Object.getOwnPropertyNames(list).find(key => key.startsWith("__reactProps$")) ?? "";
		(list[propsKey] as { onPointerDownCapture: () => void }).onPointerDownCapture();
		await act(async () => useTabsStore.setState({ activeTabId: "t0" }));
		expect(rowFor("Audit session").hasAttribute("data-reveal")).toBe(false);
	});

	it("lists open tabs the index does not have yet oldest first, as it will once it does", async () => {
		installMockOmp(LIST);
		useSessionStore.setState({ sessionId: "", sessionName: null, cwd: "/work/gamma", isStreaming: false });
		const tab = (id: string, title: string) => ({
			id,
			cwd: "/work/gamma",
			status: "ready" as const,
			kind: "agent" as const,
			sessionId: `${id}-id`,
			sessionPath: `/work/gamma/${id}.jsonl`,
			title,
			unreadDone: false,
		});
		useTabsStore.setState({
			tabs: [tab("a", "First"), tab("b", "Second")],
			activeTabId: "b",
			bundles: new Map(),
		});
		await mount(<Sidebar />);
		const livePaths = () =>
			[...container.querySelectorAll('[data-session-group="/work/gamma"] .omp-sidebar-session-row[data-live]')].map(
				row => row.getAttribute("data-session-path"),
			);
		expect(livePaths()).toEqual(["/work/gamma/a.jsonl", "/work/gamma/b.jsonl"]);

		// A tab opened later goes at the bottom, and the earlier rows keep their places.
		await act(async () =>
			useTabsStore.setState({ tabs: [tab("a", "First"), tab("b", "Second"), tab("c", "Third")], activeTabId: "c" }),
		);
		await flush();
		expect(livePaths()).toEqual(["/work/gamma/a.jsonl", "/work/gamma/b.jsonl", "/work/gamma/c.jsonl"]);
	});

	it("offers a way out of an empty filter and keeps help in the footer's last row", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const field = container.querySelector('input[aria-label="Filter sessions"]') as unknown as Element;
		const record = field as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
		const props = record[propsKey as string] as { onChange: (event: { target: { value: string } }) => void };
		await act(async () => props.onChange({ target: { value: "nothing-matches" } }));
		await flush();
		const clear = [...container.querySelectorAll("button")].find(
			button => (button.textContent ?? "").trim() === "Clear filter",
		);
		await fire(clear as unknown as Element, "onClick");
		expect(document.querySelectorAll(".omp-sidebar-session-row").length).toBeGreaterThan(0);

		const settings = container.querySelector('[data-sidebar-destinations] [data-destination="settings"]');
		const settingsRow = (settings as unknown as Element | null)?.parentNode
			?.parentNode as unknown as TestElement | null;
		expect(settingsRow?.querySelector('[aria-label="Help"]')).not.toBeNull();
	});

	it("uses the open tab's live status instead of the session file's stale completion status", async () => {
		const attached = session("/work/alpha/mine.jsonl", "/work/alpha", { id: "attached-id", status: "complete" });
		installMockOmp([attached]);
		seedStores();
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					sessionId: "attached-id",
					unreadDone: false,
				},
			],
		});
		// The tab has no file yet: main summarizes it by tab.
		const attachedSummary = (status: "ready" | "running") =>
			setSummaries([summary(unsavedSessionKey("t0"), { cwd: "/work/alpha", tabId: "t0", status })]);
		attachedSummary("ready");
		await mount(<Sidebar />);

		const activeRow = () => container.querySelector('[data-active="true"]') as unknown as Element;
		expect(activeRow().textContent).not.toContain("Running");
		expect(activeRow().getAttribute("data-signal")).toBeNull();
		expect(activeRow().querySelector("[data-working]")).toBeNull();

		await act(async () => {
			useTabsStore.setState({ tabs: [{ ...useTabsStore.getState().tabs[0]!, status: "running" }] });
			attachedSummary("running");
		});
		expect(activeRow().textContent).toContain("Running");
		expect(activeRow().getAttribute("data-signal")).toBe("running");
		expect(activeRow().querySelector("[data-working]")).not.toBeNull();
		expect(activeRow().querySelector('[aria-label="Delete session"]')).toBeNull();
	});

	it("marks a saved session running in a background tab that main reports by path only", async () => {
		// Main learns a tab's file from get_state (sessionPath); stock omp rarely
		// sends the session id, so a background tab often carries no sessionId.
		installMockOmp(LIST);
		seedStores();
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "t1",
					cwd: "/work/beta",
					status: "running",
					kind: "agent",
					sessionPath: "/work/beta/three.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "t0",
		});
		setSummaries([summary("/work/beta/three.jsonl", { tabId: "t1", status: "running" })]);
		await mount(<Sidebar />);

		const row = rowFor("Session /work/beta/three");
		expect(row.textContent).toContain("Running");
		expect(row.querySelector('[aria-label="Delete session"]')).toBeNull();
		// The state is a light sweeping the row's own title, and the working arc in its age slot (no border light,
		// no bar, no new word); the word stays for screen readers.
		expect(row.getAttribute("data-signal")).toBe("running");
		const titleText = row.querySelector(".omp-live-text[data-working='turn']");
		expect(titleText?.textContent).toContain("Session /work/beta/three");
		expect(row.querySelector(".omp-live-edge")).toBeNull();
		expect(row.querySelector('[role="status"], .omp-spinner')).toBeNull();
		expect(slotOf(row)).toBe("turn");
		expect(row.querySelector("button")?.getAttribute("title")).toContain("Running");
	});

	it("draws a waiting ask and an error on the row's edge and names them for screen readers", async () => {
		installMockOmp(LIST);
		seedStores();
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "t1",
					cwd: "/work/beta",
					status: "running",
					kind: "agent",
					sessionPath: "/work/beta/three.jsonl",
					awaitingInput: "input",
					unreadDone: false,
				},
				{
					id: "t2",
					cwd: "/work/alpha",
					status: "error",
					kind: "agent",
					sessionPath: "/work/alpha/one.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "t0",
		});
		setSummaries([
			summary("/work/beta/three.jsonl", { tabId: "t1", status: "running", ask: "input" }),
			summary("/work/alpha/one.jsonl", { tabId: "t2", status: "error" }),
		]);
		await mount(<Sidebar />);

		const waiting = rowFor("Session /work/beta/three");
		expect(waiting.getAttribute("data-signal")).toBe("waiting");
		expect(waiting.textContent).toContain("Needs input");
		const failed = rowFor("Session /work/alpha/one");
		expect(failed.getAttribute("data-signal")).toBe("error");
		expect(failed.textContent).toContain("Failed");
		// Idle and failed rows carry no working state; a waiting one keeps its bar and its title turns a still
		// warning colour, never the sweep.
		expect(rowFor("Session /work/alpha/two").getAttribute("data-signal")).toBeNull();
		expect(waiting.querySelector(".omp-live-text")?.getAttribute("data-working")).toBe("waiting");
		for (const row of [failed, rowFor("Session /work/alpha/two")])
			expect(row.querySelector("[data-working]")).toBeNull();
		// Waiting on the person is not working: the waiting token, never the arc; the others show their age.
		expect(slotOf(waiting)).toBe("waiting");
		expect(slotOf(failed)).toBe("age");
		expect(slotOf(rowFor("Session /work/alpha/two"))).toBe("age");
	});

	it("moves a row's age on as time passes, with no new list read", async () => {
		vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"], now: Date.parse("2026-03-01T12:00:00Z") });
		try {
			installMockOmp([
				session("/work/alpha/aged.jsonl", "/work/alpha", {
					title: "Aged session",
					created: "2026-03-01T11:00:00Z",
					modified: "2026-03-01T11:58:00Z",
				}),
				...LIST,
			]);
			seedStores();
			await mount(<Sidebar />);
			const age = () => rowFor("Aged session").querySelector("[data-sidebar-row-end] time")?.textContent;
			expect(age()).toBe("2m");
			await act(async () => {
				vi.advanceTimersByTime(3 * 60_000);
			});
			expect(age()).toBe("5m");
			await act(async () => {
				vi.advanceTimersByTime(60 * 60_000);
			});
			expect(age()).toBe("1h");
		} finally {
			vi.useRealTimers();
		}
	});

	it("keeps a session a paired device's tab runs on this computer in its project group, with that tab's live state", async () => {
		// A paired device's agent opened it here (`momo_session_open {device}`): its brief names a session on the
		// device, which this computer never lists, and no tab of this window holds it. The brief makes it a loose child of
		// its project, whoever holds it: the device's tab keeps it listed there, in the same place.
		const opened = session("/work/beta/opened.jsonl", "/work/beta", {
			title: "Fix login",
			firstMessage: wrapAgentMessage("Title: Fix login\nDetails.", "Mac session"),
			created: "2026-01-04T00:00:00Z",
			modified: "2026-01-04T00:00:00Z",
		});
		installMockOmp([...LIST, opened]);
		seedStores();
		const hosted = { cwd: "/work/beta", openFor: "Mac", status: "running" as const };
		setSummaries([summary(opened.path, hosted)]);
		await mount(<Sidebar />);

		const rows = () => [...document.querySelectorAll(`[data-session-path="${opened.path}"]`)];
		expect(rows()).toHaveLength(1);
		expect(rows()[0]?.closest('[data-session-group="/work/beta"]')).not.toBeNull();
		expect(rows()[0]?.getAttribute("data-signal")).toBe("running");

		act(() => setSummaries([summary(opened.path, { ...hosted, ask: "input" })]));
		expect(rows()).toHaveLength(1);
		expect(rows()[0]?.getAttribute("data-signal")).toBe("waiting");

		// No tab holds it any more and it needs no look: a finished helper of nobody listed is not listed.
		act(() => setSummaries([]));
		expect(rows()).toHaveLength(0);
	});

	it("lists a hosted session the index does not have yet, once, under its project", async () => {
		installMockOmp(LIST);
		seedStores();
		setSummaries([
			summary("/work/beta/new.jsonl", {
				sessionId: "new-id",
				title: "Brand new",
				status: "running",
				openFor: "Mac",
			}),
		]);
		await mount(<Sidebar />);
		expect(rowFor("Brand new").closest('[data-session-group="/work/beta"]')).not.toBeNull();
		expect(rowFor("Brand new").getAttribute("data-signal")).toBe("running");
	});

	// 26 Oct 2026, the user's phone: three sessions worked in the computer's window and their rows showed only an age
	// until each was tapped. A row no tab of this window holds reads its state from this computer's summaries.
	it("lights a row another window of this computer works on, with no tap to open it first", async () => {
		installMockOmp(LIST);
		seedStores();
		const path = "/work/alpha/two.jsonl";
		setSummaries([summary(path, { status: "running" })]);
		await mount(<Sidebar />);
		const row = () => rowFor(`Session ${path}`);
		expect(row().getAttribute("data-signal")).toBe("running");

		act(() => setSummaries([summary(path, { status: "running", ask: "input" })]));
		expect(row().getAttribute("data-signal")).toBe("waiting");

		act(() => setSummaries([summary(path)]));
		expect(row().getAttribute("data-signal")).toBeNull();
	});

	it("leads every session row with its repository's picture spanning both lines: a project's letter mark, a chat's glyph", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		expect(container.querySelectorAll("[data-sidebar-workspace-icon]").length).toBeGreaterThan(0);
		const chatRow = container.querySelector('[data-session-kind="chat"]');
		const groupedAgentRow = container.querySelector('[data-session-group="/work/alpha"] [data-session-kind="agent"]');
		expect(chatRow?.querySelector('[data-project-artwork="icon"] svg[data-sidebar-session-icon]')).not.toBeNull();
		// No repository picture is known here: the project's letter on its hue.
		const mark = groupedAgentRow?.querySelector('[data-project-artwork="letter"]');
		expect(mark?.textContent).toBe("A");
		expect(mark?.getAttribute("data-mark-hue")).toBeTruthy();
		// The picture is the row's first content, the title after it.
		const firstContent = (groupedAgentRow as unknown as Element | null)?.children[0];
		expect(firstContent?.querySelector("[data-project-artwork]")).not.toBeNull();
	});

	it("right-click on a workspace header opens the agent-only group menu with move actions", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const header = container.querySelector('[data-workspace-group="/work/alpha"]');
		expect(header).not.toBeUndefined();
		await fire(header as unknown as TestElement, "onContextMenu");

		const labels = menuItemLabels();
		expect(labels.some(label => label.includes("New agent session here"))).toBe(true);
		expect(labels.some(label => label.includes("New chat session here"))).toBe(false);
		expect(labels.some(label => label.includes("New task here"))).toBe(true);
		expect(labels.some(label => label.includes("Rename"))).toBe(true);
		expect(labels.some(label => label.includes("Move up"))).toBe(true);
		expect(labels.some(label => label.includes("Move down"))).toBe(true);
		expect(labels.some(label => label.includes("Pin to top"))).toBe(true);
		expect(labels.some(label => label.includes("Archive all"))).toBe(true);
		expect(labels.some(label => label.includes("Remove from sidebar"))).toBe(false);
		expect(labels.filter(label => label.includes("Delete"))).toEqual(["Delete"]);
		expect(labels.at(-1)).toBe("Delete");
		expect(labels.some(label => label.includes("Appearance…"))).toBe(true);
		expect(labels.some(label => label.includes("Move to group…"))).toBe(true);
		// Orca's worktree menu: the folder opens in the file manager and its path copies, right after the new-session items.
		expect(labels.slice(2, 4)).toEqual(["Open in Finder", "Copy path"]);
		expect(labels).toHaveLength(12);
	});

	it.each([
		["win32", undefined, true],
		["win32", "paired", false],
		["web", undefined, false],
		["darwin", undefined, false],
	] as const)("project host menu on %s with tab device %s", async (platform, device, offered) => {
		const previous = document.documentElement.dataset.platform;
		document.documentElement.dataset.platform = platform;
		onTestFinished(() => {
			if (previous === undefined) delete document.documentElement.dataset.platform;
			else document.documentElement.dataset.platform = previous;
		});
		const cwd = "C:/work/alpha";
		const omp = installMockOmp([session("C:/sessions/one.jsonl", cwd)]);
		omp.sidebarProjects.lists.local = { projects: [{ path: cwd, addedAt: 1 }], removed: [], worktrees: {} };
		seedStores();
		if (device) useTabsStore.setState(state => ({ tabs: state.tabs.map(tab => ({ ...tab, device })) }));
		await mount(<Sidebar />);
		await fire(container.querySelector(`[data-workspace-group="${cwd}"]`), "onContextMenu");
		expect(menuItemLabels().includes("Execution host…")).toBe(offered);
	});

	it("lists a project group's projects under its header, and folding the group hides them", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({
			hydrated: true,
			projectGroups: { "/work/alpha": "Clients", "/work/beta": "Clients" },
			projectEmoji: { "/work/beta": "🚀" },
		});
		await mount(<Sidebar />);
		const header = () => container.querySelector('[data-project-section="Clients"]');
		expect(header()?.textContent).toContain("Clients");
		expect(header()?.textContent).toContain("2");
		expect(container.querySelector('[data-workspace-group="/work/beta"] [data-project-emoji]')?.textContent).toBe(
			"🚀",
		);
		await fire(header()?.querySelector("button[aria-expanded]") as unknown as Element, "onClick");
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).toBeNull();
		expect(container.querySelector('[data-workspace-group="/work/beta"]')).toBeNull();
		expect(header()).not.toBeNull();
	});

	it("each project header offers + in place of a count, and Move moves the project", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);

		const order = () =>
			[...container.querySelectorAll("[data-workspace-group]")].map(element =>
				(element as unknown as Element).getAttribute("data-workspace-group"),
			);
		const header = container.querySelector('[data-workspace-group="/work/beta"]');
		expect(header?.textContent ?? "").not.toMatch(/\d/);
		await fire(container.querySelector('[data-sidebar-group-new="/work/beta"]'), "onClick");
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith(expect.objectContaining({ cwd: "/work/beta", kind: "agent" }));

		const first = order()[0] ?? "";
		const second = order()[1] ?? "";
		await fire(container.querySelector(`[data-workspace-group="${second}"]`), "onContextMenu");
		const moveUp = [...document.body.querySelectorAll('[role="menuitem"]')].find(item =>
			(item.textContent ?? "").includes("Move up"),
		);
		await fire(moveUp as unknown as Element, "onClick");
		expect(order().slice(0, 2)).toEqual([second, first]);
		expect(useSidebarPrefs.getState().groupOrder.slice(0, 2)).toEqual([second, first]);
		expect(omp.prefs.updateSidebar).toHaveBeenCalledWith({ op: "set-group-order", order: expect.any(Array) });
	});

	it("Move up and down reorder a project's sessions, kept in the sidebar prefs, and pins stay on top", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const alpha = () =>
			[...container.querySelectorAll("[data-session-path]")]
				.map(element => (element as unknown as Element).getAttribute("data-session-path"))
				.filter(path => path?.startsWith("/work/alpha/"));
		expect(alpha()).toEqual(["/work/alpha/two.jsonl", "/work/alpha/one.jsonl"]);
		await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
		expect(menuItem("Move down").getAttribute("aria-disabled") === "true").toBe(true);
		await fire(menuItem("Move up"), "onClick");
		expect(alpha()).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);
		expect(useSidebarPrefs.getState().sessionOrder["/work/alpha"]).toEqual([
			"/work/alpha/one.jsonl",
			"/work/alpha/two.jsonl",
		]);
		expect(omp.prefs.updateSidebar).toHaveBeenCalledWith({
			op: "set-session-order",
			list: "/work/alpha",
			order: ["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"],
		});
		// A pinned session stays on top: the one below it cannot trade places with it.
		await act(async () => useSidebarPrefs.setState({ pinnedSessions: ["/work/alpha/two.jsonl"] }));
		expect(alpha()).toEqual(["/work/alpha/two.jsonl", "/work/alpha/one.jsonl"]);
		await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
		expect(menuItem("Move up").getAttribute("aria-disabled") === "true").toBe(true);
	});

	it("sorts by the person's choice, and folds sleeping rows under a line that opens them", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true, sessionSort: "recent" });
		await mount(<Sidebar />);
		const alpha = () =>
			[...container.querySelectorAll("[data-session-path]")]
				.map(element => (element as unknown as Element).getAttribute("data-session-path"))
				.filter(path => path?.startsWith("/work/alpha/"));
		// Newest activity first; the manual order put the older session first.
		expect(alpha()).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);
		const line = () => container.querySelector('[data-session-group="/work/alpha"] [data-sidebar-sleeping]');
		expect(line()).toBeNull();

		// Both rows did nothing for months and no tab uses them: they fold under the project's line.
		await act(async () => useSidebarPrefs.setState({ hideSleeping: true }));
		expect(line()?.getAttribute("data-sidebar-sleeping")).toBe("2");
		expect(alpha()).toEqual([]);
		await fire(line()?.querySelector("[data-sidebar-sleeping-toggle]") ?? null, "onClick");
		expect(alpha()).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);
	});

	it("dragging a session row onto another row of its list moves it there, and the order is kept", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const alpha = () =>
			[...container.querySelectorAll("[data-session-path]")]
				.map(element => (element as unknown as Element).getAttribute("data-session-path"))
				.filter(path => path?.startsWith("/work/alpha/"));
		const one = rowFor("Session /work/alpha/one");
		const two = rowFor("Session /work/alpha/two");
		expect(alpha()).toEqual(["/work/alpha/two.jsonl", "/work/alpha/one.jsonl"]);
		expect(one.getAttribute("draggable")).toBe("true");

		await drag(one, "onDragStart");
		// Over the row it would take the place of: a line marks the edge it lands on, and the row accepts the drop.
		expect(await drag(two, "onDragOver")).toBe(true);
		expect(two.getAttribute("data-session-drop")).toBe("before");
		await drag(two, "onDrop");
		await drag(one, "onDragEnd");
		expect(alpha()).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);
		expect(two.getAttribute("data-session-drop")).toBeNull();
		expect(useSidebarPrefs.getState().sessionOrder["/work/alpha"]).toEqual([
			"/work/alpha/one.jsonl",
			"/work/alpha/two.jsonl",
		]);
		expect(omp.prefs.updateSidebar).toHaveBeenCalledWith({
			op: "set-session-order",
			list: "/work/alpha",
			order: ["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"],
		});
		expect(document.querySelector("[data-session-order-status]")?.textContent).toBe(
			"Moved Session /work/alpha/one.jsonl to position 1 of 2.",
		);

		// Dragging back down lands after the row it is dropped on.
		await drag(rowFor("Session /work/alpha/one"), "onDragStart");
		await drag(rowFor("Session /work/alpha/two"), "onDragOver");
		expect(rowFor("Session /work/alpha/two").getAttribute("data-session-drop")).toBe("after");
		await drag(rowFor("Session /work/alpha/two"), "onDrop");
		expect(alpha()).toEqual(["/work/alpha/two.jsonl", "/work/alpha/one.jsonl"]);
	});

	it("a session row takes no drop from another list's row, or across the pinned edge", async () => {
		installMockOmp([
			...LIST,
			session("/work/chat-1.jsonl", "/work/chat-home", { kind: "chat", firstMessage: "chat one" }),
		]);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true, pinnedSessions: ["/work/alpha/one.jsonl"] });
		await mount(<Sidebar />);
		await drag(rowFor("Session /work/alpha/two"), "onDragStart");
		expect(await drag(rowFor("Session /work/chat-1"), "onDragOver")).toBe(false);
		expect(await drag(rowFor("Session /work/alpha/one"), "onDragOver")).toBe(false);
		await drag(rowFor("Session /work/alpha/one"), "onDrop");
		expect(useSidebarPrefs.getState().sessionOrder).toEqual({});
	});

	it("a saved session order comes back after a relaunch, and a session new since then lands at the bottom", async () => {
		const omp = installMockOmp([
			...LIST,
			session("/work/alpha/three.jsonl", "/work/alpha", {
				created: "2026-01-05T00:00:00Z",
				modified: "2026-01-05T00:00:00Z",
			}),
		]);
		omp.prefs.get.mockImplementation(async key =>
			key === "sidebar"
				? { sessionOrder: { "/work/alpha": ["/work/alpha/two.jsonl", "/work/alpha/one.jsonl"] } }
				: null,
		);
		seedStores();
		await act(async () => {
			await useSidebarPrefs.getState().hydrate();
		});
		await mount(<Sidebar />);
		const alpha = [...container.querySelectorAll("[data-session-path]")]
			.map(element => (element as unknown as Element).getAttribute("data-session-path"))
			.filter(path => path?.startsWith("/work/alpha/"));
		expect(alpha).toEqual(["/work/alpha/two.jsonl", "/work/alpha/one.jsonl", "/work/alpha/three.jsonl"]);
	});

	it("Chats reorder by dragging too, under their own list key", async () => {
		installMockOmp([
			session("/work/chat-1.jsonl", "/work/chat-home", { kind: "chat", created: "2026-01-02T00:00:00Z" }),
			session("/work/chat-2.jsonl", "/work/chat-home", { kind: "chat", created: "2026-01-01T00:00:00Z" }),
		]);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const chats = () =>
			[...container.querySelectorAll("[data-sidebar-chats] [data-session-path]")].map(element =>
				(element as unknown as Element).getAttribute("data-session-path"),
			);
		expect(chats()).toEqual(["/work/chat-2.jsonl", "/work/chat-1.jsonl"]);
		await drag(rowFor("Session /work/chat-1"), "onDragStart");
		await drag(rowFor("Session /work/chat-2"), "onDragOver");
		await drag(rowFor("Session /work/chat-2"), "onDrop");
		expect(chats()).toEqual(["/work/chat-1.jsonl", "/work/chat-2.jsonl"]);
		expect(useSidebarPrefs.getState().sessionOrder[CHATS_ORDER_KEY]).toEqual([
			"/work/chat-1.jsonl",
			"/work/chat-2.jsonl",
		]);
	});

	it("a row dragged in a filtered list is not a reorder: nothing is draggable until the filter clears", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const input = container.querySelector("[data-sidebar-filter]") as unknown as HTMLInputElement | null;
		expect(input).not.toBeNull();
		await act(async () => {
			const props = (input as unknown as Record<string, Record<string, (event: unknown) => void>>)[
				Object.getOwnPropertyNames(input).find(key => key.startsWith("__reactProps$")) ?? ""
			];
			props?.onChange?.({ target: { value: "Session" }, currentTarget: { value: "Session" } });
		});
		await flush();
		expect(rowFor("Session /work/alpha/two").getAttribute("draggable")).toBe("false");
	});

	it("a session open in a tab still drags onto a pane to split, and dropped on a row of its list it moves instead", async () => {
		installMockOmp(LIST);
		seedStores();
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "t2",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/two.jsonl",
				},
			],
			activeTabId: "t0",
		});
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const dispatched: Event[] = [];
		const target = window as unknown as { dispatchEvent: (event: Event) => boolean };
		const original = target.dispatchEvent;
		target.dispatchEvent = event => dispatched.push(event) > 0;
		try {
			const two = () => rowFor("Session /work/alpha/two");
			expect(two().getAttribute("draggable")).toBe("true");
			// Started and ended away from a list row (over a pane, or released nowhere): the split drag, untouched.
			await drag(two(), "onDragStart");
			await drag(two(), "onDragEnd");
			// Started again and dropped on a row of its own list: it moves, and the split drag is told it is over.
			await drag(two(), "onDragStart");
			await drag(rowFor("Session /work/alpha/one"), "onDragOver");
			await drag(rowFor("Session /work/alpha/one"), "onDrop");
		} finally {
			target.dispatchEvent = original;
		}
		expect(dispatched.map(event => [event.type, (event as CustomEvent).detail])).toEqual([
			["omp:tab-drag", { tabId: "t2" }],
			["omp:tab-drag", { tabId: null }],
			["omp:tab-drag", { tabId: "t2" }],
			["omp:tab-drag", { tabId: null }],
		]);
		expect(useSidebarPrefs.getState().sessionOrder["/work/alpha"]).toEqual([
			"/work/alpha/one.jsonl",
			"/work/alpha/two.jsonl",
		]);
	});

	it("Alt+Down on a session row moves it one place down in its list", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const button = rowFor("Session /work/alpha/two").querySelector("button[data-roving-item]");
		const record = button as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$")) ?? "";
		const props = record[propsKey] as Record<string, (event: unknown) => void>;
		let prevented = false;
		await act(async () =>
			props.onKeyDown?.({
				key: "ArrowDown",
				altKey: true,
				shiftKey: false,
				preventDefault: () => {
					prevented = true;
				},
				currentTarget: button,
			}),
		);
		await flush();
		expect(prevented).toBe(true);
		expect(useSidebarPrefs.getState().sessionOrder["/work/alpha"]).toEqual([
			"/work/alpha/one.jsonl",
			"/work/alpha/two.jsonl",
		]);
	});

	it("right-click on a session row opens the session menu", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		await fire(rowFor("Session /work/alpha/one"), "onContextMenu");

		const labels = menuItemLabels();
		// Clicking the row opens it, so the menu has no Open or Open in new tab; a session no tab holds has no
		// diagnostics (stock's /dump runs in a tab's own omp) and no disabled stand-in for it.
		expect(labels.map(label => label.replace(/⌘.*$/, ""))).toEqual([
			"Open in split view",
			"Open in new window",
			"Rename session",
			"Link a PR or issue…",
			"Pin to top",
			"Move up",
			"Move down",
			"Move to project…",
			"Archive",
			"Emoji…",
			"Set parent…",
			"Hide from other agents",
			"Copy title",
			"Copy path",
			"Show in folder",
			"Delete",
		]);

		const pinItem = [...document.body.querySelectorAll('[role="menu"] button')].find(button =>
			(button.textContent ?? "").includes("Pin to top"),
		);
		await fire(pinItem as Element, "onClick");
		expect(omp.rpc.setSessionPinned).toHaveBeenCalledWith("/work/alpha/one.jsonl", true);
	});

	it("hands focus back to the row when a rename ends by Enter or Escape", async () => {
		installMockOmp(LIST.map(entry => ({ ...entry })));
		seedStores();
		await mount(<Sidebar />);
		const focused: string[] = [];
		const focus = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: Element) {
			focused.push(this.getAttribute("data-roving-item") ?? this.tagName);
		});
		try {
			for (const key of ["Enter", "Escape"]) {
				await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
				await fire(menuItem("Rename"), "onClick");
				const input = document.body.querySelector('input[value="Session /work/alpha/one.jsonl"]');
				if (!input) throw new Error("rename input missing");
				focused.length = 0;
				const preventDefault = vi.fn();
				const props = reactProps<{
					onKeyDown: (event: Record<string, unknown>) => void;
				}>(input);
				await act(async () => {
					props.onKeyDown({
						key,
						currentTarget: { value: "Session /work/alpha/one.jsonl" },
						nativeEvent: { isComposing: false },
						preventDefault,
						stopPropagation: () => {},
					});
				});
				await flush();
				expect(document.body.querySelector('input[value="Session /work/alpha/one.jsonl"]')).toBeNull();
				expect(focused, key).toEqual(["session:/work/alpha/one.jsonl"]);
				// The Enter that committed must not go on to press (open) the row it lands on.
				expect(preventDefault).toHaveBeenCalled();
			}
		} finally {
			focus.mockRestore();
		}
	});

	it("a running task can be renamed but not deleted; idle siblings stay fully editable", async () => {
		const attached = session("/work/alpha/mine.jsonl", "/work/alpha", { id: "attached-id" });
		const list = [attached, ...LIST.map(entry => ({ ...entry }))];
		const omp = installMockOmp(list);
		// The index reports what was written, so the post-rename refresh keeps the new title.
		omp.sessions.rename.mockImplementation(async (path, name) => {
			const renamed = list.find(entry => entry.path === path);
			if (renamed) renamed.title = name;
		});
		seedStores();
		useSessionStore.setState({ isStreaming: true });
		setSummaries([summary("/work/alpha/mine.jsonl", { status: "running" })]);
		await mount(<Sidebar />);

		// The attached running task: one ⋯, whose menu keeps rename available and delete protected.
		const runningRow = rowFor("Session /work/alpha/mine");
		expect(runningRow.querySelector('[aria-label="Rename session"]')).toBeNull();
		expect(runningRow.querySelector('[aria-label="Delete session"]')).toBeNull();
		await openRowMenu(runningRow);
		expect(menuItem("Rename").getAttribute("aria-disabled") === "true").toBe(false);
		expect(menuItem("Delete").getAttribute("aria-disabled") === "true").toBe(true);
		await fire(runningRow, "onContextMenu");
		expect(menuItem("Rename").getAttribute("aria-disabled") === "true").toBe(false);
		expect(menuItem("Delete").getAttribute("aria-disabled") === "true").toBe(true);
		await fire(menuItem("Rename"), "onClick");
		await commitRenameInput("Session /work/alpha/mine.jsonl", "Renamed running task");
		expect(omp.sessions.rename).toHaveBeenCalledWith("/work/alpha/mine.jsonl", "Renamed running task");
		expect(rowFor("Renamed running task")).not.toBeNull();

		// F2 on the running row opens the rename input too; Delete does nothing.
		const runningButton = rowButton("Renamed running task");
		const buttonProps = reactProps<{ onKeyDown: (event: { key: string; preventDefault: () => void }) => void }>(
			runningButton,
		);
		await act(async () => {
			buttonProps.onKeyDown({ key: "Delete", preventDefault: () => {} });
		});
		expect(document.body.textContent).not.toContain("Delete this session?");
		await act(async () => {
			buttonProps.onKeyDown({ key: "F2", preventDefault: () => {} });
		});
		expect(container.querySelector('input[value="Renamed running task"]')).not.toBeNull();
		await commitRenameInput("Renamed running task", "Renamed running task");

		// An idle sibling remains editable and deletable despite the active run.
		await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
		expect(menuItem("Rename").getAttribute("aria-disabled") === "true").toBe(false);
		expect(menuItem("Delete").getAttribute("aria-disabled") === "true").toBe(false);
		await fire(menuItem("Rename"), "onClick");
		await commitRenameInput("Session /work/alpha/one.jsonl", "Renamed idle task");
		expect(omp.sessions.rename).toHaveBeenCalledWith("/work/alpha/one.jsonl", "Renamed idle task");
		// The same Delete key that the running row ignored asks to delete an idle one.
		await act(async () => {
			reactProps<typeof buttonProps>(rowButton("Renamed idle task")).onKeyDown({
				key: "Delete",
				preventDefault: () => {},
			});
		});
		expect(document.body.textContent).toContain("Delete this session?");
	});

	it("moves focus to the next row when the focused row is deleted", async () => {
		const list = LIST.map(entry => ({ ...entry }));
		const omp = installMockOmp(list);
		omp.sessions.delete.mockImplementation(async path => {
			list.splice(
				list.findIndex(entry => entry.path === path),
				1,
			);
		});
		seedStores();
		await mount(<Sidebar />);
		const order = [...container.querySelectorAll("[data-roving-item]")].map(item =>
			item.getAttribute("data-roving-item"),
		);
		const target = "session:/work/alpha/one.jsonl";
		const next = order[order.indexOf(target) + 1];
		expect(next).toBeDefined();
		const focused: string[] = [];
		const focus = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (this: Element) {
			focused.push(this.getAttribute("data-roving-item") ?? this.tagName);
		});
		try {
			await act(async () => {
				reactProps<{ onKeyDown: (event: { key: string; preventDefault: () => void }) => void }>(
					rowButton("Session /work/alpha/one"),
				).onKeyDown({ key: "Delete", preventDefault: () => {} });
			});
			const confirm = [...document.body.querySelectorAll('[role="dialog"] button')].find(
				button => (button.textContent ?? "").trim() === "Delete",
			);
			focused.length = 0;
			await fire(confirm ?? null, "onClick");
			await flush();
			expect(omp.sessions.delete).toHaveBeenCalledWith("/work/alpha/one.jsonl");
			expect(focused.at(-1)).toBe(next);
		} finally {
			focus.mockRestore();
		}
	});

	it("clicking an idle task opens it in a new tab by default", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSessionStore.setState({ isStreaming: true });
		await mount(<Sidebar />);

		await fire(rowButton("Session /work/alpha/one"), "onClick");

		expect(omp.tabs.spawn).toHaveBeenCalledWith({
			cwd: "/work/alpha",
			kind: "agent",
			sessionPath: "/work/alpha/one.jsonl",
			worktree: undefined,
			tabId: expect.any(String),
		});
		expect(omp.sessions.openInNewWindow).not.toHaveBeenCalled();
	});

	it("the folder button next to New session starts in a picked or newly created project folder", async () => {
		const omp = installMockOmp([]);
		seedStores();
		await mount(<Sidebar />);

		// Cancelled picker: nothing moves.
		await fire(container.querySelector("[data-sidebar-open-project]"), "onClick");
		expect(omp.system.showOpenDialog).toHaveBeenLastCalledWith(
			undefined,
			expect.objectContaining({ directory: true, buttonLabel: translate("sidebar.project.newFolderButton") }),
		);
		expect(omp.sidecar.setProject).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();

		omp.system.showOpenDialog.mockResolvedValueOnce(["/work/new-app"]);
		await fire(container.querySelector("[data-sidebar-open-project]"), "onClick");
		await act(async () => {});
		const spawnedCwds = omp.tabs.spawn.mock.calls.map(([payload]) =>
			payload && typeof payload === "object" && "cwd" in payload ? payload.cwd : undefined,
		);
		expect([...omp.sidecar.setProject.mock.calls.map(([cwd]) => cwd), ...spawnedCwds]).toEqual(["/work/new-app"]);
	});

	it("chats live in the Chats section, not under their project", async () => {
		const chat = session("/work/alpha/chat.jsonl", "/work/alpha", { kind: "chat" });
		const agent = session("/work/alpha/agent.jsonl", "/work/alpha");
		const omp = installMockOmp([chat, agent]);
		seedStores();
		await mount(<Sidebar />);

		const workspace = container.querySelector('[data-session-group="/work/alpha"]');
		expect(workspace?.textContent).toContain("Session /work/alpha/agent");
		expect(workspace?.textContent).not.toContain("Session /work/alpha/chat");

		const lane = container.querySelector("[data-chat-lane]");
		expect(lane?.textContent).toContain("Session /work/alpha/chat");
		expect(lane?.textContent).not.toContain("Session /work/alpha/agent");
		const chatRow = [...lane!.querySelectorAll(".omp-sidebar-session-row")].find(element =>
			(element.textContent ?? "").includes("Session /work/alpha/chat"),
		);
		await fire(chatRow?.querySelector("button") as unknown as Element, "onClick");
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith({
			cwd: undefined,
			kind: "chat",
			sessionPath: "/work/alpha/chat.jsonl",
			worktree: undefined,
			tabId: expect.any(String),
		});
	});

	it("a session file stock wrote before the first message is a new chat, not a deletable Untitled row", async () => {
		// A session stock `new_session` started: stock wrote its header, no message and no title yet.
		const empty = { id: "fresh", messageCount: 0, firstMessage: "", title: null, kind: "chat" as const };
		const owned = session("/work/alpha/fresh.jsonl", "/work/alpha", empty);
		const orphan = session("/work/alpha/orphan.jsonl", "/work/alpha", { ...empty, id: "orphan" });
		const kept = session("/work/alpha/kept.jsonl", "/work/alpha", { kind: "chat" });
		installMockOmp([owned, orphan, kept]);
		useSessionStore.setState({ sessionId: "fresh", cwd: "/work/alpha", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{ id: "chat", cwd: "/work/alpha", status: "ready", kind: "chat", unreadDone: false, sessionId: "fresh" },
			],
			activeTabId: "chat",
			bundles: new Map(),
		});
		await mount(<Sidebar />);

		const lane = container.querySelector("[data-chat-lane]");
		const rows = [...(lane?.querySelectorAll(".omp-sidebar-session-row") ?? [])];
		expect(lane?.textContent).not.toContain("Untitled");
		// The open tab's empty session reads as a new session, with nothing to delete; the orphan is gone.
		const current = rows.find(row => (row.textContent ?? "").includes("New session"));
		expect(current).toBeDefined();
		expect(current?.querySelector('[aria-label="Delete session"]')).toBeNull();
		expect(rows).toHaveLength(2);
		expect(lane?.textContent).toContain("Session /work/alpha/kept");
	});

	it("lists a new session only once its first run starts", async () => {
		installMockOmp([]);
		useSessionStore.setState({ cwd: "/work/alpha", isStreaming: false });
		const fresh = { cwd: "/work/alpha", status: "ready" as const, kind: "agent" as const, unreadDone: false };
		useTabsStore.setState({
			tabs: [
				{ id: "t-new", ...fresh, unstarted: true },
				{ id: "t-host", ...fresh, device: "host-1", unstarted: true },
			],
			activeTabId: "t-new",
			bundles: new Map(),
		});
		await mount(<Sidebar />);
		const newRows = () =>
			[...container.querySelectorAll(".omp-sidebar-session-row")].filter(row =>
				(row.textContent ?? "").includes("New session"),
			);
		expect(newRows()).toHaveLength(0);
		// Its folder still shows as a project, with its + to start another session there.
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).not.toBeNull();

		await act(async () => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab => (tab.id === "t-new" ? { ...tab, status: "running", unstarted: false } : tab)),
			}));
		});
		await flush();
		expect(newRows()).toHaveLength(1);
	});

	it("sessions started without a project share the Chats section with chats", async () => {
		const chat = session("/elsewhere/chat.jsonl", "/elsewhere", { kind: "chat" });
		const noProject = session("/default/work/agent.jsonl", "/default/work");
		installMockOmp([chat, noProject]);
		useSessionStore.setState({ sessionId: noProject.id, cwd: "/default/work", isStreaming: false });
		useTabsStore.setState({
			tabs: [{ id: "agent", cwd: "/default/work", status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: "agent",
			bundles: new Map(),
		});
		await mount(<Sidebar />);

		const lane = container.querySelector("[data-chat-lane]");
		expect(lane?.textContent).toContain("Session /elsewhere/chat");
		expect(lane?.textContent).toContain("Session /default/work/agent");
		expect(container.querySelector('[data-workspace-group="/default/work"]')).toBeNull();
	});

	it("keeps the active task protected from deletion, not renaming, while it is compacting", async () => {
		const attached = session("/work/alpha/mine.jsonl", "/work/alpha", { id: "attached-id" });
		installMockOmp([attached]);
		seedStores();
		useSessionStore.setState({ isCompacting: true });
		setSummaries([summary("/work/alpha/mine.jsonl", { status: "running" })]);
		await mount(<Sidebar />);

		await fire(rowFor("Session /work/alpha/mine"), "onContextMenu");
		expect(menuItem("Rename").getAttribute("aria-disabled") === "true").toBe(false);
		expect(menuItem("Delete").getAttribute("aria-disabled") === "true").toBe(true);
	});

	it("workspace rows expose a hover action that creates an agent tab in that workspace", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const header = container.querySelector('[data-workspace-group="/work/alpha"]') as unknown as Element;
		const add = header.querySelector('[aria-label="New agent session here"]');
		expect(add).not.toBeNull();
		await fire(add, "onClick");
		expect(omp.tabs.spawn).toHaveBeenCalledWith({
			cwd: "/work/alpha",
			kind: "agent",
			sessionPath: undefined,
			worktree: undefined,
		});
	});

	it("renders collapsed groups as absent from the DOM instead of inert subtrees", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const alphaHeader = groupToggle("/work/alpha");
		// Active workspace expanded; other groups render nothing at all — a
		// long-lived install must not build hundreds of hidden rows per refresh.
		const alphaContent = () =>
			container.querySelector('[data-session-group="/work/alpha"]') as unknown as Element | null;
		expect(alphaContent()?.getAttribute("data-state")).toBe("expanded");
		expect(container.querySelector('[data-session-group="/work/beta"]')).toBeNull();

		await fire(alphaHeader as unknown as TestElement, "onClick");
		expect(alphaContent()).toBeNull();

		await fire(alphaHeader as unknown as TestElement, "onClick");
		expect(alphaContent()?.getAttribute("data-state")).toBe("expanded");
	});

	it("pinned groups sort before unpinned; pinned sessions sort first inside their group", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({
			pinnedGroups: ["/work/alpha"],
			pinnedSessions: ["/work/alpha/two.jsonl"],
			hydrated: true,
		});
		await mount(<Sidebar />);

		const headers = [...container.querySelectorAll("[data-workspace-group]")].map(element =>
			(element.textContent ?? "").trim(),
		);
		expect(headers[0]).toContain("alpha");

		const rows = [...document.querySelectorAll(".omp-sidebar-session-row")].map(el => (el.textContent ?? "").trim());
		const oneIndex = rows.findIndex(text => text.includes("Session /work/alpha/one"));
		const twoIndex = rows.findIndex(text => text.includes("Session /work/alpha/two"));
		expect(twoIndex).toBeGreaterThanOrEqual(0);
		expect(oneIndex).toBeGreaterThanOrEqual(0);
		expect(twoIndex).toBeLessThan(oneIndex);
	});

	it("keeps the title alone on the first line and the state and the one ⋯ on the second, the ⋯ always shown", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const row = rowFor("Session /work/alpha/one");
		const title = row.querySelector("button");
		expect(title?.className).toContain("truncate");
		// One ⋯ holds every action: no rename, archive or delete button of its own.
		expect(row.querySelectorAll("[data-sidebar-row-menu]")).toHaveLength(1);
		expect(row.querySelector('[aria-label="Rename session"]')).toBeNull();
		expect(row.querySelector('[aria-label="Delete session"]')).toBeNull();
		expect(row.querySelector("[data-sidebar-archive]")).toBeNull();
		const more = row.querySelector("[data-sidebar-row-menu]");
		expect(more?.getAttribute("aria-label")).toBe("Session actions");
		// The second line holds the state and ends in the ⋯, never hidden at rest.
		const line = (title?.parentNode as unknown as Element | null)?.lastElementChild;
		expect(line?.querySelector("[data-sidebar-row-end]")).not.toBeNull();
		expect(line?.querySelector("[data-sidebar-row-menu]")).toBe(more);
		let box = more?.parentNode as unknown as Element | null;
		for (; box && box !== row; box = box.parentNode as unknown as Element | null)
			expect(box.className.split(/\s+/)).not.toContain("opacity-0");
	});

	it("a row's ⋯ and its right click list one menu, rename inline, and the ⋯ is the keyboard's next stop after the row", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		await openRowMenu(rowFor("Session /work/alpha/one"));
		expect(menuItemLabels().map(label => label.replace(/⌘.*$/, ""))).toEqual([
			"Open in split view",
			"Open in new window",
			"Rename session",
			"Link a PR or issue…",
			"Pin to top",
			"Move up",
			"Move down",
			"Move to project…",
			"Archive",
			"Emoji…",
			"Set parent…",
			"Hide from other agents",
			"Copy title",
			"Copy path",
			"Show in folder",
			"Delete",
		]);
		await fire(menuItem("Rename"), "onClick");
		await commitRenameInput("Session /work/alpha/one.jsonl", "Renamed from the menu");
		expect(omp.sessions.rename).toHaveBeenCalledWith("/work/alpha/one.jsonl", "Renamed from the menu");

		// A right click lists the same menu as the ⋯.
		await fire(rowFor("Session /work/alpha/two"), "onContextMenu");
		expect(menuItemLabels()[0]).toBe("Open in split view");

		// Exactly one row is the list's tab stop, and its ⋯ is the next one; every other ⋯ stays out of the tab order.
		const rowOf = (item: TestElement) => (item as unknown as Element).closest(".omp-list-row");
		const stops = [...container.querySelectorAll("[data-roving-item]")].filter(
			item => item.getAttribute("tabindex") === "0",
		);
		expect(stops).toHaveLength(1);
		const stopRow = stops[0] ? rowOf(stops[0]) : null;
		const menus = [...container.querySelectorAll("[data-sidebar-row-menu]")];
		for (const menu of menus) expect(menu.getAttribute("tabindex")).toBe(rowOf(menu) === stopRow ? "0" : "-1");
	});

	it("reaches a Chats section's New chat by keyboard: its header takes the roving stop, New chat is the next one", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		const toggle = container.querySelector('[data-sidebar-chats="local"] [data-sidebar-chats-toggle]');
		const newChat = container.querySelector('[data-sidebar-chats="local"] [data-sidebar-new-chat]');
		expect(newChat?.getAttribute("tabindex")).toBe("-1");
		// The list hears the header's focus (React's onFocus bubbles to it).
		const list = container.querySelector('[data-tour="sessions"]') as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(list).find(key => key.startsWith("__reactProps$")) ?? "";
		const onFocus = (list[propsKey] as { onFocus: (event: unknown) => void }).onFocus;
		await act(async () => onFocus({ target: toggle }));
		await flush();
		expect(toggle?.getAttribute("tabindex")).toBe("0");
		expect(newChat?.getAttribute("tabindex")).toBe("0");
	});

	it("a pinned project keeps its muted pin glyph; the ⋯ is hover/focus only and an unpinned one shows no pin", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ pinnedGroups: ["/work/alpha"], hydrated: true });
		await mount(<Sidebar />);

		const pins = container.querySelectorAll("[data-sidebar-group-pin]");
		expect(pins.length).toBe(1);
		const classes = (pins[0] as unknown as Element).getAttribute("class")?.split(/\s+/) ?? [];
		expect(classes).not.toContain("opacity-0");
		const menu = container.querySelector(".omp-sidebar-project-menu") as unknown as Element | null;
		const menuClasses = menu?.getAttribute("class")?.split(/\s+/) ?? [];
		expect(menuClasses).toContain("opacity-0");
		expect(menuClasses).toContain("group-hover/head:opacity-100");
		expect(menuClasses).toContain("group-focus-within/head:opacity-100");
	});

	it("asks before removing a session transcript, and only deletes once confirmed", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);

		const row = rowFor("Session /work/alpha/one");
		await openRowMenu(row);
		await fire(menuItem("Delete"), "onClick");

		// Queued, not executed: the trash click must never reach the hard delete.
		expect(omp.sessions.delete).not.toHaveBeenCalled();
		const dialog = document.body.querySelector('[role="dialog"]');
		expect(dialog?.textContent).toContain("/work/alpha/one");
		expect(dialog?.textContent).toContain("permanently deletes");

		const buttons = [...(dialog?.querySelectorAll("button") ?? [])];
		await fire(buttons.find(b => (b.textContent ?? "").trim() === "Cancel") as unknown as Element, "onClick");
		expect(omp.sessions.delete).not.toHaveBeenCalled();
		expect(document.body.querySelector('[role="dialog"]')).toBeNull();

		await openRowMenu(row);
		await fire(menuItem("Delete"), "onClick");
		const confirm = [...document.body.querySelectorAll('[role="dialog"] button')].find(
			b => (b.textContent ?? "").trim() === "Delete",
		) as unknown as Element;
		await fire(confirm, "onClick");
		expect(omp.sessions.delete).toHaveBeenCalledWith("/work/alpha/one.jsonl");
	});

	it("a delete refused because a turn runs offers Stop and delete, which stops it and deletes once it ended, without asking again", async () => {
		const omp = installMockOmp(LIST);
		// Another window's tab runs the session: main refuses the delete until its turn has ended.
		let running = true;
		omp.sessions.delete.mockImplementation(async () => {
			if (running) throw new Error(codedError("session_running", "Session is currently running").message);
		});
		const { promise: turnEnds, resolve: endTurn } = Promise.withResolvers<void>();
		omp.sessions.stop.mockImplementation(async () => {
			await turnEnds;
			running = false;
		});
		seedStores();
		await mount(<Sidebar />);

		await openRowMenu(rowFor("Session /work/alpha/one"));
		await fire(menuItem("Delete"), "onClick");
		await fire(
			[...document.body.querySelectorAll('[role="dialog"] button')].find(
				b => (b.textContent ?? "").trim() === "Delete",
			) as unknown as Element,
			"onClick",
		);
		const refusal = useToastStore.getState().toasts.at(-1);
		expect(refusal?.action?.label).toBe("Stop and delete");
		expect(omp.sessions.delete).toHaveBeenCalledTimes(1);

		await act(async () => refusal?.action?.run());
		expect(omp.sessions.stop).toHaveBeenCalledWith("/work/alpha/one.jsonl", undefined);
		// Not before the run has ended.
		expect(omp.sessions.delete).toHaveBeenCalledTimes(1);
		await act(async () => {
			endTurn();
			await flush();
		});
		expect(omp.sessions.delete).toHaveBeenCalledTimes(2);
		expect(omp.sessions.delete).toHaveBeenLastCalledWith("/work/alpha/one.jsonl");
		expect(document.body.querySelector('[role="dialog"]')).toBeNull();
	});

	it("deleting the session the window's only tab shows closes that tab for the empty start tab, which has no row", async () => {
		const omp = installMockOmp(LIST);
		const deleted = new Set<string>();
		omp.sessions.delete.mockImplementation(async (path: string) => {
			deleted.add(path);
		});
		omp.sessions.list.mockImplementation(async () => LIST.filter(entry => !deleted.has(entry.path)));
		useSessionStore.setState({ sessionFile: "/work/alpha/one.jsonl", cwd: "/work/alpha", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/one.jsonl",
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		await mount(<Sidebar />);

		await openRowMenu(rowFor("Session /work/alpha/one"));
		await fire(menuItem("Delete"), "onClick");
		await fire(
			[...document.body.querySelectorAll('[role="dialog"] button')].find(
				b => (b.textContent ?? "").trim() === "Delete",
			) as unknown as Element,
			"onClick",
		);
		// The tab closes first (its omp gives the file up), then the file goes; no session replaces it.
		expect(omp.tabs.spawn).toHaveBeenCalledWith(
			expect.objectContaining({ defaultWorkspace: true, placeholder: true }),
		);
		expect(omp.tabs.close).toHaveBeenCalledWith("t0", undefined, { rejectIfBusy: true });
		expect(omp.sessions.delete).toHaveBeenCalledWith("/work/alpha/one.jsonl");
		expect(omp.tabs.close.mock.invocationCallOrder[0]).toBeLessThan(
			omp.sessions.delete.mock.invocationCallOrder[0] ?? 0,
		);
		expect(useTabsStore.getState().tabs).toEqual([expect.objectContaining({ id: "t-new", placeholder: true })]);
		await flush();
		const rows = [...container.querySelectorAll(".omp-sidebar-session-row")].map(row => row.textContent ?? "");
		expect(rows.some(text => text.includes("New session"))).toBe(false);
		expect(rows.some(text => text.includes("/work/alpha/one"))).toBe(false);
	});

	it("Delete with the box ticked closes the project's tabs and deletes its sessions, and the project leaves the list", async () => {
		const omp = installMockOmp(LIST);
		// Main lists every folder sessions ran in (src/main/sidebar-projects.ts).
		omp.sidebarProjects.lists.local = {
			projects: [
				{ path: "/work/alpha", addedAt: 1 },
				{ path: "/work/beta", addedAt: 1 },
			],
			removed: [],
			worktrees: {},
		};
		const deleted = new Set<string>();
		omp.sessions.delete.mockImplementation(async (path: string) => {
			deleted.add(path);
		});
		omp.sessions.list.mockImplementation(async () => LIST.filter(entry => !deleted.has(entry.path)));
		seedStores();
		await mount(<Sidebar />);

		const header = container.querySelector('[data-workspace-group="/work/alpha"]') as unknown as Element;
		await fire(header, "onContextMenu");
		const items = [...document.body.querySelectorAll('[role="menu"] button')];
		await fire(items.find(b => (b.textContent ?? "").includes("Delete")) as unknown as Element, "onClick");

		expect(omp.sessions.delete).not.toHaveBeenCalled();
		expect(omp.sidebarProjects.command).not.toHaveBeenCalledWith(
			expect.objectContaining({ action: "remove" }),
			undefined,
		);
		const dialog = document.body.querySelector('[role="dialog"]');
		expect(dialog?.textContent).toContain("alpha");
		// The opt-in is off every time the dialog opens, and the warning appears only once it is ticked.
		expect(dialog?.querySelector('input[type="checkbox"]')).not.toBeNull();
		expect(dialog?.textContent).toContain("Also delete its 2 saved sessions");
		expect(dialog?.textContent).not.toContain("permanently deletes the session files");

		await confirmProjectDelete(true);
		// Both alpha sessions, and nothing from the other workspace.
		expect(omp.sessions.delete.mock.calls.map(call => call[0]).sort()).toEqual([
			"/work/alpha/one.jsonl",
			"/work/alpha/two.jsonl",
		]);
		// t0 was the window's only tab and sat in alpha: the empty start tab opens before t0 closes (no
		// new session in another project), so no live row keeps alpha in the list.
		expect(omp.tabs.spawn).toHaveBeenCalledWith(
			expect.objectContaining({ defaultWorkspace: true, placeholder: true }),
		);
		expect(omp.tabs.close).toHaveBeenCalledWith("t0", undefined, { rejectIfBusy: true });
		expect(useTabsStore.getState().tabs.map(tab => tab.id)).toEqual(["t-new"]);
		// Sessions first, then the project: one Delete, the project is gone from the list as well.
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith({ action: "remove", path: "/work/alpha" }, undefined);
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).toBeNull();
		expect(container.querySelectorAll('[data-session-path^="/work/alpha/"]')).toHaveLength(0);
		expect(container.querySelector('[data-workspace-group="/work/beta"]')).not.toBeNull();
	});

	it("lists nothing of the projects deleted from this list (the owner removed their folded list, 27 Nov 2026)", async () => {
		const omp = installMockOmp(LIST);
		omp.sidebarProjects.lists.local = {
			projects: [{ path: "/work/alpha", addedAt: 1 }],
			removed: ["/work/old", "/work/beta"],
			worktrees: {},
		};
		seedStores();
		await mount(<Sidebar />);
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).not.toBeNull();
		expect(container.querySelector('[data-workspace-group="/work/beta"]')).toBeNull();
		expect(container.querySelector('[data-workspace-group="/work/old"]')).toBeNull();
		expect(container.querySelector('[data-tour="sessions"]')?.textContent ?? "").not.toContain("Deleted projects");
	});

	it("lists a project with no session, and Delete takes it out without deleting anything unless asked to", async () => {
		const omp = installMockOmp(LIST);
		omp.sidebarProjects.lists.local = {
			projects: [
				{ path: "/work/alpha", addedAt: 1 },
				{ path: "/work/beta", addedAt: 1 },
				{ path: "/work/empty", addedAt: Date.parse("2026-01-05T00:00:00Z") },
			],
			removed: [],
			worktrees: {},
		};
		seedStores();
		// The focused tab shows a listed session: no live row of a new session makes its project the newest.
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/work/alpha",
					sessionPath: "/work/alpha/one.jsonl",
					status: "ready",
					kind: "agent",
					unreadDone: false,
				},
			],
		});
		await mount(<Sidebar />);

		const header = () => container.querySelector('[data-workspace-group="/work/empty"]');
		expect(header()?.textContent).toContain("empty");
		// Newest by when it entered the list: above beta and alpha, whose sessions are older.
		const order = [...container.querySelectorAll("[data-workspace-group]")].map(group =>
			group.getAttribute("data-workspace-group"),
		);
		expect(order.slice(0, 3)).toEqual(["/work/empty", "/work/beta", "/work/alpha"]);

		// Delete without the box takes a project off the sidebar, with the sessions it listed; nothing is deleted.
		for (const cwd of ["/work/empty", "/work/beta"]) {
			await fire(container.querySelector(`[data-workspace-group="${cwd}"]`), "onContextMenu");
			await fire(menuItem(translate("common.delete")), "onClick");
			expect(omp.sidebarProjects.command).not.toHaveBeenCalledWith({ action: "remove", path: cwd }, undefined);
			await confirmProjectDelete();
			expect(omp.sidebarProjects.command).toHaveBeenCalledWith({ action: "remove", path: cwd }, undefined);
			expect(container.querySelector(`[data-workspace-group="${cwd}"]`)).toBeNull();
		}
		expect(container.querySelector('[data-session-path="/work/beta/three.jsonl"]')).toBeNull();
		expect(omp.sessions.delete).not.toHaveBeenCalled();
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).not.toBeNull();
	});

	it("dims a project whose folder is gone and keeps offering Delete", async () => {
		const omp = installMockOmp([]);
		omp.sidebarProjects.lists.local = {
			projects: [{ path: "/work/gone", addedAt: 1, missing: true }],
			removed: [],
			worktrees: {},
		};
		seedStores();
		await mount(<Sidebar />);

		const header = container.querySelector('[data-workspace-group="/work/gone"]');
		expect(header?.getAttribute("data-project-missing")).toBe("");
		expect(header?.textContent).toContain(translate("sidebar.project.missing"));
		expect(header?.querySelector("[data-sidebar-group-new]")?.getAttribute("disabled")).not.toBeNull();
		await fire(header, "onContextMenu");
		expect(menuItemLabels()).toContain(translate("common.delete"));
	});

	// #182: a landed worker's removed worktree, dropped from main's `worktrees` and not yet read by git, stood as a
	// top-level project folder named after it (`agent-32822818`).
	it("makes no project of a removed Momo worktree nothing names a project for", async () => {
		const WT = "/Users/me/momo/workspaces/alpha/agent-32822818";
		const omp = installMockOmp([...LIST, session("/wt/merged.jsonl", WT, { title: "Merged worker" })]);
		// git has not answered for the folder; main's list names neither its project nor that it is gone.
		(omp as unknown as Record<string, unknown>).projectOrigins = { get: vi.fn(() => new Promise(() => {})) };
		omp.sidebarProjects.lists.local = {
			projects: [{ path: "/work/alpha", addedAt: 1 }],
			removed: [],
			worktrees: {},
		};
		seedStores();
		await mount(<Sidebar />);
		expect(container.querySelector(`[data-session-group="${WT}"]`)).toBeNull();
		expect(container.querySelector(`[data-workspace-group="${WT}"]`)).toBeNull();
		expect(container.textContent).not.toContain("agent-32822818");
		expect(container.textContent).not.toContain("Merged worker");
		expect(container.querySelector('[data-session-group="/work/alpha"]')).not.toBeNull();
	});

	it("marks a session whose folder is gone, keeps it listed and opens the missing-folder sheet instead of resuming", async () => {
		const omp = installMockOmp(LIST);
		omp.sidebarProjects.lists.local = {
			projects: [
				{ path: "/work/alpha", addedAt: 1 },
				{ path: "/work/beta", addedAt: 1 },
			],
			removed: [],
			worktrees: {},
			gone: ["/work/alpha"],
		};
		useToastStore.setState({ toasts: [] });
		seedStores();
		// A running turn keeps the tab, so a pick opens the session as a tab of its own (`openTab`).
		useSessionStore.setState({ isStreaming: true });
		await mount(<Sidebar />);

		const rows = [
			...container.querySelectorAll(
				'[data-session-group="/work/alpha"] .omp-sidebar-session-row[data-session-path^="/work/alpha/"]',
			),
		];
		expect(rows).toHaveLength(2);
		for (const row of rows) {
			expect(row.getAttribute("data-folder-missing")).toBe("true");
			expect(row.querySelector("[data-folder-missing-mark]")?.textContent).toBe(translate("sessionFolder.gone"));
			expect(row.querySelector("button")?.getAttribute("title")).toContain("/work/alpha");
		}

		omp.tabs.spawn.mockResolvedValueOnce({ tabId: null, refusal: "folder-missing", folder: "/work/alpha" } as never);
		await fire(rowButton("Session /work/alpha/one"), "onClick");
		await act(() => vi.dynamicImportSettled()); // openTab loads tab-open-refusal on demand.
		expect(useUiStore.getState().missingFolder).toEqual({
			sessionPath: "/work/alpha/one.jsonl",
			folder: "/work/alpha",
		});
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("adds the folder of a session started in it to the project list", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		omp.tabs.spawn.mockResolvedValueOnce({ tabId: "t-new", cwd: "/work/fresh" });
		await act(async () => {
			await useTabsStore.getState().openTab({ cwd: "/work/fresh" });
		});
		await flush();
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith({ action: "add", path: "/work/fresh" }, undefined);
		expect(container.querySelector('[data-workspace-group="/work/fresh"]')).not.toBeNull();
	});

	it("marks a fork the way stock's resume list does, naming the session it came from", async () => {
		const shared = { title: null, firstMessage: "Refactor the parser" };
		installMockOmp([
			session("/work/alpha/parent.jsonl", "/work/alpha", { ...shared, id: "parent-id" }),
			session("/work/alpha/fork.jsonl", "/work/alpha", {
				...shared,
				id: "fork-id",
				modified: "2026-01-02T00:00:00Z",
				parentSessionPath: "/work/alpha/parent.jsonl",
			}),
			// A moved fork's header names its parent by id; an unknown parent still reads as a fork.
			session("/work/alpha/moved.jsonl", "/work/alpha", {
				title: "Moved",
				id: "moved",
				parentSessionPath: "parent-id",
			}),
			session("/work/alpha/orphan.jsonl", "/work/alpha", {
				title: "Orphan",
				id: "orphan",
				parentSessionPath: "gone",
			}),
		]);
		seedStores();
		await mount(<Sidebar />);

		const rows = [...document.querySelectorAll(".omp-sidebar-session-row")].filter(row =>
			(row.querySelector("button")?.getAttribute("title") ?? "").startsWith("Refactor the parser"),
		);
		expect(rows).toHaveLength(2);
		const [fork, parent] = rows;
		expect(fork.getAttribute("data-session-path")).toBe("/work/alpha/fork.jsonl");
		expect(fork.querySelector("[data-sidebar-fork]")).not.toBeNull();
		expect(parent.querySelector("[data-sidebar-fork]")).toBeNull();
		// Seen at a glance, not only on hover: the row says where it came from, muted after its title.
		expect(fork.querySelector("[data-fork-parent]")?.textContent).toBe(
			translate("session.fork.from", { name: "Refactor the parser" }),
		);
		expect(parent.querySelector("[data-fork-parent]")).toBeNull();
		const tooltip = (created: string, name?: string) =>
			name
				? translate("session.fork.tooltip", { name, time: formatTimeAgo(created) })
				: translate("session.fork.tooltipNoParent", { time: formatTimeAgo(created) });
		// A stored row's tooltip ends with its exact time (the age slot reads "3w"), after the repository it works in:
		// the fork lines come before them.
		const title = (button: Element | null | undefined) =>
			button
				?.getAttribute("title")
				?.replace(/\n[^\n]*\d{2}:\d{2}$/, "")
				.replace(/\nRepository: [^\n]*$/, "");
		expect(title(fork.querySelector("button"))).toBe(
			`Refactor the parser\n${tooltip("2026-01-01T00:00:00Z", "Refactor the parser")}`,
		);
		// Screen readers hear it in words.
		expect(fork.textContent).toContain(translate("sidebar.row.forkedFrom", { name: "Refactor the parser" }));
		expect(title(parent.querySelector("button"))).toBe("Refactor the parser");
		expect(title(rowButton("Moved"))).toBe(`Moved\n${tooltip("2026-01-01T00:00:00Z", "Refactor the parser")}`);
		expect(title(rowButton("Orphan"))).toBe(`Orphan\n${tooltip("2026-01-01T00:00:00Z")}`);
		expect(rowFor("Orphan").querySelector("[data-fork-parent]")).toBeNull();
	});
});
describe("Sidebar width", () => {
	it("resizes from the keyboard within its bounds and keeps the width", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		const handle = container.querySelector('aside > [role="separator"]') as unknown as TestElement;
		expect(handle.getAttribute("aria-label")).toBe("Resize sidebar");
		expect(handle.getAttribute("tabindex")).toBe("0");
		expect(handle.getAttribute("aria-valuenow")).toBe("280");
		const press = async (key: string) => {
			const record = handle as unknown as Record<string, Record<string, (event: unknown) => void>>;
			const propsKey = Object.getOwnPropertyNames(record).find(name => name.startsWith("__reactProps$")) ?? "";
			await act(async () => record[propsKey]?.onKeyDown?.({ key, preventDefault: () => {} }));
		};
		await press("ArrowRight");
		expect(handle.getAttribute("aria-valuenow")).toBe("304");
		expect(omp.prefs.set).toHaveBeenLastCalledWith("sidebarWidth", 304);
		await press("End");
		expect(handle.getAttribute("aria-valuenow")).toBe("500");
		await press("ArrowRight");
		expect(handle.getAttribute("aria-valuenow")).toBe("500");
		await press("Home");
		expect(handle.getAttribute("aria-valuenow")).toBe("220");
		await press("ArrowLeft");
		expect(handle.getAttribute("aria-valuenow")).toBe("220");
		expect(omp.prefs.set).toHaveBeenLastCalledWith("sidebarWidth", 220);
	});
});

describe("Sidebar session-list failures", () => {
	it("names the failed read instead of claiming there are no sessions", async () => {
		const omp = installMockOmp([]);
		omp.sessions.list.mockRejectedValue(new Error("session index unreadable"));
		seedStores();
		await mount(<Sidebar />);

		// A read that never answered is not a read that found nothing: the dashed
		// "No code sessions yet" card is a false all-clear about the user's history.
		const text = document.body.textContent ?? "";
		expect(text).toContain(translate("sidebar.loadFailed"));
		expect(text).toContain("session index unreadable");
		expect(text).not.toContain("No code sessions yet");

		const callsBeforeRetry = omp.sessions.list.mock.calls.length;
		const retry = [...document.body.querySelectorAll("button")].find(b => (b.textContent ?? "") === "Retry");
		if (!retry) throw new Error("retry button not found");
		await fire(retry as unknown as Element, "onClick");
		await flush();
		expect(omp.sessions.list.mock.calls.length).toBeGreaterThan(callsBeforeRetry);
	});
});

describe("Sidebar subagents", () => {
	const TWO = "/work/alpha/two.jsonl";

	/**
	 * What main says of session two in tab t1: its turn (`turn`) and the one subagent it lists while it works. A
	 * finished subagent is never in a summary, so `aborted` lists none.
	 */
	function setSubagentStatus(
		status: "running" | "aborted",
		turn: "running" | "ready" = "running",
		extra: Partial<SessionSummary> = {},
	): void {
		act(() => {
			setSummaries([
				summary(TWO, {
					tabId: "t1",
					status: turn,
					agents:
						status === "running"
							? [
									{
										id: "sa",
										index: 1,
										agent: "scout",
										title: "map the repo",
										status: "running",
										startedAt: Date.now(),
									},
								]
							: [],
					...extra,
				}),
			]);
		});
	}

	/** Session two open in tab t1 with one live subagent; `current` makes t1 the active tab. */
	function seedSubagentTab(current: boolean): void {
		useSessionStore.setState({ sessionId: current ? TWO : "attached-id", cwd: "/work/alpha", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{ id: "t1", cwd: "/work/alpha", status: "running", kind: "agent", unreadDone: false, sessionId: TWO },
			],
			activeTabId: current ? "t1" : "t0",
			bundles: new Map(),
		});
		setSubagentStatus("running");
	}

	const disclosure = () => container.querySelector(`[data-sidebar-subagents-toggle="${TWO}"]`);
	const subagentGroup = () => container.querySelector(`[data-sidebar-subagents="${TWO}"]`);

	async function key(text: string, value: string): Promise<void> {
		const props = reactProps<{ onKeyDown: (event: unknown) => void }>(rowButton(text));
		await act(async () => props.onKeyDown({ key: value, shiftKey: false, preventDefault: () => {} }));
		await flush();
	}

	it("stays folded while a subagent runs, with a summary chip on the session row that toggles the child rows", async () => {
		installMockOmp(LIST);
		seedSubagentTab(false);
		await mount(<Sidebar />);

		// The running subagent does not open the family; the chip counts both and says one runs.
		const toggle = disclosure();
		expect(rowFor("Session /work/alpha/two").contains(toggle as unknown as Node)).toBe(true);
		// One count: the running pill with the kind glyph, not "1" twice.
		expect(toggle?.querySelector("[data-family-agents]")).toBeNull();
		expect(toggle?.querySelector("[data-family-running]")?.textContent).toBe("1");
		expect(toggle?.querySelector("[data-family-running] svg")).not.toBeNull();
		expect(toggle?.getAttribute("aria-expanded")).toBe("false");
		expect(subagentGroup()).toBeNull();
		expect(container.querySelectorAll("[data-sidebar-subagents-toggle]").length).toBe(1);

		// The chip opens the rows without navigating away from the current session.
		await fire(toggle, "onClick");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(disclosure()?.getAttribute("aria-expanded")).toBe("true");
		expect(container.querySelectorAll("[data-sidebar-subagents-toggle]").length).toBe(1);
		const next = rowFor("Session /work/alpha/two").nextElementSibling;
		expect(next?.getAttribute("data-sidebar-subagents")).toBe(TWO);
		expect(next?.textContent).toContain("map the repo");
		expect(next?.textContent).not.toContain("already finished");
		expect(container.querySelector(`[data-family-done="${TWO}"]`)).toBeNull();
		// A tree connector hangs the rows off the session.
		expect(next?.querySelector("[data-sidebar-subagents-connector]")).not.toBeNull();
		// The child row joins the sidebar's roving (arrow-key) list right after its session.
		const roving = [...container.querySelectorAll("[data-roving-item]")].map(item =>
			item.getAttribute("data-roving-item"),
		);
		const sessionIndex = roving.indexOf(`session:${TWO}`);
		expect(sessionIndex).toBeGreaterThanOrEqual(0);
		expect(roving[sessionIndex + 1]).toBe("subagent:t1:sa");

		// The chip folds the rows without navigating away from the current session.
		await fire(toggle, "onClick");
		expect(useTabsStore.getState().activeTabId).toBe("t0");
		expect(disclosure()?.getAttribute("aria-expanded")).toBe("false");
		expect(subagentGroup()).toBeNull();
	});

	it("clicking the current session row unfolds and folds its family rows", async () => {
		installMockOmp(LIST);
		seedSubagentTab(true);
		await mount(<Sidebar />);
		expect(subagentGroup()).toBeNull();

		await fire(rowButton("Session /work/alpha/two"), "onClick");
		expect(subagentGroup()).not.toBeNull();
		await fire(rowButton("Session /work/alpha/two"), "onClick");
		expect(subagentGroup()).toBeNull();
	});

	it("ArrowLeft collapses and ArrowRight expands a session row with a family", async () => {
		installMockOmp(LIST);
		seedSubagentTab(false);
		await mount(<Sidebar />);

		await key("Session /work/alpha/two", "ArrowLeft");
		expect(subagentGroup()).toBeNull();
		expect(useSidebarSubagentsStore.getState().expanded.has(TWO)).toBe(false);
		await key("Session /work/alpha/two", "ArrowRight");
		expect(subagentGroup()).not.toBeNull();
		expect(disclosure()?.getAttribute("aria-expanded")).toBe("true");
	});

	it("drops the family when its last subagent is done, and the next fan-out starts folded", async () => {
		installMockOmp(LIST);
		seedSubagentTab(false);
		await mount(<Sidebar />);
		expect(useSidebarSubagentsStore.getState().expanded.has(TWO)).toBe(false);

		// Everything finished: nothing to list, so no chip and no group, and no "n done" row.
		setSubagentStatus("aborted");
		await flush();
		expect(subagentGroup()).toBeNull();
		expect(disclosure()).toBeNull();
		expect(container.querySelector(`[data-family-done="${TWO}"]`)).toBeNull();
		expect(useSidebarSubagentsStore.getState().expanded.has(TWO)).toBe(false);

		setSubagentStatus("running");
		await flush();
		expect(disclosure()?.getAttribute("aria-expanded")).toBe("false");
		expect(subagentGroup()).toBeNull();

		await fire(disclosure(), "onClick");
		expect(subagentGroup()).not.toBeNull();
		// The last live one finishes: the open family goes with it and its remembered state is dropped.
		setSubagentStatus("aborted");
		await flush();
		expect(subagentGroup()).toBeNull();
		expect(disclosure()).toBeNull();
		expect(useSidebarSubagentsStore.getState().expanded.has(TWO)).toBe(false);
	});

	it("keeps a fainter sweep on the title while its turn is idle and a subagent still works, and none once it is done", async () => {
		installMockOmp(LIST);
		seedSubagentTab(false);
		const edge = () => rowFor("Session /work/alpha/two").querySelector(".omp-live-text");
		await mount(<Sidebar />);
		expect(edge()?.getAttribute("data-working")).toBe("turn");
		expect(slotOf(rowFor("Session /work/alpha/two"))).toBe("turn");

		// The turn ends; the subagent it started runs on: the same sweep, the background form.
		setSubagentStatus("running", "ready");
		await flush();
		expect(rowFor("Session /work/alpha/two").getAttribute("data-signal")).toBeNull();
		expect(edge()?.getAttribute("data-working")).toBe("background");
		expect(slotOf(rowFor("Session /work/alpha/two"))).toBe("background");

		setSubagentStatus("aborted", "ready");
		await flush();
		// The work ended: the title is plain text again.
		expect(edge()?.hasAttribute("data-working")).toBe(false);
		expect(edge()?.textContent).toContain("Session /work/alpha/two");
		expect(slotOf(rowFor("Session /work/alpha/two"))).toBe("age");
	});

	it("draws a running tab whose turn ended but whose background work keeps it unsettled in the background form", async () => {
		installMockOmp(LIST);
		seedSubagentTab(false);
		// No roster entry runs: main's `settling` (stock's background work, shells included) is the only fact.
		setSubagentStatus("aborted");
		const edge = () => rowFor("Session /work/alpha/two").querySelector(".omp-live-text");
		await mount(<Sidebar />);
		expect(edge()?.getAttribute("data-working")).toBe("turn");

		setSubagentStatus("aborted", "running", { settling: true });
		await flush();
		expect(edge()?.getAttribute("data-working")).toBe("background");
		expect(slotOf(rowFor("Session /work/alpha/two"))).toBe("background");
	});
});

describe("Sidebar families: the sessions an agent opened", () => {
	const BOSS = "/work/alpha/two.jsonl";
	const WT_A = "/home/me/.omp/wt/h1/gui-agent-aaaaaa-1111111";
	const WT_B = "/home/me/.omp/wt/h1/gui-agent-bbbbbb-2222222";
	const origin = (slug: string) => ({
		project: "alpha",
		root: "/work/alpha",
		worktree: { kind: "agent", branch: `omp/agent/${slug}`, slug },
	});

	/** Main's summary of the worktree session in tab `ta`. */
	const summaryA = (fields: Partial<SessionSummary> = {}) =>
		summary("/wt/a.jsonl", { cwd: WT_A, tabId: "ta", status: "running", ...fields });

	afterEach(async () => {
		await act(async () => {
			deleteSessionRuntime("t1");
		});
	});

	/**
	 * The screenshot's shape: a boss session in tab t1 and four sessions it opened: two worktree sessions the index
	 * lists (one named only by the message it was opened with, one by an unwrapped goal), a live worktree tab and a
	 * plain session in the boss's own folder.
	 */
	function mountFamily({
		tabsExtra = [],
		sessionsExtra = [],
		open = true,
		hosted = {},
	}: {
		tabsExtra?: Array<Record<string, unknown>>;
		sessionsExtra?: ReturnType<typeof session>[];
		open?: boolean;
		/** What each paired host's main says of its sessions at work. */
		hosted?: Record<string, SessionSummary[]>;
	} = {}) {
		const omp = installMockOmp([
			...sessionsExtra,
			session("/wt/a.jsonl", WT_A, {
				title: null,
				firstMessage: wrapAgentMessage("Title: Momo 사이드바 정리\nDetails follow.", "휴대폰 테스트"),
				created: "2026-02-01T00:00:00Z",
				modified: "2026-02-01T00:00:00Z",
			}),
			session("/wt/b.jsonl", WT_B, {
				title: null,
				firstMessage: "Title: 검토 대상 확인\nGoal text.",
				created: "2026-02-02T00:00:00Z",
				modified: "2026-02-02T00:00:00Z",
			}),
			session("/work/alpha/plain.jsonl", "/work/alpha", {
				title: "Plain helper",
				created: "2026-02-04T00:00:00Z",
				modified: "2026-02-04T00:00:00Z",
			}),
			...LIST,
		]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === WT_A || cwd === WT_B
							? origin(cwd === WT_A ? "agent-aaaaaa" : "agent-bbbbbb")
							: cwd === "/work/alpha"
								? { project: "alpha", root: "/work/alpha", worktree: null }
								: null,
					]),
				),
			),
		};
		useSessionStore.setState({ sessionId: "attached-id", cwd: "/work/alpha", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{ id: "t1", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false, sessionPath: BOSS },
				{
					id: "ta",
					cwd: WT_A,
					status: "running",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/wt/a.jsonl",
					openedBy: "t1",
				},
				{
					id: "tb",
					cwd: WT_B,
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/wt/b.jsonl",
					// After a relaunch the tab ids are new: the opener's session file finds it.
					openedBy: "t-before-the-relaunch",
					openedBySession: BOSS,
				},
				{
					id: "tc",
					cwd: "/home/me/.omp/wt/h1/gui-agent-cccccc-3333333",
					status: "running",
					kind: "agent",
					unreadDone: false,
					task: "Fix the flaky upload test",
					worktree: {
						name: "agent-cccccc",
						branch: "omp/agent/agent-cccccc",
						baseCwd: "/work/alpha",
						path: "/home/me/.omp/wt/h1/gui-agent-cccccc-3333333",
					},
					openedBy: "t1",
				},
				{
					id: "td",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/plain.jsonl",
					openedBy: "t1",
				},
				...tabsExtra,
			] as never,
			activeTabId: "t0",
			bundles: new Map(),
		});
		// Main's word: the worktree session in tab ta works; the live tab tc has no file yet, so main names it by tab.
		setSummaries([
			summaryA(),
			summary(unsavedSessionKey("tc"), {
				cwd: "/home/me/.omp/wt/h1/gui-agent-cccccc-3333333",
				tabId: "tc",
				status: "running",
			}),
		]);
		for (const [device, sessions] of Object.entries(hosted)) setSummaries(sessions, device);
		ensureTabRuntime("t1");
		useSidebarSubagentsStore.setState({ expanded: open ? new Set([BOSS]) : new Set() });
		return omp;
	}

	const familyRows = () => [
		...container.querySelectorAll(`[data-sidebar-family="${BOSS}"] [data-sidebar-opened-session]`),
	];

	it("nests each opened session under its opener, one line each, never as a project row", async () => {
		mountFamily();
		await mount(<Sidebar />);

		// Nobody lists them as rows of their own: not the worktrees, not the project's rows.
		const sessionRows = [...container.querySelectorAll("[data-session-group] .omp-sidebar-session-row")];
		expect(sessionRows.some(row => (row.textContent ?? "").includes("Plain helper"))).toBe(false);
		expect(sessionRows.some(row => (row.textContent ?? "").includes("Momo 사이드바 정리"))).toBe(false);

		const boss = rowFor("Session /work/alpha/two");
		// Two of them work: the one highlighted count (no second, plain one beside it).
		expect(boss.querySelector("[data-family-sessions]")).toBeNull();
		expect(boss.querySelector("[data-family-running]")?.textContent).toBe("2");
		// The family is open (the person opened it), right under the boss's row.
		const group = boss.nextElementSibling;
		expect(group?.getAttribute("data-sidebar-family")).toBe(BOSS);

		// The two at work are rows; the finished ones are not listed, and no "n done" row says they exist.
		const rows = familyRows();
		expect(rows.length).toBe(2);
		expect(container.querySelector(`[data-family-done="${BOSS}"]`)).toBeNull();
		const titleOf = (row: { querySelector: Element["querySelector"] }) =>
			row.querySelector("button")?.firstChild?.textContent;
		// Oldest first: the stored worktree session, then the live tab the index has not listed.
		// The Title: label never shows, whether the message was wrapped or not.
		expect(rows.map(titleOf)).toEqual(["Momo 사이드바 정리", "Fix the flaky upload test"]);
		expect(container.textContent).not.toContain("Title:");
		for (const row of rows) {
			// ONE line: a glyph, one button, a token and an age: the folder and the status are the tooltip.
			expect(row.querySelectorAll("button").length).toBe(1);
			expect(row.className).toContain("omp-family-row");
		}
		expect(rows[0]?.querySelector('[data-family-status="running"]')).not.toBeNull();
		expect(rows[0]?.querySelector("button")?.getAttribute("title")).toContain(translate("sidebar.signal.running"));
		// They join the roving list right after the boss, so arrow keys walk the family.
		const roving = [...container.querySelectorAll("[data-roving-item]")].map(item =>
			item.getAttribute("data-roving-item"),
		);
		const bossAt = roving.indexOf(`session:${BOSS}`);
		expect(roving[bossAt + 1]).toBe("session:/wt/a.jsonl");

		expect(container.textContent).not.toContain("검토 대상 확인");
		expect(container.textContent).not.toContain("Plain helper");
	});

	const WINDOWS_PATH = "C:\\s\\remote.jsonl";
	const WINDOWS_CWD = "C:\\work\\app";

	function windowsChild(status: "running" | "ready" = "running") {
		return {
			id: "tw",
			cwd: WINDOWS_CWD,
			status,
			kind: "agent",
			unreadDone: false,
			sessionPath: WINDOWS_PATH,
			device: "dev-studio",
			task: "Build it on Windows",
			openedBy: "t1",
		};
	}

	function seedWindowsChild(status: "running" | "ready") {
		return mountFamily({
			hosted: { "dev-studio": [summary(WINDOWS_PATH, { cwd: WINDOWS_CWD, status })] },
			tabsExtra: [windowsChild(status)],
		});
	}

	it("nests a session it opened on a paired device under the opener, named by that device, and in the device's own project", async () => {
		seedWindowsChild("running");
		pairHost("online");
		await mount(<Sidebar />);

		const remote = familyRows().find(row => row.textContent?.includes("Build it on Windows"));
		expect(remote).toBeDefined();
		expect(remote?.getAttribute("data-session-path")).toBe("C:\\s\\remote.jsonl");
		expect(remote?.querySelector('[data-family-status="running"]')).not.toBeNull();
		expect(remote?.querySelector("[data-family-device]")?.textContent).toBe("studio");
		// The boss's light counts it among the sessions at work.
		expect(rowFor("Session /work/alpha/two").querySelector("[data-family-running]")?.textContent).toBe("3");
		// A running child's token is the working arc.
		expect(remote?.querySelector('[data-family-status="running"] .omp-working-arc')).not.toBeNull();
		// Its project is the device's folder: the device's list holds it there too, the same tab's session.
		const device = container.querySelector('[data-sidebar-device="dev-studio"]');
		const own = [...(device?.querySelectorAll("[data-device-session]") ?? [])].find(
			row => row.getAttribute("data-device-session") === "C:\\s\\remote.jsonl",
		);
		expect(
			(own as unknown as Element | undefined)?.closest("[data-device-group]")?.getAttribute("data-device-group"),
		).toBe("C:\\work\\app");
	});

	it("a session it opened on a paired device opens that device's menu on a right click and the menu key", async () => {
		const omp = seedWindowsChild("running");
		pairHost("online");
		const writeText = stubClipboard();
		await mount(<Sidebar />);
		const remote = () => familyRows().find(row => row.textContent?.includes("Build it on Windows"));

		expect(await rightClick(remote(), 70, 80)).toBe(true);
		expect(openMenuAt()).toEqual({ left: "70px", top: "80px" });
		const labels = menuItemLabels();
		// The device's session: its path there copies and it opens in a window there; this computer shows no folder of it,
		// and nothing here renames or deletes it.
		expect(labels).toEqual(expect.arrayContaining(["Open in new window", "Copy title", "Copy path"]));
		expect(labels).not.toContain("Show in folder");
		expect(labels).not.toContain("Rename session");
		expect(labels).not.toContain("Delete");
		await fire(menuItem("Copy path"), "onClick");
		expect(writeText).toHaveBeenCalledWith("C:\\s\\remote.jsonl");
		expect(document.body.querySelector('[role="menu"]')).toBeNull();

		expect(await menuKey(remote()?.querySelector("button"))).toBe(true);
		expect(menuItemLabels()).toEqual(labels);
		await fire(menuItem("Open in new window"), "onClick");
		expect(omp.sessions.openInNewWindow).toHaveBeenCalledWith(
			expect.objectContaining({ sessionPath: "C:\\s\\remote.jsonl", device: "dev-studio" }),
		);
	});

	it("a remote child's open menu follows its run: Close session disables once it starts, and its close is refused if busy", async () => {
		const omp = seedWindowsChild("ready");
		pairHost("online");
		await mount(<Sidebar />);
		const remote = () => familyRows().find(row => row.textContent?.includes("Build it on Windows"));
		const close = () => menuItem("Close session");

		await rightClick(remote(), 70, 80);
		expect(close().getAttribute("aria-disabled")).toBeNull();
		// Another view starts a turn on it while the menu stays open.
		act(() => setSummaries([summary(WINDOWS_PATH, { cwd: WINDOWS_CWD, status: "running" })], "dev-studio"));
		await flush();
		expect(remote()?.getAttribute("data-signal")).toBe("running");
		expect(close().getAttribute("aria-disabled")).toBe("true");
		await fire(close(), "onClick");
		expect(omp.tabs.close).not.toHaveBeenCalled();

		// Idle again: the close goes, and main still refuses it if a run started in between.
		act(() => setSummaries([summary(WINDOWS_PATH, { cwd: WINDOWS_CWD })], "dev-studio"));
		await flush();
		expect(close().getAttribute("aria-disabled")).toBeNull();
		await fire(close(), "onClick");
		expect(omp.tabs.close).toHaveBeenCalledWith("tw", undefined, { rejectIfBusy: true });
	});

	it("a remote child before its first write copies its title, with no path to copy and no window to open", async () => {
		mountFamily({
			tabsExtra: [
				{
					id: "tu",
					cwd: "C:\\work\\app",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					device: "dev-studio",
					task: "Draft it on Windows",
					openedBy: "t1",
				},
			],
		});
		pairHost("online");
		const writeText = stubClipboard();
		await mount(<Sidebar />);
		const unsaved = familyRows().find(row => row.textContent?.includes("Draft it on Windows"));
		await rightClick(unsaved, 70, 80);
		const labels = menuItemLabels();
		expect(labels).toContain("Copy title");
		expect(labels).not.toContain("Copy path");
		expect(labels).not.toContain("Open in new window");
		await fire(menuItem("Copy title"), "onClick");
		expect(writeText).toHaveBeenCalledWith("Draft it on Windows");
	});

	it("nests a session a paired device's own session opened there under that session's row in the device's list", async () => {
		const HOST_BOSS = "C:\\s\\host-boss.jsonl";
		mountFamily({
			hosted: { "dev-studio": [summary("C:\\s\\host-child.jsonl", { cwd: "C:\\work\\app", status: "running" })] },
			tabsExtra: [
				{
					id: "th",
					cwd: "C:\\work\\app",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: HOST_BOSS,
					device: "dev-studio",
					task: "Orchestrate on the host",
				},
				{
					id: "tk",
					cwd: "C:\\work\\app",
					status: "running",
					kind: "agent",
					unreadDone: false,
					sessionPath: "C:\\s\\host-child.jsonl",
					device: "dev-studio",
					task: "Child on the host",
					openedBy: "th",
				},
			],
		});
		ensureTabRuntime("th");
		pairHost("online");
		// Opened before (remembered): it stays open across the mount and this computer's own list read.
		const HOST_KEY = `device:dev-studio:${HOST_BOSS}`;
		useSidebarSubagentsStore.setState({ expanded: new Set([BOSS, HOST_KEY]) });
		await mount(<Sidebar />);
		expect(useSidebarSubagentsStore.getState().expanded.has(HOST_KEY)).toBe(true);

		const device = container.querySelector('[data-sidebar-device="dev-studio"]');
		const family = [...(device?.querySelectorAll("[data-sidebar-family]") ?? [])].find(
			element => element.getAttribute("data-sidebar-family") === HOST_KEY,
		);
		const child = family?.querySelector("[data-sidebar-opened-session]");
		expect(child?.textContent).toContain("Child on the host");
		expect(child?.querySelector('[data-family-status="running"]')).not.toBeNull();
		// The host's own child sits under the host's name already: no device label, as in the host's own window.
		expect(child?.querySelector("[data-family-device]")).toBeNull();
		// A row of its opener's family, not a row of the device's list beside it.
		expect(
			[...(device?.querySelectorAll("[data-device-session]") ?? [])].map(row => row.textContent),
		).not.toContainEqual(expect.stringContaining("Child on the host"));
	});

	it("keeps the working arc on the idle boss while only a session it opened on a paired device runs", async () => {
		seedWindowsChild("running");
		const setTab = async (id: string, change: Record<string, unknown>) => {
			await act(async () => {
				useTabsStore.setState(state => ({
					tabs: state.tabs.map(tab => (tab.id === id ? { ...tab, ...change } : tab)),
				}));
			});
			await flush();
		};
		await mount(<Sidebar />);
		await act(async () => setSummaries([]));
		await flush();
		await setTab("tc", { status: "ready" });
		const boss = () => rowFor("Session /work/alpha/two");
		expect(boss().getAttribute("data-signal")).toBeNull();
		expect(slotOf(boss())).toBe("background");

		await act(async () => setSummaries([], "dev-studio"));
		await flush();
		expect(slotOf(boss())).toBe("age");
	});

	it("leaves another device's session at the same path in that device's list", async () => {
		const omp = mountFamily({ tabsExtra: [windowsChild()] });
		// Two Windows PCs keep sessions under the same user path.
		const local = omp.sessions.list.getMockImplementation();
		omp.sessions.list.mockImplementation(async (scope, device) =>
			device === "dev-other"
				? [session("C:\\s\\remote.jsonl", "C:\\work\\app", { title: "Other PC work", device: "dev-other" })]
				: device === undefined && local
					? local(scope, device)
					: [],
		);
		pairHost("online", { deviceId: "dev-other", name: "other", state: "online" });
		await mount(<Sidebar />);

		const other = container.querySelector('[data-sidebar-device="dev-other"]');
		expect(other?.textContent ?? "").toContain("Other PC work");
	});

	it("nests two children at the same path on two devices as two rows, each with its own key", async () => {
		mountFamily({
			tabsExtra: [
				{ ...windowsChild(), task: "Build on studio" },
				{ ...windowsChild(), id: "tx", device: "dev-other", task: "Build on other" },
			],
		});
		pairHost("online", { deviceId: "dev-other", name: "other", state: "online" });
		await mount(<Sidebar />);

		const remote = familyRows().filter(row => row.getAttribute("data-session-path") === "C:\\s\\remote.jsonl");
		expect(remote.map(row => row.querySelector("[data-family-device]")?.textContent).toSorted()).toEqual([
			"other",
			"studio",
		]);
		const roving = remote.map(row => row.querySelector("button")?.getAttribute("data-roving-item"));
		expect(new Set(roving).size).toBe(2);
	});

	it("opens an opened session in its own tab on click", async () => {
		mountFamily();
		const original = useTabsStore.getState().switchTab;
		const switchTab = vi.fn(async () => {});
		useTabsStore.setState({ switchTab });
		try {
			await mount(<Sidebar />);
			const [first] = familyRows();
			await fire(first?.querySelector("button") ?? null, "onClick");
			expect(switchTab).toHaveBeenCalledWith("ta");
		} finally {
			await act(async () => useTabsStore.setState({ switchTab: original }));
		}
	});

	it("keeps a session whose opener is not in the list in its own group", async () => {
		mountFamily({
			tabsExtra: [
				{
					id: "te",
					cwd: "/work/beta",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/beta/three.jsonl",
					openedBy: "t-closed",
					openedBySession: "/work/alpha/closed-boss.jsonl",
				},
			],
		});
		await mount(<Sidebar />);
		expect(familyRows().length).toBe(2);
		const betaRows = [...container.querySelectorAll('[data-session-group="/work/beta"] .omp-sidebar-session-row')];
		expect(betaRows.length).toBe(1);
		expect(betaRows[0]?.textContent).toContain("Session /work/beta/three");
	});

	it("starts folded, whatever runs, and drops the family when everything it opened is done", async () => {
		mountFamily({ open: false });
		await mount(<Sidebar />);
		const boss = rowFor("Session /work/alpha/two");
		expect(boss.querySelector("[data-family-running]")?.textContent).toBe("2");
		expect(container.querySelector(`[data-sidebar-family="${BOSS}"]`)).toBeNull();
		expect(useSidebarSubagentsStore.getState().expanded.has(BOSS)).toBe(false);

		await fire(boss.querySelector("[data-sidebar-subagents-toggle]"), "onClick");
		expect(familyRows().length).toBe(2);
		act(() => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab =>
					tab.status === "running"
						? { ...tab, status: "ready", lastRun: { stopReason: "stop", text: "ok" } }
						: tab,
				),
			}));
			setSummaries([summaryA({ status: "ready" })]);
		});
		await flush();
		// Everything it opened is finished: nothing is listed, no fold and no chip say so.
		expect(familyRows().length).toBe(0);
		expect(boss.querySelector("[data-sidebar-subagents-toggle]")).toBeNull();
		expect(doneFold(BOSS)).toBeNull();
		expect(container.querySelector(`[data-sidebar-family="${BOSS}"]`)).toBeNull();
		expect(useSidebarSubagentsStore.getState().expanded.has(BOSS)).toBe(false);
	});

	it("keeps a finished session that failed as a row with the failed mark, never in the done row", async () => {
		mountFamily();
		await mount(<Sidebar />);
		act(() => {
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab =>
					tab.id === "ta" ? { ...tab, status: "ready", lastRun: { stopReason: "error", text: "boom" } } : tab,
				),
			}));
			setSummaries([summaryA({ status: "ready" })]);
		});
		await flush();
		const failed = familyRows().find(row => row.getAttribute("data-session-path") === "/wt/a.jsonl");
		expect(failed?.querySelector('[data-family-status="failed"]')).not.toBeNull();
		expect(failed?.getAttribute("data-child-status")).toBe("failed");
		expect(failed?.getAttribute("data-signal")).toBe("error");
		expect(failed?.querySelector("button")?.getAttribute("title")).toContain(translate("sidebar.row.failed"));
	});

	it("lists a finished worktree session with unmerged commits as ready to merge, not failed, until it is merged", async () => {
		mountFamily();
		await mount(<Sidebar />);
		act(() => {
			useAgentReviewStore.setState({
				byTab: {
					t1: [
						{
							tabId: "ta",
							sessionPath: "/wt/a.jsonl",
							title: "x",
							state: "needs-review",
							branch: "omp/agent/agent-aaaaaa",
							baseBranch: "main",
							commitsAhead: 2,
							files: 1,
							added: 3,
							removed: 0,
							uncommitted: 0,
							answer: "",
						},
					],
				},
			});
			useTabsStore.setState(state => ({
				tabs: state.tabs.map(tab =>
					tab.id === "ta" ? { ...tab, status: "ready", lastRun: { stopReason: "stop", text: "ok" } } : tab,
				),
			}));
			setSummaries([summaryA({ status: "ready" })]);
		});
		await flush();
		const row = familyRows().find(entry => entry.getAttribute("data-session-path") === "/wt/a.jsonl");
		expect(row?.getAttribute("data-child-status")).toBe("unmerged");
		expect(row?.querySelector('[data-family-status="unmerged"]')).not.toBeNull();
		expect(row?.querySelector('[data-family-status="failed"]')).toBeNull();
		expect(row?.getAttribute("data-signal")).toBeNull();
		expect(row?.querySelector("button")?.getAttribute("title")).toContain(translate("sidebar.family.readyToMerge"));
		expect(row?.querySelector("button")?.getAttribute("title")).not.toContain(translate("sidebar.row.failed"));
		// Merged (the review item is gone): it folds like any finished session.
		act(() => useAgentReviewStore.setState({ byTab: { t1: [] } }));
		await flush();
		expect(familyRows().some(entry => entry.getAttribute("data-session-path") === "/wt/a.jsonl")).toBe(false);
	});

	it("lists no session main closed after its work landed, and no finished helper either", async () => {
		mountFamily();
		await mount(<Sidebar />);
		act(() => {
			useTabsStore.setState(state => ({ tabs: state.tabs.filter(tab => tab.id !== "tb") }));
			useClosedChildrenStore.setState({
				rows: [
					{ path: "/wt/b.jsonl", openedBySession: BOSS, title: "Landed task", cwd: "/work/alpha", closedAt: 1 },
				],
			});
		});
		await flush();
		// Only the two at work are listed; the closed session and the finished plain helper are not, and no fold says so.
		expect(doneFold(BOSS)).toBeNull();
		expect(familyRows().length).toBe(2);
		expect(rowFor("Session /work/alpha/two").querySelector("[data-family-running]")?.textContent).toBe("2");
		expect(container.textContent).not.toContain("검토 대상 확인");
		expect(container.textContent).not.toContain("Landed task");
		expect(container.textContent).not.toContain("Plain helper");
	});

	/** A relaunch: the tabs that came back, and no tab for anything the boss opened. */
	function relaunchedWith(...ids: string[]) {
		useTabsStore.setState(state => ({ tabs: state.tabs.filter(tab => ids.includes(tab.id)) }));
		// Main's summaries restart with the tabs: nothing runs a session whose tab did not come back.
		setSummaries(ids.includes("ta") ? [summaryA()] : []);
	}
	const doneFold = (key: string) => container.querySelector(`[data-family-done="${key}"]`);
	const openedPaths = (scope: string) =>
		[...container.querySelectorAll(`${scope} [data-sidebar-opened-session]`)].map(row =>
			row.getAttribute("data-session-path"),
		);

	it("lists no closed session after a relaunch, in no parallel-work group either", async () => {
		// A family left open stays open across a relaunch (remembered): this one was folded.
		mountFamily({ open: false });
		relaunchedWith("t0", "t1");
		await mount(<Sidebar />);
		// The store reads the pref once on mount: the record is what main wrote.
		act(() => {
			useClosedChildrenStore.setState({
				rows: [
					{ path: "/wt/b.jsonl", openedBySession: BOSS, title: "Landed task", cwd: "/work/alpha", closedAt: 1 },
				],
			});
		});
		await flush();

		expect(doneFold(BOSS)).toBeNull();
		expect(container.querySelector(`[data-sidebar-family="${BOSS}"]`)).toBeNull();
		expect(container.textContent).not.toContain("Landed task");
	});

	it("lists no closed session whose work landed, though its opener has no tab either", async () => {
		mountFamily();
		relaunchedWith("t0");
		await mount(<Sidebar />);
		// The store reads the pref once on mount: the record is what main wrote.
		act(() => {
			useClosedChildrenStore.setState({
				rows: [
					{ path: "/wt/b.jsonl", openedBySession: BOSS, title: "Landed task", cwd: "/work/alpha", closedAt: 1 },
				],
			});
		});
		await flush();

		expect(rowFor("Session /work/alpha/two").querySelector("[data-sidebar-subagents-toggle]")).toBeNull();
		expect(doneFold(BOSS)).toBeNull();
		expect(container.querySelector(`[data-sidebar-family="${BOSS}"]`)).toBeNull();
		expect(container.textContent).not.toContain("Landed task");
	});

	it("lists no session opened before provenance was kept once it finished, though its agent brief names the opener", async () => {
		// A family left open stays open across a relaunch (remembered): this one was folded.
		mountFamily({
			open: false,
			sessionsExtra: [
				session("/work/alpha/legacy.jsonl", "/work/alpha", {
					title: null,
					firstMessage: wrapAgentMessage("Title: Legacy job\nDetails.", "Session /work/alpha/two.jsonl"),
					created: "2026-02-05T00:00:00Z",
					modified: "2026-02-05T00:00:00Z",
				}),
			],
		});
		relaunchedWith("t0", "t1");
		await mount(<Sidebar />);

		const rows = [...container.querySelectorAll("[data-session-group] .omp-sidebar-session-row")];
		expect(rows.some(row => (row.textContent ?? "").includes("Legacy job"))).toBe(false);
		expect(container.textContent).not.toContain("Legacy job");
		expect(doneFold(BOSS)).toBeNull();
		expect(rowFor("Session /work/alpha/two").querySelector("[data-family-sessions]")).toBeNull();
	});

	it("lists no finished closed session that no opener row holds: no done fold, no parallel-work group", async () => {
		mountFamily();
		relaunchedWith("t0", "t1");
		await mount(<Sidebar />);

		// /wt/a names a sender nobody here is titled as; /wt/b has no brief and only its `omp/agent/…` branch.
		expect(doneFold(BOSS)).toBeNull();
		expect(doneFold("group:/work/alpha")).toBeNull();
		expect(container.querySelector("[data-sidebar-loose-children]")).toBeNull();
		const sessionRows = [...container.querySelectorAll("[data-session-group] .omp-sidebar-session-row")];
		expect(sessionRows.some(row => (row.textContent ?? "").includes("Momo 사이드바 정리"))).toBe(false);
		expect(container.textContent).not.toContain("Momo 사이드바 정리");
	});

	it("still lists a closed session no opener row holds when it failed, as a plain row without a fold", async () => {
		mountFamily({
			sessionsExtra: [
				session("/work/alpha/broken.jsonl", "/work/alpha", {
					title: "Broken helper",
					firstMessage: wrapAgentMessage("Title: Broken helper\nDetails.", "Nobody listed"),
					status: "error",
					created: "2026-02-06T00:00:00Z",
					modified: "2026-02-06T00:00:00Z",
				}),
			],
		});
		relaunchedWith("t0", "t1");
		await mount(<Sidebar />);
		expect(doneFold("group:/work/alpha")).toBeNull();
		expect(openedPaths('[data-sidebar-loose-children="group:/work/alpha"]')).toEqual(["/work/alpha/broken.jsonl"]);
	});

	it("lists a finished session a paired device's agent opened here: its opener is on that device", async () => {
		mountFamily({
			sessionsExtra: [
				session("/work/alpha/from-mac.jsonl", "/work/alpha", {
					title: null,
					firstMessage: wrapAgentMessage("Title: Measure memory\nDetails.", "A session on the Mac"),
					promptOriginDevice: "mac-1",
					created: "2026-02-06T00:00:00Z",
					modified: "2026-02-06T00:00:00Z",
				}),
			],
		});
		relaunchedWith("t0", "t1");
		await mount(<Sidebar />);
		const rows = [...container.querySelectorAll("[data-session-group] .omp-sidebar-session-row")];
		expect(rows.map(row => row.getAttribute("data-session-path"))).toContain("/work/alpha/from-mac.jsonl");
	});

	it("reads an opened session as its task while the index lists it without a first message", async () => {
		mountFamily({
			sessionsExtra: [
				session("/wt/c.jsonl", "/work/alpha", {
					title: null,
					firstMessage: "",
					messageCount: 1,
					created: "2026-02-03T00:00:00Z",
					modified: "2026-02-03T00:00:00Z",
				}),
			],
			tabsExtra: [
				{
					id: "tf",
					cwd: "/work/alpha",
					status: "running",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/wt/c.jsonl",
					task: "Rebuild the index",
					openedBy: "t1",
				},
			],
		});
		await mount(<Sidebar />);
		const titles = familyRows().map(row => row.querySelector("button")?.firstChild?.textContent);
		expect(titles).toContain("Rebuild the index");
		expect(container.textContent).not.toContain(translate("sidebar.untitled"));
	});

	it("shows the boss's row, with its family, when only something it opened matches the filter", async () => {
		mountFamily();
		await mount(<Sidebar />);
		const field = container.querySelector('input[aria-label="Filter sessions"]') as unknown as Element;
		const record = field as unknown as Record<string, unknown>;
		const propsKey = Object.getOwnPropertyNames(record).find(key => key.startsWith("__reactProps$"));
		const props = record[propsKey as string] as { onChange: (event: { target: { value: string } }) => void };
		await act(async () => props.onChange({ target: { value: "flaky upload" } }));
		await flush();

		const rows = [...container.querySelectorAll(".omp-sidebar-session-row")].map(row => row.textContent ?? "");
		expect(rows.some(text => text.includes("Session /work/alpha/two"))).toBe(true);
		expect(familyRows().length).toBe(2);
	});

	it("lights the idle boss's row faintly while a session it opened runs; a waiting one keeps its warning look", async () => {
		mountFamily();
		await mount(<Sidebar />);
		const boss = () => rowFor("Session /work/alpha/two");
		const edge = () => boss().querySelector(".omp-live-text");
		const setTab = async (id: string, change: Record<string, unknown>) => {
			await act(async () => {
				useTabsStore.setState(state => ({
					tabs: state.tabs.map(tab => (tab.id === id ? { ...tab, ...change } : tab)),
				}));
			});
			await flush();
		};
		// The boss's own turn is idle; two sessions it opened run.
		expect(boss().getAttribute("data-signal")).toBeNull();
		expect(edge()?.getAttribute("data-working")).toBe("background");
		expect(slotOf(boss())).toBe("background");

		// One now waits for the person: its row keeps the warning look and no light; the other still runs. The boss
		// says so too, though this window looks at another session.
		await setTab("ta", { awaitingInput: "input" });
		await act(async () => setSummaries([summaryA({ ask: "input" })]));
		await flush();
		const waiting = familyRows().find(row => row.getAttribute("data-session-path") === "/wt/a.jsonl");
		expect(waiting?.getAttribute("data-signal")).toBe("waiting");
		expect(waiting?.querySelector('[data-working="turn"], [data-working="background"]')).toBeNull();
		expect(waiting?.querySelector(".omp-working-arc")).toBeNull();
		expect(edge()?.getAttribute("data-working")).toBe("waiting");
		expect(boss().getAttribute("data-signal")).toBe("waiting");
		expect(boss().textContent).toContain(translate("attention.childWaiting"));

		// Nothing runs behind the idle boss any more (one waits, the other finished): no light, the wait stays.
		await setTab("tc", { status: "ready" });
		expect(boss().querySelector('[data-working="turn"], [data-working="background"]')).toBeNull();
		expect(slotOf(boss())).toBe("waiting");
	});

	it("clears the parent warning when a worker's answer arrives, even while its report remains visible", async () => {
		mountFamily();
		await mount(<Sidebar />);
		const boss = () => rowFor("Session /work/alpha/two");
		const item: AgentReviewItem = {
			tabId: "ta",
			title: "Worker",
			state: "running",
			commitsAhead: 0,
			files: 0,
			added: 0,
			removed: 0,
			uncommitted: 0,
			answer: "",
			report: { kind: "blocked", text: "Which branch?", at: 5 },
		};
		const push = async (items: AgentReviewItem[]) => {
			act(() => useAgentReviewStore.getState().apply({ tabId: "t1", items, usage: {} }));
			await flush();
		};
		await push([{ ...item, waiting: true }]);
		expect(boss().textContent).toContain(translate("attention.childWaiting"));
		await push([item]);
		expect(boss().textContent).not.toContain(translate("attention.childWaiting"));
		await push([{ ...item, waiting: true, report: { kind: "question", text: "Ready?", at: 6 } }]);
		expect(boss().getAttribute("data-signal")).toBe("waiting");
		await push([{ ...item, waiting: true, report: { kind: "done", text: "Result: problem", at: 7 } }]);
		expect(boss().getAttribute("data-signal")).not.toBe("waiting");
		// A child visible only through its review still needs an answer in the other window.
		await push([{ ...item, tabId: "other-window", waiting: true }]);
		expect(boss().getAttribute("data-signal")).toBe("waiting");
		await push([]);
		expect(boss().getAttribute("data-signal")).not.toBe("waiting");
	});

	it.each(["done ok", "done problem", "new turn", "closed", "restarted", "exited"])(
		"retires a cached worker blocker on %s without waiting for a full review",
		async transition => {
			mountFamily();
			await mount(<Sidebar />);
			const boss = () => rowFor("Session /work/alpha/two");
			const item: AgentReviewItem = {
				tabId: "ta",
				title: "Worker",
				state: "running",
				runningSince: 1,
				commitsAhead: 0,
				files: 0,
				added: 0,
				removed: 0,
				uncommitted: 0,
				answer: "",
				waiting: true,
				report: { kind: "blocked", text: "Which target?", at: 5 },
			};
			act(() => useAgentReviewStore.getState().apply({ tabId: "t1", items: [item], usage: {} }));
			await flush();
			expect(boss().textContent).toContain(translate("attention.childWaiting"));
			act(() =>
				useTabsStore.setState(state => ({
					tabs: state.tabs.flatMap(tab => {
						if (tab.id !== "ta") return tab;
						if (transition === "closed") return [];
						if (transition === "restarted") return { ...tab, status: "asleep" as const };
						if (transition === "exited") return { ...tab, status: "exited" as const };
						if (transition === "new turn") return { ...tab, runningSince: 10 };
						return {
							...tab,
							status: "ready" as const,
							lastRun: { stopReason: "stop", reply: `Result: ${transition.slice(5)}` },
						};
					}),
				})),
			);
			await flush();
			expect(boss().textContent).not.toContain(translate("attention.childWaiting"));
			expect(useAgentReviewStore.getState().byTab.t1?.some(row => row.waiting)).toBe(false);
		},
	);

	it("marks the attached idle boss's row when a session it opened waits, and still lets it be deleted", async () => {
		mountFamily();
		useTabsStore.setState({ activeTabId: "t1" });
		setFocusedSessionRuntime("t1");
		try {
			await mount(<Sidebar />);
			const boss = () => rowFor("Session /work/alpha/two");
			expect(boss().getAttribute("data-signal")).toBeNull();
			await act(async () => {
				useTabsStore.setState(state => ({
					tabs: state.tabs.map(tab => (tab.id === "ta" ? { ...tab, awaitingInput: "input" as const } : tab)),
				}));
				setSummaries([summaryA({ ask: "input" })]);
			});
			await flush();
			expect(boss().getAttribute("data-signal")).toBe("waiting");
			expect(boss().textContent).toContain(translate("attention.childWaiting"));
			// Its own turn is idle: a waiting child does not make it busy.
			await openRowMenu(boss());
			expect(menuItem("Delete").getAttribute("aria-disabled") === "true").toBe(false);
		} finally {
			setFocusedSessionRuntime(null);
		}
	});

	it("keeps an attached child's family row running while a session it opened waits", async () => {
		mountFamily({
			tabsExtra: [
				{
					id: "tg",
					cwd: WT_A,
					status: "running",
					kind: "agent",
					unreadDone: false,
					openedBy: "ta",
					awaitingInput: "input",
				},
			],
		});
		useTabsStore.setState({ activeTabId: "ta" });
		setFocusedSessionRuntime("ta");
		try {
			await mount(<Sidebar />);
			const child = familyRows().find(row => row.getAttribute("data-session-path") === "/wt/a.jsonl");
			expect(child?.getAttribute("data-signal")).toBe("running");
		} finally {
			setFocusedSessionRuntime(null);
		}
	});

	it("lights the boss's row in a window viewing it while a session its agent opened runs as another window's tab", async () => {
		// A web page viewing the boss holds only the boss's tab: the sessions its agent opened are tabs of the desktop
		// window that opened them, so main's review list is all this window knows of them. The index names the child's
		// opener by a title the boss has since changed, so only the review list ties them.
		const omp = installMockOmp([
			session("/wt/x.jsonl", WT_A, {
				title: null,
				firstMessage: wrapAgentMessage("Title: Fix the upload\nDetails follow.", "An older title"),
				created: "2026-02-01T00:00:00Z",
				modified: "2026-02-01T00:00:00Z",
			}),
			...LIST,
		]);
		useSessionStore.setState({ sessionId: "attached-id", cwd: "/work/alpha", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{
					id: "t1",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: BOSS,
					shared: true,
				},
			] as never,
			activeTabId: "t1",
			bundles: new Map(),
		});
		ensureTabRuntime("t1");
		useSidebarSubagentsStore.setState({ expanded: new Set([BOSS]) });
		const item = {
			tabId: "desk-child",
			sessionPath: "/wt/x.jsonl",
			title: "Fix the upload",
			state: "running" as const,
			commitsAhead: 0,
			files: 0,
			added: 0,
			removed: 0,
			uncommitted: 0,
			answer: "",
		};
		// The page just opened: no push has come yet, so it asks main for the viewed tab's list.
		const ask = vi.fn(async (tabId: string, command: { type: string }) => ({
			type: "response",
			command: command.type,
			success: true,
			data: tabId === "t1" && command.type === "agent_control_review" ? { items: [item], usage: {} } : {},
		}));
		(omp.rpc as unknown as Record<string, unknown>).commandForTab = ask;
		await mount(<Sidebar />);
		const boss = () => rowFor("Session /work/alpha/two");
		const child = () =>
			container.querySelector(`[data-sidebar-family="${BOSS}"] [data-session-path="/wt/x.jsonl"]`) as Element | null;
		expect(boss().getAttribute("data-signal")).toBeNull();
		expect(boss().querySelector(".omp-live-text")?.getAttribute("data-working")).toBe("background");
		expect(child()?.getAttribute("data-child-status")).toBe("running");
		expect(slotOf(boss())).toBe("background");

		// It waits on the person: no light on the idle boss, the child keeps its warning look.
		act(() => useAgentReviewStore.setState({ byTab: { t1: [{ ...item, waiting: true }] } }));
		await flush();
		expect(boss().querySelector(".omp-live-edge:not([data-leaving])")).toBeNull();
		expect(child()?.getAttribute("data-child-status")).toBe("waiting");

		// It finished and its work landed (main drops the item): nothing runs behind the boss.
		act(() => useAgentReviewStore.setState({ byTab: { t1: [] } }));
		await flush();
		expect(boss().querySelector(".omp-live-edge:not([data-leaving])")).toBeNull();
	});

	// A child that finished with work nobody merged is a row of its opener's family by main's review list. Selecting it
	// opens a tab on it: the review item is the session's whatever tab holds it, so the row keeps its status and its
	// place (it read "done" and vanished: the item was looked up by the new tab, which main never listed).
	it("keeps an unmerged child's status and row when it is selected and a tab opens on it", async () => {
		installMockOmp([
			session("/wt/x.jsonl", WT_A, {
				title: null,
				firstMessage: wrapAgentMessage("Title: Fix the upload\nDetails follow.", "An older title"),
				created: "2026-02-01T00:00:00Z",
				modified: "2026-02-01T00:00:00Z",
			}),
			...LIST,
		]);
		const boss = {
			id: "t1",
			cwd: "/work/alpha",
			status: "ready",
			kind: "agent",
			unreadDone: false,
			sessionPath: BOSS,
		};
		useTabsStore.setState({ tabs: [boss] as never, activeTabId: "t1", bundles: new Map() });
		ensureTabRuntime("t1");
		useSidebarSubagentsStore.setState({ expanded: new Set([BOSS]) });
		const item = {
			tabId: "closed-child",
			sessionPath: "/wt/x.jsonl",
			title: "Fix the upload",
			state: "needs-review" as const,
			commitsAhead: 2,
			files: 1,
			added: 3,
			removed: 0,
			uncommitted: 0,
			answer: "",
			branch: "omp/agent/fix-upload",
		};
		await mount(<Sidebar />);
		// Main's push of the opener's review list.
		act(() => useAgentReviewStore.setState({ byTab: { t1: [item] } }));
		await flush();
		const child = () =>
			container.querySelector(`[data-sidebar-family="${BOSS}"] [data-session-path="/wt/x.jsonl"]`) as Element | null;
		expect(child()?.getAttribute("data-child-status")).toBe("unmerged");

		// The click: a tab of its own on the session, focused.
		act(() =>
			useTabsStore.setState({
				tabs: [
					boss,
					{ id: "t2", cwd: WT_A, status: "ready", kind: "agent", unreadDone: false, sessionPath: "/wt/x.jsonl" },
				] as never,
				activeTabId: "t2",
			}),
		);
		await flush();
		expect(child()?.getAttribute("data-child-status")).toBe("unmerged");
		expect(child()?.getAttribute("data-active")).toBe("true");
	});
});

describe("Sidebar across local profiles", () => {
	it("hides an open tab and a live session of another profile's project, by its folder or its worktree's checkout", async () => {
		const omp = installMockOmp(LIST);
		omp.sidebarProjects.lists.local = {
			projects: [
				{ path: "/work/alpha", addedAt: 1 },
				{ path: "/work/beta", addedAt: 2 },
			],
			removed: [],
			worktrees: {},
			foreign: ["/work/beta"],
		};
		seedStores();
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				{
					id: "t-beta",
					cwd: "/work/beta/packages/ui",
					sessionPath: "/work/beta/open.jsonl",
					title: "Beta open tab",
					status: "running",
					kind: "agent",
					unreadDone: false,
				},
				{
					id: "t-beta-wt",
					cwd: "/wt/gui-beta-fresh",
					sessionPath: "/wt/gui-beta-fresh/made.jsonl",
					title: "Beta worktree tab",
					status: "running",
					kind: "agent",
					unreadDone: false,
					worktree: { name: "fresh", branch: "momo/fresh", baseCwd: "/work/beta", path: "/wt/gui-beta-fresh" },
				},
			],
		}));
		setSummaries([summary("/work/beta/hosted.jsonl", { title: "Beta hosted", status: "running", openFor: "Mac" })]);
		await mount(<Sidebar />);
		await flush();

		const text = container.textContent ?? "";
		for (const hidden of ["Beta open tab", "Beta worktree tab", "Beta hosted", "Session /work/beta/three.jsonl"])
			expect(text, hidden).not.toContain(hidden);
		expect(container.querySelector('[data-workspace-group="/work/beta"]')).toBeNull();
		expect(container.querySelector('[data-workspace-group="/wt/gui-beta-fresh"]')).toBeNull();
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).not.toBeNull();
	});
});

describe("Sidebar device sections", () => {
	const remotePath = "/Users/kim/.omp/agent/sessions/app/one.jsonl";
	const hostTab = (status: "asleep" | "running" | "ready") => ({
		id: "tr",
		cwd: "/Users/kim/code/app",
		status,
		kind: "agent" as const,
		unreadDone: false,
		device: "dev-studio",
		sessionPath: remotePath,
	});
	const REMOTE = [
		session(remotePath, "/Users/kim/code/app", {
			title: "Remote fix",
			device: "dev-studio",
		}),
	];

	it.each([false, true])("hides a person-closed child until it needs a look or reopens (paired=%s)", async paired => {
		const device = paired ? "dev-studio" : undefined;
		const cwd = "/work/alpha";
		const boss = session("/s/boss", cwd, { device });
		const child = session("/s/child", cwd, {
			device,
			title: "Review build",
			openedBySession: boss.path,
			personClosedChild: true,
			status: "pending",
			messageCount: 1,
		});
		const orphan = { ...child, id: "orphan", path: "/s/orphan", firstMessage: "", openedBySession: "/s/gone" };
		const stopped = { ...child, id: "stopped", path: "/s/stopped", status: "aborted" as const };
		const manual = session("/s/manual", cwd, { device, title: child.title, status: "pending" });
		const omp = installMockOmp([]);
		omp.sessions.list.mockImplementation(async (_scope, host) =>
			host === device ? [boss, child, orphan, stopped, manual] : [],
		);
		seedStores();
		if (paired) pairHost("online");
		setSummaries([summary(orphan.path, { cwd })], device);
		useSidebarFolds.getState().setGroupsFolded([cwd], false, device);
		const family = device ? `device:${device}:${boss.path}` : boss.path;
		useSidebarSubagentsStore.setState({ expanded: new Set([family]) });
		await mount(<Sidebar />);

		const familyRow = (path: string) =>
			container.querySelector(`[data-sidebar-family="${family}"] [data-session-path="${path}"]`);
		const projectRow = (path: string) =>
			container.querySelector(
				paired ? `[data-device-session="${path}"]` : `.omp-sidebar-session-row[data-session-path="${path}"]`,
			);
		const loose = () => container.querySelector(`[data-sidebar-loose-children] [data-session-path="${orphan.path}"]`);
		expect(familyRow(stopped.path)?.getAttribute("data-child-status")).toBe("failed");
		expect(familyRow(child.path)).toBeNull();
		expect(projectRow(child.path)).toBeNull();
		expect(loose()).toBeNull();
		expect(projectRow(orphan.path)).toBeNull();
		expect(projectRow(manual.path)).not.toBeNull();
		if (!paired) expect(projectRow(manual.path)?.getAttribute("data-signal")).toBe("running");

		await act(async () => {
			setSummaries([summary(child.path, { cwd, status: "running" }), summary(orphan.path, { cwd })], device);
			useTabsStore.setState(({ tabs }) => ({
				tabs: [
					...tabs,
					{
						id: "reopen",
						cwd,
						device,
						sessionPath: orphan.path,
						status: "ready",
						kind: "agent",
						unreadDone: false,
					},
				],
			}));
		});
		expect(familyRow(child.path)?.getAttribute("data-child-status")).toBe("running");
		expect(loose()?.getAttribute("data-child-status")).toBe("done");
	});

	it.each([false, true])(
		"opens only the bot chat's saved worker and keeps its project fallback (paired=%s)",
		async paired => {
			const device = paired ? "dev-studio" : undefined;
			const opener = session("/s/second.jsonl", "/bots/ada", { device });
			const home = session("/s/home.jsonl", "/repo", { device });
			const worker = session("/s/worker.jsonl", "/repo", { device, title: "Review build" });
			const manual = session("/s/manual.jsonl", worker.cwd, { device, title: worker.title });
			const bot: Bot = {
				id: "ada",
				name: "Ada",
				folder: opener.cwd,
				device,
				home: home.path,
				sessions: [opener.path],
				...(paired
					? { workerLinks: [{ session: worker.path, openedBySession: opener.path }] }
					: {
							workers: [
								{
									session: worker.path,
									openedBySession: opener.path,
									cwd: worker.cwd,
									title: "Old title",
									state: "closed" as const,
									branch: null,
									since: worker.created,
								},
							],
						}),
				paused: false,
				model: null,
				autoApprove: false,
				reach: [],
				staleDays: 7,
				createdAt: worker.created,
			};
			const omp = installMockOmp([]);
			omp.rpc.commandForTab.mockImplementation(async (id, request) => {
				const type = request && typeof request === "object" && "type" in request ? request.type : undefined;
				const data =
					type === "get_state"
						? { sessionId: id, isStreaming: false, todoPhases: [] }
						: type === "get_transcript_page"
							? { messages: [], total: 0 }
							: undefined;
				return { type: "response", command: type, success: data !== undefined, data };
			});
			omp.sessions.list.mockImplementation(async (_scope, host) =>
				host === device ? [home, opener, worker, manual] : [session(worker.path, "/different-host")],
			);
			seedStores();
			useTabsStore.setState(({ tabs }) => ({
				tabs: [
					...tabs,
					...[home, manual].map(row => ({
						id: row.id,
						cwd: row.cwd,
						sessionPath: row.path,
						sessionId: row.id,
						device,
						status: "ready" as const,
						kind: "agent" as const,
						unreadDone: false,
					})),
				],
			}));
			useSessionStore.setState({ isStreaming: true });
			if (device) {
				pairHost("online");
				omp.sidebarProjects.lists[device] = { projects: [], removed: [], worktrees: {}, layout: emptyLayout };
			}
			const { available } = useBotsFeature.getState();
			onTestFinished(() => useBotsFeature.setState({ available }));
			useBotsFeature.setState({ available: true });
			useBotsStore.setState({ state: { bots: [bot], items: [] } });
			useBotsView.getState().setOpen(bot.id, true);
			useSidebarFolds.getState().setGroupsFolded([worker.cwd], false, device);
			useSidebarFolds.getState().setGroupsFolded(["/different-host"], false);
			useSidebarPrefs.setState({ hydrated: true, groupAliases: { [worker.cwd]: "Project alias" } });
			await mount(<Sidebar />);
			if (paired) await act(() => vi.dynamicImportSettled());
			const nested = () => container.querySelector(`[data-bot-entry="ada"] [data-bot-worker-rows="${opener.path}"]`);
			const project = (row: SessionInfo) =>
				container.querySelector(
					paired
						? `[data-device-session="${row.path}"]`
						: `[data-session-group="/repo"] [data-session-path="${row.path}"]`,
				);
			expect(nested()?.textContent).toContain("Review build");
			expect(container.querySelectorAll("[data-bot-worker-rows]")).toHaveLength(1);
			expect(nested()?.querySelectorAll(":scope > *")).toHaveLength(1);
			expect(project(manual)).not.toBeNull();
			expect(project(worker)).toBeNull();
			if (paired) expect(container.querySelector(`[data-session-path="${worker.path}"]`)).not.toBeNull();
			const selected = () => [...container.querySelectorAll('[aria-current="true"]')];
			const botButton = container.querySelector('[data-bot-row="ada"]');
			await fire(botButton, "onClick");
			expect(selected()).toEqual([botButton]);
			expect(project(home)).toBeNull();
			await fire(project(manual)?.querySelector("button") ?? null, "onClick");
			expect(selected()).toEqual([project(manual)?.querySelector("button")]);
			if (!paired) {
				const sideChat = container.querySelector(
					`[data-bot-chats="ada"] [data-session-path="${home.path}"] button`,
				);
				// Even if a restored dormant (`asleep`) tab already exists for the registered bot chat,
				// clicking it in the sidebar routes through openBotChat instead of waking an ordinary tab.
				act(() => {
					useTabsStore.setState(state => ({
						tabs: [
							...state.tabs.filter(tab => tab.sessionPath !== home.path),
							{
								id: "t-dormant-home",
								cwd: bot.folder,
								status: "asleep",
								kind: "agent",
								sessionPath: home.path,
								unreadDone: false,
							},
						],
					}));
				});
				omp.tabs.openBotChat.mockClear();
				await fire(sideChat, "onClick");
				expect(omp.tabs.openBotChat).toHaveBeenCalledWith("ada", home.path, undefined, expect.any(String));
			}
			await fire(nested()?.querySelector("button") ?? null, "onClick");
			expect(omp.tabs.spawn).toHaveBeenCalledWith(
				expect.objectContaining({ cwd: worker.cwd, sessionPath: worker.path, ...(device ? { device } : {}) }),
			);
			expect(selected()).toEqual([nested()?.querySelector("button")]);
			await fire(container.querySelector('[data-bot-fold="ada"]'), "onClick");
			// A folded bot draws no worker: the worker is back in its project, never drawn nowhere, and that row is the
			// current one (#163).
			expect(nested()).toBeNull();
			expect(project(worker)).not.toBeNull();
			expect(selected()[0]).toBe(project(worker)?.querySelector("button"));
			await fire(container.querySelector('[data-bot-fold="ada"]'), "onClick");
			expect(selected()).toEqual([nested()?.querySelector("button")]);
			const filter = container.querySelector("[data-sidebar-filter]");
			if (!filter) throw new Error("Missing sidebar filter");
			const search = async (value: string) =>
				act(async () =>
					reactProps<{ onChange: (e: unknown) => void }>(filter).onChange({
						target: { value },
						currentTarget: { value },
					}),
				);
			await search(paired ? "Review build" : "Project alias");
			expect(nested()).toBeNull();
			expect(project(worker)).not.toBeNull();
			expect(selected()).toEqual([project(worker)?.querySelector("button")]);
			await search(bot.name);
			expect(nested()?.textContent).toContain("Review build");
			expect(project(worker)).toBeNull();
			await search("");
			// In two groups (#1013) the worker is drawn once, whatever is folded: under the bot, or in its project.
			const group = (id: string): Room => ({
				id,
				name: id,
				members: [bot.id],
				replyMode: "all",
				createdAt: worker.created,
				messages: [],
				lastSeq: 0,
				seen: {},
				threads: {},
			});
			const drawnIn = () => [
				...["crew", "ops"].flatMap(id =>
					[...container.querySelectorAll(`[data-bot-group-members="${id}"] [data-bot-worker-rows]`)].map(() => id),
				),
				...[...container.querySelectorAll("[data-sidebar-bots] [data-bot-worker-rows]")].map(() => "bots"),
				...(project(worker) ? ["project"] : []),
			];
			const press = (selector: string) => fire(container.querySelector(selector), "onClick");
			const foldIn = (id: string) => press(`[data-bot-group-members="${id}"] [data-bot-fold="ada"]`);
			await act(async () =>
				useBotsStore.setState({ state: { bots: [bot], items: [], rooms: [group("crew"), group("ops")] } }),
			);
			expect(drawnIn()).toEqual(["project"]);
			await press('[data-bot-group-fold="crew"]');
			expect(drawnIn()).toEqual(["project"]);
			await foldIn("crew");
			expect(drawnIn()).toEqual(["crew"]);
			await press('[data-bot-group-fold="ops"]');
			expect(drawnIn()).toEqual(["crew"]);
			await foldIn("ops");
			expect(drawnIn()).toEqual(["ops"]);
			await press('[data-bot-group-fold="ops"]');
			expect(drawnIn()).toEqual(["project"]);
			await press('[data-bot-group-fold="ops"]');
			await act(async () => useBotsView.getState().setGroupsFolded(true));
			expect(drawnIn()).toEqual(["project"]);
			await act(async () => {
				useBotsView.getState().setGroupsFolded(false);
				useBotsView.getState().setFolded(true);
			});
			expect(drawnIn()).toEqual(["ops"]);
			await act(async () => useBotsView.getState().setFolded(false));
			// Bots hides a paused one; its groups list it all the same, and draw its worker alone.
			const pause = (paused: boolean) =>
				act(async () => {
					useBotsStore.setState({
						state: { bots: [{ ...bot, paused }], items: [], rooms: [group("crew"), group("ops")] },
					});
					useBotsView.getState().setHidePaused(paused);
				});
			await pause(true);
			expect(drawnIn()).toEqual(["ops"]);
			await foldIn("ops");
			expect(drawnIn()).toEqual(["project"]);
			await foldIn("ops");
			await pause(false);
			await act(async () => useSidebarFolds.getState().setNavHidden("bots", true));
			expect(nested()).toBeNull();
			expect(project(worker)).not.toBeNull();
			await act(async () => {
				useSidebarFolds.getState().setNavHidden("bots", false);
				useBotsStore.setState({ state: { bots: [{ ...bot, paused: true }], items: [] } });
				useBotsView.getState().setHidePaused(true);
			});
			expect(nested()).toBeNull();
			expect(project(worker)).not.toBeNull();
			const archive = async (file: string) =>
				act(async () => {
					useBotsView.getState().setHidePaused(false);
					if (device) {
						omp.sidebarProjects.lists[device] = {
							projects: [],
							removed: [],
							worktrees: {},
							layout: { ...emptyLayout, archivedSessions: [file] },
						};
						useSidebarProjects.getState().load(device);
					} else useSidebarPrefs.setState({ archivedSessions: [file] });
				});
			await archive(opener.id);
			expect(nested()).toBeNull();
			expect(project(worker)).not.toBeNull();
			await archive(worker.id);
			expect(nested()).toBeNull();
			expect(project(worker)).toBeNull();
		},
	);

	it("opens an unregistered local session in a bot folder via ordinary tabs.spawn, not openBotChat", async () => {
		const home = session("/bots/ada/home.jsonl", "/bots/ada", { id: "ada-home", title: "Home" });
		const stray = session("/bots/ada/unregistered.jsonl", "/bots/ada", {
			id: "ada-unregistered",
			title: "Unregistered folder chat",
		});
		const bot = {
			id: "ada",
			name: "Ada",
			folder: "/bots/ada",
			home: home.path,
			sessions: [home.path],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: 7,
			createdAt: home.created,
		};
		const omp = installMockOmp([home, stray]);
		seedStores();
		useSessionStore.setState({ isStreaming: true });
		const { available } = useBotsFeature.getState();
		onTestFinished(() => useBotsFeature.setState({ available }));
		useBotsFeature.setState({ available: true });
		useBotsStore.setState({ state: { bots: [bot], items: [] } });
		useBotsView.getState().setOpen(bot.id, true);
		useSidebarFolds.getState().setGroupsFolded([bot.folder], false);
		await mount(<Sidebar />);

		const strayButton = container.querySelector(`[data-bot-chats="ada"] [data-session-path="${stray.path}"] button`);
		expect(strayButton).not.toBeNull();
		omp.tabs.openBotChat.mockClear();
		omp.tabs.spawn.mockClear();
		await fire(strayButton, "onClick");
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).toHaveBeenCalledWith(expect.objectContaining({ cwd: stray.cwd, sessionPath: stray.path }));
	});

	it("ignores feed metadata while following the tab's own host and title (#1082)", async () => {
		installMockOmp(LIST);
		seedStores();
		const tab = { ...useTabsStore.getState().tabs[0], sessionPath: LIST[0].path, device: "mini" };
		useTabsStore.setState({ tabs: [tab] });
		sessionListFeed("global").store.setState({ sessions: [{ ...LIST[0], title: "Local" }] });
		const { store } = sessionListFeed("global", tab.device);
		store.setState({ sessions: [{ ...LIST[0], title: "Paired" }] });
		const renders = vi.fn();
		function TabTitle() {
			renders();
			const rowOf = useTabListRows();
			return rowOf(tab)?.title;
		}
		await mount(<TabTitle />);
		expect(container.textContent).toBe("Paired");
		renders.mockClear();
		for (let i = 0; i < 100; i++) act(() => store.setState({ live: i % 2 === 0 }));
		expect(renders).not.toHaveBeenCalled();
		act(() => store.setState({ sessions: [{ ...LIST[0], title: "Renamed" }] }));
		expect(container.textContent).toBe("Renamed");
		renders.mockClear();
		act(() => store.setState({ isLoading: false }));
		expect(renders).not.toHaveBeenCalled();
	});

	// The owner's report (2 Dec 2026, from Orca): a bot's chats list under the bot only, never in its computer's projects
	// or Chats, on that computer and on a paired one, whatever the host's OS spells its paths like.
	describe("keeps every bot's chats out of its computer's own list", () => {
		const botOf = (over: Partial<Bot> & Pick<Bot, "id" | "name" | "folder">): Bot => ({
			home: null,
			sessions: [],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: 7,
			createdAt: "2026-01-01T00:00:00Z",
			...over,
		});
		it("keeps unrelated streams, group posts and item changes out of the project list (#1082)", async () => {
			installMockOmp(LIST);
			seedStores();
			const { available } = useBotsFeature.getState();
			onTestFinished(() => useBotsFeature.setState({ available }));
			useBotsFeature.setState({ available: true });
			const bots = ["a", "b", "c"].map(id => botOf({ id, name: id, folder: `/bots/${id}` }));
			const crew: Room = {
				id: "crew",
				name: "Crew",
				members: ["c"],
				replyMode: "all",
				createdAt: bots[0].createdAt,
				messages: [],
				lastSeq: 0,
				seen: {},
				threads: {},
			};
			const item: ItemSummary = {
				id: "item-1",
				bot: "b",
				number: 1,
				status: "planned",
				title: "Task",
				session: "/s/home",
				sessionLinks: [],
				version: 1,
				createdAt: "",
				updatedAt: "",
				touched: 0,
				askedAt: null,
				lastEvent: 0,
				othersLast: 0,
			};
			useBotsStore.setState({ state: { bots, items: [item], rooms: [crew] } });
			useBotsView.getState().setSort("smart");
			// Called once per Sidebar render. Child commits (counts, latest post) are expected.
			const renders = vi.spyOn(handoffHooks, "useListFocusHandoff");
			onTestFinished(() => renders.mockRestore());
			const sorts = vi.spyOn(botView, "sortBots");
			onTestFinished(() => sorts.mockRestore());
			await mount(<Sidebar rail />);
			const order = () =>
				[...container.querySelectorAll("[data-sidebar-bots] [data-bot-row]")].map(row =>
					row.getAttribute("data-bot-row"),
				);
			expect(order()).toEqual(["a", "b"]);
			expect(renders).toHaveBeenCalled();
			const filter = container.querySelector("[data-sidebar-filter]");
			expect(filter).not.toBeNull();
			const focus = vi.spyOn(HTMLElement.prototype, "focus");
			onTestFinished(() => focus.mockRestore());
			renders.mockClear();
			expect(sorts).toHaveBeenCalled();
			sorts.mockClear();
			for (let i = 0; i < 100; i++) {
				act(() => {
					useSessionStore.setState({ isStreaming: i % 2 === 0 });
					setSummaries([summary("/elsewhere", { status: i % 2 ? "running" : "ready" })], "dev-studio");
				});
			}
			expect.soft(renders, "unrelated session updates").toHaveBeenCalledTimes(0);
			renders.mockClear();
			for (let i = 0; i < 100; i++) {
				act(() => setSummaries([summary("/unlisted", { status: i % 2 ? "running" : "ready" })]));
			}
			expect.soft(renders, "sessions outside the local list").toHaveBeenCalledTimes(0);
			renders.mockClear();
			for (let i = 0; i < 100; i++) {
				act(() => {
					const other = { ...item, device: "elsewhere", version: i + 1 };
					useBotsStore.setState({ state: { bots: [...bots], items: [item, other], rooms: [crew] } });
				});
			}
			expect.soft(renders, "unrelated item updates").toHaveBeenCalledTimes(0);
			expect.soft(sorts, "unchanged bot activity").toHaveBeenCalledTimes(0);
			renders.mockClear();
			const arc = () => container.querySelector('[data-bot-entry="a"] [data-working-arc="turn"]');
			expect(arc()).toBeNull();
			// An unindexed chat in a bot's folder still counts as work, even before it has a row.
			act(() => setSummaries([summary("/chats/new", { cwd: bots[0].folder, status: "running" })]));
			expect(arc()).not.toBeNull();
			act(() => setSummaries([]));
			expect(arc()).toBeNull();
			const posted: Room = {
				...crew,
				members: [...crew.members],
				messages: [
					{
						id: "post",
						seq: 1,
						at: crew.createdAt,
						author: "owner",
						name: "",
						text: "Latest",
						turns: [],
						hops: 0,
					},
				],
				lastSeq: 1,
			};
			act(() => useBotsStore.setState({ state: { bots, items: [item], rooms: [posted] } }));
			expect(container.querySelector('[data-bot-group="crew"]')?.textContent).toContain("Latest");
			// Feed deltas can replace a row in place, so the old array itself cannot be the snapshot.
			act(() => {
				const { state } = useBotsStore.getState();
				state.items[0] = { ...item, status: "needs_you" };
				useBotsStore.setState({ state });
			});
			expect.soft(order()).toEqual(["b", "a"]);
			expect(container.querySelector('[data-bot-entry="b"] [data-bot-count="needs_you"]')?.textContent).toBe("1");
			expect.soft(renders, "visible bot and room updates").toHaveBeenCalledTimes(0);
			expect(container.querySelector("[data-sidebar-filter]")).toBe(filter);
			expect(focus).not.toHaveBeenCalled();
			// Moving a member to another computer puts the local bot back under Bots. An equivalent
			// roster arriving with the next group snapshot leaves the projection alone.
			const reassigned = { ...posted, roster: [{ id: "c", name: "c", device: "elsewhere" }] };
			const replaceRoom = (room: Room) =>
				act(() => useBotsStore.setState(({ state }) => ({ state: { ...state, rooms: [room] } })));
			replaceRoom(reassigned);
			expect(renders).toHaveBeenCalled();
			expect(order()).toEqual(["b", "a", "c"]);
			renders.mockClear();
			replaceRoom({ ...reassigned, roster: reassigned.roster.map(member => ({ ...member })) });
			expect(renders).not.toHaveBeenCalled();
			act(() => setSummaries([summary(LIST[0].path, { status: "running" })]));
			expect(renders).toHaveBeenCalled();
			expect(slotOf(rowFor(LIST[0].path))).toBe("turn");
		});
		const SPELLINGS = {
			// A Windows computer viewing a Mac (the owner's 모모 맥북).
			darwin: {
				botsRoot: "/Users/kim/.omp/bots",
				sessionsRoot: "/Users/kim/.omp/agent/sessions",
				repo: "/Users/kim/code/app",
				notes: "/Users/kim/notes/bo-bot",
				workspace: "/Users/kim/.omp/work",
				// A Mac spells a folder one way.
				respell: (path: string) => path,
			},
			// A Mac viewing a Windows computer whose index, tabs and registry spell a folder differently.
			win32: {
				botsRoot: "C:\\Users\\Kim\\.omp\\bots",
				sessionsRoot: "C:\\Users\\Kim\\.omp\\agent\\sessions",
				repo: "C:\\Users\\Kim\\code\\app",
				notes: "D:\\Notes\\Bo-Bot",
				workspace: "C:\\Users\\Kim\\.omp\\work",
				respell: (path: string) => path.replaceAll("\\", "/").toLowerCase(),
			},
		} as const;
		type Platform = keyof typeof SPELLINGS;
		function world(platform: Platform, device: string | undefined) {
			const at = SPELLINGS[platform];
			const sep = platform === "win32" ? "\\" : "/";
			const join = (...parts: string[]) => parts.join(sep);
			const ada = join(at.botsRoot, "ada");
			const file = (name: string) => join(at.sessionsRoot, name);
			const adaHome = session(file("ada-home.jsonl"), ada, { device, title: "Ada home chat" });
			// A listed chat whose journal still names the folder it worked in before.
			const adaDrift = session(file("ada-drift.jsonl"), at.repo, { device, title: "Ada drifted chat" });
			// A chat of the bot the registry does not list yet, and one the index marks a chat; both in its folder,
			// spelled as the host's index spells it.
			const adaLoose = session(file("ada-loose.jsonl"), at.respell(ada), { device, title: "Ada loose chat" });
			const adaKindChat = session(file("ada-kind-chat.jsonl"), ada, {
				device,
				title: "Ada chat-kind chat",
				kind: "chat",
			});
			// A second bot in a folder of the person's choosing, its listed chat spelled another way by the registry.
			const boChat = session(file("bo-chat.jsonl"), at.notes, { device, title: "Bo custom folder chat" });
			const regular = session(file("regular.jsonl"), at.repo, { device, title: "Regular repo work" });
			const regularChat = session(file("regular-chat.jsonl"), at.workspace, {
				device,
				title: "Regular loose chat",
				kind: "chat",
			});
			const bots = [
				botOf({
					id: "ada",
					name: "Ada",
					folder: ada,
					device,
					home: adaHome.path,
					sessions: [adaHome.path, adaDrift.path],
				}),
				botOf({ id: "bo", name: "Bo", folder: at.notes, device, home: at.respell(boChat.path), sessions: [] }),
			];
			// This computer's tabs there: a bot's new chat before it is saved, a reopened bot chat the index lists
			// under another spelling, and a regular tab.
			const tabs = [
				{ id: "t-bot-new", cwd: at.respell(ada), kind: "agent" as const, title: "Ada new chat tab" },
				{ id: "t-bot-open", cwd: ada, sessionPath: at.respell(adaDrift.path), kind: "agent" as const },
				{ id: "t-bo-chat", cwd: at.respell(at.notes), kind: "chat" as const, title: "Bo chat tab" },
				{ id: "t-regular", cwd: at.repo, kind: "agent" as const, title: "Regular tab" },
			].map(tab => ({
				...tab,
				...(device ? { device } : {}),
				status: "ready" as const,
				unreadDone: false,
			}));
			return {
				at,
				bots,
				rows: [adaHome, adaDrift, adaLoose, adaKindChat, boChat, regular, regularChat],
				botRows: [adaHome, adaDrift, adaLoose, adaKindChat, boChat],
				botTitles: [
					"Ada home chat",
					"Ada drifted chat",
					"Ada loose chat",
					"Ada chat-kind chat",
					"Bo custom folder chat",
					"Ada new chat tab",
					"Bo chat tab",
				],
				tabs,
				regular,
				regularChat,
			};
		}

		async function mountWorld(platform: Platform, paired: boolean, omitHome = false) {
			const device = paired ? "dev-studio" : undefined;
			const w = world(platform, device);
			const listed = omitHome ? w.rows.filter(row => row.path !== w.bots[0]?.home) : w.rows;
			const omp = installMockOmp(paired ? [] : listed);
			if (device) {
				omp.sessions.list.mockImplementation(async (_scope, host) => (host === device ? listed : []));
				omp.sidebarProjects.lists[device] = { projects: [], removed: [], worktrees: {}, layout: emptyLayout };
			}
			seedStores();
			useTabsStore.setState(({ tabs }) => ({ tabs: [...tabs, ...w.tabs] }));
			if (device) {
				applyHosts([{ deviceId: device, name: "studio", state: "online", platform }]);
			}
			const { available } = useBotsFeature.getState();
			onTestFinished(() => useBotsFeature.setState({ available }));
			useBotsFeature.setState({ available: true });
			useBotsStore.setState({ state: { bots: w.bots, items: [] } });
			// Every folder unfolded, so a leaked row would draw.
			const folders = [
				...new Set([...w.rows.map(row => row.cwd), ...w.tabs.map(tab => tab.cwd), ...w.bots.map(b => b.folder)]),
			];
			useSidebarFolds.getState().setGroupsFolded(folders, false, device);
			useSidebarPrefs.setState({ hydrated: true });
			await mount(<Sidebar />);
			if (paired) await act(() => vi.dynamicImportSettled());
			return { w, omp };
		}

		/** The device's own list (projects and Chats): every row outside the Bots section. */
		function ownList(paired: boolean) {
			const scope = paired ? container.querySelector('[data-sidebar-device="dev-studio"]') : container;
			const rows = [
				...(scope?.querySelectorAll(paired ? "[data-device-session]" : "[data-session-path]") ?? []),
			].filter(row => !(row as unknown as Element).closest("[data-sidebar-bots]"));
			return {
				paths: rows.map(row => row.getAttribute(paired ? "data-device-session" : "data-session-path")),
				text: rows.map(row => row.textContent ?? "").join("\n"),
			};
		}

		function expectNoBotRows(w: ReturnType<typeof world>, paired: boolean) {
			const list = ownList(paired);
			for (const row of w.botRows) expect(list.paths).not.toContain(row.path);
			for (const title of w.botTitles) expect(list.text).not.toContain(title);
			for (const tab of ["tab:t-bot-new", "tab:t-bo-chat"]) expect(list.paths).not.toContain(tab);
			// The person's own work there stays: a project's session, a chat and a tab.
			expect(list.paths).toContain(w.regular.path);
			expect(list.paths).toContain(w.regularChat.path);
			expect(list.text).toContain("Regular tab");
		}

		async function openAda(paired: boolean) {
			const world = await mountWorld("darwin", paired);
			await act(async () => useBotsView.getState().setOpen("ada", true));
			if (paired) await act(() => vi.dynamicImportSettled());
			return world;
		}

		async function workerAlias(paired: boolean, source: "workers" | "workerLinks", unrelated = false) {
			const { w, omp } = await openAda(paired);
			// Let the first port poll load before removing the open tab and adding another.
			if (!paired) await act(() => vi.dynamicImportSettled());
			const ada = w.bots[0]!;
			const old = w.botRows[1]!;
			const current = w.botRows[2]!;
			const workers = [old, w.regular].map(row => ({
				session: row.path,
				openedBySession: ada.home!,
				cwd: row.cwd,
				title: row.title!,
				state: "closed" as const,
				branch: null,
				since: row.created,
			}));
			const update = (phase: "missing" | "unregistered" | "confirmed") => {
				const bot = {
					...ada,
					sessions: phase === "unregistered" ? [ada.home!] : [ada.home!, current.path],
					sessionAliases:
						phase === "missing"
							? unrelated
								? { "/s/earlier-home.jsonl": ada.home! }
								: undefined
							: { [old.path]: current.path },
					...(source === "workers"
						? { workers }
						: { workerLinks: workers.map(({ session, openedBySession }) => ({ session, openedBySession })) }),
				};
				act(() => useBotsStore.setState({ state: { bots: [bot, w.bots[1]!], items: [] } }));
			};
			act(() => useTabsStore.setState(({ tabs }) => ({ tabs: tabs.filter(tab => tab.id !== "t-bot-open") })));
			update("missing");
			const nested = () => container.querySelector(`[data-bot-entry="ada"] [data-bot-worker-rows="${ada.home}"]`);
			return { omp, old, current, worker: w.regular, loose: w.botRows[3]!, nested, update };
		}

		async function askRowDelete(row: SessionInfo) {
			await rightClick(rowFor(row.title!), 55, 76);
			await fire(menuItem(translate("common.delete")), "onClick");
			expect(document.querySelector('[role="dialog"]')?.textContent).toContain(row.title);
		}

		async function confirmRowDelete() {
			const labels = [translate("bots.chats.delete"), translate("common.delete")];
			await fire(
				[...document.querySelectorAll('[role="dialog"] button')].find(button =>
					labels.includes(button.textContent?.trim() ?? ""),
				) ?? null,
				"onClick",
			);
		}

		function showSavedTab(row: SessionInfo) {
			const tab = {
				id: "t-current",
				cwd: row.cwd,
				device: row.device,
				sessionPath: row.path,
				title: row.title!,
				kind: row.kind ?? ("agent" as const),
				status: "ready" as const,
				unreadDone: false,
			};
			act(() => useTabsStore.setState(({ tabs }) => ({ tabs: [...tabs, tab] })));
			return () =>
				act(() => useTabsStore.setState(({ tabs }) => ({ tabs: tabs.filter(entry => entry.id !== tab.id) })));
		}

		function replaceAdaChat(w: ReturnType<typeof world>) {
			const ada = w.bots[0]!;
			const path = w.botRows[2]!.path;
			const updated = { ...ada, sessions: [ada.home!, path], sessionAliases: { [w.botRows[1]!.path]: path } };
			useBotsStore.setState({ state: { bots: [updated], items: [] } });
		}

		for (const paired of [false, true]) {
			const saved = (["worker", "loose", "current"] as const).flatMap(kind =>
				[false, true].map(unrelated => ({ kind, unrelated })),
			);
			it.each(saved)(
				`deletes the saved $kind after only its tab closes (paired=${paired}, unrelated=$unrelated, d12 #881)`,
				async ({ kind, unrelated }) => {
					const world = await workerAlias(paired, "workers", unrelated);
					const { omp } = world;
					const row = world[kind];
					const closeTab = showSavedTab(row);
					await askRowDelete(row);
					const localWorker = !paired && kind === "worker";
					const title = translate(localWorker ? "sidebar.deleteConfirm" : "bots.chats.deleteTitle");
					const message = localWorker
						? translate("sidebar.deleteMessage", { name: row.title! })
						: translate("bots.chats.deleteMessage", { title: row.title! });
					const confirm = translate(localWorker ? "common.delete" : "bots.chats.delete");
					expect
						.soft(document.querySelector('[role="dialog"]')?.textContent)
						.toBe([title, message, translate("common.cancel"), confirm].join(""));
					closeTab();
					await confirmRowDelete();
					expect(omp.sessions.delete.mock.calls).toEqual([paired ? [row.path, row.device] : [row.path]]);
					expect(omp.tabs.close).not.toHaveBeenCalled();
				},
			);

			it.each(saved)(
				`keeps rename, close and a running session refusal on the saved $kind (paired=${paired}, unrelated=$unrelated, d12 #881)`,
				async ({ kind, unrelated }) => {
					const world = await workerAlias(paired, "workers", unrelated);
					const { omp } = world;
					const row = world[kind];
					const localWorker = !paired && kind === "worker";
					showSavedTab(row);
					await rightClick(rowFor(row.title!), 55, 76);
					// Setting Home is an action of the bot's Chats only.
					expect(menuItemLabels()).not.toContain(translate("bots.chats.setHome"));
					await fire(menuItem(translate("sidebar.rename")), "onClick");
					await commitRenameInput(row.title!, "Saved");
					expect(omp.sessions.rename.mock.calls).toEqual([
						paired ? [row.path, "Saved", row.device] : [row.path, "Saved"],
					]);
					await rightClick(rowFor(row.title!), 55, 76);
					await fire(menuItem(translate("sidebar.menu.closeSession")), "onClick");
					expect(omp.tabs.close.mock.calls).toEqual([
						localWorker ? ["t-current"] : ["t-current", undefined, { rejectIfBusy: true }],
					]);
					useToastStore.setState({ toasts: [] });
					omp.sessions.delete.mockRejectedValueOnce(
						new Error(codedError("session_running", "Session is currently running").message),
					);
					await askRowDelete(row);
					await confirmRowDelete();
					expect(omp.sessions.delete.mock.calls).toEqual([paired ? [row.path, row.device] : [row.path]]);
					const refusal = useToastStore.getState().toasts.at(-1);
					if (!localWorker) {
						expect(refusal?.title).toBe(translate("bots.chats.deleteFailed"));
						expect(refusal?.action).toBeUndefined();
						return;
					}
					expect(refusal?.message).toBe(translate("sidebar.menu.taskRunning"));
					expect(refusal?.action?.label).toBe(translate("sidebar.stopAndDelete"));
					await act(async () => refusal?.action?.run());
					await flush();
					expect(omp.sessions.stop.mock.calls).toEqual([[row.path, undefined]]);
					expect(omp.sessions.delete.mock.calls).toEqual([[row.path], [row.path]]);
				},
			);

			it.each(["thread_c", undefined])(
				`rejects Close from a feed-first menu after its tab loses its path (id=%s, paired=${paired}, d13 #881)`,
				async sessionId => {
					const { w, omp } = await openAda(paired);
					const current = w.botRows[2]!;
					act(() => replaceAdaChat(w));
					await rightClick(rowFor(current.title!), 55, 76);
					const close = translate("sidebar.menu.closeSession");
					const { onClick } = reactProps<{ onClick(event: { altKey: boolean }): void }>(menuItem(close));
					const tab = w.tabs.find(row => row.id === "t-bot-open")!;
					const status = { ...tab, tabId: tab.id, status: "starting" as const };
					act(() =>
						useTabsStore
							.getState()
							.applyTabStatus({ ...status, sessionPath: current.path, sessionId: "thread_b" }),
					);
					act(() => useTabsStore.getState().applyTabStatus({ ...status, sessionPath: null, sessionId }));
					expect(useTabsStore.getState().tabs.find(row => row.id === tab.id)).toMatchObject({
						sessionPath: undefined,
						sessionId,
					});
					expect.soft(menuItemLabels()).not.toContain(close);
					// A click already dispatched to the original item must check the tab again.
					await act(async () => onClick({ altKey: false }));
					await flush();
					expect(omp.tabs.close.mock.calls).toEqual([]);
				},
			);

			it(`does not close the previous tab from B's menu after a return to A (paired=${paired}, d12 #881)`, async () => {
				const { w, omp } = await openAda(paired);
				const current = w.botRows[2]!;
				const original = useTabsStore.getState().tabs;
				act(() => {
					replaceAdaChat(w);
					useTabsStore.setState({
						tabs: original.map(tab =>
							tab.id === "t-bot-open" ? { ...tab, sessionPath: current.path, title: current.title! } : tab,
						),
					});
				});
				await rightClick(rowFor(current.title!), 55, 76);
				const close = translate("sidebar.menu.closeSession");
				expect(menuItemLabels()).toContain(close);
				act(() => useTabsStore.setState({ tabs: original }));
				if (menuItemLabels().includes(close)) await fire(menuItem(close), "onClick");
				expect(omp.tabs.close).not.toHaveBeenCalled();
			});

			it.each(["sidebar.menu.closeSession", "sidebar.rename", "sidebar.menu.copyTitle", "common.delete"] as const)(
				`never applies %s to the replacement from the previous chat menu (paired=${paired}, d12 #881)`,
				async key => {
					const { w, omp } = await openAda(paired);
					const old = w.botRows[1]!;
					const current = w.botRows[2]!;
					const label = translate(key);
					const copy = key === "sidebar.menu.copyTitle" ? stubClipboard() : undefined;
					await rightClick(rowFor(old.title!), 55, 76);
					expect(menuItemLabels()).toContain(label);
					act(() => {
						useTabsStore.setState(({ tabs }) => ({
							tabs: tabs.map(tab =>
								tab.id === "t-bot-open" ? { ...tab, sessionPath: current.path, title: current.title! } : tab,
							),
						}));
						replaceAdaChat(w);
					});
					if (menuItemLabels().includes(label)) {
						await fire(menuItem(label), "onClick");
						if (copy) expect(copy).toHaveBeenCalledExactlyOnceWith(old.title);
					}
					expect(draftInput()).toBeNull();
					expect(document.querySelector('[role="dialog"]')).toBeNull();
					expect(omp.tabs.close.mock.calls).toEqual([]);
					expect(omp.sessions.delete).not.toHaveBeenCalled();
					expect(omp.sessions.rename).not.toHaveBeenCalled();
				},
			);
			it.each(["rename", "delete"])(
				`keeps the bot chat's pending %s on the selected row (paired=${paired}, d11 #881)`,
				async action => {
					const { w, omp } = await openAda(paired);
					const old = w.botRows[1]!;
					act(() => useTabsStore.setState(({ tabs }) => ({ tabs: tabs.filter(tab => tab.id !== "t-bot-open") })));
					if (action === "delete") await askRowDelete(old);
					else await rightClick(rowFor(old.title!), 55, 76);
					act(() => replaceAdaChat(w));
					useToastStore.setState({ toasts: [] });
					if (action === "delete") await confirmRowDelete();
					else {
						await fire(menuItem(translate("sidebar.rename")), "onClick");
						expect(draftInput()).toBeNull();
					}
					expect.soft(omp.sessions.rename).not.toHaveBeenCalled();
					expect.soft(omp.sessions.delete).not.toHaveBeenCalled();
					expect(omp.tabs.close).not.toHaveBeenCalled();
					expect(useToastStore.getState().toasts.at(-1)?.message).toBe(
						translate(action === "rename" ? "sidebar.renameFailed" : "bots.chats.deleteFailed"),
					);
				},
			);
		}

		it("rechecks the local worker before Stop and delete (d12 #881)", async () => {
			const { omp, old, update } = await workerAlias(false, "workers");
			omp.sessions.delete.mockRejectedValueOnce(new Error(codedError("session_running", "Running").message));
			await askRowDelete(old);
			await confirmRowDelete();
			const action = useToastStore.getState().toasts.at(-1)?.action;
			expect(action?.label).toBe(translate("sidebar.stopAndDelete"));
			update("confirmed");
			await act(async () => action?.run());
			expect(omp.sessions.stop).not.toHaveBeenCalled();
			expect(omp.sessions.delete.mock.calls).toEqual([[old.path]]);
			expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
		});

		it.each([false, true])(
			"keeps B when its previous worker alias disappears (paired=%s, d11 #881)",
			async paired => {
				const { omp, current, update } = await workerAlias(paired, "workerLinks");
				update("confirmed");
				await askRowDelete(current);
				update("missing");
				await confirmRowDelete();
				expect(omp.sessions.delete.mock.calls).toEqual([paired ? [current.path, current.device] : [current.path]]);
			},
		);

		it.each([false, true])("still deletes an unrelated worker on its owner (paired=%s, d11 #881)", async paired => {
			const { omp, worker, update } = await workerAlias(paired, "workers");
			update("confirmed");
			await askRowDelete(worker);
			await confirmRowDelete();
			expect(omp.sessions.delete.mock.calls).toEqual([paired ? [worker.path, worker.device] : [worker.path]]);
		});

		it.each([false, true])(
			"deletes the same registered chat after its tab closes during confirmation (paired=%s, d11 #881)",
			async paired => {
				const { omp, current, update } = await workerAlias(paired, "workers");
				update("confirmed");
				const closeTab = showSavedTab(current);
				await askRowDelete(current);
				closeTab();
				await confirmRowDelete();
				expect(omp.sessions.delete.mock.calls).toEqual([paired ? [current.path, current.device] : [current.path]]);
				expect(omp.tabs.close).not.toHaveBeenCalled();
			},
		);

		it.each([false, true])(
			"never submits a worker draft to the replacement chat (paired=%s, d11 #881)",
			async paired => {
				const { omp, old, current, update } = await workerAlias(paired, "workers");
				await rightClick(rowFor(old.title!), 55, 76);
				await fire(menuItem(translate("sidebar.rename")), "onClick");
				const input = container.querySelector(`input[value="${old.title}"]`)!;
				typeDraftName(input);
				expect(input.getAttribute("value")).toBe("Draft");
				update("confirmed");
				await flush();
				if (draftInput()) {
					await pressDraftKey("Enter");
					expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("sidebar.renameFailed"));
					await pressDraftKey("Escape");
				}
				expect(omp.sessions.rename.mock.calls).toEqual([]);
				expect(rowFor(current.title!)).toBeTruthy();
			},
		);

		for (const source of ["workers", "workerLinks"] as const) {
			it.each([false, true])(
				`shows a replaced worker only as the registered chat (${source}, paired=%s, d11 #881)`,
				async paired => {
					const { omp, old, current, worker, nested, update } = await workerAlias(paired, source);
					expect(nested()?.textContent).toContain(old.title);
					update("unregistered");
					expect(nested()?.textContent).toContain(old.title);
					update("confirmed");
					expect(nested()?.textContent).toContain(worker.title);
					expect(nested()?.querySelectorAll(":scope > *")).toHaveLength(1);
					expect(container.textContent).not.toContain(old.title);
					const chat = [...document.querySelectorAll('[data-bot-chats="ada"] .omp-sidebar-session-row')].filter(
						row => row.textContent?.includes(current.title!),
					);
					expect(chat).toHaveLength(1);
					await rightClick(chat[0]!, 55, 76);
					await fire(menuItem(translate("sidebar.rename")), "onClick");
					await commitRenameInput(current.title!, "Saved");
					expect(omp.sessions.rename.mock.calls).toEqual([
						paired ? [current.path, "Saved", current.device] : [current.path, "Saved"],
					]);
					await askRowDelete(current);
					await confirmRowDelete();
					expect(omp.sessions.delete.mock.calls).toEqual([
						paired ? [current.path, current.device] : [current.path],
					]);
					expect(omp.tabs.close).not.toHaveBeenCalled();
				},
			);

			it.each([false, true])(
				`blocks a pending worker deletion after the host links it to a chat (${source}, paired=%s, d11 #881)`,
				async paired => {
					const { omp, old, nested, update } = await workerAlias(paired, source);
					expect(nested()?.textContent).toContain(old.title);
					await askRowDelete(old);
					useToastStore.setState({ toasts: [] });
					update("confirmed");
					await confirmRowDelete();
					expect(omp.sessions.delete.mock.calls).toEqual([]);
					expect(omp.tabs.close).not.toHaveBeenCalled();
					expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
				},
			);
		}

		function setWebScreen(view: "web" | "phone") {
			const platform = document.documentElement.dataset.platform;
			const media = window.matchMedia;
			onTestFinished(() => {
				if (platform === undefined) delete document.documentElement.dataset.platform;
				else document.documentElement.dataset.platform = platform;
				Object.assign(window, { matchMedia: media });
				resetShellModeForTests();
			});
			document.documentElement.dataset.platform = "web";
			Object.assign(window, {
				matchMedia: (query: string) => ({
					matches: view === "phone" && (query === PHONE_QUERY || query === TOUCH_QUERY),
					addEventListener() {},
					removeEventListener() {},
				}),
			});
			resetShellModeForTests();
		}

		it("uses the session row menu column and anchor for a paired bot chat", async () => {
			await openAda(true);
			const row = rowFor("Ada loose chat");
			const button = row.querySelector<HTMLElement>("[data-sidebar-row-menu]")!;
			expect(button.closest(".omp-session-row-end")).not.toBeNull();
			expect(row.querySelector("[data-list-row-actions]")).toBeNull();
			Object.assign(button, { getBoundingClientRect: () => ({ left: 60, bottom: 80 }) });
			await openRowMenu(row);
			expect(openMenuAt()).toEqual({ left: "60px", top: "84px" });
		});

		it("keeps Home and bot chats out of touch archive actions", async () => {
			setWebScreen("phone");
			await openAda(false);
			expect(rowFor("Regular repo work").closest(".omp-swipe")).not.toBeNull();
			const chats = container.querySelector('[data-bot-chats="ada"]')!;
			expect(chats.querySelector('[data-bot-chat="home"]')).not.toBeNull();
			expect(chats.querySelector('[data-bot-chat="side"]')).not.toBeNull();
			expect(chats.querySelector("[data-swipe-action]")).toBeNull();
		});

		it("never includes local bot chats in a project bulk action", async () => {
			await openAda(false);
			const row = rowFor("Ada loose chat");
			expect(rowFor("Regular repo work").hasAttribute("data-pickable")).toBe(true);
			expect(row.hasAttribute("data-pickable")).toBe(false);
			const button = rowButton("Ada loose chat");
			await act(async () =>
				reactProps<{ onClick: (event: unknown) => void }>(button).onClick({ metaKey: true, currentTarget: button }),
			);
			expect(row.hasAttribute("data-picked")).toBe(false);
		});

		it.each([false, true])("matches F2 to the native chat's Rename action (open=%s)", async open => {
			const { w } = await openAda(false);
			const bot = w.bots[0]!;
			const path = "momo-pending-0123456789abcdef0123456789abcdef";
			await act(async () => {
				useBotsStore.setState({ state: { bots: [{ ...bot, sessions: [...bot.sessions, path] }], items: [] } });
				if (open)
					useTabsStore.setState(({ tabs }) => ({
						tabs: [
							...tabs,
							{
								id: "native",
								kind: "agent",
								cwd: bot.folder,
								sessionPath: path,
								status: "ready",
								unreadDone: false,
								backend: { kind: "provider_cli", provider: "codex" },
							},
						],
					}));
			});
			const row = document.querySelector(`[data-session-path="${path}"]`)!;
			expect(await rightClick(row, 50, 60)).toBe(true);
			expect(menuItemLabels().includes(translate("sidebar.rename"))).toBe(open);
			await pressEscape();
			const button = row.querySelector("[data-roving-item]")!;
			const preventDefault = vi.fn();
			await act(async () =>
				reactProps<{ onKeyDown: (event: unknown) => void }>(button).onKeyDown({
					key: "F2",
					currentTarget: button,
					preventDefault,
				}),
			);
			expect(preventDefault).toHaveBeenCalledTimes(open ? 1 : 0);
			expect(!!document.querySelector('[data-bot-chats="ada"] .omp-sidebar-session-rename input')).toBe(open);
		});

		it.each([
			[false, true],
			[true, true],
			[false, false],
			[true, false],
		])("deletes the bot chat and removes the row on its owner (paired=%s, open=%s)", async (paired, open) => {
			const { w, omp } = await openAda(paired);
			const chat = w.botRows[open ? 1 : 2]!;
			omp.sessions.delete.mockImplementation(async path => {
				omp.sessions.list.mockImplementation(async (_, device) =>
					device === chat.device ? w.rows.filter(row => row.path !== path) : [],
				);
			});
			expect(await rightClick(rowFor(chat.title!), 55, 76)).toBe(true);
			expect(menuItemLabels()).toEqual([
				...(open ? [translate("sidebar.menu.closeSession")] : []),
				translate("sidebar.rename"),
				translate("sidebar.menu.copyTitle"),
				translate("common.delete"),
			]);
			await fire(menuItem(translate("common.delete")), "onClick");
			expect(omp.sessions.delete).not.toHaveBeenCalled();
			await fire(
				[...document.body.querySelectorAll('[role="dialog"] button')].find(
					button => button.textContent === translate("bots.chats.delete"),
				) ?? null,
				"onClick",
			);
			if (open) {
				expect(omp.tabs.close).toHaveBeenCalledWith("t-bot-open", undefined, { rejectIfBusy: true });
				expect(omp.tabs.close).toHaveBeenCalledBefore(omp.sessions.delete);
				expect(useTabsStore.getState().tabs.some(tab => tab.id === "t-bot-open")).toBe(false);
			} else expect(omp.tabs.close).not.toHaveBeenCalled();
			expect(omp.sessions.delete.mock.calls).toEqual([paired ? [chat.path, chat.device] : [chat.path]]);
			expect(container.querySelector('[data-bot-chats="ada"]')?.textContent).not.toContain(chat.title);
			expect(
				sessionListFeed("global", chat.device)
					.store.getState()
					.sessions.some(row => row.path === chat.path),
			).toBe(false);
		});

		it.each([false, true])("renames a bot chat on its owner (paired=%s)", async paired => {
			const { w, omp } = await openAda(paired);
			const chat = w.botRows[1]!;
			await rightClick(rowFor(chat.title!), 55, 76);
			await fire(menuItem(translate("sidebar.rename")), "onClick");
			await commitRenameInput(chat.title!, "Renamed");
			expect(omp.sessions.rename.mock.calls).toEqual([
				paired ? [chat.path, "Renamed", chat.device] : [chat.path, "Renamed"],
			]);
		});

		it.each([
			[false, "menu"],
			[true, "menu"],
			[false, "search"],
			[true, "search"],
			[false, "home"],
			[true, "home"],
		] as const)("reads the previous file in the sidebar (paired=%s, via=%s, d7 #881)", async (paired, via) => {
			const { w, omp } = await openAda(paired);
			const ada = w.bots[0]!;
			const old = w.botRows[1]!;
			const current = via === "home" ? ada.home! : "thread_current";
			const messages = vi.fn(async () => []);
			Reflect.set(omp.sessions, "messages", messages);
			act(() => {
				useBotsStore.setState({
					state: {
						bots: [
							{
								...ada,
								sessions: via === "home" ? [current] : [ada.home!, current],
								sessionAliases: { [old.path]: current },
							},
						],
						items: [],
					},
				});
				useTabsStore.setState(({ tabs }) => ({
					tabs: tabs.map(tab =>
						tab.id === "t-bot-open" ? { ...tab, sessionPath: current, title: "Current B" } : tab,
					),
				}));
			});
			const tabs = useTabsStore.getState().tabs;
			if (via === "search") {
				const filter = container.querySelector("[data-sidebar-filter]")!;
				const target = { value: "drifted" };
				await act(async () =>
					reactProps<{ onChange: (event: unknown) => void }>(filter).onChange({ target, currentTarget: target }),
				);
				await flush();
				const hit = container.querySelector("[data-previous-chat] button");
				expect(hit?.getAttribute("data-roving-item")).toContain(old.path);
				expect(hit?.getAttribute("aria-label")).toContain(translate("bots.chats.previous"));
				expect(hit?.getAttribute("aria-label")).toContain("Ada drifted chat");
				const focus = vi.fn();
				Object.assign(hit!, { focus });
				await act(async () =>
					reactProps<{ onKeyDown: (event: unknown) => void }>(filter).onKeyDown({
						key: "Enter",
						nativeEvent: { isComposing: false },
						preventDefault: vi.fn(),
					}),
				);
				expect(focus).toHaveBeenCalledOnce();
				await fire(hit, "onClick");
			} else {
				if (via === "home") {
					const home = container.querySelector('[data-bot-chats="ada"] [data-sidebar-row-menu]')!;
					await fire(home, "onClick");
				} else await rightClick(rowFor("Current B"), 55, 76);
				await fire(menuItem(translate("bots.chats.previous")), "onClick");
			}
			await act(() => vi.dynamicImportSettled());
			expect(messages).toHaveBeenCalledExactlyOnceWith(old.path, ada.device);
			expect(document.querySelector("[data-board-open], [data-board-send]")).toBeNull();
			expect(omp.tabs.spawn).not.toHaveBeenCalled();
			expect(omp.sessions.rename).not.toHaveBeenCalled();
			expect(omp.sessions.delete).not.toHaveBeenCalled();
			expect(useTabsStore.getState().tabs).toBe(tabs);
		});

		const draftInput = () => container.querySelector('[data-bot-chats="ada"] input');
		function typeDraftName(input: TestElement) {
			act(() =>
				reactProps<{ onChange: (event: { target: { value: string } }) => void }>(input).onChange({
					target: { value: "Draft" },
				}),
			);
		}

		async function startDriftedRename(paired: boolean, fromProject = false) {
			const { w, omp } = await openAda(paired);
			const ada = w.bots[0]!;
			const old = w.botRows[1]!;
			const current = "thread_current";
			const moveFeed = () =>
				useBotsStore.setState({
					state: {
						bots: [{ ...ada, sessions: [ada.home!, current], sessionAliases: { [old.path]: current } }],
						items: [],
					},
				});
			const moveTab = () =>
				useTabsStore.setState(({ tabs }) => ({
					tabs: tabs.map(tab =>
						tab.id === "t-bot-open" ? { ...tab, sessionPath: current, title: "Current B" } : tab,
					),
				}));
			if (fromProject) {
				act(() => {
					useBotsStore.setState({ state: { bots: [{ ...ada, sessions: [ada.home!] }], items: [] } });
					moveTab();
				});
				expect(ownList(paired).paths).toContain(old.path);
			}
			await rightClick(rowFor(old.title!), 55, 76);
			await fire(menuItem(translate("sidebar.rename")), "onClick");
			const input = container.querySelector(`input[value="${old.title}"]`)!;
			expect(input).toBeTruthy();
			const typeDraft = () => typeDraftName(input);
			return { omp, ada, input, old, current, moveFeed, moveTab, typeDraft };
		}

		async function blurRenameInput(input: TestElement) {
			await act(async () =>
				reactProps<{ onBlur: (event: { currentTarget: TestElement }) => void }>(input).onBlur({
					currentTarget: input,
				}),
			);
			await flush();
		}

		it.each([false, true])("keeps a rejected sidebar draft for retry (paired=%s, #882)", async paired => {
			const { omp, input, typeDraft } = await startDriftedRename(paired);
			typeDraft();
			omp.sessions.rename.mockRejectedValueOnce(new Error("offline"));
			await blurRenameInput(input);
			expect(draftInput() === input).toBe(true);
			expect(draftInput()?.getAttribute("value")).toBe("Draft");
			await commitRenameInput("Draft", "Saved");
			expect(omp.sessions.rename).toHaveBeenCalledTimes(2);
			expect(draftInput()).toBeNull();
		});

		async function startAutomaticTitle(omp: MockOmp) {
			const pending = Promise.withResolvers<string | null>();
			omp.rpc.commandForTab.mockImplementationOnce(async () => {
				return {
					type: "response",
					command: "regenerate_session_title",
					success: true,
					data: { title: await pending.promise },
				};
			});
			await fire(container.querySelector("[data-auto-title]"), "onClick");
			return (title: string | null) => act(async () => pending.resolve(title));
		}

		it("a late automatic title cannot close another device's editor (#882)", async () => {
			const { omp } = await startDriftedRename(true);
			const finish = await startAutomaticTitle(omp);
			await pressDraftKey("Escape");
			act(() => sessionListFeed("global").store.setState({ sessions: LIST }));
			await rightClick(rowFor("Session /work/alpha/one.jsonl"), 55, 76);
			await fire(menuItem(translate("sidebar.rename")), "onClick");
			const next = container.querySelector(".omp-sidebar-session-rename input")!;
			typeDraftName(next);
			await finish("Old reply");
			expect(container.querySelector(".omp-sidebar-session-rename input") === next).toBe(true);
			expect(next.getAttribute("value")).toBe("Draft");
		});

		it.each([false, true])(
			"leaves a changed bot title alone on untouched blur (paired=%s, d6 #881)",
			async paired => {
				const { omp, input, old, moveFeed, moveTab } = await startDriftedRename(paired);
				act(() => {
					moveTab();
					moveFeed();
				});
				expect(draftInput()?.getAttribute("value")).toBe(old.title);
				await blurRenameInput(input);
				expect(omp.sessions.rename).not.toHaveBeenCalled();
				expect(draftInput()).toBeNull();
				expect(rowFor("Current B")).toBeTruthy();
			},
		);

		it.each([false, true])(
			"leaves a refreshed project title alone on untouched blur (paired=%s, d6 #881)",
			async paired => {
				const { omp, input, old } = await startDriftedRename(paired, true);
				act(() =>
					sessionListFeed("global", old.device).store.setState(({ sessions }) => ({
						sessions: sessions.map(row => (row.path === old.path ? { ...row, title: "Updated" } : row)),
					})),
				);
				expect(input.getAttribute("value")).toBe(old.title);
				await blurRenameInput(input);
				expect(omp.sessions.rename).not.toHaveBeenCalled();
				expect(rowFor("Updated")).toBeTruthy();
			},
		);

		it.each([false, true])(
			"never submits a project draft when the alias removes the row (paired=%s, d6 #881)",
			async paired => {
				const { omp, old, moveFeed, typeDraft } = await startDriftedRename(paired, true);
				typeDraft();
				expect(container.querySelector('input[value="Draft"]')).toBeTruthy();
				act(moveFeed);
				await flush();
				expect(ownList(paired).paths).not.toContain(old.path);
				expect(rowFor("Current B")).toBeTruthy();
				expect(omp.sessions.rename).not.toHaveBeenCalled();
			},
		);

		it.each([false, true])(
			"keeps the draft on the bot row through a confirmed handoff (paired=%s, review #881)",
			async paired => {
				const { omp, ada, input, current, moveFeed, moveTab, typeDraft } = await startDriftedRename(paired);
				typeDraft();
				act(() => {
					moveTab();
					moveFeed();
				});
				expect(draftInput() === input).toBe(true);
				expect(draftInput()?.getAttribute("value")).toBe("Draft");
				await commitRenameInput("Draft", "Saved");
				expect(omp.sessions.rename.mock.calls).toEqual([
					paired ? [current, "Saved", ada.device] : [current, "Saved"],
				]);
			},
		);

		const pressDraftKey = async (key: string) => {
			const input = draftInput()!;
			await act(async () =>
				reactProps<{
					onKeyDown: (event: { key: string; preventDefault: () => void; currentTarget: typeof input }) => void;
				}>(input).onKeyDown({ key, preventDefault: vi.fn(), currentTarget: input }),
			);
		};

		it.each(["blur", "Enter"])("does not submit a draft on %s during automatic naming (#882)", async via => {
			const { omp, input, typeDraft } = await startDriftedRename(true);
			typeDraft();
			omp.sessions.rename.mockRejectedValueOnce(new Error("offline"));
			const finish = await startAutomaticTitle(omp);
			if (via === "blur") await blurRenameInput(input);
			else await pressDraftKey(via);
			expect(draftInput()?.getAttribute("value")).toBe("Draft");
			await finish("Generated");
			expect(omp.sessions.rename).not.toHaveBeenCalled();
			expect(draftInput()).toBeNull();
		});

		it("allows retry of a rejected draft after automatic naming fails (#882)", async () => {
			const { omp, input, typeDraft } = await startDriftedRename(false);
			typeDraft();
			omp.sessions.rename.mockRejectedValueOnce(new Error("offline"));
			const finish = await startAutomaticTitle(omp);
			await blurRenameInput(input);
			await finish(null);
			await pressDraftKey("Enter");
			expect(draftInput()?.getAttribute("value")).toBe("Draft");
			await pressDraftKey("Enter");
			expect(omp.sessions.rename).toHaveBeenCalledTimes(2);
			expect(draftInput()).toBeNull();
		});

		it.each([false, true])(
			"retains a blocked bot draft and allows retry after the tab catches up (paired=%s, d4 #881)",
			async paired => {
				const { omp, ada, input, current, moveFeed, moveTab, typeDraft } = await startDriftedRename(paired);
				typeDraft();
				act(moveFeed);
				await pressDraftKey("Enter");
				expect(omp.sessions.rename).not.toHaveBeenCalled();
				expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("sidebar.renameFailed"));
				expect(draftInput() === input).toBe(true);
				expect(input.getAttribute("value")).toBe("Draft");
				useToastStore.setState({ toasts: [] });
				await blurRenameInput(input);
				expect(useToastStore.getState().toasts).toEqual([]);
				act(moveTab);
				await pressDraftKey("Enter");
				expect(omp.sessions.rename.mock.calls).toEqual([
					paired ? [current, "Draft", ada.device] : [current, "Draft"],
				]);
				expect(draftInput()).toBeNull();
			},
		);

		for (const paired of [false, true]) {
			it.each(["confirmed", "missing", "unregistered"])(
				`routes a drifted file and its bot row consistently (alias=%s) (paired=${paired}, d4 #881)`,
				async phase => {
					const { w, omp } = await openAda(paired);
					const ada = w.bots[0]!;
					const old = w.botRows[1]!;
					const current = "thread_current";
					const linked = phase === "confirmed";
					const bot = {
						...ada,
						sessions: phase === "unregistered" ? [ada.home!] : [ada.home!, current],
						sessionAliases: phase === "missing" ? undefined : { [old.path]: current },
					};
					const openTab = vi.fn(async () => null),
						switchTab = vi.fn(async () => {});
					const original = useTabsStore.getState();
					onTestFinished(() =>
						useTabsStore.setState({ openTab: original.openTab, switchTab: original.switchTab }),
					);
					act(() => {
						useBotsStore.setState({ state: { bots: [bot, w.bots[1]!], items: [] } });
						useTabsStore.setState(({ tabs }) => ({
							openTab,
							switchTab,
							tabs: tabs.map(tab =>
								tab.id === "t-bot-open"
									? { ...tab, sessionPath: current, title: "Current B" }
									: tab.id === "t0"
										? { ...tab, sessionPath: "/s/landing.jsonl" }
										: tab,
							),
						}));
					});
					expect(ownList(paired).paths.includes(old.path)).toBe(!linked);
					const botRows = container.querySelector('[data-bot-chats="ada"]')!;
					expect(
						[...botRows.querySelectorAll('[data-bot-chat="side"]')].filter(row =>
							row.textContent?.includes("Current B"),
						),
					).toHaveLength(1);
					expect(botRows.textContent).not.toContain(old.title);
					const title = linked ? "Current B" : old.title!;
					const path = linked ? current : old.path;
					await fire(rowButton(title), "onClick");
					if (linked) {
						expect(switchTab).toHaveBeenCalledExactlyOnceWith("t-bot-open");
						expect(openTab).not.toHaveBeenCalled();
					} else {
						expect(openTab).toHaveBeenCalledExactlyOnceWith(
							expect.objectContaining({ sessionPath: path, ...(paired ? { device: ada.device } : {}) }),
						);
						expect(switchTab).not.toHaveBeenCalled();
					}
					await rightClick(rowFor(title), 55, 76);
					await fire(menuItem(translate("sidebar.rename")), "onClick");
					await commitRenameInput(title, "Saved");
					expect(omp.sessions.rename.mock.calls).toEqual([paired ? [path, "Saved", ada.device] : [path, "Saved"]]);
					const deleteRow = linked
						? rowFor(title)
						: container.querySelector(`[${paired ? "data-device-session" : "data-session-path"}="${path}"]`);
					await rightClick(deleteRow, 55, 76);
					await fire(menuItem(translate("common.delete")), "onClick");
					const label = translate(linked ? "bots.chats.delete" : "common.delete");
					await fire(
						[...document.querySelectorAll('[role="dialog"] button')].find(b => b.textContent?.trim() === label) ??
							null,
						"onClick",
					);
					expect(omp.sessions.delete.mock.calls).toEqual([paired ? [path, ada.device] : [path]]);
					if (!linked) expect(omp.tabs.close).not.toHaveBeenCalled();
				},
			);

			it.each(["tab", "feed", "settled"])(
				`closes the live tab with the old file still listed (%s, ${paired ? "paired" : "local"}) (#881)`,
				async phase => {
					const { w, omp } = await openAda(paired);
					const ada = w.bots[0]!;
					const prev = w.botRows[1]!;
					const path = "thread_live";
					act(() => {
						if (phase !== "tab")
							useBotsStore.setState({
								state: {
									bots: [{ ...ada, sessions: [ada.home!, path], sessionAliases: { [prev.path]: path } }],
									items: [],
								},
							});
						if (phase !== "feed")
							useTabsStore.setState(({ tabs }) => ({
								tabs: tabs.map(tab =>
									tab.id === "t-bot-open"
										? { ...tab, sessionPath: path, title: phase === "tab" ? "Live" : prev.title! }
										: tab,
								),
							}));
					});
					await rightClick(rowFor(phase === "tab" ? "Live" : prev.title!), 55, 76);
					expect(menuItemLabels()).toContain(translate("sidebar.menu.closeSession"));
					await fire(menuItem(translate("sidebar.menu.closeSession")), "onClick");
					expect(omp.tabs.close).toHaveBeenCalledWith("t-bot-open", undefined, { rejectIfBusy: true });
					expect(omp.sessions.delete).not.toHaveBeenCalled();
				},
			);

			it.each(["menu", "confirm"])(
				`blocks stale %s actions while the tab is ahead of the feed (paired=${paired}, #882)`,
				async phase => {
					const { w, omp } = await openAda(paired);
					const old = w.botRows[1]!;
					await rightClick(rowFor(old.title!), 55, 76);
					if (phase === "confirm") await fire(menuItem(translate("common.delete")), "onClick");
					act(() =>
						useTabsStore.setState(({ tabs }) => ({
							tabs: tabs.map(tab => (tab.id === "t-bot-open" ? { ...tab, sessionPath: "thread_new" } : tab)),
						})),
					);
					if (phase === "confirm") await confirmRowDelete();
					else await fire(menuItem(translate("common.delete")), "onClick");
					expect(document.querySelector('[role="dialog"]')).toBeNull();
					expect(omp.tabs.close).not.toHaveBeenCalled();
					expect(omp.sessions.delete).not.toHaveBeenCalled();
				},
			);

			it(`does not close a reused tab from the old bot menu (paired=${paired}, review #881)`, async () => {
				const { w } = await openAda(paired);
				const ada = w.bots[0]!;
				const tab = {
					id: "reuse",
					cwd: ada.folder,
					device: ada.device,
					sessionPath: "thread_old",
					title: "Old lane",
					kind: "agent",
					status: "ready",
					unreadDone: false,
				} as const;
				act(() => useTabsStore.setState(({ tabs }) => ({ tabs: [...tabs, tab] })));
				await rightClick(rowFor(tab.title), 55, 76);
				expect(menuItemLabels()).toContain(translate("sidebar.menu.closeSession"));
				act(() =>
					useTabsStore.setState(({ tabs }) => ({
						tabs: tabs.map(row =>
							row.id === tab.id ? { ...tab, sessionPath: "thread_new", title: "New lane" } : row,
						),
					})),
				);
				expect(menuItemLabels()).not.toContain(translate("sidebar.menu.closeSession"));
			});
			it.each(botHandoffs)(
				`routes the bot row on ${paired ? "the peer" : "this computer"} ($phase, aliases=$aliases) (#881)`,
				async state => {
					const { w, omp } = await openAda(paired);
					const { apply, target, owner } = handoff(w.bots[0]!, state);
					const { device } = target;
					const { live, blocked } = state;
					act(apply);
					const copy = stubClipboard();
					const row = () => rowFor("Switching");
					expect(row().hasAttribute("data-pickable")).toBe(false);
					const original = useTabsStore.getState();
					const switchTab = vi.fn(async () => {});
					const openTab = vi.fn(async () => null);
					act(() => useTabsStore.setState({ switchTab, openTab }));
					try {
						await fire(rowButton("Switching"), "onClick");
						if (blocked) {
							expect(switchTab).not.toHaveBeenCalled();
							expect(openTab).toHaveBeenCalledExactlyOnceWith(
								expect.objectContaining({ sessionPath: state.listed }),
							);
						} else {
							expect(switchTab).toHaveBeenCalledWith("handoff");
							expect(openTab).not.toHaveBeenCalled();
						}
					} finally {
						act(() => useTabsStore.setState({ switchTab: original.switchTab, openTab: original.openTab }));
					}
					expect(omp.tabs.spawn).not.toHaveBeenCalled();
					await rightClick(row(), 55, 76);
					expect
						.soft(menuItemLabels())
						.toEqual([
							translate("sidebar.menu.closeSession"),
							translate("sidebar.rename"),
							translate("sidebar.menu.copyTitle"),
							translate("common.delete"),
						]);
					await fire(menuItem(translate("sidebar.menu.copyTitle")), "onClick");
					expect(copy).toHaveBeenCalledWith("Switching");
					await rightClick(row(), 55, 76);
					await fire(menuItem(translate("sidebar.rename")), "onClick");
					await commitRenameInput("Switching", "Renamed");
					expect(omp.sessions.rename.mock.calls).toEqual(
						blocked ? [] : [paired ? [live, "Renamed", device] : [live, "Renamed"]],
					);
					if (blocked) {
						expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("sidebar.renameFailed"));
						expect(draftInput()?.getAttribute("value")).toBe("Renamed");
						await pressDraftKey("Escape");
						expect(draftInput()).toBeNull();
					}
					await rightClick(row(), 55, 76);
					await fire(menuItem(translate("common.delete")), "onClick");
					if (blocked) {
						expect(useToastStore.getState().toasts.at(-1)?.message).toBe(translate("bots.chats.deleteFailed"));
						expect(omp.tabs.close).not.toHaveBeenCalled();
						expect(omp.sessions.delete).not.toHaveBeenCalled();
						return;
					}
					await fire(
						[...document.body.querySelectorAll('[role="dialog"] button')].find(
							button => button.textContent === translate("bots.chats.delete"),
						) ?? null,
						"onClick",
					);
					expect.soft(omp.tabs.close).toHaveBeenCalledWith("handoff", undefined, { rejectIfBusy: true });
					expect(omp.sessions.delete.mock.calls).toEqual([[live, device, owner]]);
				},
			);
		}

		it.each(["local", "web", "paired"].flatMap(view => [false, true].map(home => ({ view, home }))))(
			"opens B when an agent separately reopened A ($view, home=$home, d14 #881)",
			async ({ view, home }) => {
				if (view === "web") setWebScreen("web");
				const paired = view === "paired";
				const { w } = await openAda(paired);
				const ada = w.bots[0]!;
				const old = w.botRows[1]!;
				const current = w.botRows[2]!;
				const bot = {
					...ada,
					home: home ? current.path : ada.home,
					sessions: [current.path],
					sessionAliases: { [old.path]: current.path },
				};
				const original = useTabsStore.getState();
				const openTab = vi.fn(async () => null);
				const switchTab = vi.fn(async () => {});
				const runtime = vi.spyOn(web, "webRuntime");
				onTestFinished(() => {
					runtime.mockRestore();
					useTabsStore.setState({ openTab: original.openTab, switchTab: original.switchTab });
				});
				if (view === "web") vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({ grants: () => [] });
				act(() => {
					useTabsStore.setState(({ tabs }) => ({
						openTab,
						switchTab,
						tabs: [{ ...tabs[0]!, sessionPath: "/s/landing.jsonl" }],
					}));
					useBotsStore.setState({ state: { bots: [bot], items: [] } });
					useTabsStore.getState().applyTabStatus({
						tabId: "agent-reopened",
						openedBy: "t0",
						agentOpened: true,
						sessionPath: old.path,
						cwd: old.cwd,
						device: bot.device,
						kind: "agent",
						status: "ready",
					});
				});
				const button = home
					? container.querySelector('[data-bot-chats="ada"] [data-bot-chat="home"] button')
					: rowButton(current.title!);
				await fire(button, "onClick");
				expect.soft(switchTab).not.toHaveBeenCalled();
				const target = paired && home ? { botHome: { id: bot.id, rotate: false } } : { sessionPath: current.path };
				expect(openTab).toHaveBeenCalledExactlyOnceWith(
					expect.objectContaining({ ...target, ...(paired ? { device: bot.device } : {}) }),
				);
			},
		);

		it("closes an unsaved bot tab without sending a tab id to session deletion", async () => {
			const { omp } = await openAda(false);
			await rightClick(rowFor("Ada new chat tab"), 55, 76);
			expect(menuItemLabels()).toEqual([
				translate("sidebar.menu.closeSession"),
				translate("sidebar.menu.copyTitle"),
			]);
			await fire(menuItem(translate("sidebar.menu.closeSession")), "onClick");
			expect(omp.tabs.close).toHaveBeenCalledWith("t-bot-new", undefined, { rejectIfBusy: true });
			expect(omp.sessions.delete).not.toHaveBeenCalled();
		});

		it.each([
			[false, false],
			[false, true],
			[true, true],
		])("protects the sidebar Home menu (paired=%s, missing=%s)", async (paired, missing) => {
			await mountWorld("darwin", paired, missing);
			await act(async () => useBotsView.getState().setOpen("ada", true));
			if (paired) await act(() => vi.dynamicImportSettled());
			expect(
				await rightClick(container.querySelector('[data-bot-chats="ada"] [data-bot-chat="home"]'), 28, 34),
			).toBe(true);
			expect(menuItemLabels()).toEqual([translate("sidebar.menu.copyTitle")]);
		});

		it.each(["local", "paired", "phone"])(
			"pins a host-resolved Home when the catalog omits its session on %s",
			async view => {
				if (view === "phone") setWebScreen(view);
				const paired = view === "paired";
				const { w } = await mountWorld("win32", paired, true);
				const bot = w.bots[0]!;
				await act(async () => useBotsView.getState().setOpen(bot.id, true));
				if (paired) await act(() => vi.dynamicImportSettled());
				const rows = container.querySelector('[data-bot-chats="ada"]')!;
				expect(rows.querySelectorAll('[data-bot-chat="home"]')).toHaveLength(1);
				expect(rows.querySelector("[data-list-row-title]")?.textContent).toBe(
					translate("bots.chats.homeOf", { name: "Ada" }),
				);
				expect(rows.textContent).toContain("Ada drifted chat");
				const open = vi.spyOn(useTabsStore.getState(), "openTab").mockResolvedValue("home");
				try {
					await fire(rows.querySelector('[data-bot-chat="home"] button'), "onClick");
					expect(open).toHaveBeenCalledWith(
						expect.objectContaining({
							cwd: bot.folder,
							botHome: { id: bot.id, rotate: false },
							...(paired && { device: bot.device }),
						}),
					);
				} finally {
					open.mockRestore();
				}
			},
		);

		it.each(["web", "phone"] as const)(
			"targets B from both surfaces when the catalog still lists only A on %s (d9 #881)",
			async view => {
				setWebScreen(view);
				const history = window.history;
				Object.assign(window, {
					history: { pushState: vi.fn(), back: () => window.dispatchEvent(new Event("popstate")) },
				});
				const old = session("/s/a.jsonl", "/repo", { sessionRef: "/s/a.jsonl", title: "Earlier" });
				const current = "/s/b.jsonl";
				const bot = botOf({
					id: "ada",
					name: "Ada",
					folder: "/bots/ada",
					home: "/s/home.jsonl",
					sessions: ["/s/home.jsonl", current],
					sessionAliases: { [old.path]: current },
				});
				const omp = installMockOmp([old]);
				seedStores();
				useTabsStore.setState(({ tabs }) => ({ tabs: [{ ...tabs[0]!, sessionPath: "/s/other.jsonl" }] }));
				const { available } = useBotsFeature.getState();
				const command = vi.spyOn(useBotsStore.getState(), "command").mockResolvedValue({} as never);
				const runtime = vi.spyOn(web, "webRuntime");
				onTestFinished(() => {
					Object.assign(window, { history });
					useBotsFeature.setState({ available });
					command.mockRestore();
					runtime.mockRestore();
				});
				useBotsFeature.setState({ available: true });
				useBotsStore.setState({ state: { bots: [bot], items: [] } });
				useBotsView.getState().setOpen(bot.id, true);
				await mount(
					<>
						<Sidebar />
						<BotChats bot={bot} />
					</>,
				);
				vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({ grants: () => [] });
				const row = () => container.querySelector(`[data-bot-chats="ada"] [data-session-path="${current}"]`);
				// Check the outgoing request without opening a tab for the following actions.
				omp.tabs.spawn.mockResolvedValueOnce(null);
				await fire(row()!.querySelector("button"), "onClick");
				expect
					.soft(omp.tabs.spawn)
					.toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ sessionPath: current, cwd: bot.folder }));
				await rightClick(container.querySelector('[data-bot-chats-panel] [data-bot-chat="side"]'), 30, 50);
				await fire(menuItem(translate("bots.chats.setHome")), "onClick");
				expect(command).toHaveBeenCalledExactlyOnceWith({
					action: "update",
					id: bot.id,
					device: null,
					home: current,
				});
				await openRowMenu(row());
				await fire(menuItem(translate("sidebar.rename")), "onClick");
				await commitRenameInput(old.title!, "Renamed");
				expect(omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(current, "Renamed");
				await openRowMenu(row());
				await fire(menuItem(translate("common.delete")), "onClick");
				await fire(
					[...document.body.querySelectorAll('[role="dialog"] button')].find(
						button => button.textContent === translate("bots.chats.delete"),
					) ?? null,
					"onClick",
				);
				expect(omp.sessions.delete).toHaveBeenCalledExactlyOnceWith(current);
			},
		);

		it.each(
			["jsonl", "native"].flatMap(kind =>
				[false, true].flatMap(listed => ["AB", "BA"].map(order => ({ kind, listed, order }))),
			),
		)("uses the direct B tab over its alias ($kind, B listed=$listed, order=$order, d10 #881)", async state => {
			const native = state.kind === "native";
			const a = native ? "thread_a" : "/s/a.jsonl";
			const b = native ? "thread_b" : "/s/b.jsonl";
			const bot = botOf({
				id: "ada",
				name: "Ada",
				folder: "/bots/ada",
				home: "thread_home",
				sessions: ["thread_home", b],
				sessionAliases: { [a]: b },
			});
			const old = session(a, bot.folder, { title: "Earlier A" });
			const current = session(b, bot.folder, { title: "Current B" });
			const omp = installMockOmp(state.listed ? [old, current] : [old]);
			seedStores();
			const { available } = useBotsFeature.getState();
			const { switchTab, closeTab, tabs } = useTabsStore.getState();
			onTestFinished(() => {
				useBotsFeature.setState({ available });
				useTabsStore.setState({ switchTab, closeTab });
			});
			useBotsFeature.setState({ available: true });
			useBotsStore.setState({ state: { bots: [bot], items: [] } });
			useBotsView.getState().setOpen(bot.id, true);
			const focus = vi.fn(async () => {});
			const close = vi.fn(async () => {});
			useTabsStore.setState({ switchTab: focus, closeTab: close });
			const backend = { kind: "provider_cli", provider: "codex" } as const;
			const running = (path: string) => {
				const live = (row: SessionInfo) => ({
					id: row.path === b ? "tab-b" : "tab-a",
					cwd: bot.folder,
					kind: "agent" as const,
					status: row.path === path ? ("running" as const) : ("ready" as const),
					title: row.title!,
					sessionPath: row.path,
					unreadDone: false,
					...(native && { backend, resumeHandle: { backend, nativeId: row.path } }),
				});
				const pair = (state.order === "AB" ? [old, current] : [current, old]).map(live);
				useTabsStore.setState({ tabs: [...tabs, ...pair] });
				setSummaries(pair.map(tab => summary(tab.sessionPath, { tabId: tab.id, status: tab.status })));
			};
			running(b);
			await mount(
				<>
					<Sidebar />
					<BotChats bot={bot} />
				</>,
			);
			const row = () => document.querySelector(`[data-bot-chats="ada"] [data-session-path="${b}"]`)!;
			const panel = () => container.querySelector('[data-bot-chats-panel] [data-bot-chat="side"]')!;
			expect.soft(panel().textContent).toContain("Current B");
			expect(panel().textContent).toContain(translate("bots.chats.replying"));
			expect(row().getAttribute("data-signal")).toBe("running");
			expect(slotOf(row())).toBe("turn");
			await fire(row().querySelector("button"), "onClick");
			await fire(panel().querySelector("button"), "onClick");
			expect.soft(focus.mock.calls).toEqual([["tab-b"], ["tab-b"]]);
			await openRowMenu(row());
			expect(menuItem(translate("sidebar.menu.closeSession")).getAttribute("aria-disabled")).toBe("true");
			expect(menuItem(translate("common.delete")).getAttribute("aria-disabled")).toBe("true");
			await pressEscape();
			act(() => running(a));
			expect(panel().textContent).toContain(translate("bots.chats.open"));
			expect(row().getAttribute("data-signal")).toBeNull();
			expect(slotOf(row())).not.toBe("turn");
			await openRowMenu(row());
			await fire(menuItem(translate("sidebar.menu.closeSession")), "onClick");
			expect(close.mock.calls).toEqual([["tab-b", undefined, { notifyRefusal: true, rejectIfBusy: true }]]);
			useTabsStore.setState({ closeTab });
			await openRowMenu(row());
			await fire(menuItem(translate("sidebar.rename")), "onClick");
			await commitRenameInput("Current B", "New B");
			expect(omp.sessions.rename).toHaveBeenCalledExactlyOnceWith(b, "New B");
			await openRowMenu(row());
			await fire(menuItem(translate("common.delete")), "onClick");
			await fire(
				[...document.body.querySelectorAll('[role="dialog"] button')].find(
					button => button.textContent === translate("bots.chats.delete"),
				) ?? null,
				"onClick",
			);
			expect(omp.tabs.close.mock.calls).toEqual([["tab-b", undefined, { rejectIfBusy: true }]]);
			expect(omp.sessions.delete.mock.calls).toEqual([
				native ? [b, undefined, { backend, resumeHandle: { backend, nativeId: b } }] : [b],
			]);
			expect(useTabsStore.getState().tabs.map(tab => tab.sessionPath)).toContain(a);
		});

		it("keeps devices, bot groups and bots in the drawer's list, never on its rail (#1025)", async () => {
			installMockOmp([]);
			seedStores();
			const bots = ["ada", "solo"].map(id => botOf({ id, name: id, folder: `/bots/${id}` }));
			const room: Room = {
				id: "crew",
				name: "Crew",
				members: ["ada"],
				replyMode: "all",
				createdAt: "2026-12-25T00:00:00.000Z",
				messages: [],
				lastSeq: 0,
				seen: {},
				threads: {},
			};
			const { available } = useBotsFeature.getState();
			onTestFinished(() => {
				useBotsFeature.setState({ available });
				useBotsView.getState().reset();
				useUiStore.setState({ destination: "session", sidebarVisible: true });
			});
			useBotsFeature.setState({ available: true });
			useBotsStore.setState({ state: { bots, items: [], rooms: [room] } });
			applyHosts([{ deviceId: "dev-studio", name: "studio", state: "online" }]);
			useUiStore.setState({ sidebarVisible: true });
			await mount(<Sidebar drawer rail />);
			// linkedom has no scrolling.
			const scrollTo = vi.fn();
			Object.assign(container.querySelector(".omp-sidebar-list")!, { scrollTo });
			const rail = container.querySelector("[data-app-rail]")!;
			expect(
				[...rail.querySelectorAll(".omp-app-rail-slot > button")].map(
					button => button.getAttribute("data-app-rail-item") ?? "help",
				),
			).toEqual(["sessions", "board", "questions", "stats", "more", "settings", "help"]);
			const listed = () =>
				[
					'[data-bot-group-row="crew"]',
					'[data-sidebar-bots] [data-bot-row="solo"]',
					"[data-sidebar-local-device]",
					'[data-sidebar-device="dev-studio"]',
				].map(selector => container.querySelector(selector) !== null);
			expect(listed()).toEqual([true, true, true, true]);

			// Sessions shows the whole list again from its top and leaves the drawer open.
			const sessions = rail.querySelector('[data-app-rail-item="sessions"]');
			const search = container.querySelector("[data-sidebar-filter]")!;
			await act(async () =>
				reactProps<{ onChange: (e: unknown) => void }>(search).onChange({
					target: { value: "solo" },
					currentTarget: { value: "solo" },
				}),
			);
			expect(listed()[0]).toBe(false);
			await fire(sessions, "onClick");
			expect(listed()).toEqual([true, true, true, true]);
			expect(scrollTo).toHaveBeenLastCalledWith(0, 0);
			expect(useUiStore.getState()).toMatchObject({ destination: "session", sidebarVisible: true });

			// Over a page the rail names the page, and Sessions goes back to the sessions.
			await act(async () => useUiStore.setState({ destination: "insights" }));
			expect(sessions?.getAttribute("aria-current")).toBeNull();
			expect(rail.querySelector('[data-app-rail-item="stats"]')?.getAttribute("aria-current")).toBe("page");
			await fire(sessions, "onClick");
			expect(useUiStore.getState()).toMatchObject({ destination: "session", sidebarVisible: true });
			expect(sessions?.getAttribute("aria-current")).toBe("page");
		});

		async function nativeBotList() {
			const omp = installMockOmp([]);
			seedStores();
			const bot = botOf({
				id: "ada",
				name: "Ada",
				folder: "/managed/ada",
				home: "thread_home",
				sessions: ["thread_home", "thread_side"],
			});
			const { available } = useBotsFeature.getState();
			onTestFinished(() => useBotsFeature.setState({ available }));
			useBotsFeature.setState({ available: true });
			useBotsStore.setState({ state: { bots: [bot], items: [] } });
			useBotsView.getState().setOpen(bot.id, true);
			await mount(<Sidebar />);
			await act(() => vi.dynamicImportSettled());
			return { omp, bot };
		}

		it("opens the selected saved native side chat on a phone through its bot (#881)", async () => {
			setWebScreen("phone");
			const { omp, bot } = await nativeBotList();
			const runtime = vi.spyOn(web, "webRuntime");
			onTestFinished(() => {
				runtime.mockRestore();
			});
			vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({ grants: () => [] });
			await fire(
				container.querySelector('[data-bot-chats="ada"] [data-session-path="thread_side"] button'),
				"onClick",
			);
			expect(omp.tabs.spawn).toHaveBeenCalledExactlyOnceWith(
				expect.objectContaining({ sessionPath: "thread_side", botHome: { id: bot.id, rotate: false } }),
			);
			expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		});

		it("uses a known native ID for an empty path and keeps an unrelated unsaved chat (#881)", async () => {
			const { bot } = await nativeBotList();
			const tab = {
				id: "moving",
				cwd: bot.folder,
				botChatId: bot.id,
				kind: "agent" as const,
				status: "starting" as const,
				unreadDone: false,
				accountId: "one",
			};
			act(() =>
				useTabsStore.setState(({ tabs }) => ({
					tabs: [...tabs, { ...tab, sessionPath: "thread_side" }, { ...tab, id: "fresh", title: "Separate" }],
				})),
			);
			const paths = () =>
				[...container.querySelectorAll('[data-bot-chats="ada"] [data-session-path]')].map(row =>
					row.getAttribute("data-session-path"),
				);
			act(() => useTabsStore.getState().applyTabStatus({ ...tab, tabId: tab.id, sessionPath: null }));
			expect(paths().sort()).toEqual(["tab:fresh", "tab:moving", "thread_side"]);
			act(() =>
				useTabsStore.getState().applyTabStatus({
					...tab,
					tabId: tab.id,
					accountId: "two",
					sessionPath: null,
					sessionId: "thread_side",
				}),
			);
			expect(paths().sort()).toEqual(["tab:fresh", "thread_side"]);
			act(() =>
				useTabsStore
					.getState()
					.applyTabStatus({ ...tab, tabId: tab.id, accountId: "two", sessionPath: "thread_next" }),
			);
			expect(paths().sort()).toEqual(["tab:fresh", "thread_next", "thread_side"]);
			act(() =>
				useBotsStore.setState({
					state: {
						bots: [
							{ ...bot, sessions: [bot.home!, "thread_next"], sessionAliases: { thread_side: "thread_next" } },
						],
						items: [],
					},
				}),
			);
			expect(paths().sort()).toEqual(["tab:fresh", "thread_next"]);
		});

		it("keeps a live Direct API bot chat and its working and approval badges in Bots with an owner catalog", async () => {
			const omp = installMockOmp([]);
			omp.sessions.listShared = async () => ({
				version: "owner.1",
				sources: { stock: true, native: true, live: true },
				sessions: [],
			});
			seedStores();
			const cwd = "/managed/ada";
			const path = "direct:0854b389-6c6a-461a-ba3c-0bd8dd7f58bc";
			useTabsStore.setState(({ tabs }) => ({
				tabs: [
					...tabs,
					{
						id: "native",
						cwd,
						title: "Ada chat",
						sessionPath: path,
						botChatId: "ada",
						backend: { kind: "direct_api", provider: "open_ai" },
						status: "running",
						kind: "chat",
						unreadDone: false,
					},
				],
			}));
			const { available } = useBotsFeature.getState();
			onTestFinished(() => useBotsFeature.setState({ available }));
			useBotsFeature.setState({ available: true });
			useBotsStore.setState({ state: { bots: [botOf({ id: "ada", name: "Ada", folder: cwd })], items: [] } });
			useBotsView.getState().setOpen("ada", true);
			setSummaries([summary(path, { cwd, tabId: "native", status: "running" })]);
			await mount(<Sidebar />);
			expect(sessionListFeed("global").store.getState().ownerCatalog).toBe(true);
			const entry = () => container.querySelector('[data-bot-entry="ada"]');
			expect(entry()?.querySelector('[data-bot-line="working"]')).not.toBeNull();
			expect(container.querySelector(`[data-bot-chats="ada"] [data-session-path="${path}"]`)).not.toBeNull();
			await act(async () =>
				setSummaries([summary(path, { cwd, tabId: "native", status: "running", ask: "approval" })]),
			);
			expect(entry()?.querySelector('[data-bot-line="waiting"]')?.textContent).toContain(
				translate("attention.approval"),
			);
			expect(ownList(false).paths).not.toContain(path);
		});

		it.each([
			["darwin", true],
			["win32", true],
			["darwin", false],
			["win32", false],
		] as const)(
			"on a %s computer (paired=%s), saved and open bot chats, folder or loose",
			async (platform, paired) => {
				const { w } = await mountWorld(platform, paired);
				expectNoBotRows(w, paired);
				await act(async () => useBotsView.getState().setOpen("ada", true));
				if (paired) await act(() => vi.dynamicImportSettled());
				const rows = container.querySelector('[data-bot-chats="ada"]')!;
				expect(rows.querySelectorAll('[data-bot-chat="home"]')).toHaveLength(1);
				expect(rows.querySelector("[data-list-row-title]")?.textContent).toContain(translate("bots.chats.home"));
				expect(rows.textContent).not.toContain("Ada home chat");
			},
		);

		it.each([false, true])(
			"also while Hide paused hides a paused bot and while a filter leaves the bot out (paired=%s)",
			async paired => {
				const { w } = await mountWorld("win32", paired);
				await act(async () => {
					useBotsStore.setState({ state: { bots: w.bots.map(bot => ({ ...bot, paused: true })), items: [] } });
					useBotsView.getState().setHidePaused(true);
				});
				onTestFinished(() => useBotsView.getState().setHidePaused(false));
				expectNoBotRows(w, paired);
				await act(async () => useBotsView.getState().setHidePaused(false));
				// A filter that finds a bot's chat by its title but not the bot by its name.
				const filter = container.querySelector("[data-sidebar-filter]");
				if (!filter) throw new Error("Missing sidebar filter");
				await act(async () =>
					reactProps<{ onChange: (e: unknown) => void }>(filter).onChange({
						target: { value: "chat" },
						currentTarget: { value: "chat" },
					}),
				);
				const list = ownList(paired);
				for (const row of w.botRows) expect(list.paths).not.toContain(row.path);
				expect(list.paths).toContain(w.regularChat.path);
				// Hiding Bots also hides their chats.
				await act(async () => useSidebarFolds.getState().setNavHidden("bots", true));
				onTestFinished(() => useSidebarFolds.getState().setNavHidden("bots", false));
				expect(ownList(paired).paths).not.toContain(w.botRows[0]?.path);
			},
		);
	});

	it("exits Settings and other non-chat pages when clicking an already-open active or background session (including path aliases)", async () => {
		const chatA = session("/private/var/sessions/chat-a.jsonl", "/work/a", { id: "s-a", title: "Chat A" });
		const chatB = session("C:\\Users\\Alice\\.omp\\chat-b.jsonl", "C:\\Users\\Alice\\proj", {
			id: "s-b",
			title: "Chat B",
		});
		const omp = installMockOmp([
			{ ...chatA, path: "/var/sessions/chat-a.jsonl" },
			{ ...chatB, path: "c:/users/alice/.omp/chat-b.jsonl" },
		]);
		omp.rpc.commandForTab.mockImplementation(async (id, request) => {
			const type = request && typeof request === "object" && "type" in request ? request.type : undefined;
			const data =
				type === "get_state"
					? { sessionId: id, isStreaming: false, todoPhases: [] }
					: type === "get_transcript_page"
						? { messages: [], total: 0 }
						: undefined;
			return { type: "response", command: type, success: data !== undefined, data };
		});
		seedStores();
		useTabsStore.setState({
			tabs: [
				{ id: "t-a", cwd: chatA.cwd, status: "ready", kind: "agent", sessionPath: chatA.path, unreadDone: false },
				{ id: "t-b", cwd: chatB.cwd, status: "ready", kind: "agent", sessionPath: chatB.path, unreadDone: false },
			],
			activeTabId: "t-b",
		});
		useSidebarFolds.getState().setGroupsFolded([chatA.cwd, chatB.cwd], false);
		await mount(<Sidebar />);

		const rowA = container.querySelector('[data-session-path="/var/sessions/chat-a.jsonl"] button');
		const rowB = container.querySelector('[data-session-path="c:/users/alice/.omp/chat-b.jsonl"] button');
		expect(rowA).not.toBeNull();
		expect(rowB).not.toBeNull();

		// 1) Active session -> navigate to Settings -> click same active session (matched via Windows case/slash alias):
		//    exits Settings, stays on t-b, does NOT spawn a duplicate or toast any error.
		act(() => useUiStore.getState().openSettings("general"));
		expect(useUiStore.getState().destination).toBe("settings");
		omp.tabs.spawn.mockClear();
		omp.tabs.openBotChat.mockClear();
		useToastStore.setState({ toasts: [] });
		await fire(rowB, "onClick");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("t-b");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);

		// 2) Active session -> navigate to Question Inbox (another non-chat destination) -> click same active session:
		act(() => useUiStore.getState().openDestination("questions"));
		expect(useUiStore.getState().destination).toBe("questions");
		await fire(rowB, "onClick");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("t-b");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);

		// 3) Chat A & Chat B open -> navigate to Settings -> click Chat A (background tab, matched via /private/var alias):
		//    exits Settings, switches to t-a cleanly with zero spawn/error.
		act(() => useUiStore.getState().openSettings("general"));
		expect(useUiStore.getState().destination).toBe("settings");
		await fire(rowA, "onClick");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("t-a");
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("exits Settings and a bot's tab when clicking an already-open bot chat in the sidebar without triggering bot-chat-occupied", async () => {
		const home = session("/bots/ada/home.jsonl", "/bots/ada", { id: "ada-home", title: "Home" });
		const other = session("/work/other.jsonl", "/work", { id: "other-s", title: "Other" });
		const bot = {
			id: "ada",
			name: "Ada",
			folder: "/bots/ada",
			home: home.path,
			sessions: [home.path],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: 7,
			createdAt: home.created,
		};
		const omp = installMockOmp([home, other]);
		omp.rpc.commandForTab.mockImplementation(async (id, request) => {
			const type = request && typeof request === "object" && "type" in request ? request.type : undefined;
			const data =
				type === "get_state"
					? { sessionId: id, isStreaming: false, todoPhases: [] }
					: type === "get_transcript_page"
						? { messages: [], total: 0 }
						: undefined;
			return { type: "response", command: type, success: data !== undefined, data };
		});
		seedStores();
		const { available } = useBotsFeature.getState();
		onTestFinished(() => useBotsFeature.setState({ available }));
		useBotsFeature.setState({ available: true });
		useBotsStore.setState({ state: { bots: [bot], items: [] } });
		useTabsStore.setState({
			tabs: [
				{ id: "t-bot", cwd: bot.folder, status: "ready", kind: "agent", sessionPath: home.path, unreadDone: false },
				{
					id: "t-other",
					cwd: other.cwd,
					status: "ready",
					kind: "agent",
					sessionPath: other.path,
					unreadDone: false,
				},
			],
			activeTabId: "t-bot",
		});
		// The Home this window already owns is focused at once, with no host `openBotChat` round trip (#160); were the
		// host asked anyway, it would answer "owned", which must never reach the person.
		omp.tabs.openBotChat.mockResolvedValue({ tabId: null, refusal: "owned", ownerTabId: "t-bot" });
		await mount(<Sidebar />);

		const botRow = container.querySelector('[data-bot-row="ada"]');
		expect(botRow).not.toBeNull();

		// Active bot chat -> Settings -> click Ada bot row -> exits Settings, stays on t-bot, zero error.
		act(() => useUiStore.getState().openSettings("general"));
		expect(useUiStore.getState().destination).toBe("settings");
		omp.tabs.openBotChat.mockClear();
		useToastStore.setState({ toasts: [] });
		await fire(botRow, "onClick");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("t-bot");
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);

		// Background bot chat (active is t-other) -> Ada's own tab -> click Ada bot row -> leaves that tab, switches to t-bot.
		act(() => {
			useTabsStore.setState({ activeTabId: "t-other" });
			openBotPage("ada");
		});
		expect(useUiStore.getState().destination).toBe("tab");
		await fire(botRow, "onClick");
		expect(useUiStore.getState().destination).toBe("session");
		expect(useTabsStore.getState().activeTabId).toBe("t-bot");
		expect(omp.tabs.openBotChat).not.toHaveBeenCalled();
		expect(omp.tabs.spawn).not.toHaveBeenCalled();
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	// The nightly's `no-loading`: the strip showed last run's tab in the window's first frame while its row read as not
	// selected until main's list came some frames later (#1040).
	it.each([undefined, "dev-studio"])(
		"selects the row of last run's focused tab before main's list replaces it (device=%s)",
		async device => {
			const target = session("/work/alpha/last.jsonl", "/work/alpha", { id: "s-last", title: "Last", device });
			const omp = installMockOmp([]);
			omp.sessions.list.mockImplementation(async (_scope, host) => (host === device ? [target] : []));
			seedStores();
			if (device) pairHost("online");
			// Hiding asleep sessions keeps the current one, and the picture's row is the current one.
			useSidebarPrefs.setState({ hideSleeping: true });
			useTabsStore.setState({
				tabs: [
					{
						id: "t-ghost",
						cwd: target.cwd,
						status: "starting",
						kind: "agent",
						sessionPath: target.path,
						sessionId: target.id,
						ghost: true,
						unreadDone: false,
						...(device ? { device } : {}),
					},
				],
				activeTabId: "t-ghost",
			});
			await mount(<Sidebar />);

			const attribute = device ? "data-device-session" : "data-session-path";
			const selected = [...container.querySelectorAll(`[${attribute}][data-current]`)];
			expect(selected.map(row => row.getAttribute(attribute))).toEqual([target.path]);
			expect(selected[0]?.getAttribute("data-active")).toBe("true");
		},
	);

	it("opens a session backed only by a ghost placeholder tab instead of no-oping on switchTab", async () => {
		const target = session("/work/alpha/ghosted.jsonl", "/work/alpha", { id: "s-ghosted", title: "Ghosted" });
		const active = session("/work/alpha/live.jsonl", "/work/alpha", { id: "s-live", title: "Live" });
		const omp = installMockOmp([active, target]);
		seedStores();
		useTabsStore.setState({
			tabs: [
				{
					id: "t-live",
					cwd: active.cwd,
					status: "ready",
					kind: "agent",
					sessionPath: active.path,
					sessionId: active.id,
					unreadDone: false,
				},
				{
					id: "t-ghost",
					cwd: target.cwd,
					status: "starting",
					kind: "agent",
					sessionPath: target.path,
					sessionId: target.id,
					ghost: true,
					unreadDone: false,
				},
			],
			activeTabId: "t-live",
		});
		omp.tabs.spawn.mockResolvedValue({ tabId: "t-opened", cwd: target.cwd });
		await mount(<Sidebar />);

		const row = container.querySelector(`[data-session-path="${target.path}"] button`);
		expect(row).not.toBeNull();
		await fire(row, "onClick");

		expect(omp.tabs.spawn).toHaveBeenCalledWith({
			cwd: target.cwd,
			sessionPath: target.path,
			kind: "agent",
			tabId: expect.any(String),
		});
	});

	it("routes an already-active shared local bot session row through openBotChat instead of returning early", async () => {
		const home = session("/bots/ada/home.jsonl", "/bots/ada", { id: "ada-home", title: "Home" });
		const second = session("/bots/ada/second.jsonl", "/bots/ada", { id: "ada-second", title: "Second" });
		const bot = {
			id: "ada",
			name: "Ada",
			folder: "/bots/ada",
			home: home.path,
			sessions: [home.path, second.path],
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: 7,
			createdAt: home.created,
		};
		const omp = installMockOmp([home, second]);
		seedStores();
		const { available } = useBotsFeature.getState();
		onTestFinished(() => useBotsFeature.setState({ available }));
		useBotsFeature.setState({ available: true });
		useBotsStore.setState({ state: { bots: [bot], items: [] } });
		useTabsStore.setState({
			tabs: [
				{
					id: "t-shared-bot",
					cwd: bot.folder,
					status: "ready",
					kind: "agent",
					sessionPath: home.path,
					sessionId: home.id,
					shared: true,
					unreadDone: false,
				},
			],
			activeTabId: "t-shared-bot",
		});
		omp.tabs.openBotChat.mockResolvedValue({ tabId: null, refusal: "bot-chat-occupied" });
		await mount(<Sidebar />);
		await fire(container.querySelector('[data-bot-fold="ada"]'), "onClick");

		const sessionButton = container.querySelector(`[data-bot-chats="ada"] [data-session-path="${home.path}"] button`);
		expect(sessionButton).not.toBeNull();

		act(() => useUiStore.getState().openSettings("general"));
		omp.tabs.openBotChat.mockClear();
		await fire(sessionButton, "onClick");

		expect(omp.tabs.openBotChat).toHaveBeenCalledWith("ada", home.path, undefined, expect.any(String));
		expect(useUiStore.getState().destination).toBe("settings");
	});

	const emptyLayout: SidebarLayout = {
		pinnedSessions: [],
		pinnedGroups: [],
		archivedSessions: [],
		groupOrder: [],
		sessionOrder: {},
	};
	function installWithRemote(rows: StudioSessions = () => REMOTE): MockOmp {
		const omp = installMockOmp(LIST, rows);
		omp.sidebarProjects.lists["dev-studio"] = { projects: [], worktrees: {}, removed: [], layout: emptyLayout };
		return omp;
	}

	function mountOnlineHost() {
		seedStores();
		pairHost("online");
		return mount(<Sidebar />);
	}

	// Main's sidebar-projects.test.ts verifies how the core builds these lists. Deliver them over the page's API.
	async function pushHostProjects(omp: MockOmp, state: SidebarProjectsState): Promise<void> {
		const device = "dev-studio";
		omp.sidebarProjects.lists[device] = state;
		const listen = omp.sidebarProjects.onState.mock.calls[0]![0];
		await act(async () => listen({ device, state }));
	}

	it("looks exactly as before while no host is paired", async () => {
		const omp = installWithRemote();
		seedStores();
		await mount(<Sidebar />);

		expect(container.querySelector("[data-sidebar-device-header]")).toBeNull();
		expect(container.querySelector("[data-sidebar-device]")).toBeNull();
		expect(container.querySelector("[data-sidebar-device-add]")).toBeNull();
		// With no device groups the project folder button sits beside the search, as it always did.
		expect(container.querySelector("[data-sidebar-open-project]")).not.toBeNull();
		expect(omp.sessions.list.mock.calls.every(call => call.length === 1)).toBe(true);
	});

	it("puts the project folder button on this device's header, not beside the search, once a host is paired", async () => {
		const omp = installWithRemote();
		await mountOnlineHost();

		// Every device header ends in its own button; the search row's would be a second one for this device.
		expect(container.querySelector("[data-sidebar-open-project]")).toBeNull();
		const header = container.querySelector('[data-sidebar-device-header="local"]');
		const add = header?.querySelector('[data-sidebar-device-add="local"]') ?? null;
		expect(add?.getAttribute("aria-label")).toBe(
			translate("remote.sidebar.addProject", { name: translate("remote.sidebar.thisDevice") }),
		);
		// The chevron stays and still folds the list.
		expect(header?.querySelector('[data-sidebar-device-toggle="local"]')?.getAttribute("aria-expanded")).toBe("true");

		omp.system.showOpenDialog.mockResolvedValueOnce(["/work/new-app"]);
		await fire(add, "onClick");
		await act(async () => {});
		expect(omp.system.showOpenDialog).toHaveBeenLastCalledWith(
			undefined,
			expect.objectContaining({ directory: true, buttonLabel: translate("sidebar.project.newFolderButton") }),
		);
		// Started on this computer: the untouched tab re-rooted, else a new local tab; never on the host.
		const spawnedCwds = omp.tabs.spawn.mock.calls.map(([payload]) =>
			payload && typeof payload === "object" && "cwd" in payload ? payload.cwd : undefined,
		);
		expect([...omp.sidecar.setProject.mock.calls.map(([cwd]) => cwd), ...spawnedCwds]).toEqual(["/work/new-app"]);
		expect(omp.tabs.spawn).not.toHaveBeenCalledWith(expect.objectContaining({ device: expect.anything() }));
	});

	it("colors a paired host's header by itself, leaves this device's plain, and its gear changes or clears the color", async () => {
		installWithRemote();
		await mountOnlineHost();
		const host = () =>
			container.querySelector('[data-sidebar-device="dev-studio"] .omp-device-header') as unknown as Element | null;
		const local = () => container.querySelector('[data-sidebar-device-header="local"]') as unknown as Element | null;
		const auto = host()?.getAttribute("data-device-color");
		expect(DEVICE_COLORS).toContain(auto);
		expect(local()?.hasAttribute("data-device-color")).toBe(false);

		const gear = container.querySelector('[data-sidebar-device-color="dev-studio"] button');
		expect(gear?.getAttribute("aria-label")).toBe(translate("remote.sidebar.color", { name: "studio" }));
		const other = DEVICE_COLORS.find(color => color !== auto) ?? "blue";
		await fire(gear, "onClick");
		await fire(menuItem(translate(`remote.sidebar.color.${other}`)), "onClick");
		expect(host()?.getAttribute("data-device-color")).toBe(other);
		expect(useSidebarFolds.getState().deviceColors["dev-studio"]).toBe(other);

		await fire(gear, "onClick");
		await fire(menuItem(translate("remote.sidebar.color.none")), "onClick");
		expect(host()?.hasAttribute("data-device-color")).toBe(false);
		await fire(gear, "onClick");
		await fire(menuItem(translate("remote.sidebar.color.auto")), "onClick");
		expect(host()?.getAttribute("data-device-color")).toBe(auto);
	});

	it("gives every device its own Chats section after its projects, its New chat starting the chat on that device", async () => {
		const omp = installWithRemote();
		await mountOnlineHost();

		// Every device header ends in its project button; a new chat is each device's Chats section's.
		expect(container.querySelector('[data-sidebar-device-add="local"]')).not.toBeNull();
		expect(container.querySelector('[data-sidebar-device-add="dev-studio"]')).not.toBeNull();
		const local = container.querySelector('[data-sidebar-chats="local"] [data-sidebar-new-chat]');
		expect(local?.getAttribute("aria-label")).toBe(translate("sidebar.newChat"));
		const host = container.querySelector(
			'[data-sidebar-device="dev-studio"] [data-sidebar-chats="dev-studio"] [data-sidebar-device-new-chat="dev-studio"]',
		);
		expect(host?.getAttribute("aria-label")).toBe(translate("remote.sidebar.newChat", { name: "studio" }));
		// Each section is a landmark of its own name, so a screen reader's list of them tells the devices apart.
		const sections = [...container.querySelectorAll("section[data-sidebar-chats]")].map(section =>
			section.getAttribute("aria-label"),
		);
		expect(sections).toEqual([translate("sidebar.chats"), translate("sidebar.chatsOn", { name: "studio" })]);

		// This device's starts a chat here; never on the host, never a folder dialog.
		await fire(local, "onClick");
		await act(async () => {});
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith(expect.objectContaining({ kind: "chat" }));
		expect(omp.tabs.spawn.mock.lastCall?.[0]).not.toHaveProperty("device");
		// The host's starts it on the host, in its own workspace.
		await fire(host, "onClick");
		await act(async () => {});
		expect(omp.tabs.spawn).toHaveBeenLastCalledWith(
			expect.objectContaining({ kind: "chat", cwd: undefined, device: "dev-studio" }),
		);
		expect(omp.system.showOpenDialog).not.toHaveBeenCalled();
	});

	it("on a phone page, a host that serves its own page gets a button to go there; the desktop never shows it", async () => {
		const NO_INSTALL = { kind: "none" };
		installWithRemote();
		seedStores();
		pairHost("online");
		const withUrl = () =>
			act(async () => {
				const remote = useRemoteStore.getState().state;
				if (!remote) throw new Error("no remote state");
				useRemoteStore.getState().apply({
					...remote,
					hosts: [
						{
							deviceId: "dev-studio",
							name: "studio",
							state: "online",
							webUrl: "https://studio.tail1.ts.net:8443",
						},
					],
				});
			});
		await mount(<Sidebar />);
		await withUrl();
		expect(container.querySelector('[data-sidebar-device-web="dev-studio"]')).toBeNull();

		setWebPwa({
			guidance: () => NO_INSTALL,
			environment: () => ({}),
			install: { onChange: () => () => undefined },
		} as unknown as WebPwa);
		try {
			await withUrl();
			const button = container.querySelector('[data-sidebar-device-web="dev-studio"]') as unknown as HTMLElement;
			expect(button?.getAttribute("aria-label")).toBe(translate("remote.sidebar.openWebPage", { name: "studio" }));
			await act(async () => button.click());
			expect(window.omp.system.openExternal).toHaveBeenCalledWith("https://studio.tail1.ts.net:8443");
		} finally {
			setWebPwa(null as unknown as WebPwa);
		}
	});

	it("lights a host's session that no tab here holds while the host works on it, before anyone opens it", async () => {
		installWithRemote();
		await mountOnlineHost();
		const row = () =>
			container.querySelector(
				'[data-device-session="/Users/kim/.omp/agent/sessions/app/one.jsonl"]',
			) as unknown as Element;
		expect(slotOf(row())).toBe("age");

		const path = "/Users/kim/.omp/agent/sessions/app/one.jsonl";
		const live = (fields: Partial<SessionSummary>) =>
			act(async () => setSummaries([summary(path, { cwd: "/Users/kim/code/app", ...fields })], "dev-studio"));
		await live({ status: "running" });
		expect(slotOf(row())).toBe("turn");
		expect(row().textContent).toContain(translate("sidebar.signal.running"));
		await live({ status: "running", settling: true });
		expect(slotOf(row())).toBe("background");
		await live({ status: "running", ask: "input" });
		expect(slotOf(row())).toBe("age");
		expect(row().querySelector(".omp-live-text")?.getAttribute("data-working")).toBe("waiting");

		// The host no longer works on it (or the link went down: no summaries): the row goes quiet.
		await act(async () => setSummaries([], "dev-studio"));

		expect(slotOf(row())).toBe("age");
		expect(row().querySelector(".omp-live-text")?.getAttribute("data-working")).toBeNull();
	});

	// The user's report (27 Oct 2026): after either computer relaunched, a host's session at work showed nothing here
	// until it was tapped, since the row read the tab here (restored asleep, it never heard of the host's run). A host's
	// row reads only the host's summary of the session, whatever tab here holds it.
	it("lights a host's session at work by the host's summary alone, whatever the tab here says", async () => {
		installWithRemote();
		seedStores();
		useTabsStore.setState({
			tabs: [{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false }, hostTab("asleep")],
			activeTabId: "t0",
		});
		pairHost("online");
		const live = (fields: Partial<SessionSummary> | null) =>
			act(async () =>
				setSummaries(fields ? [summary(remotePath, { cwd: "/Users/kim/code/app", ...fields })] : [], "dev-studio"),
			);
		await live({ status: "running" });
		await mount(<Sidebar />);
		const row = () => container.querySelector(`[data-device-session="${remotePath}"]`) as unknown as Element;
		expect(slotOf(row())).toBe("turn");
		expect(row().textContent).toContain(translate("sidebar.signal.running"));
		await live({ status: "running", ask: "input" });
		expect(row().querySelector(".omp-live-text")?.getAttribute("data-working")).toBe("waiting");

		// The tab here attached and still says it runs; the host's word is the row's.
		await act(async () => useTabsStore.setState({ tabs: [useTabsStore.getState().tabs[0]!, hostTab("running")] }));
		await live({ status: "ready" });
		expect(slotOf(row())).toBe("age");
		await live({ status: "running" });
		expect(slotOf(row())).toBe("turn");
	});

	describe("the sessions a host's own agents opened", () => {
		const APP = "/Users/kim/code/app";
		const BOSS = "/Users/kim/.omp/agent/sessions/app/boss.jsonl";
		const AT_WORK = "/Users/kim/.omp/agent/sessions/wt/at-work.jsonl";
		const ASKING = "/Users/kim/.omp/agent/sessions/wt/asking.jsonl";
		const LANDED = "/Users/kim/.omp/agent/sessions/wt/landed.jsonl";
		const BOSS_KEY = `device:dev-studio:${BOSS}`;
		const hostRows = (opener: (path: string) => Partial<SessionInfo>) => [
			session(BOSS, APP, { title: "Plan the redesign", device: "dev-studio", ...opener(BOSS) }),
			...(
				[
					[AT_WORK, "Child at work"],
					[ASKING, "Child asking"],
					[LANDED, "Child landed"],
				] as const
			).map(([path, title], index) =>
				session(path, APP, {
					title,
					device: "dev-studio",
					firstMessage: wrapAgentMessage(`Title: ${title}\nDetails.`, "Plan the redesign"),
					created: `2026-01-0${index + 2}T00:00:00Z`,
					...opener(path),
				}),
			),
		];
		function mountHostFamily(rows = hostRows(path => ({ openedBySession: path === BOSS ? null : BOSS }))) {
			installMockOmp(LIST, () => rows);
			seedStores();
			pairHost("online");
			// The host works on two of them in its own windows; no tab of this computer holds any.
			setSummaries(
				[
					summary(AT_WORK, { cwd: APP, status: "running" }),
					summary(ASKING, { cwd: APP, status: "running", ask: "input" }),
				],
				"dev-studio",
			);
			return mount(<Sidebar />);
		}
		const device = () => container.querySelector('[data-sidebar-device="dev-studio"]');
		const listed = () =>
			[...(device()?.querySelectorAll("[data-device-session]") ?? [])].map(row =>
				row.getAttribute("data-device-session"),
			);
		const familyPaths = () =>
			[
				...(device()?.querySelectorAll(`[data-sidebar-family="${BOSS_KEY}"] [data-sidebar-opened-session]`) ?? []),
			].map(row => row.getAttribute("data-session-path"));

		it("nests the children the host names under their opener's row, folded, the waiting one surfaced alone", async () => {
			// The host says who opened each (its windows' tabs, its closed records); the opener says none.
			await mountHostFamily();

			expect(listed()).toEqual([BOSS]);
			const boss = device()?.querySelector(`[data-device-session="${BOSS}"]`);
			// The chip counts the one at work and warns of the one that waits.
			expect(boss?.querySelector("[data-family-running]")?.textContent).toBe("1");
			expect(boss?.querySelector("[data-family-waiting]")?.getAttribute("data-family-waiting")).toBe("1");
			// Folded by default: only the child that waits for the person shows.
			expect(useSidebarSubagentsStore.getState().expanded.has(BOSS_KEY)).toBe(false);
			expect(device()?.querySelector(`[data-sidebar-surfaced="${BOSS_KEY}"]`)).not.toBeNull();
			expect(familyPaths()).toEqual([ASKING]);

			await fire(boss?.querySelector("[data-sidebar-subagents-toggle]") ?? null, "onClick");
			// The finished one that the host did not keep at work is not listed anywhere.
			expect(familyPaths()).toEqual([AT_WORK, ASKING]);
			const atWork = device()?.querySelector(`[data-session-path="${AT_WORK}"]`);
			expect(atWork?.getAttribute("data-child-status")).toBe("running");
			expect(device()?.textContent ?? "").not.toContain("Child landed");

			// A tap opens the child on the host, as its own row would.
			const omp = window.omp as unknown as MockOmp;
			await fire(atWork?.querySelector("button") ?? null, "onClick");
			expect(omp.tabs.spawn).toHaveBeenCalledWith(
				expect.objectContaining({ cwd: APP, sessionPath: AT_WORK, device: "dev-studio" }),
			);
		});

		function expandFamilyWithDeskChild({ paired = true, chatId }: { paired?: boolean; chatId?: string } = {}) {
			const remote = useRemoteStore.getState().state;
			if (!remote) throw new Error("no remote state");
			const hosts: HostView[] = [
				{
					deviceId: "dev-studio",
					name: "studio",
					state: "online",
					remoteOpened: [
						{
							tabId: "tz",
							device: "dev-desk",
							sessionPath: chatId ?? "C:\\s\\on-desk.jsonl",
							cwd: "C:\\work",
							kind: chatId ? "chat" : "agent",
							openedBySession: BOSS,
							status: "running",
							task: "Build on the desk",
						},
					],
				},
			];
			if (paired) hosts.push({ deviceId: "dev-desk", name: "desk", state: "online" });
			useRemoteStore.getState().apply({ ...remote, hosts });
			useSidebarSubagentsStore.setState({ expanded: new Set([BOSS_KEY]) });
		}

		it("names no device on the host's own children, and names the third computer a host's session opened one on", async () => {
			await mountHostFamily();
			act(() => expandFamilyWithDeskChild());
			await flush();
			const family = device()?.querySelector(`[data-sidebar-family="${BOSS_KEY}"]`);
			const atWork = family?.querySelector(`[data-session-path="${AT_WORK}"]`);
			expect(atWork).not.toBeNull();
			expect(atWork?.querySelector("[data-family-device]")).toBeNull();
			const onDesk = family?.querySelector('[data-session-path="C:\\\\s\\\\on-desk.jsonl"]');
			expect(onDesk?.querySelector("[data-family-device]")?.textContent).toBe("desk");
		});

		it("a host's child opens the host's row menu, and a child on a third computer opens that computer's", async () => {
			await mountHostFamily();
			const writeText = stubClipboard();
			act(() => expandFamilyWithDeskChild());
			await flush();
			const family = () => device()?.querySelector(`[data-sidebar-family="${BOSS_KEY}"]`);
			const atWork = () => family()?.querySelector(`[data-session-path="${AT_WORK}"]`);

			// The host's own child: the menu of the host's rows, with the host's path.
			expect(await rightClick(atWork(), 50, 60)).toBe(true);
			const hostLabels = menuItemLabels();
			expect(hostLabels).toEqual(expect.arrayContaining(["Rename session", "Copy path", "Delete"]));
			expect(hostLabels).not.toContain("Show in folder");
			await fire(menuItem("Copy path"), "onClick");
			expect(writeText).toHaveBeenCalledWith(AT_WORK);
			expect(await menuKey(atWork()?.querySelector("button"))).toBe(true);
			expect(menuItemLabels()).toEqual(hostLabels);
			await pressEscape();

			// The one the host's session opened on the desk is the desk's: its path there, none of the host's edits.
			const onDesk = family()?.querySelector('[data-session-path="C:\\\\s\\\\on-desk.jsonl"]');
			expect(await rightClick(onDesk, 50, 60)).toBe(true);
			const deskLabels = menuItemLabels();
			expect(deskLabels).toEqual(expect.arrayContaining(["Copy path", "Open in new window"]));
			expect(deskLabels).not.toContain("Rename session");
			expect(deskLabels).not.toContain("Show in folder");
			await fire(menuItem("Copy path"), "onClick");
			expect(writeText).toHaveBeenLastCalledWith("C:\\s\\on-desk.jsonl");
			expect(await menuKey(onDesk?.querySelector("button"))).toBe(true);
			expect(menuItemLabels()).toEqual(deskLabels);
		});

		it("opens a third computer's child on another backend in a new window by its session id and kind", async () => {
			await mountHostFamily();
			const omp = window.omp as unknown as MockOmp;
			// A Claude Code chat the host's session opened on the desk: its row names it by its session id, not a file.
			const claudeId = "6f1c2a9e-8b7d-4c6e-9a51-0d2e4f6b8c13";
			act(() => expandFamilyWithDeskChild({ chatId: claudeId }));
			await flush();
			const onDesk = device()?.querySelector(
				`[data-sidebar-family="${BOSS_KEY}"] [data-session-path="${claudeId}"]`,
			);
			expect(await rightClick(onDesk, 50, 60)).toBe(true);
			await fire(menuItem("Open in new window"), "onClick");
			// Main opens it on the desk's `tab.open` with this kind: a v0.7.4 desk refuses a kind lookup of an id.
			expect(omp.sessions.openInNewWindow).toHaveBeenLastCalledWith({
				sessionPath: claudeId,
				cwd: "C:\\work",
				kind: "chat",
				device: "dev-desk",
			});
		});

		it("a host's child menu follows its run while open: Close session disables once it starts, and its close is refused if busy", async () => {
			// An unmerged child stays listed idle; a tab here holds it.
			await mountHostFamily(
				hostRows(path => ({
					openedBySession: path === BOSS ? null : BOSS,
					...(path === AT_WORK ? { childProblem: "unmerged" as const } : {}),
				})),
			);
			const omp = window.omp as unknown as MockOmp;
			act(() => {
				setSummaries([summary(ASKING, { cwd: APP, status: "running", ask: "input" })], "dev-studio");
				useTabsStore.setState(state => ({
					tabs: [
						...state.tabs,
						{
							id: "t-work",
							cwd: APP,
							device: "dev-studio",
							sessionPath: AT_WORK,
							status: "ready",
							kind: "agent",
							unreadDone: false,
						},
					] as never,
				}));
				useSidebarSubagentsStore.setState({ expanded: new Set([BOSS_KEY]) });
			});
			await flush();
			const atWork = () =>
				device()?.querySelector(`[data-sidebar-family="${BOSS_KEY}"] [data-session-path="${AT_WORK}"]`) ?? null;
			const close = () => menuItem("Close session");

			await rightClick(atWork(), 50, 60);
			expect(close().getAttribute("aria-disabled")).toBeNull();
			// Another view starts a turn on it while the menu stays open.
			const setStatus = (status: "ready" | "running") =>
				act(() =>
					useTabsStore.setState(state => ({
						tabs: state.tabs.map(entry => (entry.id === "t-work" ? { ...entry, status } : entry)),
					})),
				);
			await setStatus("running");
			await flush();
			expect(close().getAttribute("aria-disabled")).toBe("true");
			await fire(close(), "onClick");
			expect(omp.tabs.close).not.toHaveBeenCalled();

			// Idle again: the close goes, and the host still refuses it if a turn started in between.
			await setStatus("ready");
			await flush();
			await fire(close(), "onClick");
			expect(omp.tabs.close).toHaveBeenCalledWith("t-work", undefined, { rejectIfBusy: true });
		});

		it("a host's child on a third computer this one is not paired with copies its path but opens in no window", async () => {
			await mountHostFamily();
			act(() => expandFamilyWithDeskChild({ paired: false }));
			await flush();
			const onDesk = device()?.querySelector(
				`[data-sidebar-family="${BOSS_KEY}"] [data-session-path="C:\\\\s\\\\on-desk.jsonl"]`,
			);
			await rightClick(onDesk, 50, 60);
			const labels = menuItemLabels();
			expect(labels).toEqual(expect.arrayContaining(["Copy title", "Copy path"]));
			expect(labels).not.toContain("Open in new window");
		});

		// Only the host's live summary says the child failed (its omp is in error; no review item, no childProblem, an
		// index row that reads complete): it stays a failed row, and stays one once a tab here holds it and it is selected.
		it("keeps a child the host's summary says failed as a failed row, held by a tab here or not", async () => {
			await mountHostFamily();
			act(() => {
				setSummaries(
					[
						summary(AT_WORK, { cwd: APP, status: "running" }),
						summary(ASKING, { cwd: APP, status: "running", ask: "input" }),
						summary(LANDED, { cwd: APP, status: "error" }),
					],
					"dev-studio",
				);
				useSidebarSubagentsStore.setState({ expanded: new Set([BOSS_KEY]) });
			});
			await flush();
			const landed = () =>
				device()?.querySelector(`[data-sidebar-family="${BOSS_KEY}"] [data-session-path="${LANDED}"]`) ?? null;
			expect(landed()?.getAttribute("data-child-status")).toBe("failed");

			act(() =>
				useTabsStore.setState(state => ({
					tabs: [
						...state.tabs,
						{
							id: "t-landed",
							cwd: APP,
							device: "dev-studio",
							sessionPath: LANDED,
							status: "ready",
							kind: "agent",
							unreadDone: false,
						},
					] as never,
					activeTabId: "t-landed",
				})),
			);
			await flush();
			expect(landed()?.getAttribute("data-child-status")).toBe("failed");
			expect(landed()?.getAttribute("data-active")).toBe("true");
		});

		it("does not attach a host child to a session with the same title as its sender", async () => {
			await mountHostFamily(hostRows(() => ({ openedBySession: null })));
			expect(listed()).toEqual([BOSS]);
			expect(device()?.querySelector(`[data-sidebar-family="${BOSS_KEY}"]`)).toBeNull();
			expect(
				device()?.querySelector(`[data-sidebar-loose-children] [data-session-path="${ASKING}"]`),
			).not.toBeNull();
		});

		// 28 Oct 2026, the user's desktop viewing the Mac: eleven sessions the Mac's opener had closed itself listed as
		// plain rows, though the Mac's own sidebar showed none of them. The opener retitled itself after opening them,
		// so their briefs name a title no row has, and it closed them itself (no closed record): the host knows no
		// opener. The host folds such a closed agent-opened session into its project, listing it only while it needs a
		// look; a session the host still works on keeps its row.
		it("folds a closed child whose opener the host does not know, as the host's own sidebar does", async () => {
			await mountHostFamily(
				hostRows(path =>
					path === BOSS ? { openedBySession: null, title: "Renamed since" } : { openedBySession: null },
				),
			);
			// The two the host works on stay listed as its loose children, where they are whether a tab holds them or not;
			// the landed one is no row and no loose child.
			const loose = [...(device()?.querySelectorAll("[data-sidebar-loose-children] [data-session-path]") ?? [])].map(
				row => row.getAttribute("data-session-path"),
			);
			expect(listed()).toEqual([BOSS]);
			expect(loose.toSorted()).toEqual([AT_WORK, ASKING].toSorted());
			expect(device()?.textContent ?? "").not.toContain("Child landed");
		});

		it("lists a folded child that left work unlanded under its project, as the host's loose children", async () => {
			await mountHostFamily(
				hostRows(path =>
					path === BOSS
						? { openedBySession: null, title: "Renamed since" }
						: path === LANDED
							? { openedBySession: null, childProblem: "unmerged" }
							: { openedBySession: null },
				),
			);
			expect(listed()).not.toContain(LANDED);
			const loose = device()?.querySelector(`[data-sidebar-loose-children] [data-session-path="${LANDED}"]`);
			expect(loose?.getAttribute("data-child-status")).toBe("unmerged");
			expect(loose?.querySelector('[data-family-status="unmerged"]')).not.toBeNull();
		});

		it("keeps listing a child a tab on the host holds open, in its place among the loose children", async () => {
			await mountHostFamily(
				hostRows(path =>
					path === BOSS
						? { openedBySession: null, title: "Renamed since" }
						: path === LANDED
							? { openedBySession: null, heldOnHost: true }
							: { openedBySession: null },
				),
			);
			expect(listed()).not.toContain(LANDED);
			expect(
				device()?.querySelector(`[data-sidebar-loose-children] [data-session-path="${LANDED}"]`),
			).not.toBeNull();
		});

		it("keeps a finished child that failed or left work unlanded in the family, as the host does", async () => {
			// Neither is at work on the host and no tab here holds them: the indexed failure and the host's own
			// review verdict are all that say they need a look.
			await mountHostFamily(
				hostRows(path =>
					path === BOSS
						? { openedBySession: null }
						: path === AT_WORK
							? { openedBySession: BOSS, status: "error" }
							: path === ASKING
								? { openedBySession: BOSS, childProblem: "unmerged" }
								: { openedBySession: BOSS },
				),
			);
			// Neither is live on the host in this case.
			const remote = useRemoteStore.getState().state;
			if (!remote) throw new Error("no remote state");
			await act(async () => setSummaries([], "dev-studio"));
			await act(async () =>
				useRemoteStore.getState().apply({
					...remote,
					hosts: [{ deviceId: "dev-studio", name: "studio", state: "online" }],
				}),
			);
			expect(listed()).toEqual([BOSS]);
			await fire(
				device()?.querySelector(`[data-device-session="${BOSS}"] [data-sidebar-subagents-toggle]`) ?? null,
				"onClick",
			);
			expect(familyPaths()).toEqual([AT_WORK, ASKING]);
			const status = (path: string) =>
				device()?.querySelector(`[data-session-path="${path}"]`)?.getAttribute("data-child-status");
			expect([status(AT_WORK), status(ASKING)]).toEqual(["failed", "unmerged"]);
		});

		it("says a child at work on the host is running when its tab here is asleep since this computer relaunched", async () => {
			await mountHostFamily();
			await act(async () =>
				useTabsStore.setState(state => ({
					tabs: [
						...state.tabs,
						{
							id: "t-child",
							cwd: APP,
							status: "asleep",
							kind: "agent",
							unreadDone: false,
							device: "dev-studio",
							sessionPath: AT_WORK,
						},
					],
				})),
			);
			await fire(
				device()?.querySelector(`[data-device-session="${BOSS}"] [data-sidebar-subagents-toggle]`) ?? null,
				"onClick",
			);
			expect(device()?.querySelector(`[data-session-path="${AT_WORK}"]`)?.getAttribute("data-child-status")).toBe(
				"running",
			);
		});

		it("lists an older host's rows, which name no opener, as before", async () => {
			await mountHostFamily(hostRows(() => ({})));
			expect(listed().toSorted()).toEqual([AT_WORK, ASKING, BOSS, LANDED].toSorted());
			expect(device()?.querySelector("[data-sidebar-opened-session]")).toBeNull();
		});
	});

	async function mountHost(setup?: (omp: MockOmp) => void) {
		const host = [
			session("/s/app/one.jsonl", "/code/app", {
				title: "App one",
				device: "dev-studio",
				created: "2026-01-02T00:00:00Z",
			}),
			session("/s/app/two.jsonl", "/code/app", {
				title: "App two",
				device: "dev-studio",
				created: "2026-01-03T00:00:00Z",
			}),
			session("/s/web/one.jsonl", "/code/web", {
				title: "Web one",
				device: "dev-studio",
				created: "2026-01-01T00:00:00Z",
			}),
		];
		const omp = installWithRemote(() => host);
		setup?.(omp);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		pairHost("online");
		await mount(<Sidebar />);
		return omp;
	}

	it("moves sessions and projects on the host without changing this computer's order", async () => {
		const omp = await mountHost();
		const section = () => container.querySelector('[data-sidebar-device="dev-studio"]');
		const groups = () =>
			[...(section()?.querySelectorAll("[data-device-group]") ?? [])].map(group =>
				group.getAttribute("data-device-group"),
			);
		const rows = () =>
			[...(section()?.querySelectorAll("[data-device-session]") ?? [])].map(row =>
				row.getAttribute("data-device-session"),
			);
		expect(groups()).toEqual(["/code/app", "/code/web"]);
		expect(rows()).toEqual(["/s/app/one.jsonl", "/s/app/two.jsonl", "/s/web/one.jsonl"]);

		await fire(section()?.querySelector('[data-device-session="/s/app/two.jsonl"]') ?? null, "onContextMenu");
		await fire(menuItem("Move up"), "onClick");
		expect(rows()).toEqual(["/s/app/two.jsonl", "/s/app/one.jsonl", "/s/web/one.jsonl"]);
		expect(omp.sidebarProjects.lists["dev-studio"]?.layout?.sessionOrder).toEqual({
			"/code/app": ["/s/app/two.jsonl", "/s/app/one.jsonl"],
		});

		await fire(section()?.querySelector('[data-device-group="/code/web"] > div') ?? null, "onContextMenu");
		expect(menuItem("Move down").getAttribute("aria-disabled") === "true").toBe(true);
		await fire(menuItem("Move up"), "onClick");
		expect(groups()).toEqual(["/code/web", "/code/app"]);
		expect(omp.sidebarProjects.lists["dev-studio"]?.layout?.groupOrder).toEqual(["/code/web", "/code/app"]);
		expect(omp.prefs.updateSidebar).not.toHaveBeenCalled();
		const local = () =>
			[...container.querySelectorAll("[data-workspace-group]")].map(group =>
				group.getAttribute("data-workspace-group"),
			);
		const [, second] = local();
		await fire(container.querySelector(`[data-workspace-group="${second}"]`), "onContextMenu");
		await fire(menuItem("Move up"), "onClick");
		expect(local()[0]).toBe(second);
		expect(useSidebarPrefs.getState().groupOrder).toEqual(local());
		expect(groups()).toEqual(["/code/web", "/code/app"]);
		const header = (path: string) => section()?.querySelector(`[data-device-group="${path}"] > div`) ?? null;
		for (const path of ["/code/app", "/code/web"]) {
			await fire(header(path), "onContextMenu");
			await fire(menuItem("Pin to top"), "onClick");
			expect(header(path)?.querySelector("[data-sidebar-group-pin]")).not.toBeNull();
		}
		await fire(header("/code/app"), "onContextMenu");
		await fire(menuItem("Move up"), "onClick");
		expect(groups()).toEqual(["/code/app", "/code/web"]);
		expect(omp.sidebarProjects.lists["dev-studio"]?.layout?.groupOrder).toEqual(groups());
	});

	it("renames a host's project on the host", async () => {
		const omp = await mountHost(mock => {
			mock.sidebarProjects.lists["dev-studio"] = {
				projects: [],
				removed: [],
				worktrees: {},
				layout: { ...emptyLayout, groupAliases: {} },
			};
		});
		const header = () =>
			container.querySelector('[data-sidebar-device="dev-studio"] [data-device-group="/code/app"] > div');
		await fire(header(), "onContextMenu");
		await fire(menuItem("Rename"), "onClick");
		await commitRenameInput("app", " Shop ");
		expect(header()?.textContent).toContain("Shop");
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith(
			{ action: "layout", change: { op: "set-group-alias", cwd: "/code/app", alias: "Shop" } },
			"dev-studio",
		);
		expect(omp.prefs.updateSidebar).not.toHaveBeenCalled();
	});

	it("offers no project rename on a host older than it", async () => {
		await mountHost();
		await fire(
			container.querySelector('[data-sidebar-device="dev-studio"] [data-device-group="/code/app"] > div'),
			"onContextMenu",
		);
		expect(menuItemLabels()).toContain("Pin to top");
		expect(menuItemLabels()).not.toContain("Rename");
	});

	describe("a paired host's session menu", () => {
		const hostRow = (path: string) => container.querySelector(`[data-device-session="${path}"]`);
		const hostRows = () =>
			[...container.querySelectorAll('[data-sidebar-device="dev-studio"] [data-device-session]')].map(row =>
				row.getAttribute("data-device-session"),
			);

		it("is the one menu this computer's rows have, less what only this computer can do (show in folder, hide from agents, mute)", async () => {
			await mountHost();
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			expect(menuItemLabels()).toEqual([
				"Open in split view",
				"Open in new window",
				"Rename session",
				"Link a PR or issue…",
				"Pin to top",
				"Move up",
				"Move down",
				"Move to project…",
				"Archive",
				"Emoji…",
				"Set parent…",
				"Copy title",
				"Copy path",
				"Delete",
			]);
		});

		it("right-click on a host's session and project rows copies the host's path, and never offers this computer's Finder", async () => {
			const writeText = stubClipboard();
			await mountHost();
			const prevented = await rightClick(hostRow("/s/app/one.jsonl"), 140, 220);
			expect(prevented).toBe(true);
			expect(openMenuAt()).toEqual({ left: "140px", top: "220px" });
			await fire(menuItem("Copy path"), "onClick");
			expect(writeText).toHaveBeenCalledWith("/s/app/one.jsonl");
			expect(document.body.querySelector('[role="menu"]')).toBeNull();

			const header = container.querySelector(
				'[data-sidebar-device="dev-studio"] [data-device-group="/code/app"] > div',
			);
			expect(await rightClick(header, 60, 90)).toBe(true);
			const labels = menuItemLabels();
			expect(labels).toContain("Copy path");
			expect(labels.some(label => label.includes("Finder") || label.includes("Explorer"))).toBe(false);
			expect(labels.at(-1)).toBe("Delete");
			await fire(menuItem("Copy path"), "onClick");
			expect(writeText).toHaveBeenLastCalledWith("/code/app");
		});

		it("a host's project menu starts a session there, as the header's + does", async () => {
			const omp = await mountHost();
			const header = container.querySelector(
				'[data-sidebar-device="dev-studio"] [data-device-group="/code/app"] > div',
			);
			await rightClick(header, 60, 90);
			expect(menuItemLabels()[0]).toBe("New agent session here");
			await fire(menuItem("New agent session here"), "onClick");
			expect(omp.tabs.spawn).toHaveBeenLastCalledWith(
				expect.objectContaining({ cwd: "/code/app", kind: "agent", device: "dev-studio" }),
			);
		});

		it("opens this computer's project folder and shows its session file while a host's tab is the active one", async () => {
			const omp = await mountHost();
			act(() =>
				useTabsStore.setState(state => ({
					tabs: [
						...state.tabs,
						{
							id: "t-host",
							cwd: "/code/app",
							device: "dev-studio",
							sessionPath: "/s/app/one.jsonl",
							status: "ready",
							kind: "agent",
							unreadDone: false,
						},
					] as never,
					activeTabId: "t-host",
				})),
			);
			await flush();
			// Main resolves THIS_COMPUTER_PATH_TAB on this computer whichever tab is active (open-path.ts).
			await rightClick(container.querySelector('[data-workspace-group="/work/alpha"]'), 60, 90);
			await fire(menuItem("Open in Finder"), "onClick");
			expect(omp.system.openPath).toHaveBeenCalledWith("/work/alpha", THIS_COMPUTER_PATH_TAB);
			await rightClick(rowFor("Session /work/alpha/one"), 60, 90);
			await fire(menuItem("Show in folder"), "onClick");
			expect(omp.system.revealPath).toHaveBeenCalledWith("/work/alpha/one.jsonl", THIS_COMPUTER_PATH_TAB);
		});

		it("reads and changes a host's session links on the host", async () => {
			const omp = await mountHost(omp =>
				omp.sessions.links.mockImplementation(async (command, device) =>
					command.type === "session_links" && device === "dev-studio"
						? {
								"/s/app/one.jsonl": [
									{ url: "https://github.com/acme/app/pull/7", kind: "pr", repo: "acme/app", number: 7 },
								],
							}
						: {},
				),
			);
			// The host's section read them on the host when it mounted.
			expect(omp.sessions.links).toHaveBeenCalledWith({ type: "session_links" }, "dev-studio");
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			await fire(menuItem("Link a PR or issue…"), "onClick");
			expect(document.querySelector("[data-session-links-dialog]")).not.toBeNull();
			const remove = document.querySelector(
				'[data-session-link="https://github.com/acme/app/pull/7"] button + button',
			);
			await fire(remove, "onClick");
			expect(omp.sessions.links).toHaveBeenCalledWith(
				{ type: "session_link_remove", sessionPath: "/s/app/one.jsonl", url: "https://github.com/acme/app/pull/7" },
				"dev-studio",
			);
		});

		it("renames through the host", async () => {
			const omp = await mountHost();
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			await fire(menuItem("Rename"), "onClick");
			await commitRenameInput("App one", "Renamed on the host");
			expect(omp.sessions.rename).toHaveBeenCalledWith("/s/app/one.jsonl", "Renamed on the host", "dev-studio");
		});

		it("pins on the host and draws the returned pin above unpinned sessions", async () => {
			const omp = await mountHost();
			expect(hostRows()).toEqual(["/s/app/one.jsonl", "/s/app/two.jsonl", "/s/web/one.jsonl"]);
			await fire(hostRow("/s/app/two.jsonl"), "onContextMenu");
			await fire(menuItem("Pin to top"), "onClick");
			expect(omp.sidebarProjects.lists["dev-studio"]?.layout?.pinnedSessions).toEqual(["/s/app/two.jsonl"]);
			expect(hostRows()).toEqual(["/s/app/two.jsonl", "/s/app/one.jsonl", "/s/web/one.jsonl"]);
			expect(hostRow("/s/app/two.jsonl")?.querySelector('[aria-label="Pinned"]')).not.toBeNull();
			await fire(hostRow("/s/app/two.jsonl"), "onContextMenu");
			expect(menuItemLabels()).toContain("Unpin");
			// Pins stay on top: the row below the pinned edge cannot trade places across it.
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			expect(menuItem("Move up").getAttribute("aria-disabled") === "true").toBe(true);
		});

		it("archives and restores the session in the host's layout", async () => {
			const omp = await mountHost();
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			await fire(menuItem("Archive"), "onClick");
			expect(omp.sidebarProjects.lists["dev-studio"]?.layout?.archivedSessions).toEqual(["/s/app/one.jsonl"]);
			expect(hostRows()).toEqual(["/s/app/two.jsonl", "/s/web/one.jsonl"]);
			const section = container.querySelector('[data-sidebar-archived="dev-studio"]');
			const header = section?.querySelector("button[aria-expanded]") ?? null;
			expect(header?.textContent).toContain("Archived (1)");
			expect(header?.getAttribute("aria-expanded")).toBe("false");
			// This computer's own Archived section is not the host's.
			expect(
				container.querySelector("[data-sidebar-archived]:not([data-sidebar-archived='dev-studio'])"),
			).toBeNull();

			await fire(header, "onClick");
			const archived = section?.querySelector('[data-device-session="/s/app/one.jsonl"]') ?? null;
			expect(archived).not.toBeNull();
			await fire(archived, "onContextMenu");
			expect(menuItemLabels()).not.toContain("Archive");
			await fire(menuItem("Restore"), "onClick");
			expect(omp.sidebarProjects.lists["dev-studio"]?.layout?.archivedSessions).toEqual([]);
			expect(hostRows()).toEqual(["/s/app/one.jsonl", "/s/app/two.jsonl", "/s/web/one.jsonl"]);
		});

		it("moves a pinned session on the host without sending a second pin or writing viewer prefs", async () => {
			const omp = await mountHost();
			omp.sessions.move.mockImplementation(async () => "/s/web/moved.jsonl");
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			await fire(menuItem("Pin to top"), "onClick");
			omp.sidebarProjects.command.mockClear();
			await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
			await fire(menuItem("Move to project…"), "onClick");
			expect(menuItemLabels()).toEqual(["web", "Other folder…"]);
			await fire(menuItem("web"), "onClick");
			expect(omp.sessions.move).toHaveBeenCalledWith("/s/app/one.jsonl", "/code/web", "dev-studio");
			expect(omp.sidebarProjects.command.mock.calls.some(([req]) => req.action === "layout")).toBe(false);
			expect(omp.prefs.updateSidebar).not.toHaveBeenCalled();
		});

		it("opens in a new window and in a split on the host", async () => {
			const omp = await mountHost();
			const original = useTabsStore.getState();
			const openTab = vi.fn(async () => "t-new");
			const switchTab = vi.fn(async () => {});
			const splitTab = vi.fn(async () => {});
			await act(async () => useTabsStore.setState({ openTab, switchTab, splitTab }));
			try {
				await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
				await fire(menuItem("Open in new window"), "onClick");
				expect(omp.sessions.openInNewWindow).toHaveBeenCalledWith({
					sessionPath: "/s/app/one.jsonl",
					cwd: "/code/app",
					device: "dev-studio",
				});

				await fire(hostRow("/s/app/one.jsonl"), "onContextMenu");
				await fire(menuItem("Open in split view"), "onClick");
				expect(openTab).toHaveBeenCalledWith({
					cwd: "/code/app",
					sessionPath: "/s/app/one.jsonl",
					kind: "agent",
					device: "dev-studio",
				});
				expect(switchTab).toHaveBeenCalledWith("t0");
				expect(splitTab).toHaveBeenCalledWith("t-new", "right");
			} finally {
				await act(async () =>
					useTabsStore.setState({
						openTab: original.openTab,
						switchTab: original.switchTab,
						splitTab: original.splitTab,
					}),
				);
			}
		});
	});

	it("keeps cached rows read-only and does not let an older reconnect read undo a host archive push", async () => {
		const omp = installWithRemote();
		const key = "dev-studio";
		const path = REMOTE[0]!.path;
		seedStores();
		useSidebarPrefs.setState({ hydrated: true, archivedSessions: [`${key}\n${path}`] });
		pairHost("online");
		await mount(<Sidebar />);
		const row = () => container.querySelector(`[data-device-session="${path}"]`);
		await fire(row(), "onContextMenu");
		expect(menuItemLabels()).toContain("Archive");
		expect(menuItemLabels()).toContain("Pin to top");
		// The open menu is drawn from the live host: once the link drops, its layout edits leave it at once.
		await act(async () => pairHost("connecting"));
		await flush();
		expect(menuItemLabels()).not.toContain("Pin to top");
		await pressEscape();
		const stale = omp.sidebarProjects.lists[key]!;
		const waiting = Promise.withResolvers<SidebarProjectsState>();
		omp.sidebarProjects.command.mockImplementationOnce(() => waiting.promise);
		await act(async () => pairHost("online"));
		await fire(row(), "onContextMenu");
		expect(menuItemLabels()).not.toContain("Pin to top");
		const pushed = { ...stale, layout: { ...emptyLayout, archivedSessions: [path] } };
		await pushHostProjects(omp, pushed);
		await act(async () => waiting.resolve(stale));
		expect(container.querySelector(`[data-sidebar-archived="${key}"]`)?.textContent).toContain("Archived (1)");
		expect(row()).toBeNull();
		expect(omp.sidebarProjects.command.mock.calls.some(([req]) => req.action === "layout")).toBe(false);
		expect(omp.prefs.updateSidebar).not.toHaveBeenCalled();
	});

	it("leaves layout actions out when an older host returns projects without layout", async () => {
		const omp = installWithRemote();
		omp.sidebarProjects.lists["dev-studio"] = { projects: [], removed: [], worktrees: {} };
		await mountOnlineHost();
		await fire(container.querySelector("[data-device-session]"), "onContextMenu");
		expect(menuItemLabels()).toContain("Rename session");
		for (const action of ["Pin to top", "Move up", "Archive"]) expect(menuItemLabels()).not.toContain(action);
		expect(omp.prefs.updateSidebar).not.toHaveBeenCalled();
	});

	it("saves a host session drag in the host's list", async () => {
		const omp = await mountHost();
		const section = () => container.querySelector('[data-sidebar-device="dev-studio"]');
		const row = (path: string) => section()?.querySelector(`[data-device-session="${path}"]`) ?? null;
		const rows = () =>
			[...(section()?.querySelectorAll("[data-device-session]") ?? [])].map(item =>
				item.getAttribute("data-device-session"),
			);

		await drag(row("/s/app/two.jsonl"), "onDragStart");
		expect(await drag(row("/s/web/one.jsonl"), "onDragOver")).toBe(false);
		expect(await drag(row("/s/app/one.jsonl"), "onDragOver")).toBe(true);
		await drag(row("/s/app/one.jsonl"), "onDrop");
		await drag(row("/s/app/two.jsonl"), "onDragEnd");
		expect(rows()).toEqual(["/s/app/two.jsonl", "/s/app/one.jsonl", "/s/web/one.jsonl"]);
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith(
			{
				action: "layout",
				change: {
					op: "set-session-order",
					list: "/code/app",
					order: ["/s/app/two.jsonl", "/s/app/one.jsonl"],
					move: { path: "/s/app/two.jsonl", over: "/s/app/one.jsonl" },
				},
			},
			"dev-studio",
		);
		expect(omp.prefs.updateSidebar).not.toHaveBeenCalled();
		expect(section()?.querySelector("[data-session-order-status]")?.textContent).toContain("App two");
	});

	it("shows a host's renamed session with the automatic title its list carries", async () => {
		installMockOmp(LIST, () => [{ ...REMOTE[0]!, autoTitle: "Fix the host login" }]);
		await mountOnlineHost();

		const row = container.querySelector('[data-sidebar-device="dev-studio"] [data-device-session]');
		expect(row?.querySelector("[data-title-name]")?.textContent).toBe("Remote fix");
		expect(row?.querySelector("[data-title-auto]")?.textContent).toBe("Fix the host login");
	});

	it("lists an online host's projects and sessions under its own header and opens them remotely", async () => {
		const omp = installWithRemote();
		await mountOnlineHost();

		expect(container.querySelector('[data-sidebar-device-toggle="local"]')?.textContent).toBe(
			translate("remote.sidebar.thisDevice"),
		);
		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		expect(section?.getAttribute("data-device-state")).toBe("online");
		expect(section?.querySelector("[data-sidebar-device-toggle]")?.textContent).toContain("studio");
		// A narrow sidebar cuts a long device name: hovering the header names it whole.
		expect(section?.querySelector("[data-sidebar-device-toggle]")?.getAttribute("title")).toBe("studio");
		expect(section?.querySelector('[data-device-group="/Users/kim/code/app"]')?.textContent).toContain("Remote fix");
		expect(omp.sessions.list).toHaveBeenCalledWith("global", "dev-studio");
		// The host's session never leaks into this device's list.
		expect(container.querySelector('[data-session-group="/Users/kim/code/app"]')).toBeNull();

		await fire(section?.querySelector("[data-device-session] button") ?? null, "onClick");
		expect(omp.tabs.spawn).toHaveBeenCalledWith(
			expect.objectContaining({
				cwd: "/Users/kim/code/app",
				sessionPath: "/Users/kim/.omp/agent/sessions/app/one.jsonl",
				kind: "agent",
				device: "dev-studio",
			}),
		);
		expect(useTabsStore.getState().tabs.find(tab => tab.id === "t-new")?.device).toBe("dev-studio");

		// ⌄ folds the host away.
		await fire(section?.querySelector("[data-sidebar-device-toggle]") ?? null, "onClick");
		expect(section?.querySelector("[data-device-group]")).toBeNull();
	});

	it("takes Enter in Find sessions to a host's session when the filter matches only that", async () => {
		installWithRemote();
		await mountOnlineHost();
		const field = container.querySelector('input[aria-label="Filter sessions"]') as unknown as Element;
		const props = reactProps<{
			onChange: (event: { target: { value: string } }) => void;
			onKeyDown: (event: { key: string; nativeEvent: { isComposing: boolean }; preventDefault: () => void }) => void;
		}>(field);
		await act(async () => props.onChange({ target: { value: "Remote fix" } }));
		await flush();
		const hostRow = container.querySelector(
			'[data-sidebar-device="dev-studio"] [data-device-session] button',
		) as unknown as Record<string, unknown>;
		expect(hostRow).not.toBeNull();
		const focus = vi.fn();
		hostRow.focus = focus;
		const preventDefault = vi.fn();
		await act(async () => props.onKeyDown({ key: "Enter", nativeEvent: { isComposing: false }, preventDefault }));
		expect(preventDefault).toHaveBeenCalled();
		expect(focus).toHaveBeenCalled();
	});

	it("groups native history and live agent worktrees under the paired host's project with an empty stock index", async () => {
		const project = "/Users/kim/code/momo";
		const worktree = (name: string) => `/Users/kim/momo/workspaces/momo/agent-${name}`;
		const history = session("momo-journal:codex:saved", worktree("aaaa1111"), {
			catalogHistory: true,
			messageCount: 0,
			firstMessage: "",
			title: "Saved work",
			status: "error",
		});
		const live = session("momo-live:unsaved", worktree("bbbb2222"), {
			ownerStatus: "running",
			heldOnHost: true,
			messageCount: 0,
			firstMessage: "",
			title: "Live work",
			restoredFamily: null,
		});
		const rows = [history, live];
		const omp = installWithRemote(() => rows);
		const branch = "momo/agent/agent-bbbb2222";
		Object.assign(omp.sessions, {
			targets: async () => ({
				[live.path]: {
					path: live.cwd,
					repository: { root: project, name: "momo" },
					head: { kind: "branch", name: branch },
				},
			}),
		});
		onTestFinished(resetSessionTargetsForTest);
		const initial = { projects: [{ path: project, addedAt: 1 }], removed: [], worktrees: {} };
		omp.sidebarProjects.lists["dev-studio"] = initial;
		await mountOnlineHost();

		// The project list was read first. Publishing the catalog brings its folder facts to this open view.
		expect(container.querySelector('[data-sidebar-device="dev-studio"]')?.textContent).not.toContain("Saved work");
		await pushHostProjects(omp, {
			...initial,
			worktrees: { [history.cwd]: project, [live.cwd]: project },
			worktreeKinds: { [history.cwd]: "agent", [live.cwd]: "agent" },
		});
		const groups = container.querySelectorAll('[data-sidebar-device="dev-studio"] [data-device-group]');
		expect([...groups].map(group => group.getAttribute("data-device-group"))).toEqual([project]);
		expect(groups[0]?.textContent).toContain("Live work");
		expect(groups[0]?.querySelector('[data-session-head="branch"]')?.getAttribute("title")).toBe(
			translate("sidebar.row.branchTip", { branch }),
		);
		const child = groups[0]?.querySelector("[data-sidebar-loose-children]");
		expect(child?.textContent).toContain("Saved work");
		expect(child?.textContent).toContain(translate("sidebar.family.kind.worktree"));
	});

	it("puts a host worktree's session under its project, as the host's git says, and removes them together", async () => {
		const WT = "/Users/kim/.omp/wt/gui-agent-a1b2c3-0a1b2c3";
		const omp = installWithRemote(device => [
			...REMOTE,
			session("/Users/kim/.omp/agent/sessions/wt/two.jsonl", WT, { title: "Worktree fix", device }),
		]);
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [{ path: "/Users/kim/code/app", addedAt: 1 }],
			removed: [],
			worktrees: { [WT]: "/Users/kim/code/app" },
		};
		await mountOnlineHost();

		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		expect(section?.querySelector(`[data-device-group="${WT}"]`)).toBeNull();
		const app = section?.querySelector('[data-device-group="/Users/kim/code/app"]');
		expect(app?.textContent).toContain("Remote fix");
		expect(app?.textContent).toContain("Worktree fix");
		expect(section?.querySelectorAll("[data-device-group]")).toHaveLength(1);

		await fire(app?.querySelector(".group\\/head") ?? null, "onContextMenu");
		await fire(menuItem(translate("common.delete")), "onClick");
		await confirmProjectDelete();
		expect(section?.querySelector("[data-device-group]")).toBeNull();
		expect(section?.textContent).not.toContain("Worktree fix");
	});

	it("hides a host session whose folder is gone there (a removed worktree), as this computer's own sidebar does", async () => {
		const WT = "/Users/kim/.omp/wt/gui-agent-m41hj7-5a1b2c3";
		const omp = installWithRemote(device => [
			...REMOTE,
			session("/Users/kim/.omp/agent/sessions/wt/old.jsonl", WT, { title: "Old agent work", device }),
		]);
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [{ path: "/Users/kim/code/app", addedAt: 1 }],
			removed: [],
			worktrees: {},
			gone: [WT],
		};
		await mountOnlineHost();
		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		expect(section?.querySelector(`[data-device-group="${WT}"]`)).toBeNull();
		expect(section?.textContent).not.toContain("Old agent work");
		expect(section?.textContent).toContain("Remote fix");
	});

	// #182: the host's list had dropped a landed worker's removed worktree (neither `worktrees` nor `gone` named it)
	// while the device still listed a session there: it stood as a top-level folder of the host's section.
	it("makes no project of a removed Momo worktree the host's list no longer names", async () => {
		const WT = "/Users/kim/momo/workspaces/app/agent-32822818";
		const omp = installWithRemote(device => [
			...REMOTE,
			session("/Users/kim/.omp/agent/sessions/wt/merged.jsonl", WT, { title: "Merged worker", device }),
		]);
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [{ path: "/Users/kim/code/app", addedAt: 1 }],
			removed: [],
			worktrees: {},
		};
		await mountOnlineHost();
		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		expect(section?.querySelector(`[data-device-group="${WT}"]`)).toBeNull();
		expect(section?.textContent).not.toContain("agent-32822818");
		expect(section?.textContent).not.toContain("Merged worker");
		expect(section?.textContent).toContain("Remote fix");
	});

	it("marks a host session whose folder is gone there and opens the sheet for that device", async () => {
		const omp = installWithRemote();
		const APP = "/Users/kim/code/app";
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [{ path: APP, addedAt: 1 }],
			removed: [],
			worktrees: {},
			gone: [APP],
		};
		await mountOnlineHost();
		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		const row = section?.querySelector("[data-device-session]");
		expect(row?.getAttribute("data-folder-missing")).toBe("true");
		expect(row?.querySelector("[data-folder-missing-mark]")?.textContent).toBe(translate("sessionFolder.gone"));
		expect(row?.querySelector("button")?.getAttribute("title")).toContain(APP);

		omp.tabs.spawn.mockResolvedValueOnce({ tabId: null, refusal: "folder-missing", folder: APP } as never);
		await fire(row?.querySelector("button") ?? null, "onClick");
		expect(useUiStore.getState().missingFolder).toMatchObject({ device: "dev-studio", folder: APP });
	});

	// The user's report (29 Oct 2026, "remote-only session bug again"): the desktop's section for the Mac showed
	// `gui-f-07-e-contracts-…` and `gui-f-05-work-time-…` groups the Mac's own sidebar did not. Their worktrees had
	// been removed: the Mac's list kept a folder removed while it ran as still there, and after a relaunch named it
	// gone with no project, so a session of it a tab still held became a project of its own on the device. The host's
	// list can name the missing folders on the first read or push them to an already open device.
	it.each([
		["went while it ran", true],
		["were gone before its first pass (a relaunch)", false],
	])(
		"never shows a host's removed worktree as a project, whose worktrees %s: its sessions hide, or sit under its project while a tab in use holds one",
		async (_history, seenAlive) => {
			const APP = "/Users/kim/code/app";
			const wt = (name: string) => `/Users/kim/momo/workspaces/app/${name}`;
			const row = (name: string, title: string, extra: Partial<SessionInfo> = {}) =>
				session(`/Users/kim/.omp/agent/sessions/${name}/one.jsonl`, wt(name), {
					title,
					device: "dev-studio",
					...extra,
				});
			// A tab here the person uses holds f-04, a window there holds f-05 (`heldOnHost`); f-07's tab here was restored
			// by this computer's relaunch and never shown (asleep: the host never saw it), nothing holds f-06.
			const worktreeSessions = [
				row("f-07-e-contracts", "전자계약 테스트 수정"),
				row("f-05-work-time", "F-05 출퇴근 기록", { heldOnHost: true }),
				row("f-06-payslips", "급여명세서 잠김 수정"),
				row("f-04-feedback", "피드백 화면"),
			];
			const omp = installWithRemote(() => [...REMOTE, ...worktreeSessions]);
			const gone = worktreeSessions.map(row => row.cwd);
			const before: SidebarProjectsState = {
				projects: [{ path: APP, addedAt: 1 }],
				removed: [],
				worktrees: Object.fromEntries(gone.map(cwd => [cwd, APP])),
			};
			const after = { ...before, gone };
			omp.sidebarProjects.lists["dev-studio"] = seenAlive ? before : after;
			seedStores();
			useTabsStore.setState(state => ({
				tabs: [
					...state.tabs,
					{
						id: "tr",
						cwd: wt("f-07-e-contracts"),
						status: "asleep",
						kind: "agent",
						unreadDone: false,
						device: "dev-studio",
						sessionPath: "/Users/kim/.omp/agent/sessions/f-07-e-contracts/one.jsonl",
					},
					{
						id: "tu",
						cwd: wt("f-04-feedback"),
						status: "ready",
						kind: "agent",
						unreadDone: false,
						device: "dev-studio",
						sessionPath: "/Users/kim/.omp/agent/sessions/f-04-feedback/one.jsonl",
					},
				],
			}));
			pairHost("online");
			await mount(<Sidebar />);

			const section = container.querySelector('[data-sidebar-device="dev-studio"]');
			if (seenAlive) {
				expect(section?.textContent).toContain("급여명세서 잠김 수정");
				await pushHostProjects(omp, after);
			}
			// No removed worktree is a project there.
			expect(
				[...(section?.querySelectorAll("[data-device-group]") ?? [])].map(group =>
					group.getAttribute("data-device-group"),
				),
			).toEqual([APP]);
			const app = section?.querySelector(`[data-device-group="${APP}"]`);
			// The sessions a tab the person uses holds, here or on the host, are rows of the project the worktree was cut
			// from.
			expect(app?.textContent).toContain("피드백 화면");
			expect(app?.textContent).toContain("F-05 출퇴근 기록");
			// A finished worktree's session no tab in use holds went with its worktree, as on the host: a tab restored
			// asleep here does not bring it back.
			expect(section?.textContent).not.toContain("전자계약 테스트 수정");
			expect(section?.textContent).not.toContain("급여명세서 잠김 수정");
			expect(app?.textContent).toContain("Remote fix");
		},
	);

	// The user's report (29 Oct 2026): the host's own sidebar hid only the sessions of a gone Momo worktree, while a
	// device hid the host's sessions of every folder in its `gone` list (a deleted /tmp folder), so one host showed
	// different rows on itself and on a device. Both now draw the same rule (`sidebarRows`, shared).
	it("shows the same rows for the same host data on the host's own sidebar and on a device's section", async () => {
		const APP = "/Users/kim/code/app";
		const SCRATCH = "/tmp/scratch-3";
		const OLD = "/Users/kim/code/old";
		const WT_LIVE = "/Users/kim/.omp/wt/gui-live-1111111";
		const WT_GONE = "/Users/kim/.omp/wt/gui-gone-2222222";
		const WT_AGENT = "/Users/kim/.omp/wt/gui-agent-3333333";
		const rows = (device?: string) => [
			session("/s/app.jsonl", APP, { title: "App work", device }),
			session("/s/scratch.jsonl", SCRATCH, { title: "Scratch work", device }),
			session("/s/old.jsonl", OLD, { title: "Old project work", device }),
			session("/s/live.jsonl", WT_LIVE, { title: "Live worktree work", device }),
			session("/s/gone.jsonl", WT_GONE, { title: "Gone worktree work", device }),
			session("/s/agent.jsonl", WT_AGENT, { title: "Agent worktree work", device, openedBySession: null }),
		];
		const titles = [
			"App work",
			"Scratch work",
			"Old project work",
			"Live worktree work",
			"Gone worktree work",
			"Agent worktree work",
		];
		const omp = installMockOmp(rows());
		omp.sessions.list.mockImplementation(async (_scope, device) => rows(device));
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === APP
							? { project: "app", root: APP, worktree: null }
							: cwd === WT_AGENT
								? {
										project: "app",
										root: APP,
										worktree: { kind: "agent", branch: "agent/work", slug: "agent" },
									}
								: cwd === WT_LIVE
									? {
											project: "app",
											root: APP,
											worktree: { kind: "other", branch: "feature/live", slug: "live" },
										}
									: null,
					]),
				),
			),
		};
		const hostList: SidebarProjectsState = {
			projects: [
				{ path: APP, addedAt: 3 },
				{ path: SCRATCH, addedAt: 2, missing: true },
			],
			removed: [OLD],
			worktrees: { [WT_LIVE]: APP, [WT_GONE]: APP, [WT_AGENT]: APP },
			worktreeKinds: { [WT_LIVE]: "other", [WT_AGENT]: "agent" },
			gone: [SCRATCH, WT_GONE],
		};
		omp.sidebarProjects.lists.local = hostList;
		omp.sidebarProjects.lists["dev-studio"] = hostList;
		useSessionStore.setState({ sessionId: "attached-id", cwd: APP, isStreaming: false });
		useTabsStore.setState({
			tabs: [{ id: "t0", cwd: APP, status: "ready", kind: "agent", unreadDone: false }],
			activeTabId: "t0",
			bundles: new Map(),
		});
		pairHost("online");
		await mount(<Sidebar />);

		// A group the host's sidebar draws folded renders no rows: open them all before reading.
		await expandWorkspaceGroups();
		type Placed = Record<string, { missing: boolean; titles: string[] }>;
		const place = (groups: Element[], key: string, text: (group: Element) => string): Placed =>
			Object.fromEntries(
				groups.map(group => {
					const body = text(group);
					return [
						group.getAttribute(key) ?? "",
						{
							missing:
								group.hasAttribute("data-project-missing") || group.closest("[data-project-missing]") !== null,
							titles: titles.filter(title => body.includes(title)),
						},
					];
				}),
			);
		const host = place(
			[...container.querySelectorAll("[data-workspace-group]")] as unknown as Element[],
			"data-workspace-group",
			header =>
				container.querySelector(`[data-session-group="${header.getAttribute("data-workspace-group")}"]`)
					?.textContent ?? "",
		);
		const device = place(
			[
				...container.querySelectorAll('[data-sidebar-device="dev-studio"] [data-device-group]'),
			] as unknown as Element[],
			"data-device-group",
			group => group.textContent ?? "",
		);
		expect(device).toEqual(host);
		expect(host[APP]?.titles).toEqual(["App work", "Live worktree work"]);
		expect(host[SCRATCH]).toEqual({ missing: true, titles: ["Scratch work"] });
		expect(Object.keys(host).sort()).toEqual([APP, SCRATCH]);
	});

	// The user's report (29 Oct 2026, "the section that doesn't exist came back"): 데스크탑's section for the Mac listed
	// "전자계약 테스트 수정" and "F-05 출퇴근 기록" under yuyu-mos above "알림 권한 정정", while the Mac itself showed only
	// the last. Disk care had removed their worktrees once their work landed (the Mac's list names both folders gone and
	// maps them to yuyu-mos); the desktop's relaunch had restored its tabs on them asleep, and an asleep tab counted as
	// holding the session. A finished worktree's session stays listed only while a tab the person uses holds it, on the
	// host's own sidebar and on a device's section alike, as a project's row and as a child under the session whose
	// agent opened it (the family path skipped the project rule).
	it.each([
		["restored asleep by a relaunch", { status: "asleep" as const }, false],
		["the ghost of last run's strip", { status: "starting" as const, ghost: true as const }, false],
		// In use and at work: a finished child that landed clean and is idle is no family row anyway (`isShownOpened`).
		["in use", { status: "running" as const }, true],
	])(
		"lists a landed worktree's sessions held by a tab %s exactly as the host does",
		async (_how, tabState, listed) => {
			const YUYU = "/Users/seuput/Desktop/GitHub/yuyu-mos";
			const F07 = "/Users/seuput/.omp/wt/gui-f-07-e-contracts-3795397";
			const F05 = "/Users/seuput/.omp/wt/gui-f-05-work-time-3795397";
			const F03 = "/Users/seuput/.omp/wt/gui-f-03-notices-3795397";
			// The host's files as this computer's own list names them (`/s`) and as the device's section does (`/h`): one
			// computer plays both here, and a device's tab must not name a session of this computer's own list.
			const at = (device: string | undefined, name: string) => `${device ? "/h" : "/s"}/${name}.jsonl`;
			const rows = (device?: string) => [
				session(at(device, "f07"), F07, { title: "전자계약 테스트 수정", device, created: "2026-10-28T01:58:19Z" }),
				session(at(device, "f05"), F05, { title: "F-05 출퇴근 기록", device, created: "2026-10-28T01:58:20Z" }),
				session(at(device, "alert"), YUYU, { title: "알림 권한 정정", device, created: "2026-10-29T03:00:00Z" }),
				session(at(device, "boss"), YUYU, { title: "Orchestrator", device, created: "2026-10-28T01:50:00Z" }),
				// Its last turn failed, so its opener's family lists it as one to look at, landed or not.
				session(at(device, "f03"), F03, {
					title: "F-03 공지사항",
					device,
					created: "2026-10-28T01:58:21Z",
					status: "error",
				}),
			];
			// The project's own rows; F-03's place is its opener's family, read below.
			const titles = ["전자계약 테스트 수정", "F-05 출퇴근 기록", "알림 권한 정정", "Orchestrator"];
			const omp = installMockOmp(rows());
			omp.sessions.list.mockImplementation(async (_scope, device) => rows(device));
			(omp as unknown as Record<string, unknown>).projectOrigins = {
				get: vi.fn(async (cwds: string[]) =>
					Object.fromEntries(
						cwds.map(cwd => [cwd, cwd === YUYU ? { project: "yuyu-mos", root: YUYU, worktree: null } : null]),
					),
				),
			};
			// The Mac's list as its sidebar-projects pass wrote it after disk care removed the worktrees.
			const hostList: SidebarProjectsState = {
				projects: [{ path: YUYU, addedAt: 1 }],
				removed: [],
				worktrees: { [F07]: YUYU, [F05]: YUYU, [F03]: YUYU },
				gone: [F07, F05, F03],
			};
			omp.sidebarProjects.lists.local = hostList;
			omp.sidebarProjects.lists["dev-studio"] = hostList;
			const tab = (id: string, cwd: string, name: string, device?: string, opener?: string) => ({
				id,
				cwd,
				kind: "agent" as const,
				unreadDone: false,
				sessionPath: at(device, name),
				...(device ? { device } : {}),
				// The orchestrator's agent opened F-03: its tab names the opener's file, as a relaunch restores it.
				...(opener ? { openedBySession: at(device, opener) } : {}),
				...tabState,
			});
			useSessionStore.setState({ sessionId: "attached-id", cwd: YUYU, isStreaming: false });
			useTabsStore.setState({
				tabs: [
					{
						id: "t0",
						cwd: YUYU,
						status: "ready",
						kind: "agent",
						unreadDone: false,
						sessionPath: "/s/alert.jsonl",
					},
					// This computer's own tabs on the host's sessions (its own sidebar) and the device's tabs on them.
					tab("h07", F07, "f07"),
					tab("h05", F05, "f05"),
					tab("h03", F03, "f03", undefined, "boss"),
					tab("d07", F07, "f07", "dev-studio"),
					tab("d05", F05, "f05", "dev-studio"),
					tab("d03", F03, "f03", "dev-studio", "boss"),
				],
				activeTabId: "t0",
				bundles: new Map(),
			});
			const DEVICE_BOSS = `device:dev-studio:${at("dev-studio", "boss")}`;
			// The orchestrator's family is open on both sides, so every child it lists is a row to read.
			useSidebarSubagentsStore.setState({ expanded: new Set([at(undefined, "boss"), DEVICE_BOSS]) });
			pairHost("online");
			await mount(<Sidebar />);
			await expandWorkspaceGroups();

			const shown = (text: string | null | undefined) => titles.filter(title => (text ?? "").includes(title));
			const host = shown(container.querySelector(`[data-session-group="${YUYU}"]`)?.textContent);
			const device = shown(
				container.querySelector(`[data-sidebar-device="dev-studio"] [data-device-group="${YUYU}"]`)?.textContent,
			);
			expect(device).toEqual(host);
			expect(host).toEqual(listed ? titles : ["알림 권한 정정", "Orchestrator"]);
			// F-03 is a child under its opener on both sides while a tab in use holds it, and no row at all otherwise.
			const children = (key: string) =>
				[...container.querySelectorAll(`[data-sidebar-family="${key}"] [data-sidebar-opened-session]`)].map(row =>
					row.getAttribute("data-session-path"),
				);
			expect(children(at(undefined, "boss"))).toEqual(listed ? [at(undefined, "f03")] : []);
			expect(children(DEVICE_BOSS)).toEqual(listed ? [at("dev-studio", "f03")] : []);
			expect(container.querySelectorAll(`[data-session-path="${at(undefined, "f03")}"]`).length).toBe(
				listed ? 1 : 0,
			);
			expect(container.querySelectorAll(`[data-session-path="${at("dev-studio", "f03")}"]`).length).toBe(
				listed ? 1 : 0,
			);
			// Never a project of their own, on either side.
			for (const gone of [F07, F05, F03]) {
				expect(container.querySelector(`[data-workspace-group="${gone}"]`)).toBeNull();
				expect(container.querySelector(`[data-device-group="${gone}"]`)).toBeNull();
			}
		},
	);

	it("shows the host's own project list, empty projects too, and removes one there", async () => {
		const omp = installWithRemote();
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [
				{ path: "/Users/kim/code/app", addedAt: 1 },
				{ path: "/Users/kim/code/empty", addedAt: 2 },
			],
			removed: [],
			worktrees: {},
		};
		await mountOnlineHost();

		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		// The host's list, read over the link: an empty project there keeps its header here.
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith({ action: "get" }, "dev-studio");
		const empty = section?.querySelector('[data-device-group="/Users/kim/code/empty"]');
		expect(empty?.textContent).toContain("empty");
		expect(empty?.querySelector("[data-device-session]")).toBeNull();
		// This computer's own list never shows the host's project.
		expect(container.querySelector('[data-workspace-group="/Users/kim/code/empty"]')).toBeNull();

		await fire(empty?.querySelector(".group\\/head") ?? null, "onContextMenu");
		await fire(menuItem(translate("common.delete")), "onClick");
		await confirmProjectDelete();
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith(
			{ action: "remove", path: "/Users/kim/code/empty" },
			"dev-studio",
		);
		expect(section?.querySelector('[data-device-group="/Users/kim/code/empty"]')).toBeNull();
		expect(omp.sidebarProjects.lists["dev-studio"]?.removed).toEqual(["/Users/kim/code/empty"]);
	});

	it("hides this computer's open tab on a host project another local profile of the host owns", async () => {
		const omp = installWithRemote();
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [
				{ path: "/Users/kim/code/app", addedAt: 1 },
				{ path: "/Users/kim/code/web", addedAt: 2 },
			],
			removed: [],
			worktrees: {},
			foreign: ["/Users/kim/code/web"],
			layout: emptyLayout,
		};
		seedStores();
		useTabsStore.setState(state => ({
			tabs: [
				...state.tabs,
				{
					id: "t-web",
					device: "dev-studio",
					cwd: "/Users/kim/code/web",
					sessionPath: "/Users/kim/.omp/agent/sessions/web/open.jsonl",
					title: "Web open tab",
					status: "running",
					kind: "agent",
					unreadDone: false,
				},
				{
					id: "t-web-wt",
					device: "dev-studio",
					cwd: "/Users/kim/.omp/wt/gui-web-fresh",
					sessionPath: "/Users/kim/.omp/wt/gui-web-fresh/made.jsonl",
					title: "Web worktree tab",
					status: "running",
					kind: "agent",
					unreadDone: false,
					worktree: {
						name: "fresh",
						branch: "momo/fresh",
						baseCwd: "/Users/kim/code/web",
						path: "/Users/kim/.omp/wt/gui-web-fresh",
					},
				},
			],
		}));
		pairHost("online");
		await mount(<Sidebar />);
		await flush();

		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		expect(section?.textContent).toContain("Remote fix");
		expect(section?.textContent).not.toContain("Web open tab");
		expect(section?.textContent).not.toContain("Web worktree tab");
		expect(section?.querySelector('[data-device-group="/Users/kim/code/web"]')).toBeNull();
		expect(section?.querySelector('[data-device-group="/Users/kim/.omp/wt/gui-web-fresh"]')).toBeNull();
	});

	it("a host project's Delete leaves the host's list with its sessions kept, or deletes them on the host when the box is ticked", async () => {
		const APP = "/Users/kim/code/app";
		const ONE = "/Users/kim/.omp/agent/sessions/app/one.jsonl";
		const omp = installWithRemote(device => [
			...REMOTE,
			session("/Users/kim/.omp/agent/sessions/app/two.jsonl", APP, { title: "Second fix", device }),
		]);
		omp.sidebarProjects.lists["dev-studio"] = {
			projects: [
				{ path: APP, addedAt: 2 },
				{ path: "/Users/kim/code/other", addedAt: 1 },
			],
			removed: [],
			worktrees: {},
		};
		await mountOnlineHost();

		const section = () => container.querySelector('[data-sidebar-device="dev-studio"]');
		const openDelete = async (path: string) => {
			await fire(section()?.querySelector(`[data-device-group="${path}"] .group\\/head`) ?? null, "onContextMenu");
			// The host's menu is the one builder: its Delete is its last item, and there is no Remove from sidebar.
			expect(menuItemLabels().at(-1)).toBe("Delete");
			expect(menuItemLabels()).not.toContain("Remove from sidebar");
			await fire(menuItem(translate("common.delete")), "onClick");
		};

		// Box off: the project leaves the host's list; its two saved sessions are not touched.
		await openDelete("/Users/kim/code/other");
		await confirmProjectDelete();
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith(
			{ action: "remove", path: "/Users/kim/code/other" },
			"dev-studio",
		);
		expect(omp.sessions.delete).not.toHaveBeenCalled();

		// Box ticked: the host's sessions go through the delete path to the host, then the project leaves its list.
		await openDelete(APP);
		const dialog = document.body.querySelector('[role="dialog"]');
		expect(dialog?.textContent).toContain("Also delete its 2 saved sessions");
		await confirmProjectDelete(true);
		expect(omp.sessions.delete.mock.calls.map(call => [...call]).sort()).toEqual([
			[ONE, "dev-studio"],
			["/Users/kim/.omp/agent/sessions/app/two.jsonl", "dev-studio"],
		]);
		expect(omp.sidebarProjects.command).toHaveBeenCalledWith({ action: "remove", path: APP }, "dev-studio");
		expect(section()?.querySelector(`[data-device-group="${APP}"]`)).toBeNull();
		expect(omp.sidebarProjects.lists["dev-studio"]?.removed).toEqual(["/Users/kim/code/other", APP]);
		// This computer's own list was never asked.
		expect(omp.sidebarProjects.command).not.toHaveBeenCalledWith(
			expect.objectContaining({ action: "remove" }),
			undefined,
		);
	});

	it("shows an offline host as one offline line with no sessions", async () => {
		const omp = installWithRemote();
		seedStores();
		pairHost("offline");
		await mount(<Sidebar />);

		const section = container.querySelector('[data-sidebar-device="dev-studio"]');
		expect(section?.getAttribute("data-device-state")).toBe("offline");
		const badge = section?.querySelector("[data-device-offline]");
		expect(badge?.textContent).toBe(translate("remote.state.offline"));
		expect(badge?.getAttribute("title")).toBe(translate("remote.sidebar.offline"));
		expect(section?.querySelector("[data-device-session]")).toBeNull();
		expect(omp.sessions.list).not.toHaveBeenCalledWith("global", "dev-studio");
		// Nothing can start there: no dead button takes the name's room in a narrow sidebar.
		expect(section?.querySelector('[data-sidebar-device-add="dev-studio"]')).toBeNull();
	});

	it("asks to check Tailscale on a long offline line only while this computer's Tailscale is down", async () => {
		installWithRemote();
		seedStores();
		pairHost("offline");
		useRemoteStore.setState({ downSince: { "dev-studio": Date.now() - TAILSCALE_HINT_AFTER_MS } });
		await mount(<Sidebar />);
		const title = () => container.querySelector("[data-device-offline]")?.getAttribute("title");
		const setTailnet = async (tailnet: RemoteState["tailnet"]) => {
			const remote = useRemoteStore.getState().state;
			if (!remote) throw new Error("no remote state");
			await act(async () => useRemoteStore.getState().apply({ ...remote, tailnet }));
		};

		// Tailscale up: the host itself is off, which the line already says.
		expect(title()).toBe(translate("remote.sidebar.offline"));
		await setTailnet("not-running");
		expect(title()).toBe(`${translate("remote.sidebar.offline")} ${translate("remote.sidebar.tailscaleHint")}`);
		await setTailnet("ready");
		expect(title()).toBe(translate("remote.sidebar.offline"));
	});

	it("puts the host's no-project sessions in its Chats section, by the host's own workspace, as the host does", async () => {
		const work = session("/Users/kim/.omp/agent/sessions/-.omp-work/two.jsonl", "/Users/kim/.omp/work", {
			title: "Opened in the host's workspace",
			device: "dev-studio",
		});
		const omp = installWithRemote(() => [...REMOTE, work]);
		omp.sidecar.defaultWorkspace.mockImplementation(async (device?: string) =>
			device === "dev-studio" ? "/Users/kim/.omp/work" : "/default/work",
		);
		await mountOnlineHost();

		const chats = () => container.querySelector('[data-sidebar-chats="dev-studio"]');
		expect(omp.sidecar.defaultWorkspace).toHaveBeenCalledWith("dev-studio");
		expect(chats()?.textContent).toContain("Opened in the host's workspace");
		expect(chats()?.textContent).not.toContain("Remote fix");
		expect(container.querySelector('[data-sidebar-device="dev-studio"] [data-device-group]')?.textContent).toContain(
			"Remote fix",
		);
	});

	// Which sessions and groups a sidebar lists, drawn by both paths that list a computer's sessions: the host's own
	// sidebar (a phone page of the host draws the same component) and a paired device's section for that host. One world
	// holds every combination of folder, holder and opener, each fed to a path as that path learns it. Nearly every
	// session's last run failed, so a child the rules list shows (a family row or a loose child) whatever its status rule.
	describe("one world drawn by the host's own sidebar and by a device's section", () => {
		const APP = "/Users/kim/code/app";
		const LOOSE = "/Users/kim/code/loose";
		const FOLDERS = {
			app: APP,
			old: "/Users/kim/code/old",
			scr: "/tmp/scratch-3",
			loose: LOOSE,
			wtl: "/Users/kim/.omp/wt/gui-live-1111111",
			wta: "/Users/kim/.omp/wt/gui-agent-3333333",
			wtg: "/Users/kim/.omp/wt/gui-gone-2222222",
			wtb: "/Users/kim/.omp/wt/gui-api-6666666",
			chat: "/default/work",
		} as const;
		// no: nothing holds it; rdy: a tab here in use; slp: a tab here restored asleep; gho: last run's ghost tab; els: a
		// paired device's tab the host runs; hsl: one the host runs that stayed asleep since a relaunch; wrk: another window
		// of the host works on it; idl: another window of the host holds it idle (no work to light).
		const HOLDERS = ["no", "rdy", "slp", "gho", "els", "hsl", "wrk", "idl"] as const;
		// pl: the person's prompt; br: Boss's agent brief; bx: a brief from a sender nobody is titled as; rc: a closed record
		// naming Boss; rg: a closed record naming a deleted opener (brief from nobody listed); rv: the review list of a chat's
		// tab names it (no brief).
		const ORIGINS = ["pl", "br", "bx", "rc", "rg", "rv"] as const;
		const BOSS = "/h/boss.jsonl";
		const CHAT_BOSS = "/h/chat-boss.jsonl";
		const DELETED_OPENER = "/h/deleted.jsonl";
		const placed = Object.entries(FOLDERS)
			.flatMap(([code, cwd]) =>
				HOLDERS.flatMap(holder =>
					ORIGINS.map(origin => ({ token: `${code}.${holder}.${origin}`, cwd, holder, origin })),
				),
			)
			.map((cell, index) => ({
				...cell,
				path: `/h/${cell.token}.jsonl`,
				created: new Date(Date.UTC(2026, 9, 1) + index * 60_000).toISOString(),
			}));
		const hostList: SidebarProjectsState = {
			projects: [
				{ path: APP, addedAt: 3 },
				{ path: FOLDERS.scr, addedAt: 2, missing: true },
			],
			removed: [FOLDERS.old],
			worktrees: {
				[FOLDERS.wtl]: APP,
				[FOLDERS.wta]: APP,
				[FOLDERS.wtg]: APP,
				[FOLDERS.wtb]: APP,
			},
			worktreeKinds: {
				[FOLDERS.wtl]: "other",
				[FOLDERS.wta]: "agent",
			},
			gone: [FOLDERS.scr, FOLDERS.wtg],
		};
		const recordOf = (origin: string) => (origin === "rc" ? BOSS : origin === "rg" ? DELETED_OPENER : null);
		const briefOf = (origin: string) =>
			origin === "br" || origin === "rc"
				? wrapAgentMessage("Fix it", "Boss")
				: origin === "bx" || origin === "rg"
					? wrapAgentMessage("Fix it", "Nobody listed")
					: "hello";
		const heldThere = (holder: string) =>
			holder === "els" || holder === "hsl" || holder === "wrk" || holder === "idl";
		// The rows as the index lists them; a device's also carry what the host says beside each: who a record of its own
		// names as the opener, and that a tab there holds it.
		const rows = (device?: string): SessionInfo[] => [
			session(BOSS, APP, {
				title: "Boss",
				created: "2026-09-01T00:00:00Z",
				device,
				...(device ? { openedBySession: null } : {}),
			}),
			session(CHAT_BOSS, FOLDERS.chat, {
				title: "Chat boss",
				created: "2026-09-01T00:00:01Z",
				device,
				...(device ? { openedBySession: null, heldOnHost: true as const } : {}),
			}),
			...placed.map(cell =>
				session(cell.path, cell.cwd, {
					title: cell.token,
					created: cell.created,
					modified: cell.created,
					// Not `hsl`: the host reads an asleep hosted tab's state over the index's, a device reads the index; how
					// a child's status is read is not the listing rule, so those children finish clean on both.
					status: cell.holder === "hsl" ? "complete" : "error",
					firstMessage: briefOf(cell.origin),
					device,
					...(device ? { openedBySession: recordOf(cell.origin) } : {}),
					...(device && heldThere(cell.holder) ? { heldOnHost: true as const } : {}),
				}),
			),
		];
		const tabs = (device?: string) =>
			placed
				.filter(cell => cell.holder === "rdy" || cell.holder === "slp" || cell.holder === "gho")
				.map(cell => ({
					id: `t-${cell.token}`,
					cwd: cell.cwd,
					status:
						cell.holder === "slp"
							? ("asleep" as const)
							: cell.holder === "gho"
								? ("starting" as const)
								: ("ready" as const),
					...(cell.holder === "gho" ? { ghost: true as const } : {}),
					kind: "agent" as const,
					unreadDone: false,
					sessionPath: cell.path,
					sessionId: cell.path,
					lastRun: { stopReason: "error" as const, text: "" },
					// A worktree git cannot read yet (`projectOrigins` says nothing of it): its tab's own binding names the project.
					...(!device && cell.cwd === FOLDERS.wtb
						? {
								worktree: {
									name: "api",
									branch: "feature/api",
									baseCwd: APP,
									path: FOLDERS.wtb,
								},
							}
						: {}),
					...(device ? { device } : {}),
				}));
		// What the host's main says of its sessions: the ones it works on, and the ones it runs for a paired phone.
		const worldSummaries = [
			...placed
				.filter(cell => cell.holder === "wrk")
				.map(cell => summary(cell.path, { cwd: cell.cwd, status: "running" })),
			...placed
				.filter(cell => cell.holder === "els" || cell.holder === "hsl")
				.map(cell =>
					summary(cell.path, {
						sessionId: cell.path,
						title: cell.token,
						cwd: cell.cwd,
						status: cell.holder === "hsl" ? "asleep" : "error",
						openFor: "phone",
					}),
				),
		];
		const tokenOf = new Map<string, string>([
			[BOSS, "Boss"],
			[CHAT_BOSS, "ChatBoss"],
			...placed.map(cell => [cell.path, cell.token] as const),
		]);

		function install(device?: string): MockOmp {
			const omp = installMockOmp(rows());
			omp.sessions.list.mockImplementation(async (_scope, asked) => (asked === device ? rows(device) : []));
			omp.sidebarProjects.lists[device ?? "local"] = hostList;
			(omp as unknown as Record<string, unknown>).projectOrigins = {
				get: vi.fn(async (cwds: string[]) =>
					Object.fromEntries(
						cwds.map(cwd => [
							cwd,
							cwd === APP
								? { project: "app", root: APP, worktree: null }
								: cwd === FOLDERS.wta
									? {
											project: "app",
											root: APP,
											worktree: { kind: "agent", branch: "agent/work", slug: "agent" },
										}
									: cwd === FOLDERS.wtl
										? {
												project: "app",
												root: APP,
												worktree: { kind: "other", branch: "feature/live", slug: "live" },
											}
										: cwd === FOLDERS.wtb
											? // The folder is there but git cannot say it is a worktree yet.
												{ project: "gui", root: FOLDERS.wtb, worktree: null }
											: null,
						]),
					),
				),
			};
			return omp;
		}

		/** Each group in order with its rows: `>` a family row under its opener, `~` a loose child; then Chats. */
		function read(groups: Element[], body: (group: Element) => Element | null, key: string, chats: Element | null) {
			const titles = (scope: Element | null) =>
				[...(scope?.querySelectorAll("[data-session-path], [data-device-session]") ?? [])].map(row => {
					const path = row.getAttribute("data-session-path") ?? row.getAttribute("data-device-session") ?? "";
					const token = tokenOf.get(path) ?? `?${path}`;
					if (!row.hasAttribute("data-sidebar-opened-session")) return token;
					return `${row.closest("[data-sidebar-loose-children]") ? "~" : ">"}${token}`;
				});
			return {
				groups: groups.map(group => ({
					group: group.getAttribute(key),
					missing: group.hasAttribute("data-project-missing") || group.closest("[data-project-missing]") !== null,
					rows: titles(body(group)),
				})),
				chats: titles(chats),
			};
		}

		async function drawnByHost() {
			install();
			useTabsStore.setState({
				tabs: [
					...tabs(),
					// The chat whose agent opened the `rv` sessions, by its tab here.
					{
						id: "t-chat-boss",
						cwd: FOLDERS.chat,
						status: "ready",
						kind: "chat",
						unreadDone: false,
						sessionPath: CHAT_BOSS,
					},
				],
				activeTabId: null,
				bundles: new Map(),
			});
			const review = (path: string): AgentReviewItem => ({
				tabId: `r:${path}`,
				sessionPath: path,
				title: path,
				state: "needs-review",
				commitsAhead: 0,
				files: 0,
				added: 0,
				removed: 0,
				uncommitted: 0,
				answer: "",
			});
			setSummaries(worldSummaries);
			useHostedSessionsStore.setState({ held: placed.filter(cell => cell.holder === "idl").map(cell => cell.path) });
			await mount(<Sidebar />);
			// Main's records, set after the sidebar's own first read of them (an empty pref here).
			act(() => {
				useClosedChildrenStore.setState({
					rows: placed.flatMap(cell => {
						const opener = recordOf(cell.origin);
						// A removed worktree's record names the checkout to open it in, which need not be its project.
						return opener
							? [
									{
										path: cell.path,
										openedBySession: opener,
										title: cell.token,
										cwd: cell.cwd === FOLDERS.wtg ? LOOSE : cell.cwd,
										closedAt: 0,
									},
								]
							: [];
					}),
				});
				useAgentReviewStore.setState({
					byTab: { "t-chat-boss": placed.filter(cell => cell.origin === "rv").map(cell => review(cell.path)) },
				});
			});
			await flush();
			await expandWorkspaceGroups();
			act(() => useSidebarSubagentsStore.setState({ expanded: new Set([BOSS]) }));
			await flush();
			return read(
				[...container.querySelectorAll("[data-workspace-group]")] as unknown as Element[],
				header =>
					container.querySelector(
						`[data-session-group="${header.getAttribute("data-workspace-group")}"]`,
					) as unknown as Element | null,
				"data-workspace-group",
				container.querySelector(`[data-sidebar-chats="${LOCAL_DEVICE}"]`) as unknown as Element | null,
			);
		}

		async function drawnByDevice() {
			install("dev-studio");
			useTabsStore.setState({ tabs: tabs("dev-studio"), activeTabId: null, bundles: new Map() });
			pairHost("online");
			setSummaries(worldSummaries, "dev-studio");
			await mount(<Sidebar />);
			act(() => useSidebarSubagentsStore.setState({ expanded: new Set([`device:dev-studio:${BOSS}`]) }));
			await flush();
			const section = container.querySelector('[data-sidebar-device="dev-studio"]') as unknown as Element | null;
			return read(
				[...(section?.querySelectorAll("[data-device-group]") ?? [])],
				group => group,
				"data-device-group",
				section?.querySelector('[data-sidebar-chats="dev-studio"]') ?? null,
			);
		}

		// The fixture holds the rows today, one row a line, so a commit that changes what the sidebar lists shows each row
		// it moves. `MOMO_UPDATE_SIDEBAR_WORLD=1` rewrites it; only for a change the commit names.
		const pinned = (drawn: { groups: unknown; chats: unknown }) => {
			const file = new URL("./__fixtures__/sidebar-world.json", import.meta.url);
			const text = `${JSON.stringify(drawn, null, "\t")}\n`;
			if (process.env.MOMO_UPDATE_SIDEBAR_WORLD === "1") writeFileSync(file, text);
			expect(text).toBe(readFileSync(file, "utf8"));
		};

		// The user's report (29 Oct 2026, "잘 완료된건데"): a child that finished cleanly with work nothing merged read as
		// failed. On every path it reads ready to merge (never the red ✕ or the error signal); a failed one is red; one
		// that landed clean is no row. Each path learns it its own way: this computer from its closed records and review
		// list, a device from what the host says beside each row (`childProblem`). A failed child whose Momo worktree
		// is gone and whose opener was deleted is no row either, not even a loose child of the checkout its record names.
		it("reads a finished child's status the same on both paths: unmerged is never red, failed is", async () => {
			const ORPHAN = "/h/orphan.jsonl";
			const kids = {
				"/h/merge.jsonl": "unmerged",
				"/h/broke.jsonl": "failed",
				"/h/clean.jsonl": undefined,
				[ORPHAN]: "failed",
			} as const;
			const openerOfKid = (path: string) => (path === ORPHAN ? DELETED_OPENER : BOSS);
			const sessionsFor = (device?: string) => [
				session(BOSS, APP, { title: "Boss", created: "2026-09-01T00:00:00Z", device, openedBySession: null }),
				...Object.entries(kids).map(([path, problem], index) =>
					session(path, path === ORPHAN ? FOLDERS.wtg : APP, {
						title: path,
						created: `2026-09-02T00:00:0${index}Z`,
						firstMessage: wrapAgentMessage("Fix it", path === ORPHAN ? "Deleted opener" : "Boss"),
						device,
						openedBySession: openerOfKid(path),
						...(device && problem ? { childProblem: problem } : {}),
					}),
				),
			];
			const familyOf = (scope: Element | null) =>
				Object.fromEntries(
					[...(scope?.querySelectorAll("[data-sidebar-opened-session]") ?? [])].map(row => [
						row.getAttribute("data-session-path"),
						{
							status: row.getAttribute("data-child-status"),
							token: row.querySelector("[data-family-status]")?.getAttribute("data-family-status") ?? null,
							signal: row.getAttribute("data-signal"),
						},
					]),
				);
			const review = (path: string, extra: Partial<AgentReviewItem>): AgentReviewItem => ({
				tabId: `r:${path}`,
				sessionPath: path,
				title: path,
				state: "needs-review",
				commitsAhead: 0,
				files: 0,
				added: 0,
				removed: 0,
				uncommitted: 0,
				answer: "",
				...extra,
			});

			const local = install();
			local.sessions.list.mockImplementation(async () => sessionsFor());
			useTabsStore.setState({ tabs: [], activeTabId: null, bundles: new Map() });
			await mount(<Sidebar />);
			// Main's records, set after the sidebar's own first read of them (an empty pref here).
			act(() => {
				useClosedChildrenStore.setState({
					rows: Object.keys(kids).map(path => ({
						path,
						openedBySession: openerOfKid(path),
						title: path,
						cwd: APP,
						closedAt: 0,
					})),
				});
				useAgentReviewStore.setState({
					byTab: {
						gone: [
							review("/h/merge.jsonl", { branch: "omp/agent/merge", baseBranch: "main", commitsAhead: 2 }),
							review("/h/broke.jsonl", { failed: true }),
							review(ORPHAN, { failed: true }),
						],
					},
				});
			});
			await flush();
			await expandWorkspaceGroups();
			act(() => useSidebarSubagentsStore.setState({ expanded: new Set([BOSS]) }));
			await flush();
			const host = familyOf(container as unknown as Element);
			act(() => root.unmount());
			container.remove();
			useAgentReviewStore.getState().reset();
			useClosedChildrenStore.getState().reset();

			const remote = install("dev-studio");
			remote.sessions.list.mockImplementation(async (_scope, asked) =>
				asked === "dev-studio" ? sessionsFor("dev-studio") : [],
			);
			pairHost("online");
			await mount(<Sidebar />);
			act(() => useSidebarSubagentsStore.setState({ expanded: new Set([`device:dev-studio:${BOSS}`]) }));
			await flush();
			const device = familyOf(
				container.querySelector('[data-sidebar-device="dev-studio"]') as unknown as Element | null,
			);

			expect(host).toEqual({
				"/h/merge.jsonl": { status: "unmerged", token: "unmerged", signal: null },
				"/h/broke.jsonl": { status: "failed", token: "failed", signal: "error" },
			});
			expect(device).toEqual(host);
		});

		// One rule draws both (`sidebarRows`); each path only gathers what it knows. The user's reports (23 and 29 Oct
		// 2026) were each a row one path listed and the other did not. It renders the whole placement matrix twice: 0.56 s
		// alone here, 1.5 s in a shard, 2.6 s and over 5 s on ubuntu-latest (runs 40867361817 and 40878652555, the same
		// files on a runner 1.5x slower throughout). Past the default 5 s its continuation kept rendering into the next
		// tests' container and failed 30 more of them.
		it("draws the same rows on the host's own sidebar and on a device's section", { timeout: 30_000 }, async () => {
			const host = await drawnByHost();
			pinned(host);
			act(() => root.unmount());
			container.remove();
			useClosedChildrenStore.getState().reset();
			useAgentReviewStore.getState().reset();
			useHostedSessionsStore.setState({ summaries: {}, held: [] });
			expect(await drawnByDevice()).toEqual(host);
		});

		// A filter keeps a project whose name matches with all its rows, and an empty project only by its name, on the
		// host and on a device alike (a device matched an empty project by its whole path, and kept only the matching rows
		// of a project whose name matched).
		it.each(["app", "kim/code", "Beta"])("filters by %j the same on both paths", async query => {
			const BETA = "/Users/kim/code/empty-beta";
			const list: SidebarProjectsState = {
				projects: [
					{ path: APP, addedAt: 3 },
					{ path: BETA, addedAt: 1 },
				],
				removed: [],
				worktrees: { [FOLDERS.wtl]: APP },
			};
			const rowsFor = (device?: string) => [
				session("/h/alpha.jsonl", APP, { title: "Alpha", device, ...(device ? { openedBySession: null } : {}) }),
				session("/h/live.jsonl", FOLDERS.wtl, {
					title: "Live",
					device,
					...(device ? { openedBySession: null } : {}),
				}),
			];
			const typed = async () => {
				const input = container.querySelector("[data-sidebar-filter]") as unknown as Record<string, unknown>;
				const props = input[
					Object.getOwnPropertyNames(input).find(key => key.startsWith("__reactProps$")) ?? ""
				] as {
					onChange: (event: unknown) => void;
				};
				await act(async () => props.onChange({ target: { value: query }, currentTarget: { value: query } }));
				await flush();
			};
			const titlesOf = (groups: Element[], body: (group: Element) => Element | null, key: string) =>
				Object.fromEntries(
					groups.map(group => [
						group.getAttribute(key),
						[...(body(group)?.querySelectorAll("[data-session-path], [data-device-session]") ?? [])].map(
							row => row.getAttribute("data-session-path") ?? row.getAttribute("data-device-session"),
						),
					]),
				);

			const local = install();
			local.sessions.list.mockImplementation(async () => rowsFor());
			local.sidebarProjects.lists.local = list;
			useTabsStore.setState({ tabs: [], activeTabId: null, bundles: new Map() });
			await mount(<Sidebar />);
			await typed();
			const host = titlesOf(
				[...container.querySelectorAll("[data-workspace-group]")] as unknown as Element[],
				header =>
					container.querySelector(
						`[data-session-group="${header.getAttribute("data-workspace-group")}"]`,
					) as unknown as Element | null,
				"data-workspace-group",
			);
			act(() => root.unmount());
			container.remove();

			const remote = install("dev-studio");
			remote.sessions.list.mockImplementation(async (_scope, asked) =>
				asked === "dev-studio" ? rowsFor("dev-studio") : [],
			);
			remote.sidebarProjects.lists["dev-studio"] = list;
			pairHost("online");
			await mount(<Sidebar />);
			await typed();
			const section = container.querySelector('[data-sidebar-device="dev-studio"]') as unknown as Element | null;
			const device = titlesOf(
				[...(section?.querySelectorAll("[data-device-group]") ?? [])],
				group => group,
				"data-device-group",
			);

			expect(host).toEqual(
				{
					app: { [APP]: ["/h/alpha.jsonl", "/h/live.jsonl"] },
					"kim/code": { [APP]: ["/h/alpha.jsonl"] },
					Beta: { [BETA]: [] },
				}[query],
			);
			expect(device).toEqual(host);
		});
	});

	describe("order", () => {
		afterEach(() => {
			vi.restoreAllMocks();
			delete document.documentElement.dataset.platform;
			Object.assign(window, { matchMedia: undefined });
			resetShellModeForTests();
		});
		function pairHosts(ids: readonly string[], deviceSectionOrder: string[] = []): void {
			pairHost("online");
			const remote = useRemoteStore.getState().state;
			if (!remote) throw new Error("no remote state");
			useRemoteStore.getState().apply({
				...remote,
				deviceSectionOrder,
				hosts: ids.map(deviceId => ({ deviceId, name: deviceId.replace("dev-", ""), state: "offline" as const })),
			});
		}
		const order = () =>
			[...container.querySelectorAll("[data-device-slot]")].map(slot =>
				(slot as unknown as Element).getAttribute("data-device-slot"),
			);
		const header = (id: string) => container.querySelector(`[data-device-drag-handle="${id}"]`);
		async function altArrow(id: string, key: "ArrowUp" | "ArrowDown"): Promise<void> {
			const element = header(id) as unknown as Record<string, unknown>;
			const propsKey = Object.getOwnPropertyNames(element).find(name => name.startsWith("__reactProps$")) ?? "";
			const props = element[propsKey] as { onKeyDown: (event: unknown) => void };
			await act(async () =>
				props.onKeyDown({ key, altKey: true, shiftKey: false, preventDefault() {}, stopPropagation() {} }),
			);
			await flush();
		}

		it.each(["desktop", "phone"])("follows each host projection without writing it back on %s", async view => {
			const omp = installWithRemote();
			seedStores();
			if (view === "phone") {
				document.documentElement.dataset.platform = "web";
				Object.assign(window, {
					matchMedia: (query: string) => ({
						matches: query === PHONE_QUERY || query === TOUCH_QUERY,
						addEventListener() {},
						removeEventListener() {},
					}),
				});
				resetShellModeForTests();
			}
			cacheDeviceOrder([LOCAL_DEVICE, "dev-office"]);
			const hosts = ["dev-office", "dev-studio"];
			pairHosts(hosts, ["dev-studio", "dev-office", LOCAL_DEVICE]);
			await mount(<Sidebar />);

			expect(order()).toEqual(["dev-studio", "dev-office", LOCAL_DEVICE]);
			expect(readCachedDeviceOrder()).toEqual(["dev-studio", "dev-office", LOCAL_DEVICE]);
			await act(async () => pairHosts(hosts, []));
			expect(order()).toEqual([LOCAL_DEVICE, "dev-office", "dev-studio"]);
			expect(readCachedDeviceOrder()).toEqual([]);
			expect(omp.remote.setDeviceSectionOrder).not.toHaveBeenCalled();
			await altArrow("dev-office", "ArrowUp");
			expect(omp.remote.setDeviceSectionOrder).toHaveBeenCalledExactlyOnceWith([
				"dev-office",
				LOCAL_DEVICE,
				"dev-studio",
			]);
		});

		it("requests moves from the header menu and Alt+arrows, but not past an edge", async () => {
			const omp = installWithRemote();
			seedStores();
			pairHosts(["dev-studio"]);
			await mount(<Sidebar />);
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);

			await fire(header("dev-studio"), "onContextMenu");
			expect(menuItemLabels()).toEqual(["Move up", "Move down"]);
			const moveUp = [...document.body.querySelectorAll('[role="menuitem"]')].find(item =>
				(item.textContent ?? "").includes("Move up"),
			);
			await fire(moveUp as unknown as Element, "onClick");
			expect(omp.remote.setDeviceSectionOrder).toHaveBeenCalledExactlyOnceWith(["dev-studio", LOCAL_DEVICE]);
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);
			await act(async () => pairHosts(["dev-studio"], ["dev-studio", LOCAL_DEVICE]));
			expect(order()).toEqual(["dev-studio", LOCAL_DEVICE]);

			await altArrow("dev-studio", "ArrowDown");
			expect(omp.remote.setDeviceSectionOrder).toHaveBeenLastCalledWith([LOCAL_DEVICE, "dev-studio"]);
			await act(async () => pairHosts(["dev-studio"], [LOCAL_DEVICE, "dev-studio"]));
			// Past the edge nothing moves.
			await altArrow("dev-studio", "ArrowDown");
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);
			expect(omp.remote.setDeviceSectionOrder).toHaveBeenCalledTimes(2);
		});

		it("draws a remembered host above this device on the first frame, before the host list is read", async () => {
			const omp = installWithRemote();
			seedStores();
			useRemoteStore.getState().reset();
			cacheDeviceOrder(["dev-studio", LOCAL_DEVICE]);
			useSidebarFolds.setState({ knownHosts: [{ id: "dev-studio", name: "studio" }] });
			await mount(<Sidebar />);

			// First frame: the host's header sits above this device's list, quietly waiting.
			expect(order()).toEqual(["dev-studio", LOCAL_DEVICE]);
			const section = container.querySelector('[data-sidebar-device="dev-studio"]');
			expect(section?.getAttribute("data-device-pending")).toBe("");
			expect(section?.querySelector("[data-sidebar-device-toggle]")?.textContent).toContain("studio");
			expect(container.querySelector('[data-sidebar-device-header="local"]')).not.toBeNull();
			expect(header("dev-studio")).toBeNull();
			const row = container.querySelector("[data-session-path]");

			// The first read fills the same section in place: nothing is added above or remounted.
			await act(async () => pairHosts(["dev-studio"], ["dev-studio", LOCAL_DEVICE]));
			await flush();
			expect(order()).toEqual(["dev-studio", LOCAL_DEVICE]);
			expect(
				container.querySelector('[data-sidebar-device="dev-studio"]')?.getAttribute("data-device-pending"),
			).toBeNull();
			expect(container.querySelector("[data-session-path]")).toBe(row);
			expect(header("dev-studio")).not.toBeNull();
			expect(omp.remote.setDeviceSectionOrder).not.toHaveBeenCalled();
		});

		it("shows a connecting host's last known rows without asking it, and keeps them when it comes online", async () => {
			const omp = installWithRemote();
			seedStores();
			sessionListFeed("global", "dev-studio").store.setState({ sessions: REMOTE, isLoading: false });
			pairHost("connecting");
			await mount(<Sidebar />);

			const section = container.querySelector('[data-sidebar-device="dev-studio"]');
			const row = section?.querySelector("[data-device-session]");
			expect(row?.textContent).toContain("Remote fix");
			expect(omp.sessions.list).not.toHaveBeenCalledWith("global", "dev-studio");

			await act(async () => pairHost("online"));
			await flush();
			expect(omp.sessions.list).toHaveBeenCalledWith("global", "dev-studio");
			expect(container.querySelector('[data-sidebar-device="dev-studio"] [data-device-session]')).toBe(row);
		});

		it("drops a remembered host the first read no longer lists, and remembers the hosts it does", async () => {
			const omp = installWithRemote();
			seedStores();
			useRemoteStore.getState().reset();
			cacheDeviceOrder(["dev-gone", LOCAL_DEVICE]);
			useSidebarFolds.setState({ knownHosts: [{ id: "dev-gone", name: "old box" }] });
			await mount(<Sidebar />);
			expect(order()).toEqual(["dev-gone", LOCAL_DEVICE]);

			await act(async () => pairHosts(["dev-office"]));
			await flush();
			expect(order()).toEqual([LOCAL_DEVICE, "dev-office"]);
			expect(useSidebarFolds.getState().knownHosts).toEqual([{ id: "dev-office", name: "office", offline: true }]);
			expect(readCachedDeviceOrder()).toEqual([]);
			expect(omp.remote.setDeviceSectionOrder).not.toHaveBeenCalled();
		});

		it("keeps this device's rows mounted when the first host is paired", async () => {
			installWithRemote();
			seedStores();
			await mount(<Sidebar />);
			const row = container.querySelector("[data-session-path]");
			expect(row).not.toBeNull();

			await act(async () => pairHosts(["dev-studio"]));
			await flush();
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);
			// The same element, not a remount: focus, an open rename field and row state survive pairing.
			expect(container.querySelector("[data-session-path]")).toBe(row);
		});

		it("keeps the host's order when a move fails and announces the error", async () => {
			const omp = installWithRemote();
			seedStores();
			pairHosts(["dev-studio"]);
			await mount(<Sidebar />);
			omp.remote.setDeviceSectionOrder.mockRejectedValueOnce(new Error("offline"));
			await altArrow("dev-studio", "ArrowUp");
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);
			expect(readCachedDeviceOrder()).toEqual([]);
			expect(useToastStore.getState().toasts.at(-1)).toMatchObject({
				variant: "error",
				title: translate("sidebar.deviceOrder.failed"),
			});
		});

		it("does not offer a shared move when an older host provides no projection", async () => {
			const omp = installWithRemote();
			seedStores();
			cacheDeviceOrder(["dev-studio", LOCAL_DEVICE]);
			pairHost("online");
			await mount(<Sidebar />);
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);
			expect(header("dev-studio")).toBeNull();
			expect(omp.remote.setDeviceSectionOrder).not.toHaveBeenCalled();
		});

		it.each(["workspace", "settings-write"])("does not offer moves to a page without %s", async missing => {
			const omp = installWithRemote();
			seedStores();
			vi.spyOn(web, "pageMayUse").mockImplementation(permission => permission !== missing);
			pairHosts(["dev-studio"], ["dev-studio", LOCAL_DEVICE]);
			await mount(<Sidebar />);
			expect(order()).toEqual(["dev-studio", LOCAL_DEVICE]);
			expect(header("dev-studio")).toBeNull();
			expect(omp.remote.setDeviceSectionOrder).not.toHaveBeenCalled();
		});

		it("keeps showing the last phone order but refuses moves until a reconnect reads the current order", async () => {
			const omp = installWithRemote();
			seedStores();
			pairHosts(["dev-studio"], ["dev-studio", LOCAL_DEVICE]);
			const initial = useRemoteStore.getState().state;
			if (!initial) throw new Error("no remote state");
			const refresh = Promise.withResolvers<RemoteState>();
			Object.assign(omp.remote, {
				getState: vi
					.fn<OmpApi["remote"]["getState"]>()
					.mockResolvedValueOnce(initial)
					.mockReturnValue(refresh.promise),
				onState: () => () => {},
			} satisfies Pick<OmpApi["remote"], "getState" | "onState">);
			let link: WsConnectionState = "open";
			const listeners = new Set<(state: WsConnectionState) => void>();
			vi.spyOn(web, "webRuntime");
			vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({
				connectionState: () => link,
				onConnectionState: listener => {
					listeners.add(listener);
					return () => listeners.delete(listener);
				},
				onResynced: () => () => {},
			});
			function LinkedSidebar() {
				useRemoteStateSync();
				return <Sidebar />;
			}
			await mount(<LinkedSidebar />);
			const handle = header("dev-studio");
			if (!handle) throw new Error("no move handle");
			const { onKeyDown } = reactProps<{ onKeyDown: (event: unknown) => void }>(handle);
			const key = { key: "ArrowDown", altKey: true, preventDefault() {}, stopPropagation() {} };
			await act(async () => {
				link = "reconnecting";
				for (const listener of listeners) listener(link);
				onKeyDown(key);
			});
			expect(header("dev-studio")).toBeNull();
			expect(order()).toEqual(["dev-studio", LOCAL_DEVICE]);
			await act(async () => {
				link = "open";
				for (const listener of listeners) listener(link);
				onKeyDown(key);
			});
			expect(header("dev-studio")).toBeNull();
			expect(omp.remote.setDeviceSectionOrder).not.toHaveBeenCalled();
			await act(async () => refresh.resolve({ ...initial, deviceSectionOrder: [LOCAL_DEVICE, "dev-studio"] }));
			expect(order()).toEqual([LOCAL_DEVICE, "dev-studio"]);
			await altArrow("dev-studio", "ArrowUp");
			expect(omp.remote.setDeviceSectionOrder).toHaveBeenCalledExactlyOnceWith(["dev-studio", LOCAL_DEVICE]);
		});
	});

	it("marks a host's session that is a pane of the split on screen, and drags it into a split", async () => {
		installWithRemote();
		seedStores();
		useTabsStore.setState({
			tabs: [{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false }, hostTab("ready")],
			activeTabId: "t0",
			split: { axis: "columns", ratio: 0.5, first: { tabId: "t0" }, second: { tabId: "tr" } },
		});
		pairHost("online");
		await mount(<Sidebar />);

		const row = () => container.querySelector(`[data-device-session="${remotePath}"]`);
		expect(row()?.getAttribute("data-active")).toBe("true");
		expect(row()?.getAttribute("data-pane-focus")).toBeNull();
		expect(row()?.getAttribute("draggable")).toBe("true");

		const dispatched: Event[] = [];
		const target = window as unknown as { dispatchEvent: (event: Event) => boolean };
		const original = target.dispatchEvent;
		target.dispatchEvent = event => dispatched.push(event) > 0;
		try {
			await drag(row(), "onDragStart");
			await drag(row(), "onDragEnd");
		} finally {
			target.dispatchEvent = original;
		}
		const drags = dispatched.map(event => [event.type, (event as CustomEvent).detail]);
		expect(drags).toEqual([
			["omp:tab-drag", { tabId: "tr" }],
			["omp:tab-drag", { tabId: null }],
		]);

		// Focused, the pane gets the cue and no longer splits onto itself: its drag only reorders its list.
		await act(async () => useTabsStore.setState({ activeTabId: "tr" }));
		expect(row()?.getAttribute("data-pane-focus")).toBe("true");
		const refocused: Event[] = [];
		target.dispatchEvent = event => refocused.push(event) > 0;
		try {
			await drag(row(), "onDragStart");
			await drag(row(), "onDragEnd");
		} finally {
			target.dispatchEvent = original;
		}
		expect(refocused.filter(event => event.type === "omp:tab-drag")).toEqual([]);
	});

	it("opens a host tab's ports, starts a task in a host project and archives several host rows at once", async () => {
		const otherPath = "/Users/kim/.omp/agent/sessions/app/two.jsonl";
		const omp = installWithRemote();
		REMOTE.push(session(otherPath, "/Users/kim/code/app", { title: "Second one", device: "dev-studio" }));
		try {
			seedStores();
			useTabsStore.setState({
				tabs: [
					{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
					hostTab("ready"),
				],
				activeTabId: "t0",
			});
			pairHost("online");
			useSessionPortsStore.setState({ byTab: { tr: [{ pid: 7, name: "vite", ports: [5173], startedMs: 1 }] } });
			await mount(<Sidebar />);
			const row = (path: string) => container.querySelector(`[data-device-session="${path}"]`);
			await openRowMenu(row(remotePath));
			expect(menuItemLabels()).toContain("Open :5173 in Preview");
			expect(menuItemLabels().some(label => label.includes("vite"))).toBe(true);
			await fire(menuItem("Copy title"), "onClick");

			const click = async (path: string, keys: { metaKey?: boolean; shiftKey?: boolean }) => {
				const button = row(path)?.querySelector("[data-roving-item]");
				if (!button) throw new Error("row button missing");
				await act(async () =>
					reactProps<{ onClick: (event: unknown) => void }>(button).onClick({
						metaKey: false,
						ctrlKey: false,
						shiftKey: false,
						...keys,
						currentTarget: button,
					}),
				);
				await flush();
			};
			await click(remotePath, { metaKey: true });
			await click(otherPath, { metaKey: true });
			expect(container.querySelectorAll("[data-device-session][data-picked]")).toHaveLength(2);
			await openRowMenu(row(otherPath));
			await fire(menuItem("Delete 2 sessions…"), "onClick");
			const confirm = [...document.body.querySelectorAll('[role="dialog"] button')].find(
				b => (b.textContent ?? "").trim() === "Delete",
			) as unknown as Element;
			await fire(confirm, "onClick");
			await flush();
			expect(omp.sessions.delete.mock.calls.map((call: unknown[]) => call.slice(0, 2)).sort()).toEqual([
				[remotePath, "dev-studio"],
				[otherPath, "dev-studio"],
			]);
		} finally {
			REMOTE.pop();
			useSessionPortsStore.getState().reset();
		}
	});

	it("closes and deletes a host's session from its row, naming the host and deleting it there", async () => {
		const omp = installWithRemote();
		seedStores();
		useTabsStore.setState({
			tabs: [{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false }, hostTab("ready")],
			activeTabId: "t0",
		});
		pairHost("online");
		await mount(<Sidebar />);

		const row = () => container.querySelector(`[data-device-session="${remotePath}"]`);
		expect(row()?.querySelectorAll("button[aria-label]:not([data-sidebar-row-menu])")).toHaveLength(0);
		await openRowMenu(row());
		expect(menuItem("Close session").getAttribute("aria-disabled") === "true").toBe(false);
		await fire(menuItem("Delete"), "onClick");
		const dialog = document.body.querySelector('[role="dialog"]');
		expect(dialog?.textContent).toContain("Remote fix on studio");
		expect(omp.sessions.delete).not.toHaveBeenCalled();
		const confirm = [...document.body.querySelectorAll('[role="dialog"] button')].find(
			b => (b.textContent ?? "").trim() === "Delete",
		) as unknown as Element;
		await fire(confirm, "onClick");
		expect(omp.sessions.delete).toHaveBeenCalledWith(remotePath, "dev-studio");
		expect(useTabsStore.getState().tabs.some(tab => tab.id === "tr")).toBe(false);
	});
});

describe("Sidebar archive and move", () => {
	const archivedSection = () => container.querySelector("[data-sidebar-archived]");
	const archivedHeader = () => archivedSection()?.querySelector("button[aria-expanded]") ?? null;
	// Stored rows only: the focused tab's untouched session keeps a live `tab:` row of its own.
	const groupRows = (cwd: string) =>
		[...container.querySelectorAll(`[data-session-group="${cwd}"] .omp-sidebar-session-row`)]
			.map(row => row.getAttribute("data-session-path") ?? "")
			.filter(path => !path.startsWith("tab:"));

	it("⌘-click picks several rows whose menu archives them all, Shift-click picks a run, Esc forgets", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		const click = async (text: string, keys: { metaKey?: boolean; shiftKey?: boolean }) => {
			const button = rowFor(text).querySelector("[data-roving-item]");
			if (!button) throw new Error("row button missing");
			await act(async () =>
				reactProps<{ onClick: (event: unknown) => void }>(button).onClick({
					metaKey: false,
					ctrlKey: false,
					shiftKey: false,
					...keys,
					currentTarget: button,
				}),
			);
			await flush();
		};
		const picked = () =>
			[...document.querySelectorAll(".omp-sidebar-session-row[data-picked]")].map(row =>
				row.getAttribute("data-session-path"),
			);

		await click("Session /work/alpha/two", { metaKey: true });
		await click("Session /work/alpha/one", { shiftKey: true });
		expect(picked().sort()).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);

		const list = document.querySelector(".omp-sidebar-list");
		if (!list) throw new Error("list missing");
		await act(async () =>
			reactProps<{ onKeyDown: (event: unknown) => void }>(list).onKeyDown({
				key: "Escape",
				preventDefault: () => {},
			}),
		);
		await flush();
		expect(picked()).toEqual([]);

		await click("Session /work/alpha/one", { metaKey: true });
		await click("Session /work/alpha/two", { metaKey: true });
		expect(picked().sort()).toEqual(["/work/alpha/one.jsonl", "/work/alpha/two.jsonl"]);
		await openRowMenu(rowFor("Session /work/alpha/one"));
		expect(menuItemLabels()).toEqual(["Archive 2 sessions", "Delete 2 sessions…"]);
		await fire(menuItem("Archive 2 sessions"), "onClick");
		expect([...useSidebarPrefs.getState().archivedSessions].sort()).toEqual([
			"/work/alpha/one.jsonl",
			"/work/alpha/two.jsonl",
		]);
		expect(picked()).toEqual([]);
	});

	it("archives a stored session from its row into a folded Archived section and restores it", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);
		expect(archivedSection()).toBeNull();

		await openRowMenu(rowFor("Session /work/alpha/one"));
		await fire(menuItem("Archive"), "onClick");
		expect(useSidebarPrefs.getState().archivedSessions).toEqual(["/work/alpha/one.jsonl"]);
		expect(omp.prefs.updateSidebar).toHaveBeenCalledWith({
			op: "set-sessions-archived",
			ids: ["/work/alpha/one.jsonl"],
			archived: true,
		});
		expect(groupRows("/work/alpha")).toEqual(["/work/alpha/two.jsonl"]);
		expect(archivedHeader()?.textContent).toContain("Archived (1)");
		expect(archivedHeader()?.getAttribute("aria-expanded")).toBe("false");
		expect(archivedSection()?.querySelector("[data-archived-list]")).toBeNull();

		await fire(archivedHeader(), "onClick");
		const archivedRow = archivedSection()?.querySelector('[data-session-path="/work/alpha/one.jsonl"]');
		expect(archivedRow).not.toBeNull();
		await openRowMenu(archivedRow);
		expect(menuItemLabels()).not.toContain("Archive");
		await fire(menuItem("Restore"), "onClick");
		expect(useSidebarPrefs.getState().archivedSessions).toEqual([]);
		expect(archivedSection()).toBeNull();
		expect(groupRows("/work/alpha")).toEqual(["/work/alpha/two.jsonl", "/work/alpha/one.jsonl"]);
	});

	it("scrolls the Archived section to the top of the list when it opens, so its rows are not left below the fold", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true, archivedSessions: ["/work/alpha/one.jsonl"] });
		await mount(<Sidebar />);
		const reveal = vi.fn();
		const section = archivedSection();
		if (!section) throw new Error("expected the Archived section");
		Object.defineProperty(section, "scrollIntoView", { configurable: true, value: reveal });
		await fire(archivedHeader(), "onClick");
		expect(reveal).toHaveBeenCalledWith({ block: "start" });
		reveal.mockClear();
		await fire(archivedHeader(), "onClick");
		expect(reveal).not.toHaveBeenCalled();
	});

	it("keeps an archived session in the Archived section when a tab holds it, and refuses to archive an open session", async () => {
		installMockOmp(LIST);
		useTabsStore.setState({
			tabs: [
				{
					id: "t0",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/one.jsonl",
				},
				{
					id: "t1",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/two.jsonl",
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		useSidebarPrefs.setState({ hydrated: true, archivedSessions: ["/work/alpha/one.jsonl"] });
		await mount(<Sidebar />);

		// Opening an archived session moves nothing: its row stays in the Archived section, selected there.
		expect(groupRows("/work/alpha")).not.toContain("/work/alpha/one.jsonl");
		await fire(archivedHeader(), "onClick");
		const archivedRow = archivedSection()?.querySelector('[data-session-path="/work/alpha/one.jsonl"]');
		expect(archivedRow?.getAttribute("data-active")).toBe("true");
		await fire(rowFor("Session /work/alpha/two"), "onContextMenu");
		expect(menuItem("Archive").getAttribute("aria-disabled") === "true").toBe(true);
		expect(menuItem("Move to project…").getAttribute("aria-disabled") === "true").toBe(true);
		expect(menuItem("Save diagnostic bundle").getAttribute("aria-disabled") === "true").toBe(false);
	});

	it("Archive all on a project archives every session no tab holds", async () => {
		installMockOmp(LIST);
		seedStores();
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "t1",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/two.jsonl",
				},
			],
		});
		useSidebarPrefs.setState({ hydrated: true });
		await mount(<Sidebar />);

		await fire(container.querySelector('[data-workspace-group="/work/alpha"]'), "onContextMenu");
		await fire(menuItem("Archive all"), "onClick");
		expect(useSidebarPrefs.getState().archivedSessions).toEqual(["/work/alpha/one.jsonl"]);
		expect(groupRows("/work/alpha")).toEqual(["/work/alpha/two.jsonl"]);
	});

	it("Delete all archived confirms, deletes every archived file and forgets the ids", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({
			hydrated: true,
			archivedSessions: ["/work/alpha/two.jsonl", "/work/beta/three.jsonl"],
		});
		await mount(<Sidebar />);
		expect(archivedHeader()?.textContent).toContain("Archived (2)");

		await fire(archivedSection()?.querySelector("div") ?? null, "onContextMenu");
		expect(menuItemLabels()).toEqual(["Restore all", "Delete all archived"]);
		await fire(menuItem("Delete all archived"), "onClick");
		expect(omp.sessions.delete).not.toHaveBeenCalled();
		const dialog = document.body.querySelector('[role="dialog"]');
		expect(dialog?.textContent).toContain("Delete all 2 archived sessions");
		await fire(
			[...document.body.querySelectorAll('[role="dialog"] button')].find(
				button => (button.textContent ?? "").trim() === "Delete",
			) as unknown as Element,
			"onClick",
		);
		expect(omp.sessions.delete).toHaveBeenCalledWith("/work/beta/three.jsonl");
		expect(omp.sessions.delete).toHaveBeenCalledWith("/work/alpha/two.jsonl");
		expect(useSidebarPrefs.getState().archivedSessions).toEqual([]);
	});

	it("Move to project… moves a stored session through sessions.move and keeps its pin", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({ hydrated: true, pinnedSessions: ["/work/alpha/one.jsonl"] });
		await mount(<Sidebar />);

		await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
		await fire(menuItem("Move to project…"), "onClick");
		expect(menuItemLabels()).toEqual(["beta", "Other folder…"]);
		await fire(menuItem("beta"), "onClick");
		expect(omp.sessions.move).toHaveBeenCalledWith("/work/alpha/one.jsonl", "/work/beta");
		expect(useSidebarPrefs.getState().pinnedSessions).toEqual(["/work/beta/one.jsonl"]);
		expect(document.body.querySelector('[role="menu"]')).toBeNull();
	});

	it("Move to project… reports a refused move instead of dropping it", async () => {
		const omp = installMockOmp(LIST);
		omp.sessions.move.mockRejectedValueOnce(new Error("disk full"));
		seedStores();
		await mount(<Sidebar />);

		await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
		await fire(menuItem("Move to project…"), "onClick");
		await fire(menuItem("beta"), "onClick");
		expect(omp.sessions.move).toHaveBeenCalledTimes(1);
		expect(useSidebarPrefs.getState().pinnedSessions).toEqual([]);
	});

	it("opens a stored session in split view and shows its file in the folder", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		const original = useTabsStore.getState();
		const openTab = vi.fn(async () => "t-new");
		const switchTab = vi.fn(async () => {});
		const splitTab = vi.fn(async () => {});
		useTabsStore.setState({ openTab, switchTab, splitTab });
		try {
			await mount(<Sidebar />);

			await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
			await fire(menuItem("Show in folder"), "onClick");
			expect(omp.system.revealPath).toHaveBeenCalledWith("/work/alpha/one.jsonl", THIS_COMPUTER_PATH_TAB);

			await fire(rowFor("Session /work/alpha/one"), "onContextMenu");
			await fire(menuItem("Open in split view"), "onClick");
			expect(openTab).toHaveBeenCalledWith({
				cwd: "/work/alpha",
				sessionPath: "/work/alpha/one.jsonl",
				kind: "agent",
			});
			// The new tab goes in beside the tab that was focused.
			expect(switchTab).toHaveBeenCalledWith("t0");
			expect(splitTab).toHaveBeenCalledWith("t-new", "right");
		} finally {
			await act(async () =>
				useTabsStore.setState({
					openTab: original.openTab,
					switchTab: original.switchTab,
					splitTab: original.splitTab,
				}),
			);
		}
	});
});

describe("Sidebar with a split on screen", () => {
	const pane = (id: string, title: string) => ({
		id,
		cwd: "/work/alpha",
		status: "ready" as const,
		kind: "agent" as const,
		title,
		unreadDone: false,
	});
	function seedSplit() {
		useSessionStore.setState({
			sessionId: "pane-b-id",
			sessionName: "Pane B",
			cwd: "/work/alpha",
			isStreaming: false,
		});
		useTabsStore.setState({
			tabs: [pane("t0", "Pane A"), pane("t1", "Pane B"), pane("t2", "Pane C"), pane("t3", "Outside D")],
			activeTabId: "t1",
			split: {
				axis: "columns",
				ratio: 0.5,
				first: { tabId: "t0" },
				second: { axis: "rows", ratio: 0.5, first: { tabId: "t1" }, second: { tabId: "t2" } },
			},
			bundles: new Map(),
		});
	}

	it("selects every session of the split, with a quiet cue on the focused pane only", async () => {
		installMockOmp(LIST);
		seedSplit();
		await mount(<Sidebar />);

		for (const title of ["Pane A", "Pane B", "Pane C"]) {
			expect(rowFor(title).getAttribute("data-active")).toBe("true");
		}
		expect(rowFor("Outside D").getAttribute("data-active")).not.toBe("true");
		expect(rowFor("Pane B").getAttribute("data-pane-focus")).toBe("true");
		expect(rowFor("Pane A").getAttribute("data-pane-focus")).toBeNull();
		expect(rowFor("Pane C").getAttribute("data-pane-focus")).toBeNull();
		// The other panes' rows read as on screen, a step quieter than the focused one (global.css `data-pane-shown`).
		expect(rowFor("Pane A").getAttribute("data-pane-shown")).toBe("true");
		expect(rowFor("Pane C").getAttribute("data-pane-shown")).toBe("true");
		expect(rowFor("Pane B").getAttribute("data-pane-shown")).toBeNull();
		expect(rowFor("Outside D").getAttribute("data-pane-shown")).toBeNull();
		// A pane is not "open elsewhere": it is on screen. The open tab elsewhere is said in words only (tooltip,
		// screen-reader text): no dot leads a row.
		const open = translate("sidebar.row.open");
		expect(rowFor("Pane A").textContent).not.toContain(open);
		expect(rowFor("Outside D").textContent).toContain(open);
		expect(rowFor("Outside D").querySelector("[data-sidebar-session-icon], [data-sidebar-row-end] svg")).toBeNull();
	});

	it("shows no pane cue while a session is alone", async () => {
		installMockOmp(LIST);
		seedSplit();
		useTabsStore.setState({ split: null });
		await mount(<Sidebar />);

		expect(rowFor("Pane B").getAttribute("data-active")).toBe("true");
		expect(rowFor("Pane B").getAttribute("data-pane-focus")).toBeNull();
		expect(rowFor("Pane A").getAttribute("data-active")).not.toBe("true");
	});

	it("goes through the tab pick for every row and never re-roots a pane for an unopened session", async () => {
		installMockOmp(LIST);
		seedSplit();
		const original = useTabsStore.getState();
		const openTab = vi.fn(async () => "t-new");
		const switchTab = vi.fn(async () => {});
		useTabsStore.setState({ openTab, switchTab });
		try {
			await mount(<Sidebar />);
			await fire(rowButton("Outside D"), "onClick");
			expect(switchTab).toHaveBeenLastCalledWith("t3");
			await fire(rowButton("Pane A"), "onClick");
			expect(switchTab).toHaveBeenLastCalledWith("t0");
			expect(openTab).not.toHaveBeenCalled();
			// A stored session no tab holds opens as its own tab: the focused pane keeps its session.
			await fire(rowButton("Session /work/alpha/one"), "onClick");
			expect(openTab).toHaveBeenCalledWith({
				cwd: "/work/alpha",
				sessionPath: "/work/alpha/one.jsonl",
				kind: "agent",
			});
		} finally {
			await act(async () => useTabsStore.setState({ openTab: original.openTab, switchTab: original.switchTab }));
		}
	});
});

describe("Sidebar worktree sessions", () => {
	const FEATURE = "/home/me/.omp/wt/h1/gui-upload-1ccaba4";
	const CHILD = "/home/me/.omp/wt/h1/gui-agent-5wxp8i-23abcde";
	const origin = (branch: string, kind: "other" | "agent", slug: string) => ({
		project: "alpha",
		root: "/work/alpha",
		worktree: { kind, branch, slug },
	});

	function mountWithWorktrees(extra: Record<string, unknown> = {}) {
		const omp = installMockOmp([
			// The worktree sessions are the newest: by recency alone their groups would sit above alpha.
			session("/wt/feature.jsonl", FEATURE, {
				title: "Fix upload",
				created: "2026-02-03T00:00:00Z",
				modified: "2026-02-03T00:00:00Z",
			}),
			session("/wt/child.jsonl", CHILD, {
				title: "Approach A",
				created: "2026-02-02T00:00:00Z",
				modified: "2026-02-02T00:00:00Z",
			}),
			...LIST,
		]);
		const get = vi.fn(async (cwds: string[]) =>
			Object.fromEntries(
				cwds.map(cwd => [
					cwd,
					cwd === FEATURE
						? origin("feature/upload", "other", "upload")
						: cwd === CHILD
							? origin("omp/agent/agent-5wxp8i", "agent", "agent-5wxp8i")
							: cwd === "/work/alpha"
								? { project: "alpha", root: "/work/alpha", worktree: null }
								: null,
				]),
			),
		);
		(omp as unknown as Record<string, unknown>).projectOrigins = { get, ...extra };
		seedStores();
		return get;
	}

	const openTab = (id: string, cwd: string, sessionPath: string) =>
		useTabsStore.setState(state => ({
			tabs: [...state.tabs, { id, cwd, status: "ready", kind: "agent", unreadDone: false, sessionPath }] as never,
		}));

	const rowsOf = (group: string) =>
		[...container.querySelectorAll(`[data-session-group="${group}"] .omp-sidebar-session-row`)].map(row => ({
			text: row.textContent ?? "",
			mark: row.querySelector("[data-sidebar-worktree]")?.getAttribute("data-sidebar-worktree") ?? null,
			tooltip: row.querySelector("button[title]")?.getAttribute("title") ?? "",
		}));
	const looseOf = (group: string) =>
		[
			...container.querySelectorAll(
				`[data-session-group="${group}"] [data-sidebar-loose-children] [data-sidebar-opened-session]`,
			),
		].map(row => row.textContent ?? "");

	it("lists a worktree's sessions among its project's own rows, each marked by what it is for", async () => {
		mountWithWorktrees();
		// A parallel child no opener row holds is its project's loose child, listed where it is while a tab holds it.
		openTab("tch", CHILD, "/wt/child.jsonl");
		await mount(<Sidebar />);

		// No group of their own: the project's group is the only one alpha has.
		const groups = [...container.querySelectorAll("[data-workspace-group]")].map(element =>
			(element as unknown as Element).getAttribute("data-workspace-group"),
		);
		expect(groups).not.toContain(FEATURE);
		expect(groups).not.toContain(CHILD);
		expect(groups).not.toContain("/work/alpha#agent");

		// In the project's order (oldest first), the feature branch among the others; the parallel child below them.
		const rows = rowsOf("/work/alpha").filter(row => !row.text.includes("New session"));
		expect(rows.map(row => row.text)).toEqual([
			expect.stringContaining("Session /work/alpha/two"),
			expect.stringContaining("Session /work/alpha/one"),
			expect.stringContaining("Fix upload"),
		]);
		expect(rows.map(row => row.mark)).toEqual([null, null, "other"]);
		expect(rows[2]?.tooltip).toContain("feature/upload");
		expect(looseOf("/work/alpha")).toEqual([expect.stringContaining("Approach A")]);
		// The folder names stay out of the sidebar.
		expect(container.textContent).not.toContain("gui-upload");
		expect(container.textContent).not.toContain("gui-agent");
	});

	it("holds the parallel children of one project in ONE group and drops a discarded one", async () => {
		const CHILD_B = "/home/me/.omp/wt/h1/gui-agent-b7k2m1-9f8e7d6";
		const DISCARDED = "/home/me/.omp/wt/h1/gui-agent-c3d4e5-0a1b2c3";
		const omp = installMockOmp([
			session("/wt/a.jsonl", CHILD, { title: "Approach A", created: "2026-02-03T00:00:00Z" }),
			session("/wt/b.jsonl", CHILD_B, { title: "Approach B", created: "2026-02-02T00:00:00Z" }),
			session("/wt/c.jsonl", DISCARDED, { title: "Approach C", created: "2026-02-01T00:00:00Z" }),
			...LIST,
		]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === CHILD || cwd === CHILD_B
							? origin("omp/agent/x", "agent", "x")
							: cwd === "/work/alpha"
								? { project: "alpha", root: "/work/alpha", worktree: null }
								: null,
					]),
				),
			),
		};
		seedStores();
		openTab("ta", CHILD, "/wt/a.jsonl");
		openTab("tb", CHILD_B, "/wt/b.jsonl");
		await mount(<Sidebar />);
		// Parallel children no opener row holds are their project's loose children, listed while a tab holds them.
		const loose = looseOf("/work/alpha");
		expect(rowsOf("/work/alpha").some(row => row.text.includes("Approach"))).toBe(false);
		expect(loose.some(text => text.includes("Approach A"))).toBe(true);
		expect(loose.some(text => text.includes("Approach B"))).toBe(true);
		expect(loose.some(text => text.includes("Approach C"))).toBe(false);
		expect(container.textContent).not.toContain("gui-agent");
	});

	it("keeps a discarded worktree's session while a tab holds it, a paired device's tab here included", async () => {
		const DISCARDED = "/home/me/.omp/wt/h1/gui-agent-c3d4e5-0a1b2c3";
		const omp = installMockOmp([
			session("/wt/hosted.jsonl", DISCARDED, { title: "Held by the device", created: "2026-02-02T00:00:00Z" }),
			session("/wt/local.jsonl", DISCARDED, { title: "Held here", created: "2026-02-01T00:00:00Z" }),
			...LIST,
		]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === "/work/alpha" ? { project: "alpha", root: "/work/alpha", worktree: null } : null,
					]),
				),
			),
		};
		// Main's list keeps naming the project a removed worktree was cut from.
		omp.sidebarProjects.lists.local = {
			projects: [{ path: "/work/alpha", addedAt: 1 }],
			removed: [],
			worktrees: { [DISCARDED]: "/work/alpha" },
			gone: [DISCARDED],
		};
		seedStores();
		openTab("tl", DISCARDED, "/wt/local.jsonl");
		setSummaries([summary("/wt/hosted.jsonl", { cwd: DISCARDED, status: "exited", openFor: "Mac" })]);
		await mount(<Sidebar />);
		const rows = rowsOf("/work/alpha").map(row => row.text);
		expect(rows.some(text => text.includes("Held by the device"))).toBe(true);
		expect(rows.some(text => text.includes("Held here"))).toBe(true);
		// Never a project of its own (#182).
		expect(container.querySelector(`[data-workspace-group="${DISCARDED}"]`)).toBeNull();
	});

	// #182: with nothing naming its project, a removed worktree's session a tab holds stays off the sidebar (its tab
	// still shows it) rather than standing as a top-level folder named after the worktree.
	it("makes no group of a discarded worktree nothing names a project for, even while a tab holds its session", async () => {
		const DISCARDED = "/home/me/.omp/wt/h1/gui-agent-c3d4e5-0a1b2c3";
		const omp = installMockOmp([
			session("/wt/local.jsonl", DISCARDED, { title: "Held here", created: "2026-02-01T00:00:00Z" }),
			...LIST,
		]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === "/work/alpha" ? { project: "alpha", root: "/work/alpha", worktree: null } : null,
					]),
				),
			),
		};
		seedStores();
		openTab("tl", DISCARDED, "/wt/local.jsonl");
		await mount(<Sidebar />);
		expect(container.querySelector(`[data-workspace-group="${DISCARDED}"]`)).toBeNull();
		expect(container.querySelector(`[data-session-group="${DISCARDED}"]`)).toBeNull();
		expect(container.querySelector('[data-workspace-group="/work/alpha"]')).not.toBeNull();
	});

	it("lists a held session of a removed worktree under the project main still names for it, as a paired device does", async () => {
		const DISCARDED = "/home/me/.omp/wt/h1/gui-agent-c3d4e5-0a1b2c3";
		const omp = installMockOmp([
			session("/wt/local.jsonl", DISCARDED, { title: "Held here", created: "2026-02-01T00:00:00Z" }),
			...LIST,
		]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === "/work/alpha" ? { project: "alpha", root: "/work/alpha", worktree: null } : null,
					]),
				),
			),
		};
		omp.sidebarProjects.lists.local = {
			projects: [{ path: "/work/alpha", addedAt: 1 }],
			removed: [],
			worktrees: { [DISCARDED]: "/work/alpha" },
			gone: [DISCARDED],
		};
		seedStores();
		openTab("tl", DISCARDED, "/wt/local.jsonl");
		await mount(<Sidebar />);
		expect(container.querySelector(`[data-workspace-group="${DISCARDED}"]`)).toBeNull();
		expect(container.querySelector(`[data-session-group="${DISCARDED}"]`)).toBeNull();
		expect(container.querySelector('[data-session-group="/work/alpha"]')?.textContent).toContain("Held here");
	});

	it("names the group after the project, not the worktree, when only worktree sessions exist", async () => {
		const omp = installMockOmp([session("/wt/feature.jsonl", FEATURE, { title: "Fix upload" })]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === FEATURE
							? {
									project: "beta",
									root: "/elsewhere/beta",
									worktree: { kind: "other", branch: "feature/x", slug: "x" },
								}
							: null,
					]),
				),
			),
		};
		seedStores();
		await mount(<Sidebar />);
		expect(container.querySelector(`[data-workspace-group="${FEATURE}"]`)).toBeNull();
		const header = container.querySelector('[data-workspace-group="/elsewhere/beta"]');
		expect(header?.textContent?.trim()).toBe("beta");
		// A new session from its + starts in the project's own checkout.
		expect(header?.querySelector("[data-sidebar-group-new]")?.getAttribute("data-sidebar-group-new")).toBe(
			"/elsewhere/beta",
		);
		await act(async () => {
			(header?.querySelector("button[aria-expanded]") as unknown as HTMLButtonElement | null)?.click();
		});
		expect(rowsOf("/elsewhere/beta").map(row => row.mark)).toEqual(["other"]);
	});

	it("puts a worktree's session in its project's group when the project's folder is spelled through a symlink", async () => {
		// macOS: the session says /var/…, git's main checkout (realpath'd) is /private/var/…; a subfolder keeps its own group.
		const omp = installMockOmp([
			session("/wt/feature.jsonl", FEATURE, { title: "Fix upload", created: "2026-02-03T00:00:00Z" }),
			session("/var/w/alpha/mine.jsonl", "/var/w/alpha", { title: "Own row" }),
			session("/var/w/alpha/sub/s.jsonl", "/var/w/alpha/sub", { title: "Sub row" }),
		]);
		const real = { project: "alpha", root: "/private/var/w/alpha", worktree: null };
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(async (cwds: string[]) =>
				Object.fromEntries(
					cwds.map(cwd => [
						cwd,
						cwd === FEATURE
							? {
									project: "alpha",
									root: "/private/var/w/alpha",
									worktree: { kind: "other", branch: "feature/x", slug: "x" },
								}
							: cwd.startsWith("/var/w/alpha")
								? real
								: null,
					]),
				),
			),
		};
		seedStores();
		// The focused tab works in the project: its group opens.
		useTabsStore.setState(state => ({ tabs: state.tabs.map(tab => ({ ...tab, cwd: "/var/w/alpha" })) }));
		await mount(<Sidebar />);
		const groups = [...container.querySelectorAll("[data-workspace-group]")].map(element =>
			(element as unknown as Element).getAttribute("data-workspace-group"),
		);
		expect(groups).not.toContain("/private/var/w/alpha");
		expect(groups).toContain("/var/w/alpha/sub");
		expect(
			rowsOf("/var/w/alpha")
				.filter(row => !row.text.includes("New session"))
				.map(row => row.text),
		).toEqual([expect.stringContaining("Own row"), expect.stringContaining("Fix upload")]);
	});

	// #182: a Momo worktree is never a project of its own, so while git has not answered and main's list names no
	// project for it, its folder stands as no group (it once did, named without its gui-…-hash dressing).
	it("makes no group of a worktree folder while git has not answered and nothing names its project", async () => {
		const omp = installMockOmp([session("/wt/feature.jsonl", FEATURE, { title: "Fix upload" })]);
		(omp as unknown as Record<string, unknown>).projectOrigins = {
			get: vi.fn(() => Promise.withResolvers().promise),
		};
		seedStores();
		await mount(<Sidebar />);
		expect(container.querySelector(`[data-workspace-group="${FEATURE}"]`)).toBeNull();
		expect(container.textContent).not.toContain("2026-10-17");
	});
});

describe("Sidebar on a touch screen", () => {
	afterEach(() => {
		delete document.documentElement.dataset.platform;
		Object.assign(window, { matchMedia: undefined });
		resetShellModeForTests();
	});

	it("gives every session row and every project head a visible ⋯ menu: touch has no hover to reveal them", async () => {
		installMockOmp(LIST);
		seedStores();
		document.documentElement.dataset.platform = "web";
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query === TOUCH_QUERY,
				addEventListener: () => {},
				removeEventListener: () => {},
			}),
		});
		resetShellModeForTests();
		await mount(<SidebarWithWorkspaceRecency />);
		await flush();
		const rows = [...container.querySelectorAll(".omp-sidebar-session-row")].filter(
			row => !row.getAttribute("data-session-path")?.startsWith("tab:"),
		);
		expect(rows.length).toBeGreaterThan(0);
		for (const row of rows) {
			expect(row.querySelectorAll("[data-sidebar-row-menu]")).toHaveLength(1);
			expect(row.querySelector("button[aria-label='Rename session']")).toBeNull();
		}
		const head = container.querySelector(".omp-sidebar-project-menu");
		expect(head?.getAttribute("class")).toContain("[@media(hover:none)]:opacity-100");
	});

	it("lists the one trimmed menu in its ⋯ sheet, delete last, and no Open (the row's tap opens it)", async () => {
		installMockOmp(LIST);
		seedStores();
		document.documentElement.dataset.platform = "web";
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query === TOUCH_QUERY,
				addEventListener: () => {},
				removeEventListener: () => {},
			}),
			// The touch sheet is a back layer (the system back gesture closes it).
			history: { pushState: () => {}, back: () => {} },
		});
		resetShellModeForTests();
		await mount(<Sidebar />);
		await fire(rowFor("Session /work/alpha/one")?.querySelector("[data-sidebar-row-menu]") ?? null, "onClick");
		expect(menuItemLabels().map(label => label.replace(/⌘.*$/, ""))).toEqual([
			"Open in split view",
			"Open in new window",
			"Rename session",
			"Link a PR or issue…",
			"Pin to top",
			"Move up",
			"Move down",
			"Move to project…",
			"Archive",
			"Emoji…",
			"Set parent…",
			"Hide from other agents",
			"Copy title",
			"Copy path",
			"Show in folder",
			"Delete",
		]);
	});
});

describe("Sidebar remembered folds", () => {
	const savedFolds = (omp: MockOmp) => omp.prefs.set.mock.calls.findLast(call => call[0] === "sidebarFolds")?.[1];

	it("saves a folded project, the Archived section and a host fold, and a relaunch reads them back", async () => {
		const omp = installMockOmp(LIST);
		seedStores();
		pairHost("online");
		await mount(<Sidebar />);
		expect(container.querySelector('[data-session-group="/work/alpha"]')).not.toBeNull();

		await fire(groupToggle("/work/alpha"), "onClick");
		await fire(container.querySelector("[data-sidebar-device-toggle='local']"), "onClick");
		await fire(container.querySelector("[data-sidebar-device-toggle='dev-studio']"), "onClick");
		expect(container.querySelector('[data-session-group="/work/alpha"]')).toBeNull();
		const saved = savedFolds(omp);
		expect(saved).toMatchObject({ groups: { "/work/alpha": true }, devices: { local: true, "dev-studio": true } });

		// A relaunch: the window is gone, the stores start empty, and the saved pref is read back.
		await act(async () => root.unmount());
		container.remove();
		useSidebarFolds.getState().reset();
		omp.prefs.get.mockImplementation(async key => (key === "sidebarFolds" ? saved : null));
		await mount(<Sidebar />);
		expect(useSidebarFolds.getState().groups).toEqual({ "/work/alpha": true });
		expect(container.querySelector("[data-sidebar-device-toggle='dev-studio']")?.getAttribute("aria-expanded")).toBe(
			"false",
		);
		// This device's list is folded under its header: no project group is listed at all.
		expect(container.querySelector("[data-workspace-group]")).toBeNull();
		expect(container.querySelector("[data-sidebar-device-toggle='local']")?.getAttribute("aria-expanded")).toBe(
			"false",
		);
	});

	it("prunes the folds of folders, hosts and sessions that no longer exist once a live read lands", async () => {
		installMockOmp(LIST);
		seedStores();
		// Main's tab list is in: only then does a folder no tab names count as gone.
		useTabsStore.setState({ listed: true });
		applyHosts([]);
		const folds = useSidebarFolds.getState();
		folds.setGroupFolded("/work/alpha", false);
		folds.setGroupFolded("/work/removed", true);
		folds.setDeviceFolded("dev-unpaired", true);
		useSidebarSubagentsStore.setState({ expanded: new Set([LIST[0]?.path ?? "", "/s/deleted.jsonl", "tab:t0"]) });
		await mount(<Sidebar />);

		expect(useSidebarFolds.getState().groups).toEqual({ "/work/alpha": false });
		expect(useSidebarFolds.getState().devices).toEqual({});
		expect([...useSidebarSubagentsStore.getState().expanded]).toEqual([LIST[0]?.path ?? "", "tab:t0"]);
	});

	it("folds every project and opens them again from the palette, and reveals the current row inside a fold", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		expect(container.querySelector('[data-session-group="/work/alpha"]')).not.toBeNull();

		await act(async () => askSidebar("fold-projects"));
		expect(useSidebarFolds.getState().groups).toEqual({ "/work/alpha": true, "/work/beta": true });
		expect(container.querySelector('[data-session-group="/work/alpha"]')).toBeNull();

		// The focused session's project opens again and its row is outlined; the other project stays folded.
		await act(async () => askSidebar("reveal-current"));
		expect(useSidebarFolds.getState().groups).toEqual({ "/work/alpha": false, "/work/beta": true });
		const current = document.querySelector("[data-current]")?.closest(".omp-sidebar-session-row");
		expect(current?.hasAttribute("data-reveal")).toBe(true);

		await act(async () => askSidebar("unfold-projects"));
		expect(useSidebarFolds.getState().groups).toEqual({ "/work/alpha": false, "/work/beta": false });
		expect(useSidebarRequest.getState().request).toBeNull();
	});
});

describe("Sidebar folded headers say what works inside", () => {
	const FOLD_LIST = [
		...LIST,
		session("/work/alpha/four.jsonl", "/work/alpha", { modified: "2026-01-04T00:00:00Z" }),
		session("/work/alpha/five.jsonl", "/work/alpha", { modified: "2026-01-05T00:00:00Z" }),
		session("/work/chat-1.jsonl", "/work/chat-home", { kind: "chat", firstMessage: "chat one" }),
	];
	const REMOTE_PATH = "/Users/kim/.omp/agent/sessions/app/one.jsonl";
	const REMOTE = [
		session(REMOTE_PATH, "/Users/kim/code/app", { title: "Remote fix", device: "dev-studio" }),
		session("/Users/kim/.omp/agent/sessions/app/chat.jsonl", "/Users/kim/.omp/work", {
			title: "Remote chat",
			kind: "chat",
			device: "dev-studio",
		}),
	];

	/** What main says of seedWork's tabs: one works, two waits on the person, the chat works. */
	const workSummaries = (one: SessionSummary["status"] = "running") => [
		summary("/work/alpha/one.jsonl", { tabId: "t1", status: one }),
		summary("/work/alpha/two.jsonl", { tabId: "t2", status: "running", ask: "input" }),
		summary("/work/alpha/four.jsonl", { tabId: "t3", status: "ready" }),
		summary("/work/chat-1.jsonl", { tabId: "t4", cwd: "/work/chat-home", kind: "chat", status: "running" }),
	];

	function seedWork(): void {
		useSessionStore.setState({ sessionId: "attached-id", cwd: "/work/gamma", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/gamma", status: "ready", kind: "agent", unreadDone: false },
				// alpha: one works, two waits on the person, four finished unseen, five is idle.
				{
					id: "t1",
					cwd: "/work/alpha",
					status: "running",
					kind: "agent",
					sessionPath: "/work/alpha/one.jsonl",
					unreadDone: false,
				},
				{
					id: "t2",
					cwd: "/work/alpha",
					status: "running",
					kind: "agent",
					sessionPath: "/work/alpha/two.jsonl",
					awaitingInput: "input",
					unreadDone: false,
				},
				{
					id: "t3",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					sessionPath: "/work/alpha/four.jsonl",
					unreadDone: true,
				},
				{
					id: "t4",
					cwd: "/work/chat-home",
					status: "running",
					kind: "chat",
					sessionPath: "/work/chat-1.jsonl",
					unreadDone: false,
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		setSummaries(workSummaries());
	}

	const summaryIn = (selector: string) => container.querySelector(`${selector} [data-fold-summary]`);
	const counts = (summary: { getAttribute(name: string): string | null } | null) => ({
		waiting: summary?.getAttribute("data-fold-waiting") ?? null,
		running: summary?.getAttribute("data-fold-running") ?? null,
		done: summary?.getAttribute("data-fold-done") ?? null,
	});

	it("a folded project counts its waiting, working and unseen-finished rows in the rows' words; open, it shows none", async () => {
		installMockOmp(FOLD_LIST);
		seedWork();
		await mount(<Sidebar />);
		// Open (its tabs keep it open): the rows show their own arcs and tokens, the header repeats nothing.
		expect(summaryIn('[data-workspace-group="/work/alpha"]')).toBeNull();

		await fire(groupToggle("/work/alpha"), "onClick");
		const summary = summaryIn('[data-workspace-group="/work/alpha"]');
		expect(counts(summary)).toEqual({ waiting: "1", running: "1", done: "1" });
		// The rows' own marks: the waiting token, the working arc, the ✓; no spinner of the header's own.
		expect(summary?.querySelector(".omp-sidebar-approval")).not.toBeNull();
		expect(summary?.querySelector(".omp-working-arc")).not.toBeNull();
		expect(summary?.querySelector(".lucide-check")).not.toBeNull();
		expect(container.querySelector('[data-workspace-group="/work/alpha"] .omp-spinner')).toBeNull();
		const words = [
			translate("attention.question"),
			translate("workBoard.head.running", { count: 1 }),
			translate("workBoard.doneFolded", { count: 1 }),
		].join(" · ");
		expect(summary?.getAttribute("title")).toBe(words);
		// Screen readers hear it with the project's name, in the toggle that opens it.
		expect(groupToggle("/work/alpha").textContent).toContain(words);

		// It follows the rows live: the working one stops, its count goes.
		await act(async () => {
			useTabsStore.setState({
				tabs: useTabsStore.getState().tabs.map(tab => (tab.id === "t1" ? { ...tab, status: "ready" } : tab)),
			});
			setSummaries(workSummaries("ready"));
		});
		await flush();
		expect(counts(summaryIn('[data-workspace-group="/work/alpha"]'))).toEqual({
			waiting: "1",
			running: null,
			done: "1",
		});

		// A quiet folded project says nothing (no tab keeps beta open: it starts folded).
		expect(container.querySelector('[data-session-group="/work/beta"]')).toBeNull();
		expect(summaryIn('[data-workspace-group="/work/beta"]')).toBeNull();

		// A click on the counts opens the project (they sit in its toggle).
		await fire(groupToggle("/work/alpha"), "onClick");
		expect(container.querySelector('[data-session-group="/work/alpha"]')).not.toBeNull();
		expect(summaryIn('[data-workspace-group="/work/alpha"]')).toBeNull();
	});

	it("counts a session its agent opened as its own row, so the opener's Child waiting is not counted twice", async () => {
		installMockOmp(FOLD_LIST);
		useSessionStore.setState({ sessionId: "attached-id", cwd: "/work/gamma", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/gamma", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "t1",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					sessionPath: "/work/alpha/one.jsonl",
					unreadDone: false,
				},
				{
					id: "ka",
					cwd: "/work/alpha",
					status: "running",
					kind: "agent",
					sessionPath: "/work/alpha/kid-a.jsonl",
					openedBy: "t1",
					awaitingInput: "approval",
					unreadDone: false,
				},
				{
					id: "kb",
					cwd: "/work/alpha",
					status: "running",
					kind: "agent",
					sessionPath: "/work/alpha/kid-b.jsonl",
					openedBy: "t1",
					unreadDone: false,
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		setSummaries([
			summary("/work/alpha/kid-a.jsonl", { cwd: "/work/alpha", tabId: "ka", status: "running", ask: "approval" }),
			summary("/work/alpha/kid-b.jsonl", { cwd: "/work/alpha", tabId: "kb", status: "running" }),
		]);
		await mount(<Sidebar />);
		await fire(groupToggle("/work/alpha"), "onClick");
		const folded = summaryIn('[data-workspace-group="/work/alpha"]');
		// The opener waits only on its child: the child is the one waiting, by its own prompt's word.
		expect(counts(folded)).toEqual({ waiting: "1", running: "1", done: null });
		expect(folded?.getAttribute("title")).toBe(
			`${translate("attention.approval")} · ${translate("workBoard.head.running", { count: 1 })}`,
		);
	});

	it("folded Chats count a working chat; open, they show none", async () => {
		installMockOmp(FOLD_LIST);
		seedWork();
		await mount(<Sidebar />);
		expect(summaryIn('[data-sidebar-chats="local"]')).toBeNull();
		await fire(container.querySelector('[data-sidebar-chats-toggle="local"]'), "onClick");
		expect(counts(summaryIn('[data-sidebar-chats="local"]'))).toEqual({ waiting: null, running: "1", done: null });
	});

	it("a folded Archived section says what an archived session its index reads as mid-turn does", async () => {
		// No tab, window or device holds an archived row (a held one stays in its list): only the index can say it runs.
		installMockOmp(
			FOLD_LIST.map(row => (row.path === "/work/beta/three.jsonl" ? { ...row, status: "pending" as const } : row)),
		);
		seedWork();
		useSidebarPrefs.setState({ hydrated: true, archivedSessions: ["/work/beta/three.jsonl"] });
		await mount(<Sidebar />);
		expect(counts(summaryIn("[data-sidebar-archived]"))).toEqual({ waiting: null, running: "1", done: null });
		await fire(container.querySelector("[data-sidebar-archived] button[aria-expanded]"), "onClick");
		expect(summaryIn("[data-sidebar-archived]")).toBeNull();
	});

	function seedWorkWithHostApproval() {
		installMockOmp(FOLD_LIST, () => REMOTE);
		seedWork();
		useTabsStore.setState({
			tabs: [
				...useTabsStore.getState().tabs,
				{
					id: "r1",
					cwd: "/Users/kim/code/app",
					status: "running",
					kind: "agent",
					device: "dev-studio",
					sessionPath: REMOTE_PATH,
					awaitingInput: "approval",
					unreadDone: false,
				},
			],
		});
	}

	it("a folded device section sums its sessions: this device's and a paired host's, whose list is not read", async () => {
		seedWorkWithHostApproval();
		// The host also works on a session no tab here holds.
		setSummaries(
			[
				summary(REMOTE_PATH, { cwd: "/Users/kim/code/app", status: "running", ask: "approval" }),
				summary("/Users/kim/.omp/agent/sessions/app/other.jsonl", {
					cwd: "/Users/kim/code/app",
					status: "running",
				}),
			],
			"dev-studio",
		);
		pairHost("online");
		await mount(<Sidebar />);
		expect(summaryIn('[data-sidebar-device-header="local"]')).toBeNull();

		await fire(container.querySelector("[data-sidebar-device-toggle='local']"), "onClick");
		// alpha's waiting and working rows, its unseen finish, and the working chat.
		expect(counts(summaryIn('[data-sidebar-device-header="local"]'))).toEqual({
			waiting: "1",
			running: "2",
			done: "1",
		});

		await fire(container.querySelector("[data-sidebar-device-toggle='dev-studio']"), "onClick");
		const host = summaryIn('[data-sidebar-device="dev-studio"]');
		expect(counts(host)).toEqual({ waiting: "1", running: "1", done: null });
		expect(host?.getAttribute("title")).toBe(
			`${translate("attention.approval")} · ${translate("workBoard.head.running", { count: 1 })}`,
		);
	});

	it("a paired host's folded project and Chats count their rows by the host rows' rule", async () => {
		seedWorkWithHostApproval();
		setSummaries(
			[
				summary(REMOTE_PATH, { cwd: "/Users/kim/code/app", status: "running", ask: "approval" }),
				summary("/Users/kim/.omp/agent/sessions/app/chat.jsonl", {
					cwd: "/Users/kim/.omp/work",
					kind: "chat",
					status: "running",
					settling: true,
				}),
			],
			"dev-studio",
		);
		pairHost("online");
		await mount(<Sidebar />);
		await flush();
		const hostGroup = '[data-sidebar-device="dev-studio"] [data-device-group="/Users/kim/code/app"]';
		expect(summaryIn(hostGroup)).toBeNull();
		await fire(container.querySelector(`${hostGroup} button[aria-expanded]`), "onClick");
		expect(counts(summaryIn(hostGroup))).toEqual({ waiting: "1", running: null, done: null });

		const hostChats = '[data-sidebar-chats="dev-studio"]';
		expect(summaryIn(hostChats)).toBeNull();
		await fire(container.querySelector('[data-sidebar-chats-toggle="dev-studio"]'), "onClick");
		expect(counts(summaryIn(hostChats))).toEqual({ waiting: null, running: "1", done: null });
	});

	it("says a host's turn on a row whose tab here missed its start, and counts it folded", async () => {
		installMockOmp(FOLD_LIST, () => REMOTE);
		useSessionStore.setState({ sessionId: "attached-id", cwd: "/work/gamma", isStreaming: false });
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/gamma", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "r1",
					cwd: "/Users/kim/code/app",
					status: "ready",
					kind: "agent",
					device: "dev-studio",
					sessionPath: REMOTE_PATH,
					unreadDone: false,
				},
			],
			activeTabId: "t0",
			bundles: new Map(),
		});
		setSummaries([summary(REMOTE_PATH, { cwd: "/Users/kim/code/app", status: "running" })], "dev-studio");
		pairHost("online");
		await mount(<Sidebar />);
		await flush();

		const row = container.querySelector(`[data-sidebar-device="dev-studio"] [data-device-session="${REMOTE_PATH}"]`);
		expect(row?.textContent).toContain(translate("sidebar.signal.running"));
		expect(row?.textContent).not.toContain(translate("sidebar.row.open"));
		await fire(container.querySelector("[data-sidebar-device-toggle='dev-studio']"), "onClick");
		expect(counts(summaryIn('[data-sidebar-device="dev-studio"]'))).toEqual({
			waiting: null,
			running: "1",
			done: null,
		});
	});
});

describe("Sidebar right-click menus (Orca parity)", () => {
	it("a saved WSL session copies its reference as an ID and shows no folder", async () => {
		installMockOmp([session("momo-wsl:ubuntu-7f3a", "/work/alpha", { title: "WSL build" }), ...LIST]);
		const writeText = stubClipboard();
		seedStores();
		await mount(<Sidebar />);
		await rightClick(rowFor("WSL build"), 60, 90);
		const labels = menuItemLabels();
		expect(labels).toContain("Copy session ID");
		expect(labels).not.toContain("Copy path");
		expect(labels).not.toContain("Show in folder");
		await fire(menuItem("Copy session ID"), "onClick");
		expect(writeText).toHaveBeenCalledWith("momo-wsl:ubuntu-7f3a");
	});

	it("a project group's header opens its ⋯ menu on a right click and the menu key", async () => {
		installMockOmp(LIST);
		seedStores();
		useSidebarPrefs.setState({
			hydrated: true,
			projectGroups: { "/work/alpha": "Clients", "/work/beta": "Clients" },
		});
		await mount(<Sidebar />);
		const header = () => container.querySelector('[data-project-section="Clients"]');
		expect(await rightClick(header(), 30, 40)).toBe(true);
		expect(openMenuAt()).toEqual({ left: "30px", top: "40px" });
		const labels = menuItemLabels();
		expect(labels).toEqual(["Rename group…", "Ungroup"]);
		await pressEscape();
		await fire(header()?.querySelector("[aria-haspopup]") ?? null, "onClick");
		expect(menuItemLabels()).toEqual(labels);
		await pressEscape();
		expect(await menuKey(header()?.querySelector("button[aria-expanded]"))).toBe(true);
		expect(menuItemLabels()).toEqual(labels);
	});

	it("a host's project group header opens the same menu, acting on the host's group", async () => {
		await mount(<SidebarProjectSection count={2} device="dev-studio" name="Clients" />);
		await rightClick(container.querySelector('[data-project-section="Clients"]'), 30, 40);
		await fire(menuItem("Rename group…"), "onClick");
		expect(useSidebarRequest.getState().dialog).toEqual({ kind: "rename", device: "dev-studio", group: "Clients" });
		expect(document.body.querySelector('[role="menu"]')).toBeNull();
		act(() => openProjectDialog(null));
	});

	it("a project row opens its menu at the pointer, holds WebKit's own menu back, and opens or copies its folder", async () => {
		const omp = installMockOmp(LIST);
		const writeText = stubClipboard();
		seedStores();
		await mount(<Sidebar />);

		const header = container.querySelector('[data-workspace-group="/work/alpha"]');
		expect(await rightClick(header, 120, 200)).toBe(true);
		expect(openMenuAt()).toEqual({ left: "120px", top: "200px" });
		// The ⋯ on the header opens the very same menu.
		const fromRightClick = menuItemLabels();
		await pressEscape();
		await fire(header?.querySelector(".omp-sidebar-project-menu") ?? null, "onClick");
		expect(menuItemLabels()).toEqual(fromRightClick);
		await pressEscape();

		await rightClick(header, 120, 200);
		await fire(menuItem("Open in Finder"), "onClick");
		expect(omp.system.openPath).toHaveBeenCalledWith("/work/alpha", THIS_COMPUTER_PATH_TAB);
		expect(document.body.querySelector('[role="menu"]')).toBeNull();

		await rightClick(header, 120, 200);
		await fire(menuItem("Copy path"), "onClick");
		expect(writeText).toHaveBeenCalledWith("/work/alpha");
	});

	it("a right click near the window's edge keeps the menu inside it", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		await rightClick(container.querySelector('[data-workspace-group="/work/alpha"]'), 5000, 5000);
		const at = openMenuAt();
		expect(Number.parseFloat(at.left)).toBeLessThanOrEqual(window.innerWidth - 8);
		expect(Number.parseFloat(at.top)).toBeLessThanOrEqual(window.innerHeight - 8);
	});

	it("a session row's menu copies its path, renames inline, closes its tab and asks before deleting", async () => {
		const omp = installMockOmp(LIST);
		const writeText = stubClipboard();
		seedStores();
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "t1",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: "/work/alpha/one.jsonl",
				},
			],
			activeTabId: "t0",
		});
		await mount(<Sidebar />);
		const row = () => rowFor("Session /work/alpha/one");

		expect(await rightClick(row(), 90, 140)).toBe(true);
		expect(openMenuAt()).toEqual({ left: "90px", top: "140px" });
		await fire(menuItem("Copy path"), "onClick");
		expect(writeText).toHaveBeenCalledWith("/work/alpha/one.jsonl");

		await rightClick(row(), 90, 140);
		await fire(menuItem("Rename session"), "onClick");
		await commitRenameInput("Session /work/alpha/one.jsonl", "Renamed one");
		expect(omp.sessions.rename).toHaveBeenCalledWith("/work/alpha/one.jsonl", "Renamed one");

		await rightClick(row(), 90, 140);
		await fire(menuItem("Close session"), "onClick");
		expect(useTabsStore.getState().tabs.some(tab => tab.id === "t1")).toBe(false);

		await rightClick(row(), 90, 140);
		await fire(menuItem("Delete"), "onClick");
		expect(omp.sessions.delete).not.toHaveBeenCalled();
		await fire(
			[...document.body.querySelectorAll('[role="dialog"] button')].find(
				b => (b.textContent ?? "").trim() === "Delete",
			) as unknown as Element,
			"onClick",
		);
		expect(omp.sessions.delete).toHaveBeenCalledWith("/work/alpha/one.jsonl");
	});

	it("a Provider CLI session's row copies its session ID, has no file to show, and deletes through its own backend", async () => {
		const nativeId = "8d0e5f2a-1b2c-4d3e-9f00-112233445566";
		const omp = installMockOmp([...LIST, session(nativeId, "/work/alpha", { title: "Claude Code run" })]);
		const writeText = stubClipboard();
		seedStores();
		const backend = { kind: "provider_cli", provider: "claude_code" } as const;
		useTabsStore.setState({
			tabs: [
				{ id: "t0", cwd: "/work/alpha", status: "ready", kind: "agent", unreadDone: false },
				{
					id: "tc",
					cwd: "/work/alpha",
					status: "ready",
					kind: "agent",
					unreadDone: false,
					sessionPath: nativeId,
					backend,
					resumeHandle: { sessionId: nativeId },
				},
			],
			activeTabId: "t0",
		});
		await mount(<Sidebar />);

		expect(await rightClick(rowFor("Claude Code run"), 50, 60)).toBe(true);
		const labels = menuItemLabels();
		expect(labels).toContain("Copy session ID");
		expect(labels).not.toContain("Copy path");
		expect(labels).not.toContain("Show in folder");
		expect(labels.at(-1)).toBe("Delete");
		await fire(menuItem("Copy session ID"), "onClick");
		expect(writeText).toHaveBeenCalledWith(nativeId);

		await rightClick(rowFor("Claude Code run"), 50, 60);
		await fire(menuItem("Delete"), "onClick");
		await fire(
			[...document.body.querySelectorAll('[role="dialog"] button')].find(
				b => (b.textContent ?? "").trim() === "Delete",
			) as unknown as Element,
			"onClick",
		);
		expect(omp.sessions.delete).toHaveBeenCalledWith(nativeId, undefined, {
			backend,
			resumeHandle: { sessionId: nativeId },
		});
	});

	it("Escape and a press outside close the row menu", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		const row = () => rowFor("Session /work/alpha/one");

		await rightClick(row(), 10, 10);
		expect(document.body.querySelector('[role="menu"]')).not.toBeNull();
		await pressEscape();
		expect(document.body.querySelector('[role="menu"]')).toBeNull();

		await rightClick(row(), 10, 10);
		await act(async () => document.body.dispatchEvent(new Event("pointerdown", { bubbles: true })));
		expect(document.body.querySelector('[role="menu"]')).toBeNull();
	});

	it("the transcript's release WebKit menu guard leaves a row's menu alone (Item 161 P2-5)", async () => {
		installMockOmp(LIST);
		seedStores();
		await mount(<Sidebar />);
		const event = { defaultPrevented: false, target: null as EventTarget | null };
		const handler = reactProps<{ onContextMenu: (event: unknown) => void }>(
			rowFor("Session /work/alpha/one"),
		).onContextMenu;
		await act(async () =>
			handler({
				...event,
				clientX: 10,
				clientY: 10,
				stopPropagation: () => {},
				preventDefault: () => {
					event.defaultPrevented = true;
				},
			}),
		);
		expect(document.body.querySelector('[role="menu"]')).not.toBeNull();
		// The row took the event first, so the guard (release, native macOS) does not treat it as unclaimed.
		expect(shouldSuppressTranscriptContextMenu(event, true, true)).toBe(false);
		expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: null }, true, true)).toBe(true);
	});
});
