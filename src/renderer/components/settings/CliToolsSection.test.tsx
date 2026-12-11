/**
 * Settings › Updates & about › CLI tools: one row per provider CLI with its version, whose copy runs and what it is
 * doing; Install when missing, Update now when a newer version waits, else Check; the switch writes
 * `toolsAutoUpdate`; a push from the core redraws this computer's rows; only the selected computer is read
 * and driven with its device id, and one that is not connected shows only that; the sign-in line shows only while its
 * CLI installs.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CliToolKind, CliToolStatus, CliToolsState } from "../../../shared/cli-tools";
import type { IpcHostOmpUpdate } from "../../../shared/ipc-types";
import type { OmpUpdateState } from "../../../shared/omp-update";
import { I18nProvider, translate } from "../../lib/i18n";
import { useCliToolsStore } from "../../stores/cli-tools";
import { useOmpUpdateStore } from "../../stores/omp-update";
import { CliInstallInline } from "./accounts/CliToolsBlock";
import { CliToolsSection, REMOTE_CLI_TOOLS_POLL_MS } from "./CliToolsSection";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis as Record<string, unknown>, {
	document,
	window,
	Event,
	HTMLElement,
	Element,
	Node,
	IS_REACT_ACT_ENVIRONMENT: true,
});

function tool(cli: CliToolKind, patch: Partial<CliToolStatus> = {}): CliToolStatus {
	return {
		cli,
		binary: cli === "claude_code" ? "claude" : cli === "codex" ? "codex" : "agy",
		phase: "up_to_date",
		installed: true,
		version: "1.0.0",
		latest: "1.0.0",
		source: "managed",
		message: null,
		error: null,
		received: null,
		total: null,
		activeSessions: 0,
		checkedAt: 1,
		installable: true,
		downloadPage: "https://example.invalid/download",
		...patch,
	};
}

let snapshot: CliToolsState;
/** Each paired computer's CLIs by device id. */
const remote = new Map<string, CliToolsState>();
const of = (device?: string) => (device === undefined ? snapshot : (remote.get(device) ?? snapshot));
let push: ((state: CliToolsState) => void) | null = null;
const getState = vi.fn(async (device?: string) => of(device));
const install = vi.fn(async (_cli: CliToolKind, device?: string) => of(device));
const check = vi.fn(async (_cli?: CliToolKind | null, device?: string) => of(device));
const update = vi.fn(async (_cli: CliToolKind, device?: string) => of(device));
const prefsSet = vi.fn(async (_key: string, value: boolean, device?: string) => {
	if (device) remote.set(device, { ...of(device), autoUpdate: value });
});
const studio = { deviceId: "studio", name: "Studio", online: true };
const laptop = { deviceId: "laptop", name: "Laptop", online: false };

function ompState(patch: Partial<OmpUpdateState> = {}): OmpUpdateState {
	return {
		enabled: true,
		scheduled: true,
		phase: "idle",
		installed: "19.2.0",
		latest: "19.2.0",
		checkedAt: 1,
		updatedTo: null,
		failure: null,
		tested: "19.2.0",
		held: null,
		...patch,
	};
}
/** This computer's omp as its updater reports it, and each paired computer's by device id (none: it cannot say). */
let localOmp = ompState();
const remoteOmp = new Map<string, OmpUpdateState>();
let pushOmp: ((state: OmpUpdateState) => void) | null = null;
/** Every paired computer's line listens: a push reaches them all and each keeps its own device's. */
const hostOmpListeners = new Set<(update: IpcHostOmpUpdate) => void>();
const pushHostOmp = (update: IpcHostOmpUpdate) => {
	for (const listener of hostOmpListeners) listener(update);
};
const ompGet = vi.fn(async () => localOmp);
const ompNow = vi.fn(async () => {});
const hostOmpGet = vi.fn(async (device: string) => {
	const state = remoteOmp.get(device);
	if (!state) throw new Error("Unknown method host.ompUpdate.get");
	return state;
});
const hostOmpNow = vi.fn(async (device: string) => ({
	...(remoteOmp.get(device) ?? ompState()),
	phase: "checking" as const,
}));

