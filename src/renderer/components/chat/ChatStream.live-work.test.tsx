/**
 * The running turn's work card (the owner's report, 4 Dec 2026: "채팅에 작업중일때 뭘 하는지 보여주는 작업박스가
 * 없어짐"). While a turn works, the transcript shows one live card under the prompt: what the agent thinks, the call it
 * streams or runs, the calls it finished; the reply streams below it, and the card settles into the turn's summary.
 *
 * Frames go through `useRpcEvents` as main delivers them. The Provider CLI turns are the frames the core's transcript
 * bridge sends (`agent-live-work*.json`, pinned by the Rust tests in `agent_live_work.rs`); the omp turn is stock's
 * shape. A bridge that kept one assistant message open for the whole turn lost the card between calls.
 */
import { readFileSync } from "node:fs";
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { A2UI_CATALOG_ID } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import type { AgentMessage, AgentSessionEvent } from "../../../shared/rpc-types";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { useBotsStore } from "../../stores/bots";
import { awaitedInput, useExtensionUiStore } from "../../stores/extension-ui";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import { SessionRuntimeProvider, setFocusedSessionRuntime } from "../../stores/session-runtime-context";
import { accountHandoffRows, ensureTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { selectToolEntry, useToolsStore } from "../../stores/tools";
import { useUiStore } from "../../stores/ui";
import { advance, useTimeoutClock } from "../../test-support/clock";
import { preloadFileChangeRenderers } from "../tools";
import {
	deliver,
	host,
	hydrateSession,
	installOmp,
	mount,
	play,
	resetStream,
	StreamWindow,
	stream,
	unmount,
} from "./ChatStream.stream-fixture";
import { selectLiveStep } from "./work/live-step";

/** The frames of a bridge fixture `agent-live-work*.json`. */
function fixture(name: string): AgentSessionEvent[] {
	return JSON.parse(
		readFileSync(
			new URL(`../../../../native/momo/crates/agentctl/src/sidecar/tests/${name}`, import.meta.url),
			"utf8",
		),
	);
}

const PROVIDER_CLI_TURN = fixture("agent-live-work.json");

function checkTab(tabId: string): void {
	expect(tabId).toBe(useTabsStore.getState().activeTabId);
}

async function open(tabId?: string): Promise<void> {
	installOmp("/repo", checkTab);
	if (!tabId) return mount();
	const runtime = ensureTabRuntime(tabId);
	setFocusedSessionRuntime(tabId);
	await mount(
		<SessionRuntimeProvider runtime={runtime}>
			<StreamWindow />
		</SessionRuntimeProvider>,
	);
}

/** The frames up to and including the `count`th one `match` picks. */
function upTo(frames: AgentSessionEvent[], match: (event: AgentSessionEvent) => boolean, count = 1): number {
	let seen = 0;
	const at = frames.findIndex(event => match(event) && ++seen === count);
	expect(at).toBeGreaterThanOrEqual(0);
	return at + 1;
}

const isType = (type: string) => (event: AgentSessionEvent) => event.type === type;
const isUpdate = (kind: string) => (event: AgentSessionEvent) =>
	event.type === "message_update" && event.assistantMessageEvent.type === kind;

/** The one work card the running turn shows, and where things are in the transcript's text. */
function transcript() {
	const cards = [...host.querySelectorAll("section.omp-execution-group")];
	const text = host.textContent ?? "";
	return {
		cards: cards.length,
		running: cards[0]?.getAttribute("data-state") === "running",
		cardText: cards[0]?.textContent ?? "",
		/** Where `needle` is: in the card (`card`), else its offset in the transcript text. */
		at: (needle: string) => text.indexOf(needle),
		cardAt: () => (cards[0] ? text.indexOf(cards[0].textContent ?? "\u0000") : -1),
	};
}

afterEach(async () => {
	await unmount();
	resetStream();
	useUiStore.getState().setTranscriptDetail("compact");
	useExtensionUiStore.getState().clearAll();
	useBotsStore.getState().reset();
});

it("keeps reasoning, a command, a skill, MCP and a replacement in one expandable timeline", async () => {
	const steps = [
		["bash", { command: "ls" }],
		["read", { path: "skill://tdd/SKILL.md" }],
		["mcp__github_get_issue", { number: 921 }],
		["edit_file", { Path: "/repo/MEMORY.md", Target: "old line", Replacement: "new line" }],
	] as const;
	stream.served = [
		{ role: "user", content: "Update notes", timestamp: 1 },
		...steps.flatMap(([name, args], index): AgentMessage[] => [
			{
				role: "assistant",
				content: [
					...(index ? [] : [{ type: "thinking" as const, thinking: "Look at the notes." }]),
					{ type: "toolCall", id: name, name, arguments: args },
				],
				stopReason: "toolUse",
				timestamp: 2 + index * 2,
				usage: { input: 100, output: 10, cacheRead: 50, cacheWrite: 5, cost: index ? { total: 0.04 } : undefined },
			},
			{
				role: "toolResult",
				toolName: name,
				toolCallId: name,
				content: "",
				timestamp: 3 + index * 2,
				isError: false,
			},
		]),
		{
			role: "assistant",
			content: [{ type: "text", text: "Updated." }],
			stopReason: "stop",
			timestamp: 11,
			usage: { output: 200, cost: { total: 2 } },
		},
	];
	await preloadFileChangeRenderers();
	await open();
	await act(async () => hydrateSession());
	expect(transcript().cards).toBe(1);
	const card = host.querySelector("section.omp-execution-group");
	expect(card?.hasAttribute("data-card")).toBe(false);
	expect(card?.querySelector(".omp-work-usage")?.textContent).toBe("660 tokens · ~$0.12");
	const header = card?.querySelector<HTMLButtonElement>(".omp-execution-group-header");
	const counts = [...(header?.querySelectorAll(".omp-summary-part") ?? [])];
	expect(counts.map(part => part.querySelector(".sr-only")?.textContent)).toEqual(["1 thought", "4 tools", "1 skill"]);
	expect(counts.map(part => part.querySelector("[data-count]")?.getAttribute("data-count"))).toEqual(["1", "4", "1"]);
	expect(header?.querySelectorAll(".omp-summary-part [aria-hidden] > svg")).toHaveLength(3);
	expect(header?.getAttribute("aria-label")).toMatch(/^.*1 thought · 4 tools · 1 skill · /);
	expect(header?.getAttribute("aria-expanded")).toBe("false");
	expect(card?.querySelector(".omp-live-step[data-compact]")).not.toBeNull();
	expect(card?.querySelector(".omp-process-group, .omp-tool-header")).toBeNull();
	await act(async () => header?.click());
	expect(header?.getAttribute("aria-expanded")).toBe("true");
	expect(card?.querySelector(".omp-process-group[data-preview]")).toBeNull();
	expect(card?.querySelector(".omp-live-step[data-compact]")).toBeNull();
	expect(card?.querySelector('[data-work-finding="skills"]')).toBeNull();
	const body = card?.querySelector(".omp-execution-group-body");
	expect(body?.querySelectorAll(".omp-tool-header")).toHaveLength(4);
	const edit = body?.querySelector<HTMLButtonElement>("[data-tool-call-id='edit_file'] .omp-tool-header");
	await act(async () => edit?.click());
	const change = card?.querySelector(".omp-tool-edit");
	expect(change?.textContent).not.toMatch(/Target|Replacement|no output|Result/);
	expect(change?.querySelector("[data-path-text]")?.getAttribute("title")).toBe("/repo/MEMORY.md");
	expect(change?.querySelector(".omp-tool-diff-well")?.textContent).toContain("new line");
	const toggle = change?.querySelector<HTMLButtonElement>(".omp-tool-field");
	await act(async () => toggle?.click());
	expect(toggle?.getAttribute("aria-expanded")).toBe("false");
	await act(async () => edit?.click());
	const command = body?.querySelector("[data-tool-call-id=bash] .omp-tool-header");
	expect(command?.querySelector('.omp-tool-status-icon[data-step-state="done"]')).not.toBeNull();
	const action = command?.querySelector(".omp-tool-action");
	expect(action?.querySelector("svg[aria-hidden]")).not.toBeNull();
	expect(action?.querySelector(".omp-tool-name")?.textContent).toBe("Run command");
	expect(action?.querySelector(".omp-tool-summary")?.textContent).toBe("ls");
	expect(command?.querySelector(".omp-tool-action + .omp-tool-meta")).not.toBeNull();
	expect(body?.querySelector("[data-tool-call-id=read] .omp-tool-action .omp-tool-summary")?.textContent).toBe("tdd");
	expect(body?.textContent).toContain("MCP");
	const thought = body?.querySelector<HTMLButtonElement>(".omp-thinking-header");
	expect(thought?.closest(".omp-tool-body")).toBeNull();
	await act(async () => thought?.click());
	expect(thought?.getAttribute("aria-expanded")).toBe("true");
	await act(async () => header?.click());
	expect(header?.getAttribute("aria-expanded")).toBe("false");
	expect(card?.querySelector(".omp-process-group, .omp-tool-header")).toBeNull();
	expect(card?.querySelector(".omp-thinking-header")).toBeNull();
});

it.each(["generate_image", "momo_generate_image"])(
	"keeps the %s result beside a reply linking the image",
	async name => {
		const image = { type: "image" as const, data: "iVBORw0KGgo=", mimeType: "image/png" };
		stream.served = [
			{ role: "user", content: "Draw a cat.", timestamp: 1 },
			{
				role: "assistant",
				content: [{ type: "toolCall", id: "draw", name, arguments: { prompt: "cat" } }],
				timestamp: 2,
			},
			{
				role: "toolResult",
				toolCallId: "draw",
				toolName: name,
				content: [image],
				details: { imagePaths: ["/repo/cat.png"] },
				timestamp: 3,
			},
			{ role: "assistant", content: "[cat.png](file:///repo/cat.png)", timestamp: 4 },
		];
		await preloadMarkdownPipeline();
		await open();
		await act(async () => hydrateSession());
		expect(host.querySelector(".omp-work-images img")?.getAttribute("src")).toBe(
			"data:image/png;base64,iVBORw0KGgo=",
		);
		expect(host.querySelector('a[href="file:///repo/cat.png"]')?.textContent).toBe("cat.png");
		expect(host.querySelector("[data-reply-files], [data-file-card]")).toBeNull();
	},
);

describe("a completed A2UI call in the compact transcript", () => {
	const payload = {
		messages: [
			{ version: "1.0", createSurface: { surfaceId: "report", catalogId: A2UI_CATALOG_ID } },
			{
				version: "1.0",
				updateComponents: {
					surfaceId: "report",
					components: [{ id: "root", component: "Text", text: "Weekly totals" }],
				},
			},
		],
	};
	it.each([
		["literal", "/repo/shots/face.jpg?v=1#crop", "./shots/face.jpg"],
		["Windows", "C:\\shots\\한 face.jpg", "file://localhost/c:/shots/%ED%95%9C%20face.jpg?v=2#preview"],
		["drive", "file:///C:/shots/face.jpg", "c:\\shots\\face.jpg"],
		["bound", { "@path": "/shot/url" }, "file:///repo/shots/%ED%95%9C%20face.jpg"],
	] as const)("keeps %s links inline with and without an A2UI image", async (id, url, href) => {
		const surfaceId = "preview";
		const name = "momo_ui";
		const messages = [
			{ version: "1.0", createSurface: { surfaceId } },
			{
				version: "1.0",
				updateComponents: {
					surfaceId,
					components: [
						{ id: "root", component: "Column", children: ["photo"] },
						{ id: "photo", component: "Image", url, description: "Portrait" },
						{ id: "unused", component: "Image", url: "else/face.jpg" },
					],
				},
			},
			{ version: "1.0", updateDataModel: { surfaceId, value: { shot: { url: "shots/한 face.jpg" } } } },
		];
		stream.served = [
			{ role: "user", content: "Show the portrait.", timestamp: 1 },
			{ role: "assistant", content: [{ type: "toolCall", id, name, arguments: { messages } }], timestamp: 2 },
			{
				role: "toolResult",
				toolCallId: id,
				toolName: name,
				details: { shown: [surfaceId] },
				content: "Shown to the person: preview.",
				timestamp: 3,
			},
			{ role: "assistant", content: [{ type: "text", text: "![Inline](./shots/inline.png)" }], timestamp: 4 },
			{
				role: "assistant",
				content: [
					{
						type: "text",
						text: `[Portrait file](${href}) [Inline file](/repo/shots/inline.png) [Other](file:///repo/else/face.jpg) [Bundle](file:///repo/out.zip)`,
					},
				],
				timestamp: 5,
			},
			{ role: "user", content: "Link again.", timestamp: 6 },
			{
				role: "assistant",
				content: [{ type: "text", text: `[Portrait again](${href}) [Document](file:///repo/report.pdf)` }],
				timestamp: 7,
			},
		];
		await Promise.all([import("../tools/renderers/A2uiRenderer"), preloadMarkdownPipeline()]);
		await open();
		Object.assign(window.omp, {
			fs: {
				stat: async () => ({ ok: true, size: 8, mtimeMs: 1 }),
				readImage: async () => ({ ok: true, dataUrl: "data:image/jpeg;base64,AAAA", size: 8, mime: "image/jpeg" }),
			},
		});
		await act(async () => hydrateSession());
		const links = [...host.querySelectorAll("a[href]")];
		const hrefFor = (name: string) => links.find(a => a.textContent === name)?.getAttribute("href");
		expect(hrefFor("Portrait file")).toBe(id === "drive" ? "file:///c:/shots/face.jpg" : href);
		expect(hrefFor("Portrait again")).toBe(hrefFor("Portrait file"));
		expect(hrefFor("Other")).toBe("file:///repo/else/face.jpg");
		expect(hrefFor("Bundle")).toBe("file:///repo/out.zip");
		expect(hrefFor("Document")).toBe("file:///repo/report.pdf");
		expect(host.querySelectorAll("[data-a2ui-surface] img")).toHaveLength(1);
		expect(host.querySelectorAll('img[alt="Inline"]')).toHaveLength(1);
		expect(host.querySelector("[data-reply-files], [data-file-card]")).toBeNull();
	});
	const wrapped = { ServerName: "momo", ToolName: "momo_ui", Arguments: payload };
	it.each([
		["a2ui", payload],
		["momo_ui", payload],
		["mcp__momo__momo_ui", payload],
		["momo:momo_ui", payload],
		["momo/momo_ui", payload],
		["MCP Tool momo_ui", payload],
		["MCP Tool momo_ui", wrapped],
		["momo_a2ui", payload],
		["mcp__momo__momo_a2ui", payload],
		["momo:momo_a2ui", payload],
		["momo/momo_a2ui", payload],
		["MCP Tool momo_a2ui", payload],
		["MCP Tool momo_a2ui", { ...wrapped, ToolName: "momo_a2ui" }],
		["call_mcp_tool", wrapped],
		["default_api:call_mcp_tool", wrapped],
		["MCP Tool", { ...wrapped, Arguments: JSON.stringify(payload) }],
	] as const)("draws %s once beside the folded work card", async (name, args) => {
		const read = { type: "toolCall" as const, name: "read", id: "read", arguments: { path: "report.json" } };
		const view = { type: "toolCall" as const, name, id: "view", arguments: args };
		stream.served = [
			{ role: "user", content: "Show the report.", timestamp: 1 },
			{ role: "assistant", content: [read, view], timestamp: 2 },
			{
				role: "toolResult",
				toolCallId: "read",
				toolName: "read",
				content: [{ type: "text", text: "{}" }],
				timestamp: 3,
			},
			{
				role: "toolResult",
				toolCallId: "view",
				toolName: name,
				content: [{ type: "text", text: "Shown to the person: report. It needs no answer." }],
				timestamp: 4,
			},
			{ role: "assistant", content: [{ type: "text", text: "Done." }], timestamp: 5 },
		];
		await import("../tools/renderers/A2uiRenderer");
		await open();
		await act(async () => hydrateSession());
		const card = host.querySelector(".omp-execution-group");
		const toggle = card?.querySelector<HTMLButtonElement>(".omp-execution-group-header");
		if (!card || !toggle) throw new Error("missing work card");
		expect(toggle.getAttribute("aria-expanded")).toBe("false");
		const surfaces = host.querySelectorAll('[data-a2ui-surface="report"]');
		expect(surfaces).toHaveLength(1);
		expect(surfaces[0]?.textContent).toBe("Weekly totals");
		expect(card.contains(surfaces[0] ?? null)).toBe(false);
		expect(host.textContent).not.toMatch(/a2ui/i);
		await act(async () => toggle.click());
		expect(
			[...card.querySelectorAll("[data-tool-call-id]")].map(step => step.getAttribute("data-tool-call-id")),
		).toEqual(["read"]);
	});
});

describe("a bot chat on this computer or a paired host", () => {
	function botTab(device?: string) {
		const tabId = device ? "view-tab" : "host-tab";
		const home = "momo-journal:ag-1";
		const bot = {
			id: "status",
			name: "Status",
			folder: "/repo",
			home,
			sessions: [home],
			device,
			paused: false,
			model: null,
			autoApprove: false,
			reach: [],
			staleDays: null,
			quiet: [],
			createdAt: "2026-12-01T00:00:00Z",
		};
		useBotsStore.setState({ state: { bots: [bot], items: [] } });
		useTabsStore.setState({
			activeTabId: tabId,
			tabs: [
				{
					id: tabId,
					status: "ready",
					kind: "agent",
					cwd: bot.folder,
					device,
					sessionPath: home,
					botChatId: bot.id,
					unreadDone: false,
				},
			],
		});
		return tabId;
	}

	it.each(["local", "paired-host", "reconnect", "restore"])("reconciles missed waits and prompts (%s)", async view => {
		vi.useFakeTimers();
		try {
			const tab = botTab(view === "local" ? undefined : "paired-host");
			const now = 1_800_000_000_000;
			const rows: AgentMessage[] = [];
			const frames: AgentSessionEvent[] = [];
			const send = (message: AgentMessage, lost = false) => {
				rows.push(message);
				if (!lost || view === "local") frames.push({ type: "message_end", message });
			};
			const wait = "mcp__momo__momo_session_result";
			for (const [index, seconds] of [1300, 1094, 647, 369, 30].entries()) {
				const timestamp = now - seconds * 1000;
				const missed = index > 0 && index < 4;
				send({ role: "user", content: `Check ${index}`, timestamp, entryId: `prompt-${index}` }, index === 2);
				const names =
					index === 1
						? [wait, wait, wait]
						: index === 2
							? [wait, wait]
							: [index === 3 ? "mcp__momo__momo_skill" : wait];
				const calls = names.map((name, n) => ({
					type: "toolCall" as const,
					name,
					id: `call-${index}-${n}`,
					arguments: {},
				}));
				send({
					role: "assistant",
					entryId: `step-${index}`,
					timestamp: timestamp + 1,
					stopReason: "toolUse",
					content: calls,
				});
				for (const { name, id } of calls)
					frames.push({ type: "tool_execution_start", toolCallId: id, toolName: name, args: {} });
				if (index === 4) break;
				for (const { name, id } of calls)
					send(
						{
							role: "toolResult",
							toolCallId: id,
							toolName: name,
							entryId: `result-${id}`,
							timestamp: timestamp + 5000,
							content: "Done",
						},
						missed,
					);
				send({
					role: "assistant",
					entryId: `answer-${index}`,
					timestamp: timestamp + 6000,
					content: `Checked ${index}`,
					stopReason: "stop",
				});
			}
			await open(tab);
			await act(async () => hydrateSession());
			stream.streaming = true;
			stream.runningIds = ["call-4-0"];
			stream.served = rows;
			if (view !== "restore") {
				await play([{ type: "agent_start" }]);
				for (const event of frames) {
					if (event.type === "message_end") vi.setSystemTime(Number(event.message.timestamp));
					await play([event]);
				}
			}
			vi.setSystemTime(now - 15_000);
			if (view === "restore" || view === "reconnect") await act(async () => hydrateSession());
			await advance(15_300);
			expect([...useToolsStore.getState().finishedTools.values()].map(entry => entry.status)).toEqual(
				Array(7).fill("done"),
			);
			expect(host.querySelectorAll('section.omp-execution-group[data-state="running"]')).toHaveLength(1);
			expect([...useToolsStore.getState().liveTools.keys()]).toEqual(["call-4-0"]);
			expect(host.textContent?.match(/Check 2/g)).toHaveLength(1);
			const { messages, liveMessages } = useMessagesStore.getState();
			expect([...messages, ...liveMessages].map(row => row.entryId)).toEqual(rows.map(row => row.entryId));
		} finally {
			vi.useRealTimers();
		}
	});

	it.each(["ordinary", "local", "paired-host"])(
		"folds item activity once in call order, live and restored (%s)",
		async view => {
			await open(view === "ordinary" ? undefined : botTab(view === "local" ? undefined : view));
			const name = "momo_item";
			const actions = [...Array<string>(9).fill("set"), "add", "comment", "done"];
			const calls = actions.map((action, i) => ({
				type: "toolCall" as const,
				id: `change-${i}`,
				name,
				arguments: { action, item: String(i + 1), text: "Review comment" },
			}));
			const user: AgentMessage = { role: "user", content: "Update the board", timestamp: 1 };
			const call: AgentMessage = { role: "assistant", content: calls, stopReason: "toolUse", timestamp: 2 };
			const results = calls.map(
				({ id }, i): AgentMessage => ({
					role: "toolResult",
					toolName: name,
					toolCallId: id,
					timestamp: 3 + i,
					isError: false,
					content: [{ type: "text", text: `Item #${i + 1} [planned] Task ${i + 1}` }],
				}),
			);
			const reply: AgentMessage = {
				role: "assistant",
				content: "Board updated.",
				timestamp: 20,
				stopReason: "stop",
			};
			stream.served = [user, call, ...results, reply];
			await play([
				{ type: "agent_start" },
				{ type: "turn_start" },
				{ type: "message_end", message: user },
				{ type: "message_end", message: call },
				...calls.flatMap(({ id, arguments: args }, i): AgentSessionEvent[] => [
					{ type: "tool_execution_start", toolCallId: id, toolName: name, args },
					{ type: "tool_execution_end", toolCallId: id, toolName: name, result: results[i], isError: false },
					{ type: "message_end", message: results[i]! },
				]),
			]);
			expect(host.querySelector("[data-run-bot-cards]")).toBeNull();
			await play([
				{ type: "message_end", message: reply },
				{ type: "agent_end", messages: stream.served },
			]);
			const check = async () => {
				const header = host.querySelector<HTMLButtonElement>(".omp-execution-group-header");
				if (!header) throw new Error("missing work card");
				expect(host.querySelector("[data-bot-card-item]")).toBeNull();
				expect(host.textContent).toContain("Board updated.");
				await act(async () => header.click());
				await act(async () => vi.dynamicImportSettled());
				const items = [...host.querySelectorAll("[data-bot-card-item]")];
				expect(items.map(item => item.closest("[data-tool-call-id]")?.getAttribute("data-tool-call-id"))).toEqual(
					calls.map(call => call.id),
				);
				expect(items.every(item => !!item.querySelector("button") === (view !== "ordinary"))).toBe(true);
				expect(host.textContent?.match(/Review comment/g)).toHaveLength(1);
				const toggle = host.querySelector<HTMLButtonElement>("[data-tool-call-id=change-0] .omp-tool-header");
				await act(async () => toggle?.click());
				expect(toggle?.getAttribute("aria-expanded")).toBe("true");
				await act(async () => toggle?.click());
				await act(async () => header.click());
				expect(host.querySelector("[data-bot-card-item]")).toBeNull();
			};
			await check();
			await act(async () => {
				useMessagesStore.getState().reset();
				useToolsStore.getState().reset();
			});
			await act(async () => hydrateSession());
			await check();
		},
	);

	it.each([undefined, "paired-host"])(
		"drops a stale model wait when the home turn settles (device %s)",
		async device => {
			await open(botTab(device));
			await play([
				{ type: "agent_start" },
				{ type: "message_end", message: { role: "user", content: "Check release", timestamp: 1 } },
			]);
			await act(async () => useSessionStore.setState({ status: "ready", awaitingModelSince: Date.now() }));
			const pending = () => host.querySelector("[data-awaiting-card]");
			expect(pending()).not.toBeNull();
			// The host's summary can arrive before the last streaming event.
			await act(async () =>
				useTabsStore.setState(({ tabs }) => ({ tabs: tabs.map(tab => ({ ...tab, settling: true as const })) })),
			);
			expect(useSessionStore.getState().isStreaming).toBe(true);
			expect(pending()).toBeNull();
			expect(host.textContent).toContain("Check release");
		},
	);

	it.each([undefined, "paired-host"])("previews a reply image on its own tab (device %s)", async device => {
		const tabId = botTab(device);
		const panel = useUiStore.getState();
		stream.served = [
			{ role: "user", content: "Show the result.", timestamp: 1 },
			{ role: "assistant", content: "[Result](file:///repo/result.png)", timestamp: 2 },
		];
		await preloadMarkdownPipeline();
		await open(tabId);
		const readImage = vi.fn(async () => ({
			ok: true,
			dataUrl: "data:image/png;base64,AAAA",
			size: 4,
			mime: "image/png",
		}));
		Object.assign(window.omp, { fs: { read: async () => ({ ok: true }), readImage } });
		await act(async () => hydrateSession());
		await act(async () => host.querySelector<HTMLAnchorElement>('a[href="file:///repo/result.png"]')?.click());
		const dialog = document.querySelector('[role="dialog"]');
		expect(dialog?.getAttribute("aria-label")).toBe("result.png");
		await act(async () => vi.dynamicImportSettled());
		expect(dialog?.querySelector("img")?.getAttribute("alt")).toBe("result.png");
		expect(readImage).toHaveBeenCalledWith("/repo/result.png", tabId, true);
		expect(!!dialog?.querySelector('[aria-label="Open in default app"]')).toBe(!device);
		expect(useUiStore.getState()).toMatchObject({
			panelVisible: panel.panelVisible,
			filePreviewPath: panel.filePreviewPath,
		});
	});

	it.each([undefined, "paired-host"])(
		"keeps the route and skill call together live and on reload (device %s)",
		async device => {
			await open(botTab(device));
			const name = "MCP Tool momo_skill";
			const args = { action: "patch", name: "release-check" };
			const user: AgentMessage = { role: "user", content: "Check release", timestamp: 1, entryId: "u" };
			const route: AgentMessage = {
				role: "custom",
				customType: "momo-routed-skills",
				display: false,
				content: "",
				details: { names: ["release-check"] },
				timestamp: 1,
				entryId: "r",
			};
			const call: AgentMessage = {
				role: "assistant",
				content: [{ type: "toolCall", id: "patch", name, arguments: args }],
				stopReason: "toolUse",
				timestamp: 2,
				entryId: "c",
			};
			const result: AgentMessage = {
				role: "toolResult",
				toolName: name,
				toolCallId: "patch",
				content: "ok",
				timestamp: 3,
				isError: false,
				entryId: "t",
			};
			await play([
				{ type: "agent_start" },
				{ type: "turn_start" },
				{ type: "message_end", message: user },
				{ type: "message_end", message: route },
				{ type: "message_end", message: call },
				{ type: "tool_execution_start", toolCallId: "patch", toolName: name, args },
			]);
			const check = async () => {
				const header = host.querySelector<HTMLButtonElement>(".omp-execution-group-header");
				expect(header?.getAttribute("aria-label")).toContain("1 tool · 1 skill");
				if (header?.getAttribute("aria-expanded") === "false") await act(async () => header.click());
				expect(transcript().cards).toBe(1);
				expect(transcript().cardText).toContain("Skill applied automatically release-check");
				expect(transcript().cardText).toContain("Patch skill");
				expect(transcript().cardText).not.toContain("MCP Tool");
			};
			expect(host.querySelector(".omp-execution-group-header")).toBeNull();
			expect(host.querySelector('[data-tool-call-id="patch"] [data-step-state="running"]')).not.toBeNull();
			expect(transcript().cardText).toContain("Patch skill");
			stream.served = [
				user,
				route,
				call,
				result,
				{ role: "assistant", content: "Done", stopReason: "stop", timestamp: 4, entryId: "a" },
			];
			await play([
				{ type: "tool_execution_end", toolCallId: "patch", toolName: name, result, isError: false },
				{ type: "message_end", message: result },
				{ type: "agent_end", messages: stream.served },
			]);
			await check();
			await act(async () => {
				useMessagesStore.getState().reset();
				useToolsStore.getState().reset();
			});
			await act(async () => hydrateSession());
			await check();
		},
	);

	it.each([undefined, "paired-host"])(
		"keeps a handed-off comparison separate from a new call with the same ids (device %s)",
		async device => {
			const tabId = botTab(device);
			await import("../tools/renderers/A2uiRenderer");
			await open(tabId);
			const readImage = vi.fn(async () => ({
				ok: true,
				dataUrl: "data:image/png;base64,AAAA",
				size: 4,
				mime: "image/png",
			}));
			Object.assign(window.omp, { fs: { readImage } });
			const name = "momo_ui";
			const view = (component: Record<string, unknown>, timestamp: number): AgentMessage => {
				const createSurface = { surfaceId: "report", components: [{ id: "root", ...component }] };
				const messages = [{ version: "1.0", createSurface }];
				return {
					role: "assistant",
					timestamp,
					content: [{ type: "toolCall", id: "view", name, arguments: { messages } }],
				};
			};
			const pictures = ["a", "b"].map(hex => `momo-image:${hex.repeat(64)}`);
			const handoff: AgentMessage[] = [
				{ role: "user", content: "Compare", timestamp: 1 },
				view({ component: "ImageCompare", before: "old.png", after: "new.png" }, 2),
				{
					role: "toolResult",
					toolCallId: "view",
					toolName: name,
					timestamp: 3,
					content: "Shown to the person.",
					details: {
						shown: ["report"],
						imageSnapshots: {
							"/0/createSurface/components/0/before": pictures[0],
							"/0/createSurface/components/0/after": pictures[1],
						},
					},
				},
				{ role: "assistant", content: "See above.", timestamp: 4 },
			];
			await act(async () => useMessagesStore.setState({ handoff }));
			const comparison = () => host.querySelectorAll("[data-a2ui-compare-stage] [role=slider]");
			expect(comparison()).toHaveLength(1);
			expect(readImage.mock.calls).toEqual(pictures.map(path => [path, tabId, true]));
			const previous = accountHandoffRows(handoff, [
				{ role: "user", content: "Another", timestamp: 5 },
				view({ component: "Text", text: "Second report" }, 6),
			]);
			await act(async () => useMessagesStore.setState({ handoff: previous }));
			stream.served = [
				{ role: "user", content: "Next", timestamp: 7 },
				view({ component: "Text", text: "Current report" }, 8),
			];
			await act(async () => hydrateSession());
			expect(comparison()).toHaveLength(1);
			expect(host.textContent?.match(/Second report/g)).toHaveLength(1);
			expect(host.textContent?.match(/Current report/g)).toHaveLength(1);
			expect(host.querySelectorAll("[data-a2ui-live]")).toHaveLength(0);
		},
	);

	it.each([undefined, "paired-host"])("shows one status board live and on reload (device %s)", async device => {
		const tabId = botTab(device);
		const name = "MCP Tool momo_ui";
		const id = "acp-1";
		const args = {
			messages: [
				{
					version: "1.0",
					createSurface: {
						surfaceId: "v0142_status_board",
						components: [{ id: "root", component: "Text", text: "Build green" }],
					},
				},
			],
		};
		const user: AgentMessage = { role: "user", content: "Status?", timestamp: 1 };
		const call: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", name, id, arguments: args }],
			stopReason: "toolUse",
			timestamp: 2,
		};
		const result: AgentMessage = {
			role: "toolResult",
			toolCallId: id,
			toolName: name,
			content: [{ type: "text", text: "Shown to the person: v0142_status_board. It needs no answer." }],
			isError: false,
			timestamp: 3,
		};
		const board = () =>
			[...host.querySelectorAll('[data-a2ui-surface="v0142_status_board"]')].map(node => node.textContent);
		await import("../tools/renderers/A2uiRenderer");
		await open(tabId);
		await play([
			{ type: "agent_start" },
			{ type: "turn_start" },
			{ type: "message_end", message: user },
			{ type: "message_end", message: call },
			{ type: "tool_execution_start", toolCallId: id, toolName: name, args },
		]);
		expect(board()).toEqual(["Build green"]);
		stream.served = [
			user,
			call,
			result,
			{ role: "assistant", content: "NO_REPLY", stopReason: "stop", timestamp: 4 },
		];
		await play([
			{ type: "tool_execution_end", toolCallId: id, toolName: name, result, isError: false },
			{ type: "message_end", message: result },
			{ type: "agent_end", messages: stream.served },
		]);
		expect(board()).toEqual(["Build green"]);
		await act(async () => {
			useMessagesStore.getState().reset();
			useToolsStore.getState().reset();
		});
		await act(async () => hydrateSession());
		expect(board()).toEqual(["Build green"]);
	});
});

