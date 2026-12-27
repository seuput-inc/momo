import { parseHTML } from "linkedom";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { wrapAgentMessage } from "../../../shared/agent-control";
import type { AgentMessage } from "../../../shared/rpc-types";
import { TOUCH_QUERY } from "../../hooks/shell-queries";
import { resetShellModeForTests } from "../../hooks/use-shell-mode";
import { I18nProvider, translate } from "../../lib/i18n";
import { preloadMarkdownPipeline } from "../../lib/markdown";
import { useSessionStore } from "../../stores/session";
import { SessionRuntimeProvider } from "../../stores/session-runtime-context";
import { useTabsStore } from "../../stores/tabs";
import { useToolsStore } from "../../stores/tools";

import { CustomMessageCard } from "./CustomMessageCard";
import { MessageBubble, preloadStatusLines } from "./MessageBubble";

const { document, window, Event, HTMLElement, Element, Node } = parseHTML("<html><body></body></html>");
const globals = globalThis as Record<string, unknown>;
globals.document = document;
globals.window = window;
globals.Event = Event;
globals.HTMLElement = HTMLElement;
globals.Element = Element;
globals.Node = Node;
globals.IS_REACT_ACT_ENVIRONMENT = true;
// renderToStaticMarkup never runs effects: load the lazy KaTeX/raw-HTML steps first so
// "no KaTeX for literal dollars" is asserted against the real pipeline.
beforeAll(() => preloadMarkdownPipeline());

const toolCallId = "call_read_package";
const assistantMessage: AgentMessage = {
	role: "assistant",
	content: [
		{
			type: "toolCall",
			id: toolCallId,
			name: "read",
			arguments: { path: "packages/gui/package.json" },
		},
	],
	timestamp: "2026-08-02T12:00:00.000Z",
};
const toolResultMessage: AgentMessage = {
	role: "toolResult",
	toolCallId,
	toolName: "read",
	content: [{ type: "text", text: '{"name":"@oh-my-pi/omp-gui"}' }],
	isError: false,
	timestamp: "2026-08-02T12:00:01.000Z",
};

afterEach(() => {
	useToolsStore.getState().reset();
});

it("shows the actual key and why another was skipped even without token usage", () => {
	const message: AgentMessage = {
		role: "assistant",
		provider: "anthropic-api-key-2",
		content: "Reply",
		claudeApiRoute: {
			provider: "anthropic-api-key-2",
			skipped: [{ provider: "anthropic-api-key", reason: "not-offered" }],
		},
	};
	const html = renderToStaticMarkup(
		<I18nProvider>
			<MessageBubble message={message} />
		</I18nProvider>,
	);
	expect(html).toContain("Claude API · API key 2");
	expect(html).toContain("API key 1: model not offered");
});

it("names the refused automatic key and offers a manual choice instead of claiming a fallback", () => {
	const html = renderToStaticMarkup(
		<I18nProvider>
			<MessageBubble
				message={{
					role: "assistant",
					provider: "anthropic-api-key-2",
					content: [],
					stopReason: "aborted",
					errorMessage: "HTTP 402",
					claudeApiRoute: { provider: "anthropic-api-key-2", skipped: [], refusal: "billing" },
				}}
			/>
		</I18nProvider>,
	);
	expect(html).toContain("A billing problem blocked the request with API key 2.");
	expect(html).toContain("No other key was tried");
	expect(html).toContain("Choose another key or model");
	expect(html).not.toContain("data-claude-key-used");
});

it("does not claim a key was used when preflight refused the turn before dispatch", () => {
	const html = renderToStaticMarkup(
		<I18nProvider>
			<MessageBubble
				message={{
					role: "assistant",
					provider: "anthropic-api-key",
					stopReason: "error",
					errorMessage: "Key no longer offers the model",
					content: [],
				}}
			/>
		</I18nProvider>,
	);
	expect(html).not.toContain("data-claude-key-used");
});

describe("MessageBubble tool messages", () => {
	it("hydrates a completed tool card and folds away the standalone result", () => {
		useToolsStore.getState().hydrateMessages([assistantMessage, toolResultMessage]);

		const entry = useToolsStore.getState().finishedTools.get(toolCallId);
		expect(entry).toMatchObject({
			toolName: "read",
			args: { path: "packages/gui/package.json" },
			status: "done",
			isError: false,
		});

		const callHtml = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={assistantMessage} />
			</I18nProvider>,
		);
		// A human label and the file name lead the row; the full path rides the tooltip.
		expect(callHtml).toContain(">Read<");
		expect(callHtml).toContain(">package.json<");
		expect(callHtml).toContain("packages/gui/package.json");
		expect(
			renderToStaticMarkup(
				<I18nProvider>
					<MessageBubble message={toolResultMessage} />
				</I18nProvider>,
			),
		).toBe("");
	});

	it("shows edited files for freeform edit calls in collapsed headers", () => {
		const message: AgentMessage = {
			role: "assistant",
			content: [
				{
					type: "toolCall",
					id: "call_edit_patch",
					name: "edit",
					arguments: {
						input: "*** Begin Patch\n[packages/gui/src/first.ts#A1B2] PUT 1.=1:\n+first\n[packages/gui/src/second.ts#C3D4] PUT 1.=1:\n+second\n*** End Patch\n",
					},
				},
			],
			timestamp: "2026-08-12T00:00:00.000Z",
		};
		useToolsStore.getState().hydrateMessages([message]);

		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={message} />
			</I18nProvider>,
		);
		expect(html).toContain("packages/gui/src/first.ts +1");
	});

	it("keeps repeated provider call ids paired with their own historical results", async () => {
		const firstCall: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id: "read:0", name: "read", arguments: { path: "first.txt" } }],
			timestamp: "2026-08-02T12:00:02.000Z",
		};
		const firstResult: AgentMessage = {
			role: "toolResult",
			toolCallId: "read:0",
			toolName: "read",
			content: [{ type: "text", text: "FIRST_RESULT" }],
			timestamp: "2026-08-02T12:00:03.000Z",
		};
		const secondCall: AgentMessage = {
			role: "assistant",
			content: [{ type: "toolCall", id: "read:0", name: "read", arguments: { path: "second.txt" } }],
			timestamp: "2026-08-02T12:00:04.000Z",
		};
		const secondResult: AgentMessage = {
			role: "toolResult",
			toolCallId: "read:0",
			toolName: "read",
			content: [{ type: "text", text: "SECOND_RESULT" }],
			timestamp: "2026-08-02T12:00:05.000Z",
		};
		useToolsStore.getState().hydrateMessages([firstCall, firstResult, secondCall, secondResult]);
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<div id="first-call">
							<MessageBubble message={firstCall} />
						</div>
						<div id="second-call">
							<MessageBubble message={secondCall} />
						</div>
					</I18nProvider>,
				);
			});
			const firstNode = container.querySelector("#first-call");
			const secondNode = container.querySelector("#second-call");
			const firstButton = firstNode?.querySelector("button");
			const secondButton = secondNode?.querySelector("button");
			if (!firstNode || !secondNode || !firstButton || !secondButton) throw new Error("tool cards did not render");
			await act(async () => firstButton.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })));
			await act(async () => secondButton.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })));
			expect(firstNode.textContent).toContain("FIRST_RESULT");
			expect(firstNode.textContent).not.toContain("SECOND_RESULT");
			expect(secondNode.textContent).toContain("SECOND_RESULT");
			expect(secondNode.textContent).not.toContain("FIRST_RESULT");
		} finally {
			await act(async () => root.unmount());
			container.remove();
		}
	});
});