Object.assign(window as unknown as Record<string, unknown>, {
	omp: {
		accounts: { probeHost: async () => ({ ompInstalled: false, clis: [] }) },
		ompUpdate: {
			getState: ompGet,
			now: ompNow,
			onState: (listener: (state: OmpUpdateState) => void) => {
				pushOmp = listener;
				return () => {
					pushOmp = null;
				};
			},
		},
		hostOmpUpdate: {
			get: hostOmpGet,
			now: hostOmpNow,
			onState: (listener: (update: IpcHostOmpUpdate) => void) => {
				hostOmpListeners.add(listener);
				return () => hostOmpListeners.delete(listener);
			},
		},
		prefs: { get: async () => undefined, set: prefsSet },
		cliTools: {
			getState,
			install,
			check,
			update,
			onState: (listener: (state: CliToolsState) => void) => {
				push = listener;
				return () => {
					push = null;
				};
			},
		},
	},
});

let root: Root | null = null;
async function mount(node: React.ReactNode): Promise<void> {
	root = createRoot(document.body as unknown as Element);
	await act(async () => root?.render(<I18nProvider>{node}</I18nProvider>));
	await act(async () => {
		const { promise, resolve } = Promise.withResolvers<void>();
		setTimeout(resolve, 0);
		await promise;
	});
}
const byId = (id: string, scope = "local") =>
	document.body.querySelector(`[data-cli-tools-device='${scope}'] [data-testid='${id}']`) as HTMLElement | null;
const inline = (cli: CliToolKind) =>
	document.body.querySelector(`[data-testid='cli-install-inline-${cli}']`) as HTMLElement | null;
async function show(host?: typeof studio): Promise<void> {
	await act(async () =>
		root?.render(
			<I18nProvider>
				<CliToolsSection host={host} />
			</I18nProvider>,
		),
	);
}
const shownDevices = () =>
	Array.from(document.querySelectorAll("[data-cli-tools-device]"), el => el.getAttribute("data-cli-tools-device"));
const statusOf = (cli: CliToolKind) => byId(`cli-tools-status-${cli}`)?.textContent;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useCliToolsStore.getState().reset();
	useOmpUpdateStore.getState().reset();
	localOmp = ompState();
	remoteOmp.clear();
	for (const fn of [ompGet, ompNow, hostOmpGet, hostOmpNow]) fn.mockClear();
	vi.useRealTimers();
	remote.clear();
	for (const fn of [getState, install, check, update, prefsSet]) fn.mockClear();
});