describe("a Provider CLI turn's work card", () => {
	const frames = PROVIDER_CLI_TURN;
	const PROMPT = "설정 포트를 확인하고 테스트를 돌려줘";
	const REPLY = "포트는 5199이고 테스트 3개가 통과합니다.";

	it("shows under the prompt while the agent thinks and streams its first call", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isUpdate("toolcall_delta"), 3)));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(true);
		expect(view.cardText).toContain("config.ts");
		expect(host.querySelector(".omp-work-head")).toBeNull();
		expect(host.querySelectorAll(".omp-process-group > [data-flip-key]")).toHaveLength(1);
		expect(view.at(PROMPT)).toBeGreaterThanOrEqual(0);
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());
	});

	it("keeps the finished call while the next one streams and runs", async () => {
		await open();
		// The Read call ran and ended; the Bash call is running.
		await play(frames.slice(0, upTo(frames, isType("tool_execution_start"), 2)));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(true);
		expect(view.cardText).toContain("bun test");
		expect(useToolsStore.getState().liveTools.size).toBe(1);
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());
	});

	it("stays above the reply as it streams, then settles into the turn's summary", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isUpdate("text_delta"))));
		let view = transcript();
		expect(view.cards).toBe(1);
		expect(view.at(REPLY)).toBeGreaterThan(view.cardAt());
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());

		await play(frames.slice(upTo(frames, isUpdate("text_delta"))));
		view = transcript();
		expect(useSessionStore.getState().isStreaming).toBe(false);
		expect(view.cards).toBe(1);
		expect(view.running).toBe(false);
		expect(host.querySelector(".omp-process-group")).toBeNull();
		expect(host.querySelector(".omp-work-head .omp-execution-group-header")).not.toBeNull();
		expect(view.at(PROMPT)).toBeLessThan(view.cardAt());
		expect(view.at(REPLY)).toBeGreaterThan(view.cardAt());
	});
});

