import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import { MAIL_CUSTOM_TYPE } from "../../../../resources/gui-bridge/agent-control-contracts";
import { A2UI_CATALOG_ID, isA2uiToolName } from "../../../../resources/gui-bridge/modes/a2ui-contracts";
import { CI_MESSAGE_TYPE } from "../../../../resources/gui-bridge/modes/ci-watch-contracts";
import {
	AGENT_DESKTOP_TOOL_PREFIX,
	COMPUTER_USE_NOTICE_TYPE,
} from "../../../../resources/gui-bridge/modes/computer-use-contracts";
import { MEMORY_RECALL_MESSAGE_TYPE } from "../../../../resources/gui-bridge/modes/memory-recall-contracts";
import {
	RESTART_JOBS_MESSAGE,
	RESTART_SUBAGENTS_MESSAGE,
	RESTART_TURN_MESSAGE,
} from "../../../../resources/gui-bridge/restart-core";
import { AGENT_CONTROL_TOOLS } from "../../../shared/agent-control";
import { NO_REPLY } from "../../../shared/bots";
import { IPC_COMMANDS } from "../../../shared/ipc-types";
import { createOmpApi } from "../../../shared/omp-api";
import type { AgentMessage, MessageContent, ToolCallContent } from "../../../shared/rpc-types";
import { scheduleResultNote } from "../../../shared/schedule-result-note";
import { resetMailOpenForTest } from "../../lib/mail-open";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { resetRecallRatedForTest } from "../../lib/recall-rated";
import { useMemoryPageStore } from "../../stores/memory-page";
import { useMessagesStore } from "../../stores/messages";
import { useSessionStore } from "../../stores/session";
import {
	deleteSessionRuntime,
	SessionRuntimeProvider,
	setFocusedSessionRuntime,
} from "../../stores/session-runtime-context";
import { createTabRuntime } from "../../stores/tab-runtime";
import { useTabsStore } from "../../stores/tabs";
import { useToastStore } from "../../stores/toast";
import { useUiStore } from "../../stores/ui";
import { createDomRoot, mountWithI18n } from "../../test-support/dom-fixture";
import { type ChatCardKind, useHiddenCards } from "../chat/bots/hidden-cards";
import { CARD_TYPES } from "../chat/CustomMessageCard";
import { resetDisclosures } from "../chat/disclosure-store";
import { preloadStatusLines } from "../chat/MessageBubble";
import { preloadFileChangeRenderers, REGISTRY } from "../tools";
import { MCP_TOOL_NAME_PREFIX } from "../tools/renderers/McpRenderer";
import { SessionPeekSheet } from "./SessionPeekSheet";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
Object.assign(globalThis, { document, window, Event, HTMLElement, Element, Node, IS_REACT_ACT_ENVIRONMENT: true });
document.documentElement.dataset.platform = "darwin";
const url = "https://example.com/docs";
const pr = "https://github.com/example/repo/pull/42";
const issue = "https://github.com/example/repo/issues/7";
const local = "http://localhost:3000/";
const scope = { workspace: "default", project: "archive" };
const path = "decisions/change.md";
const shot = { type: "image", mimeType: "image/png", data: "YWJj" } as const;
const permission = "Screen Recording permission is not granted";

function tool(name: string, args: Record<string, unknown>, id = name): ToolCallContent {
	return { type: "toolCall", id, name, arguments: args };
}

function registeredTool(name: string) {
	if (isA2uiToolName(name))
		return tool(name, {
			messages: [
				{ version: "1.0", createSurface: { surfaceId: name, catalogId: A2UI_CATALOG_ID } },
				{
					version: "1.0",
					updateComponents: {
						surfaceId: name,
						components: [
							{ id: "root", component: "Column", children: ["model", "submit"] },
							{ id: "model", component: "Model3D", url: "out/model.glb" },
							{ id: "submit", component: "Button", child: "label", action: { event: { name: "submit" } } },
							{ id: "label", component: "Text", text: "Submit" },
						],
					},
				},
			],
		});
	if (name === "computer") return tool(name, { action: "screenshot" });
	if (name === "browser") return tool(name, { action: "navigate", url });
	if (name === "ask") return tool(name, { question: "Continue?", options: [{ label: "Yes" }, { label: "No" }] });
	if (name === "task") return tool(name, { name: "review", task: "Check the edit" });
	if (name === AGENT_CONTROL_TOOLS.bot) return tool(name, { action: "offer_connector", service: "slack" });
	return tool(name, { path: "example.ts", content: "saved", command: "echo saved", query: "example" });
}