describe("MessageBubble user executions", () => {
	it.each([
		["bashExecution", { command: "sleep 60" }, "abort_bash"],
		["pythonExecution", { code: "while True: pass" }, "abort_eval"],
	] as const)("Cancel on a running %s stops it with %s", async (role, input, expected) => {
		const sent: string[] = [];
		// linkedom's window has no preload bridge; the card reaches its rpc through `window.omp`.
		const ompWindow: { omp?: unknown } = window;
		ompWindow.omp = {
			rpc: {
				abortBash: async () => {
					sent.push("abort_bash");
					return { type: "response", command: "abort_bash", success: true };
				},
				abortEval: async () => {
					sent.push("abort_eval");
					return { type: "response", command: "abort_eval", success: true };
				},
			},
		};
		const message = { role, ...input, running: true, timestamp: "2026-10-14T12:00:00.000Z" } as AgentMessage;
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		try {
			await act(async () =>
				root.render(
					<I18nProvider>
						<MessageBubble message={message} />
					</I18nProvider>,
				),
			);
			const cancel = Array.from(container.querySelectorAll("button")).find(button =>
				button.textContent?.includes("Cancel"),
			);
			if (!cancel) throw new Error("running execution has no Cancel");
			await act(async () => cancel.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })));
			expect(sent).toEqual([expected]);
		} finally {
			await act(async () => root.unmount());
			container.remove();
			delete ompWindow.omp;
		}
	});
});