describe("an omp turn's work card", () => {
	const now = Date.now();
	const user: AgentMessage = { role: "user", content: [{ type: "text", text: "빌드해줘" }], timestamp: now };
	const call = { type: "toolCall" as const, id: "call-1", name: "bash", arguments: { command: "bun run build" } };
	const step: AgentMessage = { role: "assistant", content: [call], timestamp: now + 1, stopReason: "toolUse" };
	const reply: AgentMessage = {
		role: "assistant",
		content: [{ type: "text", text: "빌드가 끝났습니다." }],
		timestamp: now + 3,
		stopReason: "stop",
	};
	const result: AgentMessage = {
		role: "toolResult",
		toolCallId: "call-1",
		toolName: "bash",
		content: [{ type: "text", text: "built" }],
		timestamp: now + 2,
	};
	const frames: AgentSessionEvent[] = [
		{ type: "agent_start" },
		{ type: "turn_start" },
		{ type: "message_start", message: user },
		{ type: "message_end", message: user },
		{ type: "message_start", message: { ...step, content: [] } },
		{
			type: "message_update",
			message: { ...step, content: [{ ...call, arguments: {} }] },
			assistantMessageEvent: {
				type: "toolcall_delta",
				contentIndex: 0,
				delta: '{"command":"bun run build"}',
				partial: { ...step, content: [{ ...call, arguments: {} }] },
			},
		},
		{ type: "message_end", message: step },
		{ type: "turn_end" },
		{ type: "tool_execution_start", toolCallId: "call-1", toolName: "bash", args: call.arguments },
		{
			type: "tool_execution_update",
			toolCallId: "call-1",
			toolName: "bash",
			args: call.arguments,
			partialResult: { content: [{ type: "text", text: "bundling" }] },
		},
		{ type: "tool_execution_end", toolCallId: "call-1", toolName: "bash", result: { content: result.content } },
		{ type: "message_start", message: result },
		{ type: "message_end", message: result },
		{ type: "turn_start" },
		{ type: "message_start", message: { ...reply, content: [] } },
		{
			type: "message_update",
			message: { ...reply, content: [] },
			assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: "빌드가 끝났습니다." },
		},
	] as AgentSessionEvent[];

	it("keeps the turn running while its most recent tool shows an error", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isType("tool_execution_start"))));
		await play([
			{
				type: "tool_execution_end",
				toolCallId: "call-1",
				toolName: call.name,
				isError: true,
				result: { content: [{ type: "text", text: "Build failed" }] },
			},
		]);
		expect(transcript().running).toBe(true);
		expect(host.querySelector(".omp-thinking-state")?.textContent).toContain("Thinking");
		expect(host.querySelector('[data-tool-call-id="call-1"] [data-step-state="error"]')).not.toBeNull();
	});

	it("gives the thinking slot back to the latest tools only with a visible answer", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isType("message_end"))));
		const ids = ["one", "two", "three", "four"];
		for (const [index, id] of ids.entries()) {
			await play([
				{ type: "message_end", message: { ...step, timestamp: now + 2 * index + 1, content: [{ ...call, id }] } },
				{ type: "tool_execution_start", toolCallId: id, toolName: call.name, args: call.arguments },
				{
					type: "tool_execution_end",
					toolCallId: id,
					toolName: call.name,
					result: { content: result.content },
					isError: false,
				},
				{ type: "message_end", message: { ...result, timestamp: now + 2 * index + 2, toolCallId: id } },
			]);
		}
		const listed = () =>
			[...host.querySelectorAll(".omp-process-group [data-tool-call-id]")].map(row =>
				row.getAttribute("data-tool-call-id"),
			);
		const cut = () =>
			[...host.querySelectorAll("[data-step-peek][inert] [data-tool-call-id]")].map(row =>
				row.getAttribute("data-tool-call-id"),
			);
		const thinking = () => host.querySelector(".omp-thinking-state")?.textContent;
		await play([
			{ type: "turn_start" },
			{ type: "message_start", message: { ...reply, timestamp: now + 9, content: [] } },
		]);
		for (const streamingText of ["", "  …", "NO_REPLY", "1.", "::momo-visual{"]) {
			await act(async () => useMessagesStore.setState({ streamingText }));
			expect(host.querySelector(".omp-streaming")?.textContent?.trim() ?? "").toBe("");
			expect(thinking(), streamingText).toContain("Thinking");
			expect(listed()).toEqual(ids.slice(-3));
			expect(cut()).toEqual(["two"]);
		}
		await act(async () => useMessagesStore.setState({ streamingText: "The build passed." }));
		expect(host.querySelector(".omp-streaming")?.textContent).toContain("The build passed.");
		expect(transcript().running).toBe(true);
		expect(thinking()).toBeUndefined();
		expect(listed()).toEqual(ids);
		expect(cut()).toEqual(["one"]);
		await act(async () => useMessagesStore.setState({ streamingText: "" }));
		expect(host.querySelector(".omp-streaming")).toBeNull();
		expect(thinking()).toContain("Thinking");
	});

	it("budgets one of three whole rows for idle progress, cuts a fourth in half and opens the full list after completion", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isType("message_end"))));
		const ids: string[] = [];
		for (let index = 1; index <= 5; index++) {
			const id = `call-${index}`;
			ids.push(id);
			await play([
				{ type: "message_end", message: { ...step, timestamp: now + 2 * index - 1, content: [{ ...call, id }] } },
				{ type: "tool_execution_start", toolCallId: id, toolName: call.name, args: call.arguments },
			]);
			expect(transcript().running).toBe(true);
			expect(host.querySelector(".omp-work-head")).toBeNull();
			expect(host.querySelector(".omp-execution-group-header, .omp-thinking-state, [data-working-arc]")).toBeNull();
			expect(
				[...host.querySelectorAll(".omp-process-group [data-tool-call-id]")].map(row =>
					row.getAttribute("data-tool-call-id"),
				),
			).toEqual(ids.slice(-4));
			expect(host.querySelectorAll("[data-step-peek]")).toHaveLength(index > 3 ? 1 : 0);
			expect(host.querySelector(`[data-tool-call-id="${id}"] [data-step-state="running"]`)).not.toBeNull();
			await play([
				{
					type: "tool_execution_end",
					toolCallId: id,
					toolName: call.name,
					result: { content: result.content },
					isError: false,
				},
				{ type: "message_end", message: { ...result, timestamp: now + 2 * index, toolCallId: id } },
			]);
			expect(host.querySelectorAll(".omp-thinking-state")).toHaveLength(1);
			expect(host.querySelectorAll(".omp-process-group > *")).toHaveLength(Math.min(index + 1, 4));
			expect(host.querySelectorAll("[data-step-peek]")).toHaveLength(index > 2 ? 1 : 0);
			expect(
				[...host.querySelectorAll(".omp-process-group [data-tool-call-id]")].map(row =>
					row.getAttribute("data-tool-call-id"),
				),
			).toEqual(ids.slice(-3));
		}
		stream.served = [...useMessagesStore.getState().messages, { ...reply, timestamp: now + 11 }];
		await play([
			{ type: "message_end", message: stream.served.at(-1)! },
			{ type: "agent_end", messages: stream.served },
		]);
		const toggle = host.querySelector<HTMLButtonElement>(".omp-execution-group-header");
		expect(toggle?.getAttribute("aria-expanded")).toBe("false");
		await act(async () => toggle?.click());
		expect(toggle?.getAttribute("aria-expanded")).toBe("true");
		expect(host.querySelectorAll(".omp-process-group [data-tool-call-id]")).toHaveLength(5);
		await act(async () => toggle?.click());
		expect(host.querySelector(".omp-process-group")).toBeNull();
	});

	it("shows the streaming call, the running call and the finished call under the prompt", async () => {
		await open();
		await play(frames.slice(0, upTo(frames, isUpdate("toolcall_delta"))));
		expect(transcript().cards).toBe(1);
		expect(transcript().cardText).toContain("bun run build");

		await play(frames.slice(upTo(frames, isUpdate("toolcall_delta")), upTo(frames, isType("tool_execution_update"))));
		expect(transcript().cards).toBe(1);
		expect(transcript().running).toBe(true);

		await play(frames.slice(upTo(frames, isType("tool_execution_update"))));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.at("빌드해줘")).toBeLessThan(view.cardAt());
		expect(view.at("빌드가 끝났습니다.")).toBeGreaterThan(view.cardAt());
	});
});