// Bot cards have a separate dispatcher. Their live actions must not accompany the stored calls.
const botVariants = {
	itemNotes: tool(AGENT_CONTROL_TOOLS.item, { action: "add", title: "Example" }),
	botOffers: tool(AGENT_CONTROL_TOOLS.bot, { action: "offer", name: "Ada" }, "offer"),
	botRequests: tool(AGENT_CONTROL_TOOLS.send, { session: "bot:Ada", message: "Hello" }),
	toolsAdded: tool(AGENT_CONTROL_TOOLS.app, { action: "extensions.install_mcp", args: { name: "test" } }),
	quietRuns: { content: `No changes.\n${NO_REPLY}` },
	runResults: { from: "momo", fromBot: "Ada", text: scheduleResultNote("Daily", "Done") },
} satisfies Record<ChatCardKind, unknown>;

// Every registered renderer, plus the prefix dispatchers and fallback in getToolRenderer.
const calls = [
	...Object.keys(REGISTRY).map(registeredTool),
	tool(`${AGENT_DESKTOP_TOOL_PREFIX}desktop_click`, { ref: "@e1" }),
	tool(`${MCP_TOOL_NAME_PREFIX}test__action`, {}),
	tool("unknown", {}),
	botVariants.itemNotes,
	botVariants.botOffers,
	botVariants.botRequests,
	botVariants.toolsAdded,
];

function result({ name, id }: ToolCallContent) {
	const output: Record<string, string> = {
		computer: permission,
		bash: `Listening at ${local}`,
		github: `# Pull Request #42: Review\nState: OPEN\nURL: ${pr}`,
		gh: `# Issue #7: Change\nState: OPEN\nURL: ${issue}`,
	};
	const details: Record<string, unknown> = {
		edit: { diff: "+1 saved" },
		generate_image: { mediaPath: "./shot.png" },
		web_search: { response: { sources: [{ url }, { url: local }] } },
	};
	return {
		toolName: name,
		toolCallId: id,
		isError: name === "computer",
		content: name === "generate_image" ? [shot] : [{ type: "text" as const, text: output[name] ?? "saved" }],
		details: details[name],
	};
}

const customDetails: Record<string, unknown> = {
	"lsp-late-diagnostic": { files: [{ path: "example.ts", messages: ["example.ts:1:1 [error] Example"] }] },
	advisor: { notes: [{ note: "Example", severity: "concern" }] },
	"async-result": { jobs: [{ jobId: "test", type: "bash", label: "test" }] },
	"skill-prompt": { name: "test" },
	[RESTART_JOBS_MESSAGE]: { jobs: [{ id: "job" }] },
	[RESTART_SUBAGENTS_MESSAGE]: { subagents: [{ id: "sub" }] },
	[RESTART_TURN_MESSAGE]: { turn: true },
	recap: { summary: "Summary" },
	[MAIL_CUSTOM_TYPE]: { from: "worker", text: "Saved file", files: ["example.ts"] },
	[MEMORY_RECALL_MESSAGE_TYPE]: { v: 1, scope, items: [{ kind: "decision", title: "Change", path }] },
	[COMPUTER_USE_NOTICE_TYPE]: { v: 1, reason: "missing" },
	[CI_MESSAGE_TYPE]: {
		id: "ci",
		host: "example.com",
		repo: "owner/repo",
		branch: "main",
		sha: "1234567",
		outcome: "failure",
		url,
	},
};

const customTypes = Object.keys({ ...CARD_TYPES, ...customDetails });
function journal(): AgentMessage[] {
	const content = {
		text: {
			type: "text",
			text: [
				'::momo-visual{file="report.html"}',
				"![shot](./shot.png)",
				"![clip.mp4](./clip.mp4)",
				"![report.pdf](./report.pdf)",
				`[file](file:///tmp/example.ts) [note](local://note) [server](${local}) [docs](${url})`,
				"```sh\necho saved\n```",
			].join("\n\n"),
		},
		image: shot,
		thinking: { type: "thinking", thinking: "Reasoning" },
		toolCall: calls,
	} satisfies Record<MessageContent["type"], MessageContent | MessageContent[]>;
	const rows = {
		user: [{ content: "Previous question", entryId: "question" }],
		assistant: [{ content: [content.thinking, ...content.toolCall] }],
		toolResult: calls.map(result),
		system: [{ content: "System" }],
		developer: [
			{
				content:
					"<system-reminder>\nYou stopped with 1 incomplete todo item(s):\n- Test\n  - Check\n\nPlease continue working on these tasks or mark them complete if finished.\n(Reminder 1/2)\n</system-reminder>",
			},
		],
		bashExecution: [{ command: "echo saved", running: true }],
		pythonExecution: [{ code: "print(1)", output: "1" }],
		branchSummary: [{ summary: "Branch summary" }],
		compactionSummary: [{ summary: "Compaction summary" }],
		fileMention: [{ files: [{ path: "example.ts", content: "saved" }] }],
		hookMessage: [{ content: "Hook" }],
		custom: [
			...customTypes.map(customType => ({
				id: `card-${customType}`,
				customType,
				display: true,
				content: customType,
				details: customDetails[customType],
			})),
			{
				customType: MAIL_CUSTOM_TYPE,
				display: true,
				details: { from: "momo", id: "item-1-v1", text: "Item #1 “Example” [planned]: The owner commented: Done." },
			},
			{
				customType: MAIL_CUSTOM_TYPE,
				display: true,
				details: botVariants.runResults,
			},
		],
	} satisfies Record<AgentMessage["role"], Omit<AgentMessage, "role">[]>;
	const messages: AgentMessage[] = (Object.keys(rows) as AgentMessage["role"][]).flatMap(role =>
		rows[role].map(row => ({ role, ...row })),
	);
	messages.push(
		{ role: "assistant", ...botVariants.quietRuns },
		{
			role: "assistant",
			content: [content.text, content.image],
			stopReason: "error",
			errorMessage: "Request timed out",
		},
	);
	return messages.map((message, index) => ({ ...message, timestamp: index + 1 }));
}