describe("MessageBubble user content", () => {
	it("keeps uploads on their cards without folding a short prompt or removing an inline mention", () => {
		const name = "2026년 생산계획표_v2.xlsx";
		const path = `/Library/Application Support/momo/web-uploads/${"folder/".repeat(90)}${name}`;
		const text = "Compare @src/foo.ts with this plan";
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={{ role: "user", content: `${text}\n@"${path}"`, timestamp: 1 }} />
			</I18nProvider>,
		);
		const bubble = parseHTML(html).document.querySelector(".omp-user-bubble");
		expect(bubble?.querySelector(".omp-user-text")?.textContent).toBe(text);
		expect(bubble?.textContent).not.toContain("web-uploads");
		const card = bubble?.querySelector('[data-prompt-files] [data-file-card="spreadsheet"]');
		expect(card?.getAttribute("data-file-path")).toBe(path);
		expect(card?.querySelector(".omp-file-card-name")?.textContent).toBe(name);
		expect(html).not.toContain("data-prompt-fold-toggle");
	});

	it("shows the filename alone for an upload-only prompt in a read-only transcript", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<SessionRuntimeProvider runtime={{ readOnly: true, tabId: "stored", command: vi.fn(), stores: new Map() }}>
					<MessageBubble
						message={{ role: "user", content: '@"C:\\Momo\\web-uploads\\1\\plan v2.xlsx"', timestamp: 1 }}
					/>
				</SessionRuntimeProvider>
			</I18nProvider>,
		);
		expect(parseHTML(html).document.querySelector(".omp-user-bubble")?.textContent).toBe("plan v2.xlsx");
	});

	it("shows the owner's words alone when a read-back transcript holds the lane's bot note (#252)", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [
							{
								type: "text",
								text: "미리보기 좀 보여줄래 앞으로?\n\n<momo-bot-note>\nOpen items:\n- #16 Phase 4\n</momo-bot-note>",
							},
						],
						timestamp: "2026-08-06T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("미리보기 좀 보여줄래 앞으로?");
		expect(html).not.toContain("momo-bot-note");
		expect(html).not.toContain("Open items");
	});

	it("shows an assistant reaction on the user bubble", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: "Ship it?" }],
						timestamp: "2026-08-06T00:00:00.000Z",
					}}
					reaction="👍"
				/>
			</I18nProvider>,
		);
		expect(html).toContain('role="img"');
		expect(html).toContain("👍");
	});

	it("names the device a prompt came from when the bridge labelled it (A85)", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: "Ship it?" }],
						timestamp: "2026-08-06T00:00:00.000Z",
						promptFrom: "Laptop A",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("data-prompt-from");
		expect(html).toContain("from Laptop A");
	});

	it("shows another agent's message as its body with a sent-by label, not the wrapper", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: wrapAgentMessage("Please run the **tests**", "Fix login") }],
						timestamp: "2026-08-06T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("data-agent-sent");
		expect(html).toContain("Fix login");
		expect(html).toContain("Please run the tests");
		expect(html).toContain('aria-expanded="false"');
		expect(html).not.toContain("momo-agent-message");
	});

	it("opens the full agent message without the dispatch footer", async () => {
		const host = document.createElement("div");
		const root = createRoot(host as unknown as Element);
		try {
			const content = wrapAgentMessage(
				"Review this change.\n\nRead **both** files.\n\n[momo dispatch d1: report with momo_report]",
				"Planner",
			);
			await act(async () =>
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "user", content, timestamp: 99 }} />
					</I18nProvider>,
				),
			);
			expect(host.textContent).not.toContain("both");
			await act(async () => host.querySelector("button")?.click());
			expect(host.querySelector("[data-agent-mail-body] strong")?.textContent).toBe("both");
			expect(host.textContent).not.toMatch(/momo dispatch|momo_report|momo-agent-message/);
		} finally {
			await act(async () => root.unmount());
		}
	});

	it("labels an agent message from an untitled session without a name", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: wrapAgentMessage("hello", "") }],
						timestamp: "2026-08-06T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("data-agent-sent");
		expect(html).not.toContain("·");
	});

	it("shows native mail with its summary and preserves a prompt following passive mail", () => {
		const raw =
			'[momo-mail:abc]\n<momo-mail from="w1" title="Worker" kind="question">\nKeep it?\n</momo-mail>\nSession w1 waits on you. Answer it with momo_session_send.\n\nMy next prompt';
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={{ role: "user", content: raw, timestamp: 1 }} />
			</I18nProvider>,
		);
		expect(html).toContain('data-agent-mail="question"');
		expect(html).toContain("Worker");
		expect(html).toContain("Keep it?");
		expect(html).toContain("My next prompt");
		expect(html).not.toMatch(/momo-mail|waits on you/);
	});

	it("leaves a person's own prompt unlabelled", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: "Ship it?" }],
						timestamp: "2026-08-06T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).not.toContain("data-agent-sent");
		expect(html).toContain("Ship it?");
	});

	it("renders user text through the same Markdown pipeline as assistant text", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: "**bold** and `code`" }],
						timestamp: "2026-08-06T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("<strong>bold</strong>");
		expect(html).toContain("<code");
	});

	it("keeps SQL JSONPath dollars literal instead of parsing them as inline math", () => {
		const sql =
			"JSON_SET(o.parameters, '$.reasoning_effort.required', FALSE, '$.reasoning_effort.default', 'medium')";
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [{ type: "text", text: sql }],
						timestamp: "2026-08-13T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("$.reasoning_effort.required");
		expect(html).toContain("$.reasoning_effort.default");
		expect(html).not.toContain("katex");
	});
});

describe("MessageBubble compaction summaries", () => {
	const took = translate("chat.context.took", { duration: "" }).trim();

	it("says in plain words what was done and how much it freed, on one line with no duration nobody measured", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "compactionSummary",
						summary: "Long archived context details.",
						shortSummary: "Kept the active work.",
						method: "remote",
						tokensBefore: 256_000,
						tokensAfter: 20_000,
						timestamp: "2026-08-20T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);

		expect(html).toContain(
			`${translate("chat.context.compacted")} · ${translate("chat.context.smaller", { percent: 92 })}`,
		);
		expect(html).not.toContain(took);
		expect(html).toContain("Kept the active work.");
		// The method's name, the exact sizes and the full summary wait behind Details.
		expect(html).not.toContain(translate("chat.context.compactionMethod.remote"));
		expect(html).not.toContain("Long archived context details.");
	});

	it("says how long the compaction took when this window watched it run, and nothing for one it did not", async () => {
		const at = Date.parse("2026-08-20T00:00:00.000Z");
		useSessionStore.setState({
			compactionRuns: [{ action: "compact", startedAt: at - 42_000, endedAt: at + 500 }],
		});
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);
		// A live render: a static one reads the store's initial state.
		const card = async (timestamp: string) => {
			await act(async () =>
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "compactionSummary", summary: "Kept the active work.", timestamp }} />
					</I18nProvider>,
				),
			);
			return container.textContent;
		};
		try {
			expect(await card("2026-08-20T00:00:00.000Z")).toContain(
				translate("chat.context.took", { duration: "42.5s" }),
			);
			expect(await card("2026-08-20T01:00:00.000Z")).not.toContain(took);
		} finally {
			await act(async () => root.unmount());
			container.remove();
			useSessionStore.getState().reset();
		}
	});

	it("keeps the method's name (an unknown one as written) and the exact sizes behind Details, and claims no saving that is none", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);
		await act(async () =>
			root.render(
				<I18nProvider>
					<MessageBubble
						message={{
							role: "compactionSummary",
							summary: "Future compactor finished.",
							method: "future",
							tokensBefore: 0,
							tokensAfter: 12,
							timestamp: "2026-08-20T00:00:00.000Z",
						}}
					/>
				</I18nProvider>,
			),
		);
		expect(container.textContent).not.toContain("%");
		expect(container.querySelector("[data-compaction-facts]")).toBeNull();
		await act(async () =>
			container.querySelector("button[aria-expanded]")?.dispatchEvent(new Event("click", { bubbles: true })),
		);
		const facts = container.querySelector("[data-compaction-facts]")?.textContent;
		expect(facts).toContain("future");
		expect(facts).toContain(translate("chat.context.tokensFromTo", { before: "0", after: "12" }));
		await act(async () => root.unmount());
		container.remove();
	});

	it("opens the full summary from a chevron disclosure button", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);
		await act(async () =>
			root.render(
				<I18nProvider>
					<MessageBubble
						message={{
							role: "compactionSummary",
							summary: "Long archived context details.",
							shortSummary: "Kept the active work.",
							timestamp: "2026-08-20T00:00:00.000Z",
						}}
					/>
				</I18nProvider>,
			),
		);
		const toggle = container.querySelector("button[aria-expanded]");
		expect(toggle?.textContent).toBe("Details");
		expect(toggle?.querySelector(".omp-disclosure-chevron")).not.toBeNull();
		expect(container.querySelector("details")).toBeNull();
		await act(async () => toggle?.dispatchEvent(new Event("click", { bubbles: true })));
		expect(toggle?.getAttribute("aria-expanded")).toBe("true");
		expect(container.textContent).toContain("Long archived context details.");
		await act(async () => root.unmount());
		container.remove();
	});

	it("shows a branch summary's text in the card", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "branchSummary",
						summary: "Tried the thumbprint cache; dropped it.",
						timestamp: "2026-08-20T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("Branch summary");
		expect(html).toContain("Tried the thumbprint cache; dropped it.");
		expect(html).not.toContain("Details");
	});
});

