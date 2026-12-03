/**
 * Settings › Accounts › CLI tools: one row per provider CLI with its version, whose copy runs and what it is doing;
 * Install when missing, Update now when a newer version waits, else Check; the switch writes `toolsAutoUpdate`; a
 * push from the core redraws the rows; the sign-in line shows only while its CLI installs.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CliToolKind, CliToolStatus, CliToolsState } from "../../../../shared/cli-tools";
import { I18nProvider, translate } from "../../../lib/i18n";
import { useCliToolsStore } from "../../../stores/cli-tools";
import { CliInstallInline, CliToolsBlock } from "./CliToolsBlock";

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
let push: ((state: CliToolsState) => void) | null = null;
const install = vi.fn(async (_cli: CliToolKind) => snapshot);
const check = vi.fn(async (_cli?: CliToolKind) => snapshot);
const update = vi.fn(async (_cli: CliToolKind) => snapshot);
const prefsSet = vi.fn(async (_key: string, _value: unknown) => {});
Object.assign(window as unknown as Record<string, unknown>, {
	omp: {
		prefs: { get: async () => undefined, set: prefsSet },
		cliTools: {
			getState: async () => snapshot,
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
const byId = (id: string) => document.body.querySelector(`[data-testid='${id}']`) as HTMLElement | null;
const statusOf = (cli: CliToolKind) => byId(`cli-tools-status-${cli}`)?.textContent;

afterEach(async () => {
	await act(async () => root?.unmount());
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
	useCliToolsStore.getState().reset();
	for (const fn of [install, check, update, prefsSet]) fn.mockClear();
});

describe("CliToolsBlock", () => {
	it("shows each CLI's version, source and state with the one action that fits", async () => {
		snapshot = {
			autoUpdate: true,
			tools: [
				tool("claude_code", { source: "system", version: "2.1.332" }),
				tool("codex", { phase: "missing", installed: false, version: null, source: null }),
				tool("antigravity", { phase: "update_available", latest: "1.2.0" }),
			],
		};
		await mount(<CliToolsBlock />);
		expect(document.body.textContent).toContain(translate("cliTools.title"));
		expect(byId("cli-tools-version-claude_code")?.textContent).toBe("v2.1.332");
		expect(byId("cli-tools-source-claude_code")?.textContent).toBe(translate("cliTools.source.system"));
		expect(statusOf("claude_code")).toBe(translate("cliTools.phase.up_to_date"));
		expect(byId("cli-tools-check-claude_code")).not.toBeNull();
		expect(statusOf("codex")).toBe(translate("cliTools.phase.missing"));
		expect(byId("cli-tools-source-codex")).toBeNull();
		expect(statusOf("antigravity")).toBe(translate("cliTools.phase.update_available", { latest: "1.2.0" }));
		expect(byId("cli-tools-source-antigravity")?.textContent).toBe(translate("cliTools.source.managed"));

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
		await mount(<CliToolsBlock />);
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
		await mount(<CliToolsBlock />);
		expect(statusOf("antigravity")).toBe(translate("cliTools.phase.missingManual"));
		expect(byId("cli-tools-install-antigravity")).toBeNull();
		expect(document.body.textContent).toContain(translate("cliTools.downloadPage"));
	});

	it("the switch writes toolsAutoUpdate", async () => {
		snapshot = { autoUpdate: true, tools: [tool("claude_code")] };
		await mount(<CliToolsBlock />);
		const toggle = () => document.body.querySelector("#setting-cli-tools-auto-update [role='switch']") as HTMLElement;
		expect(toggle().getAttribute("aria-checked")).toBe("true");
		await act(async () => toggle().click());
		expect(prefsSet).toHaveBeenCalledWith("toolsAutoUpdate", false);
		expect(toggle().getAttribute("aria-checked")).toBe("false");
	});
});

describe("CliInstallInline", () => {
	it("shows only while its CLI installs", async () => {
		snapshot = { autoUpdate: true, tools: [tool("codex", { phase: "installing", installed: false })] };
		await mount(<CliInstallInline cli="codex" />);
		expect(byId("cli-install-inline-codex")?.textContent).toContain(
			translate("cliTools.inline.installing", { name: "Codex CLI" }),
		);
		await act(async () => push?.({ autoUpdate: true, tools: [tool("codex")] }));
		expect(byId("cli-install-inline-codex")).toBeNull();
	});
});