/** The messages `frames` ended, in order: what the host's transcript holds after them. */
function endedMessages(frames: AgentSessionEvent[]): AgentMessage[] {
	return frames.flatMap(event => (event.type === "message_end" ? [event.message] : []));
}

/** The tool entries of the store, live and finished, by entry key. */
function toolEntries() {
	const state = useToolsStore.getState();
	return new Map([...state.finishedTools, ...state.liveTools]);
}

/** The status of call `id`'s latest entry. */
function statusOf(id: string) {
	return toolEntries().get(useToolsStore.getState().entryKeyForCallId(id))?.status;
}

/** The entry the running card previews live (`selectLiveStep` over every call the store holds). */
function liveStepEntry() {
	const state = useToolsStore.getState();
	const keys = [...toolEntries().keys()];
	const step = selectLiveStep(keys, { get: key => selectToolEntry(state, key) }, false);
	return step?.kind === "tool" ? selectToolEntry(state, step.id) : undefined;
}

describe("a window that opens a Provider CLI tab mid-turn", () => {
	// Item 176 review, BLOCKER 1: the Read call ended and the Bash call runs without output when another window (a
	// paired computer, or this one back on the tab) reads the tab. It reads the host's transcript so far.
	const frames = PROVIDER_CLI_TURN;
	const cut = upTo(frames, isType("tool_execution_start"), 2);

	it("shows the steps so far and the call running now, then commits each once", async () => {
		stream.served = endedMessages(frames.slice(0, cut));
		stream.streaming = true;
		await open();
		// The window reads the tab as one opening it, or coming back to it, does.
		await act(async () => hydrateSession());
		let view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(true);
		const live = [...useToolsStore.getState().liveTools.values()];
		expect(live).toHaveLength(1);
		expect(live[0]?.toolName).toBe("Bash");
		expect(live[0]?.args).toEqual({ command: "bun test" });
		expect(view.cardText).toContain("bun test");
		expect(view.at("설정 포트를 확인하고 테스트를 돌려줘")).toBeLessThan(view.cardAt());

		await play(frames.slice(cut));
		view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(false);
		const rows = useMessagesStore.getState().messages;
		const ids = rows.map(message => message.entryId);
		expect(new Set(ids).size).toBe(ids.length);
		expect(rows.map(message => message.role)).toEqual([
			"user",
			"assistant",
			"toolResult",
			"assistant",
			"toolResult",
			"assistant",
		]);
		expect(useMessagesStore.getState().liveMessages).toHaveLength(0);
		const tools = [...toolEntries().values()];
		expect(tools.map(entry => [entry.toolName, entry.status])).toEqual([
			["Read", "done"],
			["Bash", "done"],
		]);
		expect(view.at("포트는 5199이고 테스트 3개가 통과합니다.")).toBeGreaterThan(view.cardAt());
	});
});