beforeAll(async () => {
	await Promise.all([preloadMarkdownPipeline(), preloadFileChangeRenderers(), preloadStatusLines()]);
});

afterEach(() => {
	deleteSessionRuntime("active");
	useTabsStore.setState(useTabsStore.getInitialState());
	useUiStore.setState(useUiStore.getInitialState());
	useMemoryPageStore.setState(useMemoryPageStore.getInitialState());
	useHiddenCards.setState({ hidden: [] });
	useToastStore.setState({ toasts: [] });
	resetDisclosures();
	resetMailOpenForTest();
	resetRecallRatedForTest();
	Reflect.deleteProperty(window, "omp");
});

function checkCards() {
	const cards = [...document.querySelectorAll("[data-tool-call-id],[data-a2ui-card]")].map(
		node => node.getAttribute("data-tool-call-id") ?? node.getAttribute("data-a2ui-card"),
	);
	expect(cards.sort()).toEqual(calls.map(call => call.id).sort());
	for (const type of customTypes)
		expect(document.querySelector(`[data-row-key="message-card-${type}"]`)?.firstElementChild, type).toBeTruthy();
	// Bot notes use local surfaces too. Each stored tool must still own exactly its own inert surface.
	const tools = calls.filter(call => isA2uiToolName(call.name));
	const surfaces = [...document.querySelectorAll("[data-a2ui-surface]")].map(node =>
		node.getAttribute("data-a2ui-surface"),
	);
	expect(surfaces.sort()).toEqual([...tools.map(call => call.name), "itemNotes", "runResults"].sort());
	expect(document.querySelector("[data-a2ui-live]")).toBeNull();
	for (const { id, name } of tools) {
		const surface = document.querySelector(`[data-a2ui-card="${id}"] [data-a2ui-surface="${name}"]`);
		expect(surface?.querySelector("[data-a2ui-action]")?.getAttribute("aria-disabled")).toBe("true");
	}
	expect(document.querySelector('[data-bot-card="itemNotes"] [data-a2ui-surface="itemNotes"]')?.textContent).toContain(
		"#1 Example",
	);
	const run = document.querySelector("[data-bot-run-result]");
	expect(run?.querySelector('[data-bot-card="runResults"]')).toBeTruthy();
	expect(run?.querySelector('[data-a2ui-surface="runResults"]')?.textContent).toBe("Done");
	expect(
		document.querySelector("[data-bot-card] [data-a2ui-action], [data-bot-run-result] [data-a2ui-action]"),
	).toBeNull();
	expect(document.querySelector("[data-memory-recall-title]")?.textContent).toBe("Change");
	expect.soft(document.querySelectorAll("[data-memory-recall-open],[data-memory-recall-rate]").length).toBe(0);
	expect(document.querySelector('img[src="data:image/png;base64,YWJj"]')).toBeTruthy();
	expect(document.querySelector(`a[href="${url}"]`)).toBeTruthy();
	expect(document.querySelector("[data-web-results]")).toBeTruthy();
	expect(document.body.textContent).toContain(permission);
}

// Open every level before clicking actions. Query again for lazy bodies, nested controls and portalled viewers.
// Defer closing open disclosures so a child that opens more controls has a chance to render them first.
async function clickEverything() {
	const clicked = new Set<Element>();
	let checked = false;
	for (let pass = 0; pass < 20; pass++) {
		await act(() => vi.dynamicImportSettled());
		const remaining = [
			...document.querySelectorAll("button,a,[role=button],[role=link],[role=tab],[role=menuitem],summary"),
		].filter(node => !clicked.has(node));
		if (!remaining.length) {
			expect(checked).toBe(true);
			return;
		}
		const expand = remaining.filter(node => node.getAttribute("aria-expanded") === "false");
		const actions = remaining.filter(node => !node.hasAttribute("aria-expanded"));
		if (!expand.length && !checked) {
			checkCards();
			checked = true;
		}
		const controls = expand.length ? expand : actions.length ? actions : remaining;
		await act(async () => {
			for (const node of controls.reverse()) {
				clicked.add(node);
				const event = new Event("click", { bubbles: true, cancelable: true });
				Object.defineProperty(event, "eventPhase", { value: 0, writable: true });
				node.dispatchEvent(event);
			}
		});
	}
	throw new Error("New transcript controls still appearing");
}

