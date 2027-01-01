import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot } from "../../../../shared/bots";
import type { AgentMessage } from "../../../../shared/rpc-types";
import { scheduleResultNote } from "../../../../shared/schedule-result-note";
import { applyAgentAppEvent } from "../../../lib/agent-app";
import { I18nProvider } from "../../../lib/i18n";
import { useBotsStore } from "../../../stores/bots";
import { useMcpSignIns } from "../../../stores/mcp-sign-in";
import { SessionRuntimeProvider } from "../../../stores/session-runtime-context";
import { useToastStore } from "../../../stores/toast";
import * as launch from "../../bots/bot-launch";
import { BotNote, BotToolCard } from "./BotCards";
import { useHiddenCards } from "./hidden-cards";

const dom = parseHTML("<html><body></body></html>");
const { document, window, Event, HTMLElement, Element, Node } = dom;
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
const bot: Bot = {
	id: "ada",
	name: "Ada",
	folder: "/bots/ada",
	home: null,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	createdAt: "",
};
const added = (
	<BotToolCard
		kind="toolsAdded"
		toolName="momo_app"
		args={{ action: "extensions.install_mcp", args: { name: "docs_server" } }}
		result={{ content: [{ type: "text", text: "needs a sign-in" }] }}
		failed={false}
	/>
);
const offer = (
	<BotToolCard
		kind="botOffers"
		toolName="momo_bot"
		args={{ action: "offer", name: "Ada", text: "Read [news](https://example.org)" }}
		result={{}}
		failed={false}
	/>
);
const item = (
	<BotToolCard
		kind="itemNotes"
		toolName="momo_item"
		args={{ action: "add", title: "Review" }}
		result={{ content: [{ type: "text", text: "Added item #3 “Review” (planned)." }] }}
		failed={false}
	/>
);
const request = (
	<BotToolCard
		kind="botRequests"
		toolName="momo_session_send"
		args={{ session: "bot:Ada", message: "Review docs\n**Details**" }}
		result={{}}
		failed={false}
	/>
);
function note(id: string, text: string): AgentMessage {
	return {
		role: "custom",
		customType: "momo.mail",
		content: "",
		display: true,
		details: { id, from: "momo", text },
		timestamp: 1,
	};
}
const rpc = { mcpReauth: vi.fn(), mcpAction: vi.fn(), mcpTest: vi.fn() };
const save = vi.fn();
let root: Root;
beforeEach(() => {
	Object.assign(window, { omp: { rpc, prefs: { get: async () => [], set: save } } });
	root = createRoot(document.body.appendChild(document.createElement("div")) as unknown as Element);
});
afterEach(async () => {
	await act(async () => root.unmount());
	document.body.innerHTML = "";
	launch.useBotDialogs.getState().close();
	useBotsStore.getState().reset();
	useMcpSignIns.setState({ recent: [] });
	useHiddenCards.setState({ hidden: [] });
	useToastStore.setState({ toasts: [] });
	vi.restoreAllMocks();
	vi.clearAllMocks();
});