describe("a step with two calls run one after the other", () => {
	// Item 176 review, BLOCKER 2: a direct API response asks for `sleep 10`, then README.md; the adapter runs them in
	// that order. The step ends once and each call starts when it runs.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));
	const second = upTo(frames, isType("tool_execution_start"), 2);

	it("shows the first call running and the second waiting, then each in its turn", async () => {
		await open();
		await play(frames.slice(0, first));
		const waiting = [...toolEntries().values()];
		expect(waiting.map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "running"],
			["read_file", "pending"],
		]);
		expect(liveStepEntry()?.args).toEqual({ command: "sleep 10" });
		expect(transcript().running).toBe(true);

		await play(frames.slice(first, second));
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "done"],
			["read_file", "running"],
		]);
		expect(liveStepEntry()?.args).toEqual({ path: "README.md" });

		await play(frames.slice(second));
		const view = transcript();
		expect(view.cards).toBe(1);
		expect(view.running).toBe(false);
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "done"],
			["read_file", "done"],
		]);
	});

	it("never runs the second call when the turn stops during the first", async () => {
		await open();
		const played = frames.slice(0, first);
		await play(played);
		// The bridge's end of a turn stopped there: the step keeps its end, an empty aborted step ends the turn.
		const ended = endedMessages(played);
		const step = ended.at(-1);
		const stop: AgentMessage = {
			role: "assistant",
			content: [],
			timestamp: Number(step?.timestamp ?? 0) + 1,
			stopReason: "aborted",
			errorMessage: "Request was aborted",
			entryId: "direct:s3:e-9",
		} as AgentMessage;
		await play([
			{ type: "message_start", message: stop },
			{ type: "message_end", message: stop },
			{ type: "turn_end", message: stop },
			{ type: "agent_end", messages: [...ended, stop], isTerminal: true },
		] as AgentSessionEvent[]);
		const view = transcript();
		expect(view.running).toBe(false);
		expect(view.cards).toBe(1);
		const settled = [...toolEntries().values()].map(entry => [entry.toolName, entry.status]);
		expect(settled).toEqual([
			["run_command", "aborted"],
			["read_file", "aborted"],
		]);
		expect(cardState()).toBe("interrupted");
	});
});

