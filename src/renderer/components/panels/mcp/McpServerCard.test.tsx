/**
 * The MCP server row says why a server is off, or that it needs a sign-in, in one muted line under the target and
 * puts the fix as a button in the row's right-hand action column (never only in the ⋯ menu); the button fires the
 * card action the parent handles.
 */
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { McpOffReason } from "../../../../../resources/gui-bridge/extensions/mcp-contracts";
import type { RpcMcpServerInfo } from "../../../../shared/rpc-types";
import { I18nProvider } from "../../../lib/i18n";
import { type McpCardAction, type McpReauthPhase, McpServerCard } from "./McpServerCard";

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

let root: Root | null = null;

afterEach(async () => {
	await act(async () => {
		root?.unmount();
	});
	root = null;
	while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
});

function server(partial: Partial<RpcMcpServerInfo>): RpcMcpServerInfo {
	return {
		name: "docs",
		transport: "http",
		status: "disconnected",
		toolCount: 0,
		enabled: true,
		authed: false,
		url: "https://docs.test/mcp",
		...partial,
	};
}

async function mount(
	fixture: RpcMcpServerInfo,
	options: { enabled?: boolean; reauth?: McpReauthPhase | null } = {},
): Promise<Mock> {
	const onMenuAction = vi.fn<(action: McpCardAction) => void>();
	root = createRoot(document.body as unknown as Element);
	await act(async () => {
		root?.render(
			<I18nProvider>
				<McpServerCard
					busy={false}
					disabled={false}
					enabled={options.enabled ?? fixture.enabled}
					onDismissTest={() => {}}
					onMenuAction={onMenuAction}
					onReauthCancel={() => {}}
					reauth={options.reauth ?? null}
					server={fixture}
					testing={false}
					testView={null}
				/>
			</I18nProvider>,
		);
	});
	return onMenuAction;
}

type Mock = ReturnType<typeof vi.fn<(action: McpCardAction) => void>>;

const note = (): Element | null => document.querySelector("[data-mcp-note]");
/** The fix button in the row's right-hand action column (not on the note line). */
const noteButtons = (): Element[] =>
	[...document.querySelectorAll("[data-mcp-meta] button")].filter(item => !item.hasAttribute("data-setting-info"));

async function click(element: Element | undefined): Promise<void> {
	if (!element) throw new Error("click: element missing");
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true }));
	});
}

describe("McpServerCard reason line", () => {
	const OFF_CASES: Array<{
		reason: McpOffReason;
		text: string;
		button: { label: string; action: McpCardAction } | null;
	}> = [
		{
			reason: { kind: "otherTool", tool: "Codex", provider: "codex" },
			text: "Detected in Codex settings",
			button: { label: "Activate", action: "adopt" },
		},
		{
			reason: { kind: "offInTool", tool: "Codex", provider: "codex" },
			text: "Turned off in Codex's config",
			button: { label: "Turn on", action: "enable" },
		},
		{
			reason: { kind: "toolOff", tool: "Codex", provider: "codex" },
			text: "Reading Codex's config is turned off",
			button: null,
		},
		{ reason: { kind: "disabled" }, text: "Turned off by you", button: { label: "Turn on", action: "enable" } },
		{ reason: { kind: "projectConfigOff" }, text: "Project MCP config is turned off", button: null },
		{
			reason: { kind: "botScope" },
			text: "Not allowed for this bot (its settings choose its MCP servers)",
			button: null,
		},
	];

	for (const { reason, text, button } of OFF_CASES) {
		it(`says why a ${reason.kind} server is off${button ? ` and offers "${button.label}"` : " with no button"}`, async () => {
			const onMenuAction = await mount(server({ enabled: false, offReason: reason }));
			expect(note()?.textContent).toContain(text);
			if (!button) {
				expect(noteButtons()).toHaveLength(0);
				return;
			}
			if (button.action === "enable") {
				const toggle = document.querySelector("button[role=switch]");
				expect(toggle?.getAttribute("aria-label")).toContain(button.label);
				await click(toggle ?? undefined);
				expect(onMenuAction).toHaveBeenCalledExactlyOnceWith("enable");
				return;
			}
			expect(noteButtons().map(item => item.textContent?.trim())).toEqual([button.label]);
			expect(onMenuAction).not.toHaveBeenCalled();
			await click(noteButtons()[0]);
			expect(onMenuAction).toHaveBeenCalledExactlyOnceWith(button.action);
		});
	}

	it("keeps external settings neutral and compact", async () => {
		await mount(server({ enabled: false, offReason: { kind: "otherTool", tool: "Codex", provider: "codex" } }));
		expect(document.body.textContent).not.toMatch(/\bomp\b/i);
	});
	it("expands all tools without starting a second connection", async () => {
		const toolNames = Array.from({ length: 18 }, (_, i) => `read_${i}`);
		const action = await mount(server({ status: "connected", toolNames, toolCount: 18 }));
		await click(document.querySelector("button[aria-expanded=false]") ?? undefined);
		expect(document.querySelector("[data-mcp-tools]")?.textContent).toContain("read_17");
		expect(action).not.toHaveBeenCalled();
		await click(document.querySelector("button[role=switch]") ?? undefined);
		expect(action).toHaveBeenCalledWith("disable");
	});
	it("has no line for a server turned off without a known reason, nor for a healthy one", async () => {
		await mount(server({ enabled: false }));
		expect(note()).toBeNull();
		await act(async () => root?.unmount());
		root = null;
		await mount(server({ status: "connected", toolCount: 3, authState: "authorized" }));
		expect(note()).toBeNull();
	});

	it("follows the parent's optimistic enable state, not the stale offReason", async () => {
		await mount(server({ enabled: false, offReason: { kind: "disabled" } }), { enabled: true });
		expect(note()).toBeNull();
	});

	it("tells an enabled server also found in another tool's config", async () => {
		await mount(server({ status: "connected", toolCount: 12, authState: "authorized", alsoIn: "Claude Code" }));
		expect(note()?.textContent).toContain("Taken from Claude Code's config");
		expect(noteButtons()).toHaveLength(0);
	});
});