describe("MessageBubble completion events", () => {
	// Inside a work run the card is a note: WorkNotes renders it through CustomMessageCard inProcess.
	it("renders supervised-process failures inside a run as one compact status row without the wire type", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<CustomMessageCard
					inProcess
					message={{
						role: "custom",
						customType: "launch-completion",
						content: "Supervised process backend-smoke failed with exit code 1.",
						details: {
							daemons: [{ name: "backend-smoke", state: "failed", exitCode: 1 }],
						},
						display: true,
						timestamp: "2026-08-20T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("backend-smoke");
		expect(html).toContain("exit 1");
		expect(html).not.toContain("launch-completion");
		expect(html).not.toContain("omp-custom-turn");
	});

	it("keeps background output behind one disclosure row that opens it", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);
		await act(async () =>
			root.render(
				<I18nProvider>
					<MessageBubble
						message={{
							role: "custom",
							customType: "async-result",
							content: "<system-notice>Background job bg-7 has completed.\nBUILD_OUTPUT</system-notice>",
							details: { jobs: [{ jobId: "bg-7", type: "bash", label: "bun run build" }] },
							display: true,
							timestamp: "2026-08-20T00:00:00.000Z",
						}}
					/>
				</I18nProvider>,
			),
		);
		expect(container.textContent).toContain("bun run build");
		expect(container.textContent).toContain("Background job completed");
		const row = container.querySelector("button[aria-expanded]");
		expect(row?.getAttribute("aria-expanded")).toBe("false");
		expect(container.textContent).not.toContain("BUILD_OUTPUT");
		await act(async () => row?.dispatchEvent(new Event("click", { bubbles: true })));
		expect(row?.getAttribute("aria-expanded")).toBe("true");
		expect(container.textContent).toContain("BUILD_OUTPUT");
		await act(async () => root.unmount());
		container.remove();
	});
});

describe("MessageBubble restart notice", () => {
	const notice = (details: unknown): AgentMessage => ({
		role: "custom",
		customType: "momo-restart-jobs",
		content:
			"Momo restarted and stopped these background jobs before they finished; their results will not arrive:\n- bg_394: Watch release CI — `gh run watch 39044075209 --exit-status`\nStart again, in the background, only the jobs the work still needs.",
		details,
		display: true,
		attribution: "agent",
		timestamp: "2026-10-17T15:25:30.000Z",
	});
	const render = (message: AgentMessage) =>
		renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={message} />
			</I18nProvider>,
		);

	it("is one small muted system line: the count and the intents on hover, never a user bubble or a command", () => {
		const html = render(
			notice({
				jobs: [{ id: "bg_394", intent: "Watch release CI" }, { id: "bg_395" }],
			}),
		);
		expect(html).toContain("data-restart-jobs");
		expect(html).toContain("Re-running 2 background tasks the restart stopped");
		expect(html).toContain('title="Watch release CI"');
		expect(html).not.toContain("omp-user-bubble");
		expect(html).not.toContain("omp-user-turn");
		expect(html).not.toContain("gh run watch");
		expect(html).not.toContain("Momo restarted");
		expect(html).not.toContain("momo-restart-jobs");
	});

	it("says one task for a notice with no details, and stays hidden when the message is not displayed", () => {
		expect(render(notice(undefined))).toContain("Re-running 1 background task");
		expect(render({ ...notice(undefined), display: false })).toBe("");
	});

	it("shows revived subagents as their own muted line, alone or under the jobs line, never the notice text", () => {
		const subagents = render({
			...notice({ jobs: [], subagents: [{ id: "Release0380", intent: "v0.38.0 배포" }, { id: "Scout" }] }),
			customType: "momo-restart-subagents",
			content: "These background agents you started are working again; their results reach you as usual:",
		});
		expect(subagents).toContain("data-restart-subagents");
		expect(subagents).not.toContain("data-restart-jobs");
		expect(subagents).toContain("Continuing 2 subagents after the restart");
		expect(subagents).toContain('title="v0.38.0 배포"');
		expect(subagents).not.toContain("working again");
		expect(subagents).not.toContain("omp-user-bubble");
		const both = render(notice({ jobs: [{ id: "bg_1" }], subagents: [{ id: "Scout" }] }));
		expect(both).toContain("Re-running 1 background task the restart stopped");
		expect(both).toContain("Continuing 1 subagent after the restart");
	});

	it("shows a continued turn as its own muted line, never the notice text", () => {
		const turn = render({
			...notice({ jobs: [], turn: true }),
			customType: "momo-restart-turn",
			content: "Momo restarted while you were working and cut your turn off before it finished",
		});
		expect(turn).toContain("data-restart-turn");
		expect(turn).toContain("Continuing the work the restart cut off");
		expect(turn).not.toContain("data-restart-jobs");
		expect(turn).not.toContain("cut your turn off");
		expect(turn).not.toContain("omp-user-bubble");
	});
});