/** The work card's `data-state`. */
function cardState(): string | null {
	return host.querySelector("section.omp-execution-group")?.getAttribute("data-state") ?? null;
}

describe("a turn that stops or fails after its call succeeded", () => {
	// Item 176 review, BLOCKER 3: the Read call succeeded, then the person stopped the turn, or the model's next
	// request failed, before the model said anything more.
	for (const [name, state] of [
		["agent-live-work-stopped.json", "interrupted"],
		["agent-live-work-failed.json", "failed"],
	] as const) {
		it(`keeps the call's success and reads the card as ${state}`, async () => {
			const frames = fixture(name);
			await open();
			await play(frames);
			const view = transcript();
			expect(view.cards).toBe(1);
			expect(view.running).toBe(false);
			expect(cardState()).toBe(state);
			expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([["Read", "done"]]);
			expect(useSessionStore.getState().isStreaming).toBe(false);
		});
	}
});

/** Order of the transcript's messages by entry. */
function entryOrder(): (string | undefined)[] {
	return useMessagesStore.getState().messages.map(message => message.entryId);
}

describe("a window that opens a step's two calls mid-turn", () => {
	// Item 176 delta review, BLOCKER 1: `sleep 10` runs and README.md waits for it when another window reads the tab.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));

	it("keeps a pending call visible while waiting for approval", async () => {
		stream.served = endedMessages(frames.slice(0, first));
		stream.streaming = true;
		stream.runningIds = ["call_sleep"];
		await open();
		await act(async () => hydrateSession());
		expect(statusOf("call_readme")).toBe("pending");
		expect(host.querySelector('[data-tool-call-id="call_readme"]')).toBeNull();
		await act(async () =>
			useExtensionUiStore.getState().pushRequest({
				type: "extension_ui_request",
				id: "approve",
				method: "select",
				title: "Allow tool: read_file\nREADME.md",
				options: ["Approve", "Deny"],
			}),
		);
		expect(awaitedInput(useExtensionUiStore.getState())).toBe("approval");
		expect(transcript().running).toBe(true);
		expect(host.querySelector(".omp-work-head")).toBeNull();
		expect(host.querySelector('[data-tool-call-id="call_readme"] [data-step-state="running"]')).not.toBeNull();
		expect(host.querySelector(".omp-thinking-state, .omp-execution-group-header")).toBeNull();
	});

	it("shows the call the host runs as running and the other waiting", async () => {
		stream.served = endedMessages(frames.slice(0, first));
		stream.streaming = true;
		stream.runningIds = ["call_sleep"];
		await open();
		await act(async () => hydrateSession());
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "running"],
			["read_file", "pending"],
		]);
		expect(liveStepEntry()?.args).toEqual({ command: "sleep 10" });
		expect(transcript().running).toBe(true);
		expect(host.querySelector(".omp-work-parallel")).toBeNull();

		await play(frames.slice(first));
		expect([...toolEntries().values()].map(entry => [entry.toolName, entry.status])).toEqual([
			["run_command", "done"],
			["read_file", "done"],
		]);
		const ids = entryOrder();
		expect(new Set(ids).size).toBe(ids.length);
	});
});

