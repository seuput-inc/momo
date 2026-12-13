import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { parseHTML } from "linkedom";
import { act, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { wrapAgentMessage } from "../../../shared/agent-control";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { resetMailOpenForTest } from "../../lib/mail-open";
import { useBotsStore } from "../../stores/bots";
import { setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { BotNote } from "./bots/BotCards";
import { MailNote } from "./CustomMessageCard";
import { MessageBubble } from "./MessageBubble";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;

interface TestElement {
	textContent: string | null;
	getAttribute: (name: string) => string | null;
	click: () => void;
	remove: () => void;
	querySelector: (selector: string) => TestElement | null;
}

const done: AgentMessage = {
	role: "custom",
	customType: "momo.mail",
	content: "<momo-mail …>",
	display: true,
	details: {
		id: "mail-1",
		kind: "done",
		from: "abc",
		fromTitle: "Part A",
		text: "A finished",
		files: ["src/a.ts"],
		checks: [{ command: "bun test", passed: false }],
	},
	timestamp: 1,
};

let container: TestElement;
let root: Root;

async function mount(message: AgentMessage, Card: ComponentType<{ message: AgentMessage }> = MailNote): Promise<void> {
	container = document.createElement("div") as unknown as TestElement;
	document.body.appendChild(container as never);
	root = createRoot(container as unknown as Element);
	await act(async () => {
		root.render(
			<I18nProvider>
				<Card message={message} />
			</I18nProvider>,
		);
	});
}

async function unmount(): Promise<void> {
	await act(async () => root.unmount());
	container.remove();
}

const toggle = () => container.querySelector("button[aria-expanded]");

beforeEach(() => {
	resetMailOpenForTest();
	window.sessionStorage?.clear?.();
});

afterEach(async () => {
	await unmount();
});

const bot = {
	id: "bot-id",
	name: "Bea",
	folder: "/fixture/bea",
	home: null,
	sessions: [],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	staleDays: null,
	lookAround: null,
	tidy: null,
	quiet: [],
	createdAt: "",
};

function openBot(device?: string) {
	const worker = {
		session: "/worker",
		tabId: "abc",
		title: "Part A",
		cwd: "/w",
		state: "working" as const,
		branch: null,
		since: "",
	};
	const local = { ...bot, workers: [{ ...worker, itemNumber: 250 }] };
	const remote = { ...bot, device: "paired", workers: [{ ...worker, itemNumber: 547 }] };
	useBotsStore.setState({ state: { bots: [local, remote], items: [] } });
	useTabsStore.setState({
		tabs: [{ id: "home", cwd: bot.folder, device, status: "ready", kind: "agent", unreadDone: false }],
	});
	setFocusedSessionRuntime("home");
}

describe("worker item in a bot chat", () => {
	afterEach(() => {
		setFocusedSessionRuntime(null);
		useTabsStore.getState().reset();
		useBotsStore.getState().reset();
	});

	it("keeps the saved title alongside the host worker number", async () => {
		openBot();
		await mount(done, BotNote);
		expect(toggle()?.textContent).toContain("#250 Part A");
	});

	it("reads a restored envelope by sender id on the paired host, independently of its title", async () => {
		openBot("paired");
		await mount(
			{
				role: "user",
				content: [
					{ type: "text", text: '<momo-mail from="abc" title="Original" kind="progress">Update</momo-mail>' },
				],
				timestamp: 2,
			},
			MessageBubble,
		);
		expect(toggle()?.textContent).toContain("#547 Original");
	});

	it("resolves wrapped messages by session path and avoids a repeated prefix", async () => {
		openBot();
		await mount(
			{
				role: "user",
				content: [{ type: "text", text: wrapAgentMessage("Update", "#250 Part A", "/worker") }],
				timestamp: 2,
			},
			MessageBubble,
		);
		expect(container.querySelector("[data-mail-item]")?.getAttribute("data-mail-item")).toBe("250");
		expect(toggle()?.textContent).not.toContain("#250 #250");
	});

	it("prefers the saved number after a worker moves to another item", async () => {
		openBot();
		await mount({ ...done, details: { from: "abc", fromTitle: "Part A", itemNumber: 24, text: "Update" } });
		expect(toggle()?.textContent).toContain("#24 Part A");
	});

	it("looks up an archived sender by its exact session key when the worker is no longer listed", async () => {
		openBot();
		const previous = Reflect.get(window, "omp");
		const reads: unknown[] = [];
		Reflect.set(window, "omp", {
			bots: {
				itemsV2: async (device: unknown, request: unknown) => {
					reads.push([device, request]);
					return {
						protocol: 2,
						links: [
							{ session: "old", number: 51, title: "Archived" },
							{ session: "old", number: 50, title: "Older" },
						],
					};
				},
			},
		});
		try {
			await mount({ ...done, details: { from: "old", fromTitle: "Saved", text: "Update" } });
			expect(reads).toEqual([[null, { protocol: 2, action: "itemsLinked", bot: bot.id, sessions: ["old"] }]]);
			expect(toggle()?.textContent).toContain("#51 Saved");
		} finally {
			Reflect.set(window, "omp", previous);
		}
	});

	it("does not assign a number by matching the title of system mail", async () => {
		openBot();
		await mount({ ...done, details: { from: "momo", fromTitle: "Part A", text: "Update" } });
		expect(container.querySelector("[data-mail-item]")).toBeNull();
	});
});

describe("session report disclosure", () => {
	it("opens the body (text, files, checks) on a press and closes it again", async () => {
		await mount(done);
		expect(container.querySelector("[data-agent-mail-body]")).toBeNull();

		await act(async () => toggle()?.click());
		expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
		const body = container.querySelector("[data-agent-mail-body]");
		expect(body?.textContent).toContain("A finished");
		expect(body?.textContent).toContain("src/a.ts");
		expect(body?.textContent).toContain("bun test");
		expect(body?.textContent).toContain("failed");

		await act(async () => toggle()?.click());
		expect(container.querySelector("[data-agent-mail-body]")).toBeNull();
	});

	it("keeps the person's choice when the same report mounts again", async () => {
		await mount(done);
		await act(async () => toggle()?.click());
		await unmount();

		await mount(done);
		expect(toggle()?.getAttribute("aria-expanded")).toBe("true");
		expect(container.querySelector("[data-agent-mail-body]")?.textContent).toContain("A finished");
	});

	it("reopens bot mail with the name on each saved report, not the bot's latest name", async () => {
		const dir = mkdtempSync(join(tmpdir(), "bot-sender-"));
		try {
			const file = join(dir, "synthetic.jsonl");
			const reports = ["Ada", "Bea"].map((name, i) => ({
				...done,
				details: { id: `report-${i}`, kind: "note", from: "tab", fromBot: "bot-id", fromTitle: name, text: name },
			}));
			writeFileSync(file, reports.map(message => JSON.stringify(message)).join("\n"));
			useBotsStore.setState({ state: { bots: [bot], items: [] } });
			const [first, next] = readFileSync(file, "utf8").split("\n");
			await mount(JSON.parse(first), BotNote);
			expect(toggle()?.textContent).toContain("Ada");
			await unmount();
			await mount(JSON.parse(next), BotNote);
			expect(toggle()?.textContent).toContain("Bea");
		} finally {
			useBotsStore.getState().reset();
			rmSync(dir, { recursive: true, force: true });
		}
	});

	it("shows the question preview before opening its body", async () => {
		await mount({ ...done, details: { id: "mail-q", kind: "question", from: "abc", text: "Keep it?" } });
		expect(toggle()?.textContent).toContain("Keep it?");
		expect(container.querySelector("[data-agent-mail-body]")).toBeNull();
		await act(async () => toggle()?.click());
		expect(container.querySelector("[data-agent-mail-body]")?.textContent).toContain("Keep it?");
	});
});
