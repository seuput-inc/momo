/**
 * SidecarBanner contract: the crash loop is reported as progress (amber,
 * "attempt N/M" from main's structured restart field, never by parsing English),
 * an exhausted loop as an error, and the close button actually hides the banner
 * for the diagnostic it was clicked on.
 */
import { parseHTML } from "linkedom";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { I18nProvider, translate } from "../../lib/i18n";
import { en } from "../../locales/en";
import { ko } from "../../locales/ko";
import { useAccountsStore } from "../../stores/accounts";
import { useOrchestrationStore } from "../../stores/orchestration";
import { useRemoteStore } from "../../stores/remote";
import { type SessionStore, useSessionStore } from "../../stores/session";
import {
	SessionRuntimeProvider,
	sessionRuntimeStore,
	setFocusedSessionRuntime,
} from "../../stores/session-runtime-context";
import { ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useUiStore } from "../../stores/ui";
import { SidecarBanner } from "./SidecarBanner";

const { document, window, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
Object.assign(globals, { document, window, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
globals.requestAnimationFrame = (callback: () => void) => setTimeout(callback, 0);

const restart = vi.fn(() => Promise.resolve());
Object.assign(window, { omp: { sidecar: { restart } } });

interface TestElement {
	textContent: string | null;
	className: string;
	click: () => void;
	remove: () => void;
	querySelectorAll: (selector: string) => TestElement[];
	querySelector: (selector: string) => TestElement | null;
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
}

async function click(index: number): Promise<void> {
	const button = container.querySelectorAll("button")[index] as unknown as TestElement;
	await act(async () => {
		button.click();
	});
}

afterEach(async () => {
	await act(async () => {
		root.unmount();
	});
	container.remove();
	useSessionStore.getState().reset();
	useTabsStore.getState().reset();
	useAccountsStore.getState().reset();
	useUiStore.setState({ modelPickerOpen: false, destination: "session", settingsTab: "general" });
	restart.mockClear();
});

describe("SidecarBanner", () => {
	it("keeps diagnostics, dismissal and restart actions attached to each pane", async () => {
		const first = ensureTabRuntime("pane-a");
		const second = ensureTabRuntime("pane-b");
		const a = sessionRuntimeStore<SessionStore>("pane-a", "session")!;
		const b = sessionRuntimeStore<SessionStore>("pane-b", "session")!;
		a.getState().setStatus("error", "/a");
		a.getState().setSidecarError("Pane A failed");
		b.getState().setStatus("error", "/b");
		b.getState().setSidecarError("Pane B failed");
		setFocusedSessionRuntime("pane-a");
		await mount(
			<>
				<SessionRuntimeProvider runtime={first}>
					<div data-pane="a">
						<SidecarBanner />
					</div>
				</SessionRuntimeProvider>
				<SessionRuntimeProvider runtime={second}>
					<div data-pane="b">
						<SidecarBanner />
					</div>
				</SessionRuntimeProvider>
			</>,
		);
		expect(container.querySelector('[data-pane="a"]')?.textContent).toContain("Pane A failed");
		expect(container.querySelector('[data-pane="b"]')?.textContent).toContain("Pane B failed");
		await act(async () => container.querySelector('[data-pane="a"]')?.querySelectorAll("button")[1]?.click());
		expect(a.getState().sidecarDismissed).toBe(true);
		expect(b.getState().sidecarDismissed).toBe(false);
		await act(async () => container.querySelector('[data-pane="b"]')?.querySelectorAll("button")[0]?.click());
		expect(restart).toHaveBeenCalledWith({ tabId: "pane-b" });
	});

	it("opens Accounts from the no-account state and clears the guidance on recovery", async () => {
		useSessionStore.getState().setStatus("error", "/project");
		useSessionStore.getState().setSidecarError(null, null, false, false, true);
		await mount(<SidecarBanner />);
		expect(container.textContent).toContain("No account connected");
		expect(container.textContent).not.toContain("needs_account");
		expect(container.textContent).not.toContain(translate("sidecar.restart"));
		await click(0);
		expect(useUiStore.getState().settingsTab).toBe("accounts");
		expect(restart).not.toHaveBeenCalled();
		await act(async () =>
			useAccountsStore.getState().applySnapshot({
				revision: 1,
				accounts: [
					{
						id: "new",
						label: "Claude",
						kind: "provider_cli",
						backend: { kind: "provider_cli", provider: "claude_code" },
						enabled: true,
						cachedModels: [],
						storage: { kind: "managed_cli_home", isolated: true },
						createdAtMs: 1,
						updatedAtMs: 1,
						status: { state: "ready" },
					},
				],
			}),
		);
		expect(container.textContent).toContain(translate("input.chooseModel"));
		await click(0);
		expect(useUiStore.getState().modelPickerOpen).toBe(true);
		await act(async () => {
			useSessionStore.getState().setStatus("ready", "/project");
			useSessionStore.getState().clearSidecarError();
		});
		expect(container.textContent).toBe("");
	});

	it("shows the no-account guidance, never a failed start, while only the tab list knows the tab waits for an account", async () => {
		// First load: the placeholder's status push set `error` in the pane before the account reason reached it.
		useTabsStore.setState({
			tabs: [{ id: "first", cwd: "/project", status: "error", needsAccount: true, title: "first" } as never],
			activeTabId: "first",
		});
		const runtime = ensureTabRuntime("first");
		const session = sessionRuntimeStore<SessionStore>("first", "session")!;
		session.getState().setStatus("error", "/project");
		await mount(
			<SessionRuntimeProvider runtime={runtime}>
				<SidecarBanner />
			</SessionRuntimeProvider>,
		);
		expect(container.textContent).toContain(translate("sidecar.noAccount"));
		expect(container.textContent).not.toContain(translate("sidecar.title"));
		expect(container.textContent).not.toContain(translate("sidecar.failedStart"));
		expect(container.querySelector("[role='alert']")).toBeNull();
	});

	it("opens a paired host's accounts from its tab that has none", async () => {
		useRemoteStore.setState({
			state: { hosts: [{ deviceId: "studio", name: "studio", platform: "darwin", state: "online" }] },
		} as never);
		useTabsStore.setState({
			tabs: [{ id: "far", cwd: "/project", device: "studio", status: "waiting", needsAccount: true } as never],
			activeTabId: "far",
		});
		const runtime = ensureTabRuntime("far");
		await mount(
			<SessionRuntimeProvider runtime={runtime}>
				<SidecarBanner />
			</SessionRuntimeProvider>,
		);
		expect(container.textContent).toContain(translate("sidecar.hostAccount"));
		await click(0);
		await vi.waitFor(() =>
			expect(useUiStore.getState()).toMatchObject({ destination: "settings", settingsTab: "accounts" }),
		);
		expect(useTabsStore.getState().activeTabId).toBe("far");
		useRemoteStore.getState().reset();
	});

	it("starts a tab opened before any account on the model its picker shows checked, once an account exists", async () => {
		const setSelection = vi.fn(async () => ({ ok: true }));
		Object.assign(window.omp, { tabs: { setSelection } });
		useOrchestrationStore.setState({ loaded: true });
		useAccountsStore.setState({
			accounts: [
				{
					id: "omp",
					label: "OMP",
					kind: "omp",
					backend: { kind: "omp" },
					enabled: true,
					cachedModels: [{ id: "claude-sonnet-4-6", name: "Claude Sonnet 4.6", provider: "anthropic" }],
					storage: { kind: "omp_profile", isolated: false },
					createdAtMs: 1,
					updatedAtMs: 1,
					status: { state: "ready" },
				} as never,
			],
		});
		useTabsStore.setState({
			tabs: [{ id: "held", cwd: "/project", status: "waiting", needsAccount: true, title: "held" } as never],
			activeTabId: "held",
		});
		const runtime = ensureTabRuntime("held");
		sessionRuntimeStore<SessionStore>("held", "session")!.getState().setSidecarError(null, null, false, false, true);
		await mount(
			<SessionRuntimeProvider runtime={runtime}>
				<SidecarBanner />
			</SessionRuntimeProvider>,
		);
		await vi.waitFor(() => expect(setSelection).toHaveBeenCalledTimes(1));
		expect(setSelection).toHaveBeenCalledWith({
			tabId: "held",
			accountId: "omp",
			modelId: "claude-sonnet-4-6",
			subProvider: null,
		});
		Reflect.deleteProperty(window.omp, "tabs");
		useOrchestrationStore.getState().reset();
	});

	it("reports an in-progress restart attempt instead of hiding it", async () => {
		useSessionStore.getState().setStatus("restarting", "/tmp/project");
		useSessionStore.getState().setSidecarError("Exit code 3 — dyld: Library not loaded", {
			attempt: 2,
			maxAttempts: 3,
		});
		await mount(<SidecarBanner />);

		expect(container.textContent).toContain(translate("sidecar.restartingTitle"));
		expect(container.textContent).toContain("Restart attempt 2/3");
		expect(container.textContent).toContain("Exit code 3 — dyld: Library not loaded");
		// Restart progress is a polite status announcement, not a failure alert.
		expect(container.querySelector("[role='status']")).not.toBeNull();
		expect(container.querySelector("[role='alert']")).toBeNull();
		expect(container.textContent).not.toContain(translate("sidecar.title"));
	});

	it("shows a session another omp still holds as a wait that ends by itself, not a failure", async () => {
		useSessionStore.getState().setStatus("error", "/tmp/project");
		useSessionStore.getState().setSidecarError("This session is still open in another omp.", null, true);
		await mount(<SidecarBanner />);

		expect(container.textContent).toContain(translate("sidecar.heldTitle"));
		expect(container.textContent).toContain("This session is still open in another omp.");
		expect(container.textContent).not.toContain(translate("sidecar.title"));
		expect(container.querySelector("[role='status']")).not.toBeNull();
		expect(container.querySelector("[role='alert']")).toBeNull();
	});

	it("shows an omp slow to start as a wait with what it printed and Restart, never as a failure", async () => {
		useSessionStore.getState().setStatus("starting", "/tmp/project");
		useSessionStore.getState().setSidecarError("fetching models from anthropic…", null, false, true);
		await mount(<SidecarBanner />);

		expect(container.textContent).toContain(translate("sidecar.slowTitle"));
		expect(container.textContent).toContain(translate("sidecar.slow"));
		expect(container.querySelector("pre")?.textContent).toBe("fetching models from anthropic…");
		expect(container.textContent).not.toContain(translate("sidecar.title"));
		expect(container.querySelector("[role='status']")).not.toBeNull();
		expect(container.querySelector("[role='alert']")).toBeNull();
		await click(0);
		expect(restart).toHaveBeenCalled();
	});

	it("shows the launch diagnostic and project without assuming which agent failed", async () => {
		const cwd = String.raw`C:\Users\admin\.momo\bots\스풋`;
		const message = "Agent exited with code 1\nCould not read profile.json";
		const runtime = ensureTabRuntime("home");
		useTabsStore.getState().applyTabStatus({ tabId: "home", kind: "agent", status: "error", cwd, message });
		await mount(
			<SessionRuntimeProvider runtime={runtime}>
				<SidecarBanner />
			</SessionRuntimeProvider>,
		);
		const alert = container.querySelector("[role='alert']");
		expect(alert?.textContent).toContain(translate("sidecar.title"));
		expect(alert?.textContent).toContain(message);
		expect(alert?.textContent).toContain(cwd);
		await act(async () => {
			useTabsStore.getState().applyTabStatus({ tabId: "home", kind: "agent", status: "error", cwd });
		});
		expect(container.textContent).toContain(translate("events.sidecarProcessFailed"));
		for (const locale of [en, ko]) {
			for (const [key, text] of Object.entries(locale)) {
				if (/^(sidecar\.|events\.sidecar|ipcError\.sidecar_)/.test(key)) expect(text, key).not.toMatch(/\bomp/i);
			}
		}
	});

	it("shows recovery guidance when stderr contains only whitespace", async () => {
		useSessionStore.getState().setStatus("error", "/bot");
		useSessionStore.getState().setSidecarError(" \n ");
		await mount(<SidecarBanner />);
		expect(container.querySelector("[role='alert']")?.textContent).toContain(translate("sidecar.failedStart"));
	});

	it("marks an exhausted crash loop as a failure with the last reason", async () => {
		useSessionStore.getState().setStatus("error", "/tmp/project");
		useSessionStore.getState().setSidecarError("Exit code 1 — omp: command not found", {
			attempt: 3,
			maxAttempts: 3,
		});
		await mount(<SidecarBanner />);

		expect(container.textContent).toContain(translate("sidecar.title"));
		expect(container.textContent).toContain("Gave up after 3 restart attempts");
		expect(container.textContent).toContain("omp: command not found");
		expect(container.querySelector("[role='alert']")).not.toBeNull();
	});

	it("hides the banner on close even while the status itself is the error", async () => {
		useSessionStore.getState().setStatus("error", "/tmp/project");
		useSessionStore.getState().setSidecarError("Exit code 1", null);
		await mount(<SidecarBanner />);
		expect(container.textContent).toContain(translate("sidecar.title"));

		// Close is the second button (the first is Restart).
		await click(1);
		expect(container.textContent).toBe("");
	});

	it("shows the next diagnostic after a dismissal", async () => {
		useSessionStore.getState().setStatus("restarting", "/tmp/project");
		useSessionStore.getState().setSidecarError("Exit code 3", { attempt: 1, maxAttempts: 3 });
		await mount(<SidecarBanner />);
		await click(1);
		expect(container.textContent).toBe("");

		await act(async () => {
			useSessionStore.getState().setSidecarError("Exit code 4", { attempt: 2, maxAttempts: 3 });
		});
		expect(container.textContent).toContain("Restart attempt 2/3");
		expect(container.textContent).toContain("Exit code 4");
	});

	it("stays out of the way while the agent is healthy", async () => {
		useSessionStore.getState().setStatus("ready", "/tmp/project");
		await mount(<SidecarBanner />);
		expect(container.textContent).toBe("");
	});
});