describe("a window that opens a step's two calls after a prompt sent mid-turn", () => {
	// Item 176 delta review round 3, BLOCKER 1: the person steers while `sleep 10` runs; the steer is committed after
	// the step, and the step's calls still run.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));
	const steer: AgentMessage = {
		role: "user",
		content: [{ type: "text", text: "README 다음에 LICENSE도 읽어줘" }],
		timestamp: 1800000100003,
		entryId: "direct:s3:e-steer",
	};

	it("shows the call the host runs as running and the other waiting", async () => {
		stream.served = [...endedMessages(frames.slice(0, first)), steer];
		stream.streaming = true;
		stream.runningIds = ["call_sleep"];
		await open();
		await act(async () => hydrateSession());
		expect(statusOf("call_sleep")).toBe("running");
		expect(statusOf("call_readme")).toBe("pending");
		expect(liveStepEntry()?.args).toEqual({ command: "sleep 10" });
		const card = [...host.querySelectorAll("section.omp-execution-group")].find(section =>
			section.textContent?.includes("sleep 10"),
		);
		expect(card?.getAttribute("data-state")).toBe("running");
	});
});

describe("a window whose transcript read live events overtook", () => {
	// Item 176 delta review round 3, BLOCKER 2: while the window reads the tab, the first of three calls ends and
	// the second starts. The third, `TODO.md`, has not started and must not show as running.
	const at = Date.now() - 1_000;
	const call = (id: string, name: string, args: Record<string, unknown>) => ({
		type: "toolCall" as const,
		id,
		name,
		arguments: args,
	});
	const user: AgentMessage = {
		role: "user",
		content: [{ type: "text", text: "테스트하고 TODO를 읽어줘" }],
		timestamp: at,
		entryId: "direct:s4:e-1",
	};
	const step: AgentMessage = {
		role: "assistant",
		content: [
			call("call_1", "run_command", { command: "bun run lint" }),
			call("call_2", "run_command", { command: "bun run test" }),
			call("call_3", "read_file", { path: "TODO.md" }),
		],
		timestamp: at + 1,
		stopReason: "toolUse",
		entryId: "direct:s4:e-2",
	};
	const result: AgentMessage = {
		role: "toolResult",
		toolCallId: "call_1",
		toolName: "run_command",
		content: [{ type: "text", text: "ok" }],
		isError: false,
		timestamp: at + 2,
		entryId: "direct:s4:e-3",
	};

	it("keeps the events' calls and the untouched call waiting", async () => {
		stream.served = [user, step];
		stream.streaming = true;
		stream.runningIds = ["call_1"];
		const overtake = () =>
			deliver(
				[
					{
						type: "tool_execution_end",
						toolCallId: "call_1",
						toolName: "run_command",
						result: { content: [{ type: "text", text: "ok" }] },
						isError: false,
					},
					{ type: "message_start", message: result },
					{ type: "message_end", message: result },
					{
						type: "tool_execution_start",
						toolCallId: "call_2",
						toolName: "run_command",
						args: { command: "bun run test" },
					},
				] as AgentSessionEvent[],
				useTabsStore.getState().activeTabId ?? "",
			);
		await open();
		await act(async () => hydrateSession());
		expect([statusOf("call_1"), statusOf("call_2"), statusOf("call_3")]).toEqual(["running", "pending", "pending"]);
		// The tab is read again (the window returns to it) and the events reach it while the transcript is read.
		stream.onTranscriptRead = overtake;
		await act(async () => hydrateSession());
		expect(statusOf("call_1")).toBe("done");
		expect(statusOf("call_2")).toBe("running");
		expect(statusOf("call_3")).toBe("pending");
		expect(liveStepEntry()?.args).toEqual({ command: "bun run test" });
		expect(transcript().running).toBe(true);
		expect(transcript().cardText).toContain("bun run test");
		expect(transcript().cardText).not.toContain("TODO.md");
	});
});

describe("the running card's list of calls running at once", () => {
	// Item 176 delta review, BLOCKER 2: one call runs and the next waits: nothing runs at the same time.
	const frames = fixture("agent-live-work-two-calls.json");
	const first = upTo(frames, isType("tool_execution_start"));

	// Advance past PICKS_APPEAR_MS with both the overlapping and sequential fixtures.
	beforeEach(useTimeoutClock);
	afterEach(() => {
		vi.useRealTimers();
	});

	it("lists no parallel calls while one runs and the next waits", async () => {
		await open();
		await play(frames.slice(0, first));
		expect(host.querySelector(".omp-execution-group-header")).toBeNull();
		await advance(300);
		expect(host.querySelectorAll('[data-tool-call-id] [data-step-state="running"]')).toHaveLength(1);
	});

	it("lists both calls when both run", async () => {
		await open();
		await play(frames.slice(0, first));
		await play([
			{
				type: "tool_execution_start",
				toolCallId: "call_readme",
				toolName: "read_file",
				args: { path: "README.md" },
			},
		] as AgentSessionEvent[]);
		expect(host.querySelector(".omp-execution-group-header")).toBeNull();
		await advance(300);
		expect([...toolEntries().values()].map(entry => entry.status)).toEqual(["running", "running"]);
		expect(host.querySelectorAll('[data-tool-call-id] [data-step-state="running"]')).toHaveLength(2);
	});
});

describe("a prompt sent while the turn runs", () => {
	// Item 176 delta review, BLOCKER 3: the steer reads after the build call both when the turn commits and when a
	// window reads the tab afterwards.
	const frames = fixture("agent-live-work-steer.json");
	const end = frames.at(-1) as Extract<AgentSessionEvent, { type: "agent_end" }>;

	it("sits in the same place in the commit and in a reload", async () => {
		await open();
		await play(frames);
		const committed = entryOrder();
		expect(committed).toEqual(end.messages?.map(message => message.entryId));
		expect(useMessagesStore.getState().messages.map(message => message.role)).toEqual([
			"user",
			"assistant",
			"toolResult",
			"user",
			"assistant",
		]);
		await unmount();
		useMessagesStore.getState().reset();
		useToolsStore.getState().reset();
		stream.served = end.messages ?? [];
		await open();
		await act(async () => hydrateSession());
		expect(entryOrder()).toEqual(committed);
	});
});

describe("a turn the provider's content filter stopped after a call", () => {
	// Item 176 delta review, BLOCKER 4: `finish_reason: "content_filter"` and `[DONE]`, no error of its own.
	it("reads the card as failed", async () => {
		await open();
		await play(fixture("agent-live-work-filtered.json"));
		expect(transcript().running).toBe(false);
		expect(cardState()).toBe("failed");
	});
});

describe("an omp turn whose error the auto-retry answered past", () => {
	// Item 176 delta review, BLOCKER 5: stock keeps the error it recovered from (`retryRecovery`) in the transcript.
	const at = Date.now() - 60_000;
	const user: AgentMessage = {
		role: "user",
		content: [{ type: "text", text: "빌드해줘" }],
		timestamp: at,
		entryId: "e1",
	};
	const call = { type: "toolCall" as const, id: "call-1", name: "bash", arguments: { command: "bun run build" } };
	const step: AgentMessage = {
		role: "assistant",
		content: [call],
		timestamp: at + 1,
		stopReason: "toolUse",
		entryId: "e2",
	};
	const result: AgentMessage = {
		role: "toolResult",
		toolCallId: "call-1",
		toolName: "bash",
		content: [{ type: "text", text: "built" }],
		timestamp: at + 2,
		entryId: "e3",
	};
	const error = (recovered: boolean): AgentMessage => ({
		role: "assistant",
		content: [],
		timestamp: at + 3,
		stopReason: "error",
		errorMessage: "overloaded_error",
		entryId: "e4",
		...(recovered ? { retryRecovery: { status: "recovered" } } : {}),
	});
	const reply: AgentMessage = {
		role: "assistant",
		content: [{ type: "text", text: "빌드가 끝났습니다." }],
		timestamp: at + 4,
		stopReason: "stop",
		entryId: "e5",
	};

	it("reads the card as complete when the retry answered", async () => {
		stream.served = [user, step, result, error(true), reply];
		await open();
		await act(async () => hydrateSession());
		expect(cardState()).toBe("complete");
	});

	it("reads the card as failed when the error ended the turn", async () => {
		stream.served = [user, step, result, error(false)];
		await open();
		await act(async () => hydrateSession());
		expect(cardState()).toBe("failed");
	});
});

/**
 * The owner's report, 23 Dec 2026 (a bot chat on Claude Code): the coordinator guard refused a shell call, its parallel
 * MCP call ran on, and the card read "Interrupted after 13s" though nobody stopped anything and the reply came. The
 * frames are the bridge's for Claude Code 2.1.356: each parallel call is a step of its own, and the refusal is one
 * call's error result that ends neither its sibling nor the turn.
 */