describe("MessageBubble memory recall line", () => {
	const recall = (details: unknown): AgentMessage => ({
		role: "custom",
		customType: "momo-memory-recall",
		content:
			"<memory-recall>\nNotes from this person's earlier sessions…\n1. Decision · 테일스케일로만 · decisions/remote.md\nSECRET_BODY\n</memory-recall>",
		details,
		display: true,
		attribution: "agent",
		timestamp: "2026-10-19T10:00:00.000Z",
	});
	const render = (message: AgentMessage) =>
		renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={message} />
			</I18nProvider>,
		);
	const visible = (html: string) => html.replace(/<[^>]+>/g, "");
	const items = [
		{ title: "Jev 1.14 고정", kind: "decision", path: "decisions/jev.md" },
		{ title: "테일스케일 신원으로만", kind: "conclusion", sessionId: "s1", at: "2026-10-18T10:12:00Z" },
	];

	it("is one closed line with the count and kinds; the notes' text and rows stay out until it opens", () => {
		const html = render(recall({ v: 1, items, judged: true }));
		expect(html).toContain('data-memory-recall="2"');
		expect(html).toContain('aria-expanded="false"');
		expect(visible(html)).toBe("Memory: 2 notes · Decision, Earlier conclusion");
		expect(html).not.toContain("SECRET_BODY");
		expect(html).not.toContain("data-memory-recall-item");
	});

	it("shows nothing for unreadable details or a hidden message", () => {
		expect(render(recall({ v: 2, items }))).toBe("");
		expect(render({ ...recall({ v: 1, items, judged: true }), display: false })).toBe("");
	});
});

describe("MessageBubble computer use fallback line", () => {
	// The status lines are their own chunk (MessageBubble.tsx); the app loads it in its first idle moment.
	beforeAll(() => preloadStatusLines());
	const fallback = (details: unknown): AgentMessage => ({
		role: "custom",
		customType: "momo-computer-use",
		content: "agent-desktop is not available; this session uses the built-in computer use.",
		details,
		display: true,
		attribution: "agent",
		timestamp: "2026-11-06T10:00:00.000Z",
	});
	const render = (message: AgentMessage) =>
		renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={message} />
			</I18nProvider>,
		);

	it("is one muted event row that opens to the reason, never a message bubble labelled with the custom type", () => {
		const html = render(fallback({ v: 1, reason: "missing" }));
		expect(html).toContain('data-computer-use-note="missing"');
		expect(html).toContain("so this session uses the built-in computer use.");
		expect(html).toContain('aria-expanded="false"');
		expect(html).not.toContain("momo-computer-use");
		expect(html).not.toContain("omp-user-bubble");
		expect(render({ ...fallback({ v: 1, reason: "missing" }), display: false })).toBe("");
	});
});