describe("McpServerCard on a tab of another backend (#186)", () => {
	it("says why the tab's own agent does not get a server, and nothing for one it gets", async () => {
		await mount(
			server({
				transport: "stdio",
				command: "aws-mcp",
				session: { name: "docs", passed: false, reason: "unsupported", backend: "antigravity" },
			}),
		);
		expect(note()?.textContent).toContain(
			"Not given to this Antigravity session: check the connection type, working folder or server name",
		);
		await act(async () => root?.unmount());
		root = null;
		while (document.body.firstChild) document.body.removeChild(document.body.firstChild);

		await mount(
			server({
				status: "connected",
				toolCount: 4,
				authState: "authorized",
				session: { name: "docs", passed: true, transport: "http", backend: "antigravity" },
			}),
		);
		expect(note()).toBeNull();
		expect(document.body.textContent).toContain("4");
	});

	it("leaves a missing or expired sign-in to the sign-in note", async () => {
		await mount(
			server({
				authState: "expired",
				session: { name: "docs", passed: false, reason: "sign_in_expired", backend: "codex" },
			}),
		);
		expect(note()?.textContent).toContain("Sign-in expired");
		expect(note()?.textContent).not.toContain("Codex session");
	});
});

describe("McpServerCard sign-in", () => {
	it("shows the state and a Sign in button for a server that needs a login, and fires reauth", async () => {
		const onMenuAction = await mount(server({ authState: "required", lastError: "HTTP 401: Unauthorized" }));
		expect(note()?.textContent).toContain("Sign-in needed");
		expect(noteButtons().map(item => item.textContent?.trim())).toEqual(["Sign in"]);
		await click(noteButtons()[0]);
		expect(onMenuAction).toHaveBeenCalledExactlyOnceWith("reauth");
	});

	it("words an expired sign-in as expired", async () => {
		await mount(server({ authState: "expired" }));
		expect(note()?.textContent).toContain("Sign-in expired");
		expect(noteButtons()).toHaveLength(1);
	});

	it("offers no Sign in for an authorized or unauthenticated server", async () => {
		for (const authState of ["authorized", "none", undefined] as const) {
			await mount(server({ authState }));
			expect(noteButtons()).toHaveLength(0);
			await act(async () => root?.unmount());
			root = null;
			while (document.body.firstChild) document.body.removeChild(document.body.firstChild);
		}
	});

	it("offers no Sign in on a server that is off, only its reason's fix", async () => {
		await mount(server({ enabled: false, authState: "required", offReason: { kind: "disabled" } }));
		expect(document.querySelector("button[role=switch]")?.getAttribute("aria-label")).toContain("Turn on");
	});

	it("hides Sign in while a sign-in is already running", async () => {
		await mount(server({ authState: "required" }), { reauth: "running" });
		expect(note()).toBeNull();
		expect(document.body.textContent).toContain("Waiting for sign-in");
	});

	it("keeps the ⋯ menu beside the inline button", async () => {
		await mount(server({ authState: "required" }));
		expect(document.querySelector('button[aria-label="Actions for docs"]')).not.toBeNull();
	});
});
