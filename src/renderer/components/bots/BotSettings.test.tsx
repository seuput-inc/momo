import { parseHTML } from "linkedom";
import { act, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Bot, BotAccess } from "../../../shared/bots";
import { createOmpApi } from "../../../shared/omp-api";
import type { SchedulesState } from "../../../shared/schedules";
import { I18nProvider } from "../../lib/i18n";
import { resetLastReadForTest } from "../../lib/last-read";
import { useBotsStore } from "../../stores/bots";
import { useRemoteStore } from "../../stores/remote";
import { useToastStore } from "../../stores/toast";
import { Automations } from "./BotSections";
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
let hostSchedules: SchedulesState = {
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
const access: BotAccess = {
	undecided: false,
	skillProjects: ["/work/app"],
	hostMcp: ["linear"],
	peers: [{ deviceId: "air", name: "Air", online: true }],
};
let hostAccess: BotAccess | null = access;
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
			case "access":
				if (!hostAccess) throw new Error("Mini cannot access the bots of this computer.");
				return hostAccess;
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
	hostAccess = access;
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

it("keeps a managed bot's real path available on demand and copies it unchanged", async () => {
	const writeText = vi.fn(async (_path: string) => {});
	vi.stubGlobal("navigator", { clipboard: { writeText } });
	const folder = "/fixture/.momo/bots/모모-2";
	await show(<BotSettings bot={{ ...bot("ada", PEER), name: "모모", folder }} />);
	expect(query("[data-bot-computer]")?.textContent).not.toContain("모모-2");
	await click(buttonOf("Copy path"));
	expect(writeText).toHaveBeenCalledExactlyOnceWith(folder);
	await click(query('[data-bot-computer] [aria-expanded="false"]'));
	expect(query("[data-bot-computer]")?.textContent).toContain(folder);
});

it.each(["telegram", "discord"])(
	"offers the %s setup on a paired bot with no token input or public access",
	async service => {
		await show(<BotSettings bot={bot("ada", PEER)} />);
		await click(query("[data-bot-connectors-add]"));
		await click(query(`[data-connector-pick=${service}] button`));
		const form = query(`[data-connector-setup=${service}]`);
		expect(form?.querySelectorAll("input")).toHaveLength(service === "telegram" ? 1 : 2);
		expect(form?.querySelector("[role=switch]")).toBeNull();
		expect(form?.querySelector("button[disabled]")).toBeTruthy();
		expect(form?.textContent).toContain("botToken");
	},
);

it("sets a paired computer's bot like one's own, with that computer's accounts and schedules", async () => {
	await show(<BotSettings bot={bot("ada", PEER)} />);
	expect(query("[data-bot-computer]")?.textContent).toContain("Mini");
	expect(query("[data-bot-computer]")?.textContent).toContain("/bots/ada");
	expect(document.body.textContent).toContain("Export");
	const connector = query("[data-bot-connector=slack]");
	expect(connector?.textContent).toContain("Harbor");
	expect(invoke).toHaveBeenCalledWith("remote:accounts", {
		device: PEER,
		channel: "bot-connectors:command",
		args: [{ action: "list" }],
	});
	expect(invoke).not.toHaveBeenCalledWith("bot-connectors:command", expect.anything());
	// What the row leaves out is read there: the projects whose skills it takes and its MCP servers.
	expect(query("[data-bot-skill-projects]")?.textContent).toContain("app");
	expect(query("[data-bot-host-mcp]")?.textContent).toContain("linear");
});

it("changes a paired computer's file and group permissions without limiting messages", async () => {
	await show(<BotSettings bot={{ ...bot("ada", PEER), reach: ["air"] }} />);
	await click(query("[data-bot-access-open]"));
	expect(invoke).toHaveBeenCalledWith("bots:command", { action: "access", id: "ada", device: PEER });
	const page = query("[data-bot-access]");
	expect(page?.textContent).toContain("Devices paired with Mini");
	expect(page?.textContent).toContain("All paired computers can message Ada.");
	expect(page?.textContent).toContain("read files");
	expect(page?.textContent).toContain("invite Ada to groups");
	expect(page?.querySelector("[data-bot-access-summary]")?.textContent).toContain("Air");
	expect(page?.querySelector("input")?.hasAttribute("disabled")).toBe(false);
	await click(buttonOf("Deselect all devices"));
	expect(invoke).toHaveBeenCalledWith("bots:command", { action: "update", id: "ada", device: PEER, reach: [] });
});

it("reserves the first file and group grants for the bot's own computer", async () => {
	hostAccess = { ...access, undecided: true };
	await show(<BotSettings bot={{ ...bot("ada", PEER), allPaired: undefined }} />);
	await click(query("[data-bot-access-open]"));
	expect(query("[data-bot-access]")?.textContent).toContain("All paired computers can message Ada.");
	expect(query("[data-bot-access]")?.textContent).toContain("in Momo on Mini first");
	expect(query("[data-bot-access] input")?.hasAttribute("disabled")).toBe(true);
});

it("can keep the first set of extra permissions empty on the owning computer", async () => {
	await show(<BotSettings bot={{ ...bot("ada"), allPaired: undefined }} />);
	await click(query("[data-bot-access-open]"));
	await click(buttonOf("Save with no devices"));
	expect(invoke).toHaveBeenCalledWith("bots:command", { action: "update", id: "ada", device: null, reach: [] });
});

it("reads legacy requests on the paired web without asking to enable messages or changing grants", async () => {
	const web = await import("../../web/runtime");
	const runtime = vi.spyOn(web, "webRuntime");
	vi.mocked(web.webRuntime, { partial: true }).mockReturnValue({ onConnectionState: () => () => {} });
	try {
		useRemoteStore.setState({ state: { host: { peers: access.peers }, hosts: [] } as never });
		await show(<BotSettings bot={{ ...bot("ada"), allPaired: undefined, legacyPeerRequest: "Notebook" }} />);
		await click(query("[data-bot-access-open]"));
		expect(query("[data-bot-access]")?.textContent).toContain("All paired computers can message Ada.");
		expect(query("[data-bot-access] input")?.hasAttribute("disabled")).toBe(true);
		expect(document.body.textContent).not.toContain("Notebook");
		expect(invoke).not.toHaveBeenCalledWith("bots:command", expect.objectContaining({ action: "update" }));
	} finally {
		runtime.mockRestore();
	}
});

it("says so when a paired computer's Momo cannot tell a bot's access", async () => {
	hostAccess = null;
	resetLastReadForTest();
	await show(<BotSettings bot={bot("ada", PEER)} />);
	expect(query("[data-bot-access-unread]")?.textContent).toContain("Mini");
	expect(query("[data-bot-host-mcp]")).toBeNull();

	// It reads again once that computer comes back.
	hostAccess = access;
	const link = (state: string) =>
		act(async () =>
			useRemoteStore.setState({
				state: { host: { peers: [] }, hosts: [{ deviceId: PEER, name: "Mini", state }] } as never,
			}),
		);
	await link("offline");
	expect(query("[data-bot-access-unread]")).toBeTruthy();
	await link("online");
	expect(query("[data-bot-access-unread]")).toBeNull();
	expect(query("[data-bot-host-mcp]")).toBeTruthy();
});

it("chooses a credential file here for a paired computer's bot", async () => {
	vi.stubGlobal("navigator", { userAgent: "", platform: "MacIntel" });
	await show(<BotSettings bot={bot("ada", PEER)} />);
	await click(query("[data-bot-connectors-add]"));
	await click(query("[data-connector-pick=linear] button"));
	await click(buttonOf("Choose credential file…"));
	expect(invoke).toHaveBeenCalledWith("bot-connectors:command", { action: "importLinear" }, PEER);
	expect(useToastStore.getState().toasts).toEqual([]);
});

it("turns a template routine of a paired computer's bot on, and runs it only then", async () => {
	const kept = hostSchedules;
	const row = kept.schedules[0]!;
	hostSchedules = {
		...kept,
		schedules: [
			{
				...row,
				enabled: false,
				needsHostActivation: true,
				frequency: { kind: "interval", minutes: 60 },
				device: undefined,
			},
		],
	};
	try {
		await show(<Automations bot={bot("ada", PEER)} />);
		const shown = query("[data-bot-automation]");
		expect(shown).toBeTruthy();
		expect(query("[aria-label='Run now']")).toBeNull();
		await click(shown?.querySelector("button") ?? shown);
		expect(invoke).toHaveBeenCalledWith("schedules:command", { action: "setEnabled", id: "s1", enabled: true }, PEER);
	} finally {
		hostSchedules = kept;
	}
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
