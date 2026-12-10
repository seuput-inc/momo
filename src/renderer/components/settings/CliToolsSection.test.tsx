/**
 * Settings › Updates & about › CLI tools: one row per provider CLI with its version, whose copy runs and what it is
 * doing; Install when missing, Update now when a newer version waits, else Check; the switch writes
 * `toolsAutoUpdate`; a push from the core redraws this computer's rows; every paired computer gets its own group, read
 * and driven with its device id, and one that is not connected shows only that; the sign-in line shows only while its
 * CLI installs.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CliToolKind, CliToolStatus, CliToolsState } from "../../../shared/cli-tools";
import type { HostView } from "../../../shared/ipc-types";
import { I18nProvider, translate } from "../../lib/i18n";
import { useCliToolsStore } from "../../stores/cli-tools";
import { useRemoteStore } from "../../stores/remote";
import { CliInstallInline } from "./accounts/CliToolsBlock";
import { CliToolsSection } from "./CliToolsSection";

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
const prefsSet = vi.fn(async (_key: string, _value: unknown) => {});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: {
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
function hosts(list: HostView[]): void {
	useRemoteStore.setState({ state: { hosts: list } as never });
}
const statusOf = (cli: CliToolKind) => byId(`cli-tools-status-${cli}`)?.textContent;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useCliToolsStore.getState().reset();
	useRemoteStore.setState({ state: null } as never);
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
		await act(async () => byId("cli-tools-check-all")?.click());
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

	it("the switch writes toolsAutoUpdate", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		await mount(<CliToolsSection />);
		const toggle = () => document.body.querySelector("#setting-cli-tools-auto-update [role='switch']") as HTMLElement;
		expect(toggle().getAttribute("aria-checked")).toBe("true");
		await act(async () => toggle().click());
		expect(prefsSet).toHaveBeenCalledWith("toolsAutoUpdate", false);
		expect(toggle().getAttribute("aria-checked")).toBe("false");
	});

	it("lists every paired computer: one that is connected with its own CLIs and actions, one that is not as offline", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		remote.set("studio", {
			autoUpdate: true,
			tools: [
				tool("claude_code", { version: "2.0.0" }),
				tool("codex", { phase: "missing", installed: false, version: null, source: null }),
				tool("antigravity", { phase: "update_available", latest: "1.3.0" }),
			],
		});
		hosts([
			{ deviceId: "studio", name: "Studio", state: "online" },
			{ deviceId: "laptop", name: "Laptop", state: "offline" },
		]);
		await mount(<CliToolsSection />);
		expect(getState).toHaveBeenCalledWith("studio");
		expect(getState).not.toHaveBeenCalledWith("laptop");
		expect(byId("cli-tools-version-claude_code")?.textContent).toBe("v1.0.0");
		expect(byId("cli-tools-version-claude_code", "studio")?.textContent).toBe("v2.0.0");
		expect(byId("cli-tools-status-antigravity", "studio")?.textContent).toBe(
			translate("cliTools.phase.update_available", { latest: "1.3.0" }),
		);
		// The switch is this computer's alone.
		expect(document.body.querySelectorAll("[id^='setting-cli-tools-auto-update']").length).toBe(1);

		await act(async () => byId("cli-tools-install-codex", "studio")?.click());
		expect(install).toHaveBeenLastCalledWith("codex", "studio");
		await act(async () => byId("cli-tools-update-antigravity", "studio")?.click());
		expect(update).toHaveBeenLastCalledWith("antigravity", "studio");
		await act(async () => byId("cli-tools-check-all-studio", "studio")?.click());
		expect(check).toHaveBeenLastCalledWith(null, "studio");

		const offline = document.body.querySelector("[data-cli-tools-device='laptop']");
		expect(offline?.textContent).toContain("Laptop");
		expect(offline?.textContent).toContain(translate("remote.state.offline"));
		expect(offline?.querySelector("button")).toBeNull();
	});

	it("a paired computer that cannot answer shows why and a retry", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		getState.mockImplementation(async (device?: string) => {
			if (device === "old") throw new Error("Unknown method host.cliTools.get");
			return snapshot;
		});
		hosts([{ deviceId: "old", name: "Old", state: "online" }]);
		await mount(<CliToolsSection />);
		const group = document.body.querySelector("[data-cli-tools-device='old']");
		expect(group?.querySelector("[role='alert']")?.textContent).toBe(translate("cliTools.readFailed"));
		getState.mockImplementation(async (device?: string) => of(device));
		const retry = group?.querySelector("[data-settings-section-head] button") as HTMLElement | null;
		await act(async () => retry?.click());
		expect(group?.querySelector("[role='alert']")).toBeNull();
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