describe("tool calls across assistant message boundaries", () => {
	beforeEach(useTimeoutClock);
	afterEach(() => vi.useRealTimers());

	const SESSION_READ = "mcp__momo__momo_session_read";
	const at = 1_800_000_000_000;
	const step = (id: string, name: string, timestamp: number, text?: string): AgentSessionEvent[] => {
		const message: AgentMessage = {
			role: "assistant",
			entryId: `step-${id}`,
			content: [...(text ? [{ type: "text" as const, text }] : []), { type: "toolCall", id, name, arguments: {} }],
			stopReason: "toolUse",
			timestamp,
		};
		return [
			{ type: "message_start", message: { ...message, content: [] } },
			{ type: "message_end", message },
			{ type: "tool_execution_start", toolCallId: id, toolName: name, args: {} },
		];
	};
	const settle = (
		id: string,
		name: string,
		text: string,
		isError: boolean,
		timestamp: number,
	): AgentSessionEvent[] => {
		const content = [{ type: "text" as const, text }];
		const message: AgentMessage = {
			role: "toolResult",
			entryId: `result-${id}`,
			toolCallId: id,
			toolName: name,
			content,
			isError,
			timestamp,
		};
		return [
			{ type: "tool_execution_end", toolCallId: id, toolName: name, result: { content }, isError },
			{ type: "message_start", message },
			{ type: "message_end", message },
		];
	};
	const user = (text: string, timestamp: number): AgentSessionEvent[] => {
		const message: AgentMessage = { role: "user", entryId: `user-${timestamp}`, content: text, timestamp };
		return [
			{ type: "message_start", message },
			{ type: "message_end", message },
		];
	};
	/** A reply that streams `text`: its card, if any, starts under the one above. */
	const streams = (text: string, timestamp: number): AgentSessionEvent[] => {
		const message: AgentMessage = { role: "assistant", content: [], timestamp };
		return [
			{ type: "message_start", message },
			{
				type: "message_update",
				message,
				assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: text },
			} as AgentSessionEvent,
		];
	};
	const card = () => host.querySelector("section.omp-execution-group");

	it.each([
		["compact", "done"],
		["full", "done"],
		["compact", "error"],
		["full", "aborted"],
	] as const)("keeps an early tool result visible across message_end (%s, %s)", async (detail, outcome) => {
		useUiStore.getState().setTranscriptDetail(detail);
		await open();
		// OMP's Cursor exec bridge runs the call during the stream, even without a toolcall_delta.
		const sent = Date.now() + (detail === "full" ? 1_000 : -1_000);
		const [begin, declare, start] = step("early", SESSION_READ, sent + 1);
		const [end, ...result] = settle("early", SESSION_READ, outcome, outcome === "error", sent + 2);
		if (outcome === "aborted" && end.type === "tool_execution_end") end.result = { details: { __interrupted: true } };
		const states = () =>
			[...host.querySelectorAll("[data-tool-call-id] [data-step-state]")].map(node =>
				node.getAttribute("data-step-state"),
			);
		await play([{ type: "agent_start" }, ...user("Check", sent), begin, start]);
		expect(states()).toEqual(["running"]);
		await play([end]);
		expect(useToolsStore.getState().liveTools.size).toBe(0);
		const before = states();
		await play([declare]);
		const after = states();
		await play(result);
		expect([before, after, states()]).toEqual([[outcome], [outcome], [outcome]]);
		expect(useToolsStore.getState().finishedTools.size).toBe(1);
		expect(useToolsStore.getState().liveTools.size).toBe(0);
	});

	it.each(["compact", "full"] as const)("keeps one row per call while a sibling streams (%s)", async detail => {
		useUiStore.getState().setTranscriptDetail(detail);
		await open();
		// The host has already begun the next message by the time this window sees the execution start.
		const sent = Date.now() - 1_000;
		await play([{ type: "agent_start" }, ...user("Check the sessions", sent)]);
		const ids = ["a", "b", "c", "d", "e", "f"];
		const rows = () => [...host.querySelectorAll<HTMLElement>("[data-tool-call-id]")];
		const visible = (calls: string[]) => (detail === "compact" ? calls.slice(-4) : calls);
		const during = [];
		for (const [index, id] of ids.entries()) {
			const timestamp = sent + 2 * index + 1;
			const message: AgentMessage = { role: "assistant", timestamp, content: [] };
			const call = { type: "toolCall" as const, id, name: SESSION_READ, arguments: {} };
			await play([
				{ type: "message_start", message },
				{
					type: "message_update",
					message,
					assistantMessageEvent: {
						type: "toolcall_delta",
						contentIndex: 0,
						delta: "{}",
						partial: { ...message, content: [call] },
					},
				},
			]);
			during.push(rows().map(row => row.dataset.toolCallId));
			await play(step(id, SESSION_READ, timestamp).slice(1));
			const previous = ids[index - 1];
			if (previous) await play(settle(previous, SESSION_READ, "ok", false, timestamp + 1));
		}
		await play([...settle("f", SESSION_READ, "ok", false, sent + 20), ...streams("All checked.", sent + 21)]);
		expect(useToolsStore.getState().liveTools.size).toBe(0);
		expect(rows().map(row => row.dataset.toolCallId)).toEqual(visible(ids));
		if (detail === "compact")
			expect(rows().map(row => !!row.closest("[data-step-peek]"))).toEqual([true, false, false, false]);
		expect(host.querySelectorAll('[data-step-state="done"]')).toHaveLength(visible(ids).length);
		expect(during).toEqual(ids.map((_, index) => visible(ids.slice(0, index + 1))));
	});

	it.each([false, true])(
		"settles a result delivered without an execution end while the reply streams (error %s)",
		async isError => {
			await open();
			const name = "mcp__momo__momo_session_open";
			await play([{ type: "agent_start" }, ...user("Reopen", at), ...step("open", name, at + 1)]);
			const mark = () =>
				card()?.querySelector('[data-tool-call-id="open"] [data-step-state]')?.getAttribute("data-step-state");
			expect(mark()).toBe("running");
			await play([
				...settle("open", name, isError ? "Refused" : "ok", isError, at + 22_001).slice(1),
				...streams("Next.", at + 22_002),
			]);
			expect(mark()).toBe(isError ? "error" : "done");
			expect(useToolsStore.getState().liveTools.size).toBe(0);
		},
	);

	const REPLY = "네, 유유 인계 건으로 이해했습니다.";
	const refusal = settle("shell", "PowerShell", "Coordinator chats cannot run this command.", true, at + 12_300);

	it.each([
		// The model says something and calls on in the same reply: the next call's card starts under the text.
		[
			"the reply goes on under it",
			[
				...step("list", "mcp__momo__momo_sessions", at + 2_100, REPLY),
				...settle("list", "mcp__momo__momo_sessions", "[]", false, at + 2_200),
				...refusal,
				...streams("이어서 봅니다.", at + 12_400),
			],
		],
		// The person adds a message mid-turn. A Provider CLI lane delivers it with no `steering` mark.
		[
			"a message arrives mid-turn",
			[...user("인계 건 말이야", at + 12_000), ...refusal, ...streams(REPLY, at + 12_400)],
		],
	] as const)("keeps the card running when %s", async (_case, after) => {
		await preloadMarkdownPipeline();
		await open();
		const before = [
			...user("유유 상황 확인해줘", at),
			...step("shell", "PowerShell", at + 1),
			...step("session", SESSION_READ, at + 2_000),
		];
		await play([{ type: "agent_start" } as AgentSessionEvent, ...before]);
		await play([...after]);
		await advance(300);
		expect(selectToolEntry(useToolsStore.getState(), "shell")?.status).toBe("error");
		expect(selectToolEntry(useToolsStore.getState(), "session")?.status).toBe("running");
		expect(card()?.textContent).not.toMatch(/Interrupted/);
		expect(card()?.getAttribute("data-state")).toBe("running");

		const reply: AgentMessage = {
			role: "assistant",
			entryId: "reply",
			content: [{ type: "text", text: "확인했습니다." }],
			stopReason: "stop",
			timestamp: at + 12_400,
		};
		const rest: AgentSessionEvent[] = [
			...settle("session", SESSION_READ, "session ok", false, at + 13_000),
			{ type: "message_end", message: reply },
		];
		const messages = [...before, ...after, ...rest].flatMap(event =>
			event.type === "message_end" ? [event.message] : [],
		);
		await play([...rest, { type: "agent_end", messages, isTerminal: true } as AgentSessionEvent]);
		await advance(300);
		expect(card()?.textContent).not.toMatch(/Interrupted/);
		expect(useToolsStore.getState().liveTools.size).toBe(0);
	});
});