describe("CliToolsSection", () => {
	it("shows each CLI's version, source and state with the one action that fits", async () => {
		snapshot = {
			autoUpdate: true,
			tools: [
				tool("claude_code", { source: "system", version: "2.1.332" }),
				tool("codex", { phase: "missing", installed: false, version: null, source: null }),
				tool("antigravity", { phase: "update_available", latest: "1.2.0" }),
			],
		};
		await mount(<CliToolsSection />);
		expect(document.body.textContent).toContain(translate("cliTools.title"));
		expect(byId("cli-tools-version-claude_code")?.textContent).toBe("v2.1.332");
		expect(byId("cli-tools-source-claude_code")?.textContent).toBe(translate("cliTools.source.system"));
		expect(statusOf("claude_code")).toBe(translate("cliTools.phase.up_to_date"));
		expect(byId("cli-tools-check-claude_code")).not.toBeNull();
		expect(statusOf("codex")).toBe(translate("cliTools.phase.missing"));
		expect(byId("cli-tools-source-codex")).toBeNull();
		expect(statusOf("antigravity")).toBe(translate("cliTools.phase.update_available", { latest: "1.2.0" }));
		expect(byId("cli-tools-source-antigravity")?.textContent).toBe(translate("cliTools.source.managed"));

		// One line per CLI: name, version, source, state and the action share the row's single line.
		for (const cli of ["claude_code", "codex", "antigravity"] as const) {
			const row = document.body.querySelector(`[data-cli-tools-row='${cli}']`) as HTMLElement;
			expect(row.children.length).toBe(1);
			expect(row.querySelector("[data-provider-mark]")?.getAttribute("data-provider-mark")).not.toBe("fallback");
			expect(row.querySelector("button")?.parentElement?.className).toContain("shrink-0");
		}
		expect(byId("cli-tools-version-claude_code")?.className).toContain("tabular-nums");

		await act(async () => byId("cli-tools-install-codex")?.click());
		expect(install).toHaveBeenCalledWith("codex");
		await act(async () => byId("cli-tools-update-antigravity")?.click());
		expect(update).toHaveBeenCalledWith("antigravity");
		await act(async () => byId("cli-tools-check-claude_code")?.click());
		expect(check).toHaveBeenCalledWith("claude_code");
		localOmp = ompState({ installed: "19.5.0", latest: "19.5.0" });
		await act(async () => byId("cli-tools-check-all")?.click());
		expect(byId("cli-tools-version-omp")?.textContent).toBe("v19.5.0");
		expect(ompNow).not.toHaveBeenCalled();
		expect(check).toHaveBeenLastCalledWith(undefined);
	});

	it("follows the core's pushes: download progress, a deferred update, an error", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code"), tool("codex"), tool("antigravity")] };
		await mount(<CliToolsSection />);
		await act(async () =>
			push?.({
				autoUpdate: true,
				tools: [
					tool("claude_code", { phase: "installing", installed: false, received: 50, total: 100 }),
					tool("codex", { phase: "deferred_in_use", latest: "0.174.0", activeSessions: 2 }),
					tool("antigravity", { phase: "error", error: "checksum mismatch" }),
				],
			}),
		);
		expect(statusOf("claude_code")).toBe(translate("cliTools.phase.installing"));
		const bar = document.body.querySelector("[data-cli-tools-row='claude_code'] [role='progressbar']");
		expect(bar).not.toBeNull();
		expect(byId("cli-tools-install-claude_code")).toBeNull();
		expect(statusOf("codex")).toBe(translate("cliTools.phase.deferred_in_use"));
		expect(document.body.textContent).toContain(translate("cliTools.sessions", { count: 2 }));
		expect(byId("cli-tools-update-codex")?.hasAttribute("disabled")).toBe(true);
		expect(document.body.textContent).toContain("checksum mismatch");
	});

	it("offers the download page when this computer has no installer", async () => {
		snapshot = {
			autoUpdate: true,
			tools: [tool("antigravity", { phase: "missing", installed: false, installable: false, version: null })],
		};
		await mount(<CliToolsSection />);
		expect(statusOf("antigravity")).toBe(translate("cliTools.phase.missing"));
		expect(byId("cli-tools-install-antigravity")).toBeNull();
		expect(byId("cli-tools-download-antigravity")?.textContent).toBe(translate("cliTools.downloadPage"));
	});

	it("the one 'Keep tools up to date' switch writes toolsAutoUpdate", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		await mount(<CliToolsSection />);
		const toggle = () => document.body.querySelector("#setting-gui-toolsAutoUpdate [role='switch']") as HTMLElement;
		expect(translate("toolsUpdate.auto")).toBe("Keep tools up to date");
		expect(document.body.querySelector("#setting-gui-toolsAutoUpdate")?.textContent).toContain(
			translate("toolsUpdate.auto"),
		);
		expect(toggle().getAttribute("aria-checked")).toBe("true");
		await act(async () => toggle().click());
		expect(prefsSet).toHaveBeenCalledWith("toolsAutoUpdate", false);
		expect(toggle().getAttribute("aria-checked")).toBe("false");
	});

	it("switches the one list, preference and actions between this computer, a paired computer and an offline computer", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		remote.set("studio", {
			autoUpdate: false,
			tools: [
				tool("claude_code", { version: "2.0.0" }),
				tool("codex", { phase: "missing", installed: false, version: null, source: null }),
				tool("antigravity", { phase: "update_available", latest: "1.3.0" }),
			],
		});
		await mount(<CliToolsSection />);
		expect(shownDevices()).toEqual(["local"]);
		expect(getState).not.toHaveBeenCalledWith("studio");
		expect(byId("cli-tools-version-claude_code")?.textContent).toBe("v1.0.0");
		await show(studio);
		expect(shownDevices()).toEqual(["studio"]);
		expect(getState).toHaveBeenCalledWith("studio");
		expect(document.querySelector("[data-cli-tools-device] h3")?.textContent).toBe(translate("cliTools.title"));
		expect(byId("cli-tools-version-claude_code", "studio")?.textContent).toBe("v2.0.0");
		expect(byId("cli-tools-status-antigravity", "studio")?.textContent).toBe(
			translate("cliTools.phase.update_available", { latest: "1.3.0" }),
		);
		expect(byId("cli-tools-source-claude_code", "studio")?.textContent).toBe(translate("cliTools.source.managed"));
		const toggle = () => document.querySelector("#setting-gui-toolsAutoUpdate [role='switch']") as HTMLElement;
		expect(toggle().getAttribute("aria-checked")).toBe("false");
		await act(async () => toggle().click());
		expect(prefsSet).toHaveBeenLastCalledWith("toolsAutoUpdate", true, "studio");
		expect(toggle().getAttribute("aria-checked")).toBe("true");
		expect(document.body.querySelectorAll("[id^='setting-gui-toolsAutoUpdate']").length).toBe(1);

		await act(async () => byId("cli-tools-install-codex", "studio")?.click());
		expect(install).toHaveBeenLastCalledWith("codex", "studio");
		await act(async () => byId("cli-tools-update-antigravity", "studio")?.click());
		expect(update).toHaveBeenLastCalledWith("antigravity", "studio");
		await act(async () => byId("cli-tools-check-all-studio", "studio")?.click());
		expect(check).toHaveBeenLastCalledWith(null, "studio");
		expect(hostOmpGet).toHaveBeenCalledTimes(2);
		expect(hostOmpNow).not.toHaveBeenCalled();

		await show(laptop);
		expect(shownDevices()).toEqual(["laptop"]);
		expect(getState).not.toHaveBeenCalledWith("laptop");
		const offline = document.body.querySelector("[data-cli-tools-device='laptop']");
		expect(offline?.textContent).not.toContain("Laptop");
		expect(offline?.textContent).toContain(translate("remote.state.offline"));
		expect(offline?.querySelector("button")).toBeNull();
		await show();
		expect(shownDevices()).toEqual(["local"]);
		expect(byId("cli-tools-version-claude_code")?.textContent).toBe("v1.0.0");
	});

	it("follows initial discovery on a paired host through an in-use update to its installed version", async () => {
		snapshot = { autoUpdate: true, tools: [] };
		remote.set("studio", {
			autoUpdate: true,
			tools: [tool("codex", { phase: "idle", installed: false, source: null, version: null })],
		});
		await mount(<CliToolsSection />);
		vi.useFakeTimers();
		await show(studio);
		expect(byId("cli-tools-install-codex", "studio")).toBeNull();
		remote.set("studio", {
			autoUpdate: true,
			tools: [tool("codex", { phase: "deferred_in_use", activeSessions: 1 })],
		});
		await act(() => vi.advanceTimersByTimeAsync(REMOTE_CLI_TOOLS_POLL_MS));
		expect(byId("cli-tools-update-codex", "studio")?.hasAttribute("disabled")).toBe(true);
		remote.set("studio", { autoUpdate: true, tools: [tool("codex", { version: "1.2.0" })] });
		await act(() => vi.advanceTimersByTimeAsync(REMOTE_CLI_TOOLS_POLL_MS));
		expect(byId("cli-tools-version-codex", "studio")?.textContent).toBe("v1.2.0");
	});

	it("a paired computer that cannot answer shows why and a retry", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		getState.mockImplementation(async (device?: string) => {
			if (device === "old") throw new Error("Unknown method host.cliTools.get");
			return snapshot;
		});
		await mount(<CliToolsSection host={{ deviceId: "old", name: "Old", online: true }} />);
		const group = document.body.querySelector("[data-cli-tools-device='old']");
		expect(group?.querySelector("[role='alert']")?.textContent).toBe(translate("cliTools.readFailed"));
		getState.mockImplementation(async (device?: string) => of(device));
		const retry = group?.querySelector("[data-settings-section-head] button") as HTMLElement | null;
		await act(async () => retry?.click());
		expect(group?.querySelector("[role='alert']")).toBeNull();
	});
});