it.each([
	[undefined, undefined],
	[undefined, "remoteB"],
	["remoteA", undefined],
	["remoteA", "remoteB"],
] as const)("only performs stored transcript actions (journal %s, active %s, #881)", async (device, activeDevice) => {
	const card = { sessionPath: "/s/A.jsonl", device };
	const bridge = vi.fn((_channel: string, ..._args: unknown[]) => {});
	Reflect.set(
		window,
		"omp",
		createOmpApi({
			async invoke<T>(channel: string, ...args: unknown[]) {
				bridge(channel, ...args);
				if (channel === IPC_COMMANDS.SESSIONS_MESSAGES) return journal() as T;
				if (channel === IPC_COMMANDS.MAC_PERMISSIONS_STATUS)
					return { accessibility: false, screenRecording: false } as T;
				if (
					channel === IPC_COMMANDS.FS_READ_IMAGE ||
					channel === IPC_COMMANDS.FS_READ_BINARY ||
					channel === IPC_COMMANDS.FS_READ
				)
					return { ok: false } as T;
				if (channel === IPC_COMMANDS.SYSTEM_OPEN_PATH) return { ok: true } as T;
				return undefined as T;
			},
			send: bridge,
			on: () => () => {},
		}),
	);
	const active = createTabRuntime("active");
	useTabsStore.setState({
		tabs: [
			{
				id: active.tabId,
				kind: "agent",
				status: "ready",
				cwd: "/other",
				unreadDone: false,
				device: activeDevice,
				sessionPath: "/s/B.jsonl",
			},
		],
		activeTabId: active.tabId,
	});
	setFocusedSessionRuntime(active.tabId);
	useMessagesStore.setState({ messages: [{ role: "user", content: "Active question", timestamp: 1 }] });
	useSessionStore.setState({ isStreaming: true, sessionId: "B", status: "ready" });
	const openPreview = vi.fn();
	const openFilePreview = vi.fn();
	useUiStore.setState({
		transcriptDetail: "full",
		toolsExpandAll: { expanded: true, seq: 1 },
		linkPreview: true,
		openPreview,
		openFilePreview,
	});
	const { root, container } = createDomRoot(document, createRoot);
	try {
		await mountWithI18n(
			root,
			<SessionRuntimeProvider runtime={active}>
				<SessionPeekSheet card={card} title={{ title: "A" }} onClose={vi.fn()} />
			</SessionRuntimeProvider>,
		);
		await clickEverything();
		// A single journal read, explicit HTTPS navigation and global display preferences.
		// Both tab-scoped and global RPC use this same transport. No RPC channel is allowed.
		const allowed = [
			[IPC_COMMANDS.SESSIONS_MESSAGES, card],
			...[url, pr, issue].map(address => [IPC_COMMANDS.SYSTEM_OPEN_EXTERNAL, address]),
			...["language", "codeLineNumbers", "hiddenChatCards"].map(key => [IPC_COMMANDS.PREFS_GET, { key }]),
			...[["runResults"], ["itemNotes"], ["itemNotes", "runResults"], ["runResults", "itemNotes"]].map(value => [
				IPC_COMMANDS.PREFS_SET,
				{ key: "hiddenChatCards", value },
			]),
		];
		expect(bridge.mock.calls.filter(([channel]) => channel === IPC_COMMANDS.SESSIONS_MESSAGES)).toEqual([
			[IPC_COMMANDS.SESSIONS_MESSAGES, card],
		]);
		for (const address of [url, pr, issue])
			expect.soft(bridge).toHaveBeenCalledWith(IPC_COMMANDS.SYSTEM_OPEN_EXTERNAL, address);
		for (const file of ["shot.png", "clip.mp4", "report.pdf", "report.html", "out/model.glb"])
			expect.soft(document.body.textContent?.includes(file), file).toBe(true);
		expect.soft(document.querySelector("[data-github-issue-center],[data-github-pr-center]")).toBeNull();
		expect.soft(useMemoryPageStore.getState().openRequest).toBe(0);
		expect.soft(openPreview).not.toHaveBeenCalled();
		expect.soft(openFilePreview).not.toHaveBeenCalled();
		for (const call of bridge.mock.calls) expect.soft(allowed).toContainEqual(call);
	} finally {
		await act(async () => root.unmount());
		container.remove();
	}
});