describe("MessageBubble noise filtering", () => {
	const at = "2026-08-02T12:00:00.000Z";

	it('renders nothing for punctuation-only text or thinking blocks (model filler like ".")', () => {
		for (const text of [".", "…", "---", " ", "***"]) {
			for (const message of [
				{ role: "assistant" as const, content: [{ type: "text" as const, text }], timestamp: at },
				{ role: "assistant" as const, content: [{ type: "thinking" as const, thinking: text }], timestamp: at },
			]) {
				expect(
					renderToStaticMarkup(
						<I18nProvider>
							<MessageBubble message={message} />
						</I18nProvider>,
					),
				).toBe("");
			}
		}
	});

	it("keeps real text, CJK, and emoji-only blocks", () => {
		for (const text of ["已修复", "Done.", "👍"]) {
			const message: AgentMessage = { role: "assistant", content: [{ type: "text", text }], timestamp: at };
			expect(
				renderToStaticMarkup(
					<I18nProvider>
						<MessageBubble message={message} />
					</I18nProvider>,
				),
			).toContain(text);
		}
	});

	it("compacts tool-only messages — no hover footer chrome", () => {
		useToolsStore.getState().hydrateMessages([assistantMessage, toolResultMessage]);
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={assistantMessage} />
			</I18nProvider>,
		);
		// The timestamp/copy/branch footer is message-level chrome a tool card
		// doesn't need (copy would copy an empty string).
		expect(html).not.toContain("Copy message text");
		expect(html).toContain("py-1.5");
	});

	it("keeps the footer on text-bearing messages", () => {
		const mixed: AgentMessage = {
			role: "assistant",
			content: [
				{ type: "text", text: "Fixed." },
				{ type: "toolCall", id: "call_mixed", name: "read", arguments: { path: "x" } },
			],
			timestamp: at,
		};
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble message={mixed} />
			</I18nProvider>,
		);
		expect(html).toContain("Fixed.");
		expect(html).toContain("Copy message text");
		expect(html).toContain("py-3");
	});

	it("keeps quote and copy on both bot messages and offers branching only in the worker pane", async () => {
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		useTabsStore.setState({
			tabs: [
				{
					id: "home",
					botChatId: "maple",
					device: "paired",
					cwd: "/bot",
					status: "ready",
					kind: "agent",
					unreadDone: false,
				},
				{ id: "worker", device: "paired", cwd: "/repo", status: "ready", kind: "agent", unreadDone: false },
			],
			activeTabId: "worker",
		});
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						{["home", "worker"].map(tabId => (
							<SessionRuntimeProvider key={tabId} runtime={{ tabId, command: vi.fn(), stores: new Map() }}>
								<div id={tabId}>
									<MessageBubble message={{ role: "user", content: "a prompt", timestamp: 1 }} />
									<MessageBubble message={{ role: "assistant", content: "an answer", timestamp: 2 }} />
								</div>
							</SessionRuntimeProvider>
						))}
					</I18nProvider>,
				);
			});
			const buttons = (id: string, label: string) =>
				container.querySelectorAll(`#${id} button[aria-label="${label}"]`);
			expect(buttons("home", translate("chat.branchFromHere"))).toHaveLength(0);
			expect(buttons("home", translate("chat.copyMessage"))).toHaveLength(2);
			expect(buttons("home", translate("addToChat.label"))).toHaveLength(2);
			expect(buttons("worker", translate("chat.branchFromHere"))).toHaveLength(2);
		} finally {
			await act(async () => root.unmount());
			container.remove();
			useTabsStore.setState({ tabs: [], activeTabId: null });
		}
	});

	it("offers branch-to-new-tab on user and assistant messages even before legacy ids are resolved", () => {
		const user: AgentMessage = {
			role: "user",
			entryId: "user-entry",
			content: [{ type: "text", text: "branch point" }],
			timestamp: at,
		};
		const assistant: AgentMessage = {
			role: "assistant",
			entryId: "assistant-entry",
			content: [{ type: "text", text: "answer" }],
			timestamp: at,
		};
		const render = (message: AgentMessage) =>
			renderToStaticMarkup(
				<I18nProvider>
					<MessageBubble message={message} />
				</I18nProvider>,
			);

		expect(render(user)).toContain("Branch to a new tab from here");
		expect(render(assistant)).toContain("Branch to a new tab from here");
		expect(render({ ...assistant, entryId: undefined })).toContain("Branch to a new tab from here");
	});

	it("uses compact chrome for expanded process details containing reasoning and tools", () => {
		const processMessage: AgentMessage = {
			role: "assistant",
			content: [
				{ type: "thinking", thinking: "Inspect first." },
				{ type: "toolCall", id: "call_process", name: "read", arguments: { path: "x" } },
			],
			timestamp: at,
		};
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble compact message={processMessage} />
			</I18nProvider>,
		);
		expect(html).toContain(">Read<");
		expect(html).not.toContain("Copy message text");
		expect(html).toContain("py-1.5");
		expect(html).toContain("omp-assistant-turn--compact");
	});

	it("uses the full-width transcript content surface for assistant output", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "assistant",
						content: [{ type: "text", text: "A long answer that must follow the transcript reading measure." }],
						timestamp: at,
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain('class="omp-transcript-content min-w-0"');
		expect(html).not.toContain('class="min-w-0 flex-1"');
	});

	it("renders a user stop as a neutral note, never an error card", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "assistant",
						content: [{ type: "text", text: "Partial answer" }],
						stopReason: "error",
						errorMessage: "Request was aborted",
						timestamp: at,
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("omp-turn-stopped");
		expect(html).toContain("Stopped");
		expect(html).not.toContain("omp-message-error");
		expect(html).not.toContain('role="alert"');
	});

	it("shows no notice for stock's silent abort, like stock", () => {
		const silent = (content: AgentMessage["content"]) =>
			renderToStaticMarkup(
				<I18nProvider>
					<MessageBubble
						message={{
							role: "assistant",
							content,
							stopReason: "aborted",
							errorMessage: "__omp.silent_abort__",
							timestamp: at,
						}}
					/>
				</I18nProvider>,
			);
		expect(silent([])).toBe("");
		const html = silent([{ type: "text", text: "Plan ready for review" }]);
		expect(html).toContain("Plan ready for review");
		expect(html).not.toContain("omp-turn-stopped");
		expect(html).not.toContain('role="alert"');
	});

	it("explains a failure in plain words with recovery actions and keeps the raw text as detail", async () => {
		const container = document.createElement("div");
		document.body.append(container);
		const root = createRoot(container);
		await act(async () =>
			root.render(
				<I18nProvider>
					<MessageBubble
						message={{
							role: "assistant",
							content: [],
							stopReason: "error",
							errorMessage: "Unable to connect. Is the computer able to access the url?",
							timestamp: at,
						}}
					/>
				</I18nProvider>,
			),
		);
		const html = container.innerHTML;
		expect(html).toContain("omp-message-error");
		expect(html).toContain("Can't connect");
		expect(html).toContain("Try again");
		expect(html).toContain("Open providers");
		// Orca's details disclosure: a native <details>, closed until asked for, its summary the one control.
		const detail = container.querySelector(".omp-message-error-detail");
		expect(detail?.tagName.toLowerCase()).toBe("details");
		expect(detail?.hasAttribute("open")).toBe(false);
		expect(detail?.querySelector("summary")?.textContent).toContain("Details");
		expect(detail?.querySelector("pre")?.textContent).toContain(
			"Unable to connect. Is the computer able to access the url?",
		);
		await act(async () => root.unmount());
		container.remove();
	});

	it("offers compaction for a context overflow", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "assistant",
						content: [],
						stopReason: "error",
						errorMessage: "Prompt is too long: Provided 8,464 tokens, but the maximum allowed is 8,192.",
						timestamp: at,
					}}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("Compact context");
		expect(html).toContain("Change model");
	});

	it("keeps an idle user turn exactly its text: no author label, actions overlaid", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{ role: "user", content: [{ type: "text", text: "Fix the build" }], timestamp: at }}
				/>
			</I18nProvider>,
		);
		expect(html).toContain("omp-user-bubble");
		expect(html).not.toContain(">You<");
		expect(html).toContain("omp-user-actions");
		expect(html).toContain("Copy message text");
	});
});

