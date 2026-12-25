import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot } from "../../../shared/bots";
import { createOmpApi } from "../../../shared/omp-api";
import type { SchedulesState } from "../../../shared/schedules";
import { I18nProvider } from "../../lib/i18n";
import { useBotsStore } from "../../stores/bots";
import { useRemoteStore } from "../../stores/remote";
import { useToastStore } from "../../stores/toast";
import { BotSettings } from "./BotSettings";
import { HandToBotDialog } from "./HandToBotDialog";
import { ImportBotDialog } from "./ImportBotDialog";

const PEER = "peer";
const bot = (id: string, device?: string): Bot => ({
	id,
	name: id === "ada" ? "Ada" : "Zed",
	folder: `/bots/${id}`,
	home: `/bots/${id}/home.jsonl`,
	sessions: [],
	reach: [],
	allPaired: false,
	paused: false,
	model: null,
	autoApprove: false,
	staleDays: null,
	createdAt: "2026-12-01T00:00:00.000Z",
	...(device ? { device } : {}),
});
const hostSchedules: SchedulesState = {
	paused: false,
	runs: [],
	nextRuns: {},
	deviceEdits: true,
	schedules: [
		{
			id: "s1",
			name: "Slack",
			prompt: "",
			cwd: "/bots/ada",
			model: null,
			autoApprove: false,
			enabled: true,
			createdAt: "2026-12-01T00:00:00.000Z",
			wakeSession: "/bots/ada/home.jsonl",
			// A schedule this computer edited is still the bot's: it wakes its chat.
			device: "me",
			frequency: { kind: "event", event: { source: "slack", account: "app", from: ["me"] } },
		},
	],
};
let root: Root;
const invoke = vi.fn(async (channel: string, ...args: unknown[]): Promise<unknown> => {
	const [request] = args as [Record<string, unknown> | undefined];
	if (channel === "schedules:command") return args[1] === PEER ? hostSchedules : { ...hostSchedules, schedules: [] };
	if (channel === "remote:accounts") {
		if (request?.channel === "bot-connectors:command")
			return { slack: [{ id: "app", team: "Harbor", socketMode: true }], google: [] };
		return { accounts: [], selected: {} };
	}
	if (channel === "bots:command")
		switch (request?.action) {
			case "importSources":
				return { sources: request.device ? [{ app: "hermes", name: "Otter", folder: "/old/otter" }] : [] };
			case "memoryHistory":
				return { history: [] };
			case "file":
				return { exists: false, content: "", mtimeMs: 0, topics: [], history: [] };
			case "pickPackage":
				return "picked-1";
			default:
				return { bots: [], items: [] };
		}
	return null;
});
const query = (selector: string) => document.body.querySelector(selector);
const buttonOf = (label: string) =>
	[...document.body.querySelectorAll("button")].find(button => (button.textContent ?? "").trim() === label);
const click = async (element: Element | null | undefined) => {
	expect(element).toBeTruthy();
	await act(async () => {
		element?.dispatchEvent(new Event("click", { bubbles: true, cancelable: true }));
	});
};
const show = (node: ReactNode) => act(async () => root.render(<I18nProvider>{node}</I18nProvider>));

beforeEach(() => {
	const { window, document, HTMLElement, Event, Node } = parseHTML("<html><body><div id='app'></div></body></html>");
	for (const [key, value] of Object.entries({
		window,
		document,
		HTMLElement,
		Event,
		Node,
		IS_REACT_ACT_ENVIRONMENT: true,
	}))
		vi.stubGlobal(key, value);
	invoke.mockClear();
	Reflect.set(window, "omp", createOmpApi({ invoke: invoke as never, send: vi.fn(), on: () => () => {} }));
	useBotsStore.setState({ state: { bots: [bot("bo"), bot("ada", PEER)], items: [] } });
	useRemoteStore.setState({
		state: { host: { peers: [] }, hosts: [{ deviceId: PEER, name: "Mini", state: "online" }] } as never,
	});
	root = createRoot(globalThis.document.getElementById("app")!);
});
afterEach(async () => {
	await act(async () => root.unmount());
	useBotsStore.setState({ state: { bots: [], items: [] } });
	useRemoteStore.getState().reset();
	useToastStore.setState({ toasts: [] });
	vi.unstubAllGlobals();
});

it("sets a paired computer's bot like one's own, with that computer's accounts and schedules", async () => {
	await show(<BotSettings bot={bot("ada", PEER)} />);
	expect(query("[data-bot-computer]")?.textContent).toContain("Mini");
	expect(document.body.textContent).toContain("Export");
	const connector = query("[data-bot-connector=slack]");
	expect(connector?.textContent).toContain("Harbor");
	expect(invoke).toHaveBeenCalledWith("remote:accounts", {
		device: PEER,
		channel: "bot-connectors:command",
		args: [{ action: "list" }],
	});
	expect(invoke).not.toHaveBeenCalledWith("bot-connectors:command", expect.anything());
	// Who may reach it is set on its own computer.
	expect(query("[data-bot-skill-projects]")).toBeNull();
});

it("hands a paired computer's session only to a bot of that computer", async () => {
	const onClose = vi.fn();
	await show(<HandToBotDialog device={PEER} onClose={onClose} tabId="/s/work.jsonl" title="Work" />);
	expect(query("[data-hand-to-bot]")?.textContent).toContain("Ada");
	expect(query("[data-hand-to-bot]")?.textContent).not.toContain("Zed");
	await act(async () => {
		query("[data-hand-to-bot]")?.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
	});
	expect(invoke).toHaveBeenCalledWith(
		"bots:command",
		expect.objectContaining({ action: "handTo", id: "ada", session: "/s/work.jsonl" }),
	);
	expect(onClose).toHaveBeenCalled();
});

it("imports a bot file on the computer picked", async () => {
	await show(<ImportBotDialog onClose={vi.fn()} />);
	const select = query("select");
	expect(select?.textContent).toContain("Mini");
	await act(async () => {
		for (const option of select?.querySelectorAll("option") ?? [])
			if (option.getAttribute("value") === PEER) option.setAttribute("selected", "");
			else option.removeAttribute("selected");
		select?.dispatchEvent(new Event("change", { bubbles: true }));
	});
	expect(invoke).toHaveBeenCalledWith("bots:command", { action: "importSources", device: PEER });
	expect(query("[data-bot-import]")?.textContent).toContain("Otter");
	await click(query("[data-bot-import-file] button"));
	expect(invoke).toHaveBeenCalledWith("bots:command", {
		action: "importPackage",
		selectionId: "picked-1",
		device: PEER,
	});
	expect(buttonOf("Create Otter")).toBeDefined();
});
