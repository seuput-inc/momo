/** The home repo page's parts against a stubbed service: what is read again, and what a conflict or a paired page shows. */
import { parseHTML } from "linkedom";
import { act } from "react";
import type { Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { EMPTY_GITHUB_AUTH_STATE } from "../../../shared/github-auth";
import type { HomeConflict, HomeCurator, HomeRead, HomeSave, HomeSnapshot } from "../../../shared/home-repo";
import { flushTimeout } from "../../test-support/clock";
import { createDomRoot, dispatch, mountWithI18n } from "../../test-support/dom-fixture";
import type { WebRuntime } from "../../web/runtime";

const { document, window, Event, HTMLElement, Node, MutationObserver } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Node,
	MutationObserver,
	IS_REACT_ACT_ENVIRONMENT: true,
	requestAnimationFrame: (callback: () => void) => setTimeout(callback, 0),
	cancelAnimationFrame: clearTimeout,
	getComputedStyle: () => ({ getPropertyValue: () => "" }),
});
Object.assign(window, { setTimeout, clearTimeout, setInterval, clearInterval });

const { createRoot } = await import("react-dom/client");
const { useGithubAuthStore } = await import("../../stores/github-auth");
const { useHomeRepoStore } = await import("../../stores/home-repo");
const { useMachineSetupStore } = await import("../../stores/machine-setup");
const { useUiStore } = await import("../../stores/ui");
const { useTabsStore } = await import("../../stores/tabs");
const { setFocusedSessionRuntime } = await import("../../stores/session-runtime-context");
const { setWebRuntime } = await import("../../web/runtime");
const { useHomeRead, useHomeRevision } = await import("./use-home-read");
const { InboxView } = await import("./InboxView");
const { HomeRepoPage } = await import("./HomeRepoPage");
const { HomeOnboarding } = await import("./HomeOnboarding");
const initialUi = useUiStore.getState();
const initialTabs = useTabsStore.getState();

const FIRST: HomeSnapshot = {
	binding: "home",
	generation: 1,
	head: "pushed",
	sync: "conflict",
	pendingProposals: 0,
	indexReady: true,
};
let conflicts: HomeConflict[] = [];
let saves: HomeSave[] = [];
let curator: HomeCurator | undefined;
let applied: HomeCurator | undefined;
let pendingRepository: string | undefined;
const read = vi.fn(async (request: HomeRead): Promise<unknown> => {
	if (request.op === "status")
		return { op: "status", snapshot: { ...FIRST, curator }, repository: null, pendingRepository };
	if (request.op === "inbox") return { op: "inbox", receipts: [], truncated: false };
	if (request.op === "learning")
		return { op: "learning", receipts: [{ commit: "1", state: "published", curator: applied }], truncated: false };
	if (request.op === "diff") return { op: "diff", oid: request.oid, diff: "" };
	if (request.op === "conflicts") return { op: "conflicts", conflicts };
	if (request.op === "document")
		return { op: "document", path: request.path, blob: "local", markdown: "a\nlocal\nc\n" };
	if (request.op === "tree") return { op: "tree", documents: [], truncated: false };
	return { op: "history", commits: [{ oid: "1", subject: "one", timestamp: 0 }] };
});
const save = async (request: HomeSave) => {
	saves.push(request);
	conflicts = [];
	return { blob: "joined", snapshot: { ...FIRST, generation: 2, sync: "pending" } };
};

let root: Root | null = null;
let container: Element | null = null;
const mount = async (element: React.ReactNode) => {
	const made = createDomRoot(document as unknown as Document, createRoot);
	root = made.root;
	container = made.container;
	await mountWithI18n(made.root, element);
	await act(() => flushTimeout());
};
const press = async (selector: string) => {
	const target = container?.querySelector(selector);
	if (!target) throw new Error(`no ${selector}`);
	await dispatch(target, new Event("click", { bubbles: true }));
	await act(() => flushTimeout());
};

beforeEach(() => {
	Object.assign(window, { omp: { homeRepo: { read, save, onChanged: () => () => {} } } });
	conflicts = [];
	saves = [];
	curator = undefined;
	applied = undefined;
	pendingRepository = undefined;
	read.mockClear();
	useHomeRepoStore.setState({ phase: "connected", snapshot: FIRST, listed: true });
});
afterEach(async () => {
	await act(async () => root?.unmount());
	container?.remove();
	setWebRuntime(null as unknown as WebRuntime);
	setFocusedSessionRuntime(null);
	useTabsStore.setState(initialTabs);
	useUiStore.setState(initialUi);
	useHomeRepoStore.getState().reset();
	useGithubAuthStore.getState().reset();
	useMachineSetupStore.getState().reset();
});

function Probe({ onAnswer }: { onAnswer: (data: unknown) => void }) {
	const { data } = useHomeRead({ op: "history" }, useHomeRevision());
	if (data) onAnswer(data);
	return null;
}

it("reads again when only the generation moved, and keeps an answer that says the same", async () => {
	const answers: unknown[] = [];
	await mount(<Probe onAnswer={data => answers.push(data)} />);
	expect(read).toHaveBeenCalledTimes(1);
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...FIRST, generation: 2 } }));
	await act(() => flushTimeout());
	expect(read).toHaveBeenCalledTimes(2);
	expect(new Set(answers).size).toBe(1);
});