describe("MessageBubble on a touch screen", () => {
	afterEach(() => {
		delete document.documentElement.dataset.platform;
		Object.assign(window, { matchMedia: undefined });
		resetShellModeForTests();
	});

	// Reported on v0.35.1: a scroll-stop tap under a tapped prompt hit its revealed Branch button and opened a
	// branch tab nobody asked for. On touch Branch sits in the row's ⋯ menu, never directly under a tap.
	it.each([false, true])("offers Branch only in the ⋯ menu and only outside bot Home (bot: %s)", async bot => {
		document.documentElement.dataset.platform = "web";
		Object.assign(window, {
			matchMedia: (query: string) => ({
				matches: query === TOUCH_QUERY,
				addEventListener: () => {},
				removeEventListener: () => {},
			}),
		});
		resetShellModeForTests();
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		useTabsStore.setState({
			activeTabId: "touch",
			tabs: [
				{
					id: "touch",
					botChatId: bot ? "maple" : undefined,
					cwd: "/repo",
					status: "ready",
					kind: "agent",
					unreadDone: false,
				},
			],
		});
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<SessionRuntimeProvider runtime={{ tabId: "touch", command: vi.fn(), stores: new Map() }}>
							<MessageBubble message={{ role: "user", content: "a prompt", timestamp: 1 }} />
						</SessionRuntimeProvider>
					</I18nProvider>,
				);
			});
			expect(container.querySelector("button[aria-label='Branch to a new tab from here']")).toBeNull();
			const more = container.querySelector<HTMLButtonElement>(".omp-message-actions button[aria-haspopup='menu']");
			expect(more?.getAttribute("aria-label")).toBe("More");
			await act(async () => more?.click());
			const labels = [...document.querySelectorAll("[data-menu-item]")].map(item => item.textContent);
			expect(labels).toContain(translate("addToChat.label"));
			expect(labels.includes(translate("chat.branchFromHere"))).toBe(!bot);
		} finally {
			await act(async () => root.unmount());
			container.remove();
			useTabsStore.setState({ tabs: [], activeTabId: null });
		}
	});
});

describe("MessageBubble long prompts", () => {
	it("folds a long prompt under Show full message, opens it, and leaves a short one whole", async () => {
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		const long = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`).join("\n");
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "user", content: long, timestamp: 77 }} />
						<MessageBubble message={{ role: "user", content: "short prompt", timestamp: 78 }} />
					</I18nProvider>,
				);
			});
			expect(container.querySelectorAll("[data-prompt-folded]")).toHaveLength(1);
			const toggle = container.querySelector<HTMLButtonElement>("[data-prompt-fold-toggle]");
			expect(toggle?.textContent).toBe("Show full message");
			expect(toggle?.getAttribute("aria-expanded")).toBe("false");
			await act(async () => toggle?.dispatchEvent(new Event("click", { bubbles: true })));
			expect(container.querySelector("[data-prompt-folded]")).toBeNull();
			expect(toggle?.textContent).toBe("Show less");
			expect(container.querySelectorAll("[data-prompt-fold-toggle]")).toHaveLength(1);
			// Virtualization removes the row while it is outside the viewport.
			await act(async () => root.render(null));
			await act(async () =>
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "user", content: long, timestamp: 77 }} />
						<MessageBubble message={{ role: "user", id: "other", content: long, timestamp: 77 }} />
					</I18nProvider>,
				),
			);
			expect([...container.querySelectorAll("[data-prompt-fold-toggle]")].map(button => button.textContent)).toEqual(
				["Show less", "Show full message"],
			);
		} finally {
			await act(async () => root.unmount());
			container.remove();
		}
	});
});

describe("MessageBubble long prompts and find (round 4 P2-6)", () => {
	it("says the fold is open while Find opened it, and folds it back on Show less", async () => {
		const { setFindQuery } = await import("./viewport/find-query");
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		const long = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`).join("\n");
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "user", content: long, timestamp: 79 }} />
					</I18nProvider>,
				);
			});
			await act(async () => setFindQuery(null, "line 11"));
			expect(container.querySelector("[data-prompt-folded]")).toBeNull();
			const toggle = container.querySelector<HTMLButtonElement>("[data-prompt-fold-toggle]");
			expect(toggle?.getAttribute("aria-expanded")).toBe("true");
			expect(toggle?.textContent).toBe("Show less");
			await act(async () => toggle?.dispatchEvent(new Event("click", { bubbles: true })));
			expect(container.querySelector("[data-prompt-folded]")).not.toBeNull();
			expect(toggle?.getAttribute("aria-expanded")).toBe("false");
		} finally {
			setFindQuery(null, "");
			await act(async () => root.unmount());
			container.remove();
		}
	});
});