describe("CliToolsSection omp", () => {
	const ompRow = (scope = "local") =>
		document.body.querySelector(
			`[data-cli-tools-device='${scope}'] [data-cli-tools-row='omp']`,
		) as HTMLElement | null;

	it("lists this computer's omp as one line beside the CLIs, with its updater's state and Update now", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code"), tool("codex"), tool("antigravity")] };
		await mount(<CliToolsSection />);
		const rows = Array.from(document.body.querySelectorAll("[data-cli-tools-device='local'] [data-cli-tools-row]"));
		expect(rows.map(row => row.getAttribute("data-cli-tools-row"))).toEqual([
			"omp",
			"claude_code",
			"codex",
			"antigravity",
		]);
		const row = ompRow() as HTMLElement;
		expect(row.id).toBe("setting-cli-tools-omp");
		expect(row.children.length).toBe(1);
		const mark = row.querySelector("[data-backend-mark='omp']");
		expect(mark?.hasAttribute("data-omp-mark")).toBe(true);
		expect(mark?.querySelector("svg path")?.getAttribute("d")).toBe("M10 14h45v9h-9v33h-9V23h-9v22h-9V23h-9z");
		expect(mark?.querySelectorAll("svg").length).toBe(1);
		expect(row.textContent).toContain("OMP");
		expect(byId("cli-tools-version-omp")?.textContent).toBe("v19.2.0");
		expect(byId("cli-tools-version-omp")?.className).toContain("tabular-nums");
		expect(byId("cli-tools-status-omp")?.textContent).toBe(translate("cliTools.phase.up_to_date"));
		expect(byId("cli-tools-update-omp")).toBeNull();
		await act(async () => byId("cli-tools-now-omp")?.click());
		expect(ompNow).toHaveBeenCalledTimes(1);

		// A newer omp Momo holds back: the state names it, the button installs it, and the line under it says why.
		await act(async () => pushOmp?.(ompState({ latest: "19.4.1", held: { version: "19.4.1", reason: "untested" } })));
		expect(byId("cli-tools-status-omp")?.textContent).toBe(
			translate("cliTools.phase.update_available", { latest: "19.4.1" }),
		);
		expect(row.querySelector("[data-testid='omp-update-held']")?.textContent).toBe(
			`${translate("ompUpdate.held.untested", { latest: "19.4.1", tested: "19.2.0" })} ${translate("ompUpdate.held.hintAnyway")}`,
		);
		await act(async () => byId("cli-tools-update-omp")?.click());
		expect(ompNow).toHaveBeenCalledTimes(2);

		await act(async () => pushOmp?.(ompState({ latest: "19.4.1", phase: "updating" })));
		expect(byId("cli-tools-status-omp")?.textContent).toBe(translate("cliTools.phase.updating"));
		expect(byId("cli-tools-update-omp")).toBeNull();
		expect((byId("cli-tools-now-omp") as HTMLButtonElement).disabled).toBe(true);

		await act(async () => pushOmp?.(ompState({ failure: { reason: "install", detail: "exit 1: EBUSY" } })));
		expect(byId("cli-tools-status-omp")?.textContent).toBe(translate("cliTools.phase.error"));
		expect(row.textContent).toContain("exit 1: EBUSY");
	});

	it("says a computer without omp has none and offers nothing, and follows the switch from omp's updater alone", async () => {
		localOmp = ompState({ installed: null, latest: null, enabled: false, stockAutoTaken: true });
		getState.mockRejectedValueOnce(new Error("no CLI manager"));
		await mount(<CliToolsSection />);
		expect(byId("cli-tools-status-omp")?.textContent).toBe(translate("cliTools.phase.missing"));
		expect(byId("cli-tools-version-omp")).toBeNull();
		expect(ompRow()?.querySelector("button")).toBeNull();
		const toggle = document.body.querySelector("#setting-gui-toolsAutoUpdate [role='switch']") as HTMLElement;
		expect(toggle.getAttribute("aria-checked")).toBe("false");
		expect(document.body.querySelector("[data-testid='omp-stock-auto-taken']")?.textContent).toBe(
			translate("ompUpdate.stockAutoTaken"),
		);
	});

	it("lists a paired computer's omp in that computer's group and asks its own updater", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		remoteOmp.set(
			"studio",
			ompState({ installed: "19.2.0", latest: "19.4.1", held: { version: "19.4.1", reason: "untested" } }),
		);
		await mount(<CliToolsSection host={studio} />);
		expect(hostOmpGet).toHaveBeenCalledWith("studio");
		expect(hostOmpGet).not.toHaveBeenCalledWith("laptop");
		expect(ompRow("studio")?.id).toBe("setting-cli-tools-omp-studio");
		expect(byId("cli-tools-version-omp", "studio")?.textContent).toBe("v19.2.0");
		expect(byId("cli-tools-status-omp", "studio")?.textContent).toBe(
			translate("cliTools.phase.update_available", { latest: "19.4.1" }),
		);
		// A computer that cannot say what its omp is gets no made-up line; one that is not connected gets none.
		expect(ompRow("old")).toBeNull();
		expect(ompRow("laptop")).toBeNull();

		await act(async () => byId("cli-tools-update-omp", "studio")?.click());
		expect(hostOmpNow).toHaveBeenCalledWith("studio");
		expect(ompNow).not.toHaveBeenCalled();
		expect(byId("cli-tools-status-omp", "studio")?.textContent).toBe(translate("cliTools.phase.checking"));
		const toggle = () => document.querySelector("#setting-gui-toolsAutoUpdate [role='switch']");
		await act(async () => pushHostOmp({ device: "studio", state: ompState({ enabled: false }) }));
		expect(toggle()?.getAttribute("aria-checked")).toBe("false");
		// Another computer's push never moves this line; its own does.
		await act(async () => pushHostOmp({ device: "old", state: ompState({ installed: "1.0.0" }) }));
		expect(byId("cli-tools-version-omp", "studio")?.textContent).toBe("v19.2.0");
		await act(async () =>
			pushHostOmp({
				device: "studio",
				state: ompState({ installed: "19.4.1", latest: "19.4.1", updatedTo: "19.4.1" }),
			}),
		);
		expect(byId("cli-tools-version-omp", "studio")?.textContent).toBe("v19.4.1");
		expect(byId("cli-tools-status-omp", "studio")?.textContent).toBe(translate("cliTools.phase.up_to_date"));
	});

	it("uses no wording that splits the tools into omp and the rest", async () => {
		const { en } = await import("../../locales/en");
		const { ko } = await import("../../locales/ko");
		for (const table of [en, ko] as Record<string, string>[]) {
			for (const [key, text] of Object.entries(table)) {
				if (key.startsWith("cliTools.") || key === "toolsUpdate.auto")
					expect(text).not.toMatch(/non-?omp|비-?\s?omp/i);
			}
		}
	});
});

describe("CliInstallInline", () => {
	it("shows only while its CLI installs", async () => {
		snapshot = { autoUpdate: true, tools: [tool("codex", { phase: "installing", installed: false })] };
		await mount(<CliInstallInline cli="codex" />);
		expect(inline("codex")?.textContent).toContain(translate("cliTools.inline.installing", { name: "Codex CLI" }));
		await act(async () => push?.({ autoUpdate: true, tools: [tool("codex")] }));
		expect(inline("codex")).toBeNull();
	});
});