it("shows the selected model as settings change and links to this computer's curator from a paired tab", async () => {
	const switchTab = vi.fn(async () => {});
	const tab = { kind: "agent", cwd: "/", status: "ready", unreadDone: false } as const;
	useTabsStore.setState({
		activeTabId: "paired",
		tabs: [
			{ ...tab, id: "paired", device: "peer" },
			{ ...tab, id: "local" },
		],
		switchTab,
	});
	setFocusedSessionRuntime("paired");
	let changed!: () => void;
	const off = vi.fn();
	Object.assign(window.omp, {
		orchestration: {
			onChanged: (listener: () => void) => {
				changed = listener;
				return off;
			},
		},
	});
	useHomeRepoStore.setState({ view: "inbox" });
	await mount(<HomeRepoPage />);
	expect(container?.querySelector('[data-home-curator="rules"]')?.textContent).toBe("Rule-based");
	curator = { mode: "ai", model: "Selected model" };
	await act(async () => changed());
	expect(container?.querySelector('[data-home-curator="ai"]')?.textContent).toBe("AI · Selected model");
	await press("[data-home-curator]");
	expect(switchTab).toHaveBeenCalledWith("local");
	expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "orchestration:curator" });
	await act(async () => root?.unmount());
	expect(off).toHaveBeenCalledOnce();
});

it("keeps the engine that applied a commit separate from the current model, including rule fallback", async () => {
	const snapshot: HomeSnapshot = { ...FIRST, curator: { mode: "ai", model: "Current" } };
	useHomeRepoStore.setState({ snapshot, inboxTab: "history" });
	await mount(<InboxView leading={null} onMissing={() => {}} />);
	const badge = () => container?.querySelector("[data-home-commit-curator]");
	expect(badge()).toBeNull();
	applied = { mode: "ai", model: "Previous" };
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...snapshot, generation: 2 } }));
	expect(badge()?.textContent).toBe("AI · Previous");
	applied = { mode: "rules" };
	await act(async () => useHomeRepoStore.setState({ snapshot: { ...snapshot, generation: 3 } }));
	expect(badge()?.textContent).toBe("Rule-based");
	expect(container?.querySelector("[data-home-revert]")).not.toBeNull();
});

it("settles typed words the service refused together with the conflict, and drops the old draft", async () => {
	conflicts = [
		{ path: "a.md", base: "a\nb\nc\n", local: "a\nlocal\nc\n", remote: "a\nremote\nc\n", remoteHead: "theirs" },
	];
	const base = { path: "a.md", blob: "local", markdown: "a\nlocal\nc\n" };
	useHomeRepoStore.setState({
		inboxTab: "conflicts",
		documents: { "a.md": base },
		drafts: { "a.md": { text: "a\ntyped\nc\n", base } },
		saveFailure: { path: "a.md", error: new Error("revision_conflict") },
	});
	await mount(<InboxView leading={null} onMissing={() => {}} />);
	expect(container?.querySelector("[data-home-conflict]")?.textContent).toContain("typed");
	await press('[data-merge-choice="both"]');
	const buttons = [...(container?.querySelectorAll("[data-home-merge] button") ?? [])];
	await dispatch(buttons.at(-1) as Element, new Event("click", { bubbles: true }));
	await act(() => flushTimeout());
	expect(saves).toMatchObject([
		{ path: "a.md", expectedBlob: "local", remoteHead: "theirs", markdown: "a\ntyped\nremote\nc\n" },
	]);
	expect(useHomeRepoStore.getState()).toMatchObject({ drafts: {}, clash: null, saveFailure: null });
	expect(container?.querySelector("[data-home-conflict]")).toBeNull();
});

it("lets the computer alone connect a repository, whatever a paired page was granted", async () => {
	await mount(<HomeOnboarding />);
	await press("[data-home-connect]");
	expect(container?.querySelector("[data-home-repositories]")).not.toBeNull();
	await act(async () => root?.unmount());

	setWebRuntime({ grants: () => ["host-admin", "accounts-admin"] } as Partial<WebRuntime> as WebRuntime);
	useHomeRepoStore.setState({ pendingRepository: "example/hidden" });
	await mount(<HomeOnboarding />);
	expect(container?.textContent).not.toContain("example/hidden");
	expect(container?.querySelector("[data-home-pending]")).toBeNull();
	for (const name of ["connect", "create"]) {
		await press(`[data-home-${name}]`);
		expect(container?.querySelector(`[data-home-${name}]`)?.getAttribute("aria-disabled")).toBe("true");
	}
	expect(container?.querySelector("[data-home-repositories]")).toBeNull();
});

it("refreshes status after GitHub sign-in without a manual connect, even with an old workspace open", async () => {
	let authenticated = false;
	const auth = () => ({
		...EMPTY_GITHUB_AUTH_STATE,
		status: {
			authenticated,
			installed: true,
			login: authenticated ? "example" : null,
			version: null,
			otherAccounts: [],
		},
	});
	const startLogin = vi.fn(async () => {
		authenticated = true;
		pendingRepository = undefined;
		return auth();
	});
	const manage = vi.fn();
	Object.assign(window.omp.homeRepo, { manage });
	Object.assign(window.omp, { githubAuth: { onState: () => () => {}, refresh: auth, startLogin } });
	pendingRepository = "example/home";
	useHomeRepoStore.setState({ view: "inbox" });
	await mount(<HomeRepoPage />);
	expect(container?.querySelector("[data-home-workspace]")).not.toBeNull();
	expect(container?.querySelector("[data-home-pending]")?.textContent).toContain(pendingRepository);
	await press('[data-testid="github-sign-in-start"]');
	expect(startLogin).toHaveBeenCalledOnce();
	expect(manage).not.toHaveBeenCalled();
	expect(useHomeRepoStore.getState()).toMatchObject({ pendingRepository: null, snapshot: FIRST });
	expect(container?.querySelector("[data-home-pending]")).toBeNull();
});