describe("MessageBubble long prompts and find: the bar's matching", () => {
	it("opens a fold exactly where the bar counts a match: shown words, any case fold", async () => {
		const { setFindQuery } = await import("./viewport/find-query");
		const { countOccurrences } = await import("./viewport/transcript-find");
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		const filler = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`).join("\n");
		const long = `${filler}\n**mixed** phrase ΟΔΟΣ`;
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "user", content: long, timestamp: 80 }} />
					</I18nProvider>,
				);
			});
			for (const query of ["mixed phrase", "οδοσ"]) {
				expect(countOccurrences("mixed phrase ΟΔΟΣ", query)).toBe(1);
				await act(async () => setFindQuery(null, query));
				expect(container.querySelector("[data-prompt-folded]"), query).toBeNull();
				await act(async () => setFindQuery(null, ""));
				expect(container.querySelector("[data-prompt-folded]"), query).not.toBeNull();
			}
			// Only the Markdown syntax matches: the bar counts nothing, so the fold stays shut.
			await act(async () => setFindQuery(null, "**mixed"));
			expect(container.querySelector("[data-prompt-folded]")).not.toBeNull();
		} finally {
			setFindQuery(null, "");
			await act(async () => root.unmount());
			container.remove();
		}
	});
});

describe("MessageBubble long prompts and find: a failure stays inside find", () => {
	it("keeps the prompt on screen, folded, when matching it throws (round 5 F1)", async () => {
		const { setFindQuery } = await import("./viewport/find-query");
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		const long = Array.from({ length: 12 }, (_, i) => `line ${i + 1}`).join("\n");
		const original = String.prototype.normalize;
		const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<MessageBubble message={{ role: "user", content: long, timestamp: 81 }} />
					</I18nProvider>,
				);
			});
			// Find normalises the text it compares (find-match.ts): make exactly that throw.
			const lower = vi.spyOn(String.prototype, "normalize").mockImplementation(function (
				this: string,
				form?: string,
			) {
				if (this.length <= 2) throw new Error("injected find failure");
				return original.call(this, form);
			});
			try {
				await act(async () => setFindQuery(null, "line 11"));
			} finally {
				lower.mockRestore();
			}
			expect(container.textContent).toContain("line 1");
			expect(container.querySelector("[data-prompt-folded]")).not.toBeNull();
		} finally {
			warn.mockRestore();
			setFindQuery(null, "");
			await act(async () => root.unmount());
			container.remove();
		}
	});
});

describe("MessageBubble attached images", () => {
	it("draws attached bytes and shows a collected blob or empty data as a chip, never a broken data URL", () => {
		const html = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "user",
						content: [
							{ type: "text", text: "Look at these" },
							{ type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" },
							// Stock left the reference: its blob is gone from the store.
							{ type: "image", data: `blob:sha256:${"0".repeat(64)}`, mimeType: "image/png" },
							{ type: "image", data: "", mimeType: "image/png" },
						],
						timestamp: "2026-08-02T12:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		const sources = [...html.matchAll(/<img[^>]*src="([^"]*)"/g)].map(match => match[1]);
		expect(sources).toEqual(["data:image/png;base64,iVBORw0KGgo="]);
		expect(html).not.toContain("blob:sha256:");
		expect(html.match(/data-image-unavailable/g)).toHaveLength(2);
	});
});

describe("MessageBubble Wave C dividers and action toolbar", () => {
	it("frames compaction and branch summaries with centered DividerRow separators", () => {
		const compactionHtml = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "compactionSummary",
						shortSummary: "Kept active work.",
						summary: "Full details.",
						timestamp: "2026-08-20T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(compactionHtml).toContain('role="separator"');
		expect(compactionHtml).toContain("data-divider-row");

		const branchHtml = renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble
					message={{
						role: "branchSummary",
						summary: "Branched cleanly.",
						timestamp: "2026-08-20T00:00:00.000Z",
					}}
				/>
			</I18nProvider>,
		);
		expect(branchHtml).toContain('role="separator"');
		expect(branchHtml).toContain("Branch summary");
	});

	it("renders a keyboard-roving toolbar inside MessageActions", async () => {
		const container = document.createElement("div");
		document.body.appendChild(container);
		const root = createRoot(container);
		const focused: Element[] = [];
		const origFocus = HTMLElement.prototype.focus;
		Object.defineProperty(HTMLElement.prototype, "focus", {
			configurable: true,
			value(this: HTMLElement) {
				focused.push(this);
			},
		});
		try {
			await act(async () => {
				root.render(
					<I18nProvider>
						<MessageBubble
							message={{
								role: "assistant",
								content: [{ type: "text", text: "Hello from Wave C" }],
								timestamp: 1000,
							}}
						/>
					</I18nProvider>,
				);
			});
			const toolbar = container.querySelector<HTMLElement>(".omp-message-actions-tray[role='toolbar']");
			expect(toolbar).not.toBeNull();
			const buttons = Array.from(toolbar?.querySelectorAll<HTMLButtonElement>("button") ?? []);
			expect(buttons.length).toBeGreaterThanOrEqual(2);
			const reactProps = Object.entries(toolbar as unknown as Record<string, unknown>).find(([key]) =>
				key.startsWith("__reactProps"),
			)?.[1] as { onKeyDown: (event: unknown) => void };
			await act(async () => {
				reactProps.onKeyDown({
					key: "ArrowRight",
					target: buttons[0],
					currentTarget: toolbar,
					preventDefault: () => {},
				});
			});
			expect(focused.at(-1)).toBe(buttons[1]);
		} finally {
			Object.defineProperty(HTMLElement.prototype, "focus", { configurable: true, value: origFocus });
			await act(async () => root.unmount());
			container.remove();
		}
	});
});

describe("MessageBubble latest response (Orca's assistant row)", () => {
	const reply = (text: string): AgentMessage => ({
		role: "assistant",
		content: [{ type: "text", text }],
		stopReason: "stop",
		timestamp: "2026-11-06T10:00:00.000Z",
	});
	const html = (latestResponse: boolean) =>
		renderToStaticMarkup(
			<I18nProvider>
				<MessageBubble latestResponse={latestResponse} message={reply("Done.")} />
			</I18nProvider>,
		);

	it("keeps the newest reply's actions in view and leaves earlier ones to hover", () => {
		expect(html(true)).toContain("data-latest-response");
		expect(html(false)).not.toContain("data-latest-response");
	});

	it("marks the turn only where a row follows the newest reply's actions (#88)", () => {
		const turn = (latestResponse: boolean, actionsFollowed: boolean) =>
			renderToStaticMarkup(
				<I18nProvider>
					<MessageBubble
						actionsFollowed={actionsFollowed}
						latestResponse={latestResponse}
						message={reply("Done.")}
					/>
				</I18nProvider>,
			);
		expect(turn(true, true)).toContain("data-actions-followed");
		// The transcript's last row keeps its tight foot; an earlier reply's row shows on hover and must move nothing.
		expect(turn(true, false)).not.toContain("data-actions-followed");
		expect(turn(false, true)).not.toContain("data-actions-followed");
	});
});