async function render(node: ReactNode) {
	await act(async () => {
		root.render(<I18nProvider>{node}</I18nProvider>);
	});
	await act(async () => {
		await vi.dynamicImportSettled();
	});
}
function action(label: string) {
	return [...document.querySelectorAll("[data-a2ui-action]")].find(button => button.textContent === label);
}
async function click(element: Element | null | undefined) {
	if (!element) throw new Error(`Missing button: ${document.body.textContent}`);
	await act(async () => {
		element.dispatchEvent(new Event("click", { bubbles: true }));
	});
}
describe("bot card surfaces", () => {
	it("applies a delayed OAuth result only to its own tab, server and sign-in request", async () => {
		const text = JSON.stringify({
			momoInstall: { kind: "oauth", name: "docs", status: "signingIn", requestId: "live" },
		});
		const event = {
			kind: "mcp-sign-in",
			tabId: "demo",
			name: "docs",
			requestId: "live",
			status: "connected",
		} as const;
		await render(
			<SessionRuntimeProvider runtime={{ tabId: "demo", command: vi.fn(), stores: new Map() }}>
				<BotToolCard
					kind="toolsAdded"
					toolName="momo_app"
					args={{ action: "extensions.mcp_sign_in", args: { name: "docs" } }}
					result={{ content: [{ type: "text", text: `Sign-in has started.\n${text}` }] }}
					failed={false}
				/>
			</SessionRuntimeProvider>,
		);
		expect(action("Remove")).toBeUndefined();
		expect(action("Test connection")).toBeTruthy();
		await act(async () => {
			applyAgentAppEvent({ ...event, tabId: "another" });
			applyAgentAppEvent({ ...event, name: "other" });
			applyAgentAppEvent({ ...event, requestId: "previous" });
			await vi.dynamicImportSettled();
		});
		expect(document.body.textContent).toContain("Waiting for sign-in");
		await act(async () => {
			applyAgentAppEvent(event);
			await vi.dynamicImportSettled();
		});
		expect(document.body.textContent).toContain("Connected");
		expect(action("Test connection")).toBeUndefined();
	});
	it("tests only the added server on demand and never mistakes HTTP authorization for a connection", async () => {
		const text = JSON.stringify({
			momoInstall: { kind: "mcp", name: "demo", scope: "user", transport: "http", status: "installed" },
		});
		await render(
			<BotToolCard
				kind="toolsAdded"
				toolName="momo_app"
				args={{ action: "extensions.install_mcp", args: { name: "demo" } }}
				result={{ content: [{ type: "text", text }] }}
				failed={false}
			/>,
		);
		expect(rpc.mcpTest).not.toHaveBeenCalled();
		rpc.mcpTest.mockResolvedValueOnce({ success: true, data: { ok: false, authRequired: true } });
		rpc.mcpReauth.mockResolvedValueOnce({ success: true, data: { ok: true, connected: false } });
		await click(action("Test connection"));
		expect(rpc.mcpTest).toHaveBeenCalledExactlyOnceWith({ name: "demo" });
		await click(action("Sign in"));
		expect(document.body.textContent).toContain("Connection failed");
		expect(action("Test connection")).toBeTruthy();
		rpc.mcpAction.mockResolvedValueOnce({ success: true });
		await click(action("Remove"));
		expect(rpc.mcpAction).toHaveBeenCalledWith("demo", "remove", "user");
	});
	it("shows the installed skill with its reviewed scan, without MCP actions", async () => {
		const text = JSON.stringify({
			installed: "demo-skill",
			scope: "project",
			review: { risk: "pass", findings: [] },
		});
		await render(
			<BotToolCard
				kind="toolsAdded"
				toolName="momo_skill"
				args={{ action: "install" }}
				result={{ content: [{ type: "text", text }] }}
				failed={false}
			/>,
		);
		expect(document.body.textContent).toContain("demo-skill");
		expect(document.body.textContent).toContain("Passed");
		expect(document.body.textContent).toContain("This project");
		expect(action("Remove")).toBeUndefined();
	});
	it("only reports a live connection after OAuth confirms it, retaining sign-in after rejection", async () => {
		const text = JSON.stringify({
			momoInstall: { kind: "mcp", name: "demo", scope: "user", transport: "http", status: "signInRequired" },
		});
		await render(
			<BotToolCard
				kind="toolsAdded"
				toolName="mcp__momo__momo_app"
				args={{ action: "extensions.install_mcp" }}
				result={{ content: [{ type: "text", text }] }}
				failed={false}
			/>,
		);
		expect(document.body.textContent).toContain("demo");
		rpc.mcpReauth
			.mockResolvedValueOnce({ success: true, data: { ok: false, error: "cancelled" } })
			.mockResolvedValueOnce({ success: true, data: { ok: true, connected: true } });
		await click(action("Sign in"));
		expect(document.body.textContent).not.toContain("Connected");
		await click(action("Sign in"));
		expect(document.body.textContent).toContain("Connected");
		expect(action("Sign in")).toBeUndefined();
		expect(rpc.mcpReauth).toHaveBeenCalledWith("demo");
	});
	it("renders all four with one transcript frame each for the offer and tool, and keeps the draft literal", async () => {
		await render(
			<>
				{item}
				{offer}
				{request}
				{added}
			</>,
		);
		for (const kind of ["itemNotes", "botOffers", "botRequests", "toolsAdded"]) {
			expect(document.querySelector(`[data-bot-card="${kind}"] [data-a2ui-surface="${kind}"]`)).toBeTruthy();
		}
		expect(document.querySelectorAll("[data-chat-card-frame]")).toHaveLength(2);
		expect(document.querySelector("a")).toBeNull();
		expect(document.body.textContent).toContain("#3 Review");
		expect(document.body.textContent).toContain("Read [news](https://example.org)");
		await click(action("Create bot…"));
		expect(launch.useBotDialogs.getState().dialog).toEqual({
			kind: "new",
			draft: { name: "Ada", purpose: "Read [news](https://example.org)" },
		});
		const open = vi.spyOn(launch, "openBotHome").mockResolvedValue(null);
		await act(async () => useBotsStore.setState({ state: { bots: [bot], items: [] } }));
		expect(document.body.textContent).toContain("Created");
		await click(action("Open Ada"));
		await click(action("Ada"));
		expect(open).toHaveBeenCalledTimes(2);
		expect(open).toHaveBeenCalledWith(bot);
	});
	it("keeps a remote bot and device on one line while a long request yields space", async () => {
		const message = "오너가 맥북 유유의 모든 업무를 데스크탑 유유로 이관하도록 요청했습니다. ".repeat(8).trim();
		await render(
			<BotToolCard
				kind="botRequests"
				toolName="momo_session_send"
				args={{ session: "bot:유유@데스크탑", message }}
				failed={false}
				result={{}}
			/>,
		);
		const target = document.querySelector("[data-a2ui-system-surface]");
		expect(target?.textContent).toContain("유유");
		expect(target?.textContent).toContain("데스크탑");
		expect(target?.classList.contains("shrink-0")).toBe(true);
		expect(target?.className).toContain("max-w-[40%]");
		expect(target?.className).toContain("[&_[data-a2ui-row]]:flex-nowrap");
		expect(target?.className).toContain("[&_p]:truncate");
		const summary = document.querySelector("[aria-expanded=false]");
		expect(summary?.querySelector(".truncate")?.textContent).toContain(message);
		await click(summary);
		expect(summary?.getAttribute("aria-expanded")).toBe("true");
	});
	it("uses the remote name, exposes a failed report and expands its Markdown", async () => {
		await render(
			<BotToolCard
				kind="botRequests"
				toolName="momo_report"
				args={{ to: "bot:Ada@studio", text: "Review docs\n**Details**" }}
				failed
				result={{ content: [{ type: "text", text: "Offline\nTrace" }] }}
			/>,
		);
		expect(document.body.textContent).toContain("Not sent to");
		expect(document.body.textContent).toContain("on studio");
		expect(action("Ada")).toBeUndefined();
		expect(document.querySelector("[data-a2ui-callout=danger]")?.textContent).toBe("Offline");
		await click(document.querySelector("[aria-expanded=false]"));
		expect(document.querySelector("strong")?.textContent).toBe("Details");
		await click(document.querySelector("[aria-expanded=true]"));
		expect(document.body.textContent).not.toContain("Details");
	});
	it("locks pending actions, retries failures and removes the signed-in server", async () => {
		let finish: (result: { success: boolean }) => void = () => {};
		rpc.mcpReauth.mockResolvedValueOnce({ success: false, error: "offline" }).mockImplementationOnce(
			() =>
				new Promise(resolve => {
					finish = resolve;
				}),
		);
		rpc.mcpAction.mockRejectedValueOnce(new Error("busy")).mockResolvedValueOnce({ success: true });
		await render(added);
		await click(action("Sign in"));
		expect(useToastStore.getState().toasts[0]?.title).toBe("Couldn't sign in");
		await click(action("Sign in"));
		expect(rpc.mcpReauth).toHaveBeenCalledWith("docs_server");
		// HTML inert keeps busy controls out of the tab order. A2UI inert would explain
		// the delay as an agent no longer waiting for a reply.
		expect(action("Remove")?.closest("[aria-busy=true] [inert]")).toBeTruthy();
		expect(action("Remove")?.hasAttribute("aria-disabled")).toBe(false);
		expect(action("Sign in")?.hasAttribute("aria-disabled")).toBe(false);
		await click(action("Remove"));
		expect(rpc.mcpAction).not.toHaveBeenCalled();
		await act(async () => finish({ success: true }));
		expect(action("Remove")?.closest("[inert]")).toBeNull();
		expect(action("Sign in")).toBeUndefined();
		await click(action("Remove"));
		expect(useToastStore.getState().toasts.at(-1)?.title).toBe("Couldn't remove the tool");
		expect(action("Sign in")).toBeUndefined();
		await click(action("Remove"));
		expect(rpc.mcpAction).toHaveBeenCalledWith("docs_server", "remove");
		expect(action("Remove")).toBeUndefined();
		expect(document.body.textContent).toContain("Removed tool");
	});
	it("describes a request as waiting and a cancellation as an action on a linked item", async () => {
		const changes = [
			"Item #1 “Test draft” [needs_you]: The owner set it to needs_you.",
			"Item #2 “Test copy” [canceled]: The owner set it to canceled: duplicate",
		].join("\n");
		await render(<BotNote message={note("item-1", changes)} />);
		expect(document.body.textContent).toContain("moved it to Waiting");
		expect(document.body.textContent).toContain("canceled it · duplicate");
		expect(document.querySelector('[data-bot-card-item="2"]')?.textContent).toContain("#2 Test copy");
		expect(document.querySelector('[data-item-glyph="canceled"]')).toBeNull();
	});
	it.each(["review", "merge"])("recognizes %s in a tool reply without a live item", async stage => {
		await render(
			<BotToolCard
				kind="itemNotes"
				toolName="momo_item"
				args={{ action: "set", item: "3", status: stage }}
				result={{ content: [{ type: "text", text: `Item #3 [${stage}] Check` }] }}
				failed={false}
			/>,
		);
		expect(document.querySelector('[data-bot-card-item="3"] [data-item-glyph="review"]')).not.toBeNull();
	});
	it("expands item mail and automation results and honors hidden kinds", async () => {
		const changes = [1, 2, 3, 4].map(n => `Item #${n} “Docs” [done]: The owner commented: Thanks`).join("\n");
		await render(
			<>
				<BotNote message={note("item-1", changes)} />
				<BotNote message={note("run-1", scheduleResultNote("Daily", "Done\n**Report**"))} />
			</>,
		);
		expect(document.querySelectorAll("[data-bot-card-item]")).toHaveLength(3);
		await click(action("+1 more"));
		expect(document.querySelectorAll("[data-bot-card-item]")).toHaveLength(4);
		expect(document.querySelector("[data-a2ui-surface=runResults]")?.textContent).toBe("Done");
		await click(document.querySelector("[data-bot-run-result] [aria-expanded]"));
		expect(document.querySelector("strong")?.textContent).toBe("Report");
		await act(async () => useHiddenCards.setState({ hidden: ["itemNotes", "runResults"] }));
		expect(document.body.textContent).toBe("");
	});
	it("hides an entire kind and never mounts live actions in stored transcripts", async () => {
		await render(offer);
		await click(document.querySelector("[data-bot-card] button[aria-label]"));
		expect(save).toHaveBeenCalledWith("hiddenChatCards", ["botOffers"]);
		expect(document.querySelector("[data-bot-card]")).toBeNull();
		await render(
			<SessionRuntimeProvider runtime={{ tabId: "history", readOnly: true, command: vi.fn(), stores: new Map() }}>
				{item}
				{request}
				{added}
			</SessionRuntimeProvider>,
		);
		expect(document.querySelector("[data-bot-card]")).toBeNull();
	});
});
