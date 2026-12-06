import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import { I18nProvider } from "../../lib/i18n";
import { resetMailOpenForTest } from "../../lib/mail-open";
import { useBotsStore } from "../../stores/bots";
import { BotNote } from "./bots/BotCards";
import { MailNote } from "./CustomMessageCard";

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

async function mount(message: AgentMessage, Card = MailNote): Promise<void> {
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
