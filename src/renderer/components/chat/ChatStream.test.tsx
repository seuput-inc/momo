import { elementScroll, Virtualizer } from "@tanstack/react-virtual";
import { describe, expect, it } from "vitest";
import type { AgentMessage } from "../../../shared/rpc-types";
import type { TodoSnapshot } from "../../stores/todo";
import {
	buildConversationAnchors,
	buildHistoryRowKeys,
	buildHistoryRows,
	buildTimelineMarkers,
	buildTranscriptRowKeys,
	claimRowEntrances,
	conversationReadingRowIndex,
	createRowEntranceState,
	findConversationAnchorIndex,
	hasStreamingTranscriptContent,
	isTranscriptAtLiveEdge,
	LIVE_EDGE_SLACK_PX,
	liveWorkTail,
	mergeTodoSnapshots,
	nextTranscriptIdentity,
	ROW_ENTRANCE_TAIL_ROWS,
	scrollTranscriptToTail,
	shouldRePinTranscript,
	shouldSuppressTranscriptContextMenu,
} from "./ChatStream";

const at = "2026-08-05T04:00:00.000Z";

function assistant(content: AgentMessage["content"]): AgentMessage {
	return { role: "assistant", content, timestamp: at };
}

function toolResult(toolCallId: string, isError = false): AgentMessage {
	return {
		role: "toolResult",
		toolCallId,
		toolName: "test",
		content: [{ type: "text", text: "result" }],
		isError,
		timestamp: at,
	};
}

const toolRun: AgentMessage[] = [
	assistant([
		{ type: "text", text: "." },
		{ type: "toolCall", id: "call-read", name: "read", arguments: { path: "src/a.ts" } },
	]),
	toolResult("call-read"),
	assistant([{ type: "toolCall", id: "call-write", name: "write", arguments: { path: "src/a.ts" } }]),
	toolResult("call-write"),
	assistant([{ type: "text", text: "Implemented and verified." }]),
];

describe("compact transcript rows", () => {
	it("folds consecutive tool work into one process row and keeps the final answer visible", () => {
		const rows = buildHistoryRows(toolRun, "compact");
		expect(rows.map(row => row.kind)).toEqual(["process", "message"]);

		const process = rows[0];
		if (process?.kind !== "process") throw new Error("process row missing");
		expect(process.stepCount).toBe(2);
		expect(process.toolNames).toEqual(["read", "write"]);
		expect(process.messages).toHaveLength(2);

		const answer = rows[1];
		if (answer?.kind !== "message") throw new Error("final answer row missing");
		expect(answer.message.content).toEqual([{ type: "text", text: "Implemented and verified." }]);
	});

	it("suppresses default WebKit transcript context menu only in production native desktop WebKit while keeping paired web Copy, Momo menus, and dev builds intact (P2-5 / P2-7)", () => {
		expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: null }, true, true)).toBe(true);
		// Paired web page (or non-WebKit surface): keep browser's Copy context menu working!
		expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: null }, true, false)).toBe(false);
		expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: null }, false, true)).toBe(false);
		expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: true, target: null }, true, true)).toBe(false);
		const editable = { closest: (sel: string) => (sel.includes("textarea") ? {} : null) } as unknown as EventTarget;
		expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: editable }, true, true)).toBe(
			false,
		);
		// Verify default platform detection distinguishes `darwin` vs `web`:
		const prevDocument = globalThis.document;
		const dataset: Record<string, string | undefined> = { platform: "web" };
		Object.defineProperty(globalThis, "document", {
			configurable: true,
			writable: true,
			value: { documentElement: { dataset } },
		});
		try {
			expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: null }, true)).toBe(false);
			dataset.platform = "darwin";
			expect(shouldSuppressTranscriptContextMenu({ defaultPrevented: false, target: null }, true)).toBe(true);
		} finally {
			if (prevDocument === undefined) {
				Reflect.deleteProperty(globalThis, "document");
			} else {
				Object.defineProperty(globalThis, "document", {
					configurable: true,
					writable: true,
					value: prevDocument,
				});
			}
		}
	});

	it("marks a run the user stopped from stock's aborted reply that follows it", () => {
		// Stock's reply to a user stop: no content, stopReason aborted, and an error message.
		const stopped: AgentMessage = {
			role: "assistant",
			content: [],
			stopReason: "aborted",
			errorMessage: "Request was aborted",
			timestamp: 9,
		};
		const rows = buildHistoryRows([...toolRun.slice(0, -1), stopped], "compact");
		expect(rows[0]?.kind === "process" && rows[0].stoppedAt).toBe(9);
		const finished = buildHistoryRows(toolRun, "compact");
		expect(finished[0]?.kind === "process" && finished[0].stoppedAt).toBeUndefined();
	});

	it("splits final reasoning from final text so only the answer stays outside the process row", () => {
		const rows = buildHistoryRows(
			[
				assistant([
					{ type: "thinking", thinking: "Check the boundary first." },
					{ type: "text", text: "The public answer." },
				]),
			],
			"compact",
		);
		expect(rows.map(row => row.kind)).toEqual(["process", "message"]);

		const process = rows[0];
		const answer = rows[1];
		if (process?.kind !== "process" || answer?.kind !== "message") throw new Error("split rows missing");
		expect(process.stepCount).toBe(1);
		expect(process.messages[0]?.content).toEqual([{ type: "thinking", thinking: "Check the boundary first." }]);
		expect(answer.message.content).toEqual([{ type: "text", text: "The public answer." }]);
	});

	it("omits punctuation filler instead of allocating an invisible virtual row", () => {
		expect(
			buildHistoryRows(
				[
					assistant([
						{ type: "thinking", thinking: "." },
						{ type: "text", text: "." },
					]),
				],
				"compact",
			),
		).toEqual([]);
	});

	it("keeps what a reply writes beside its calls in the chat, under the card holding those calls", () => {
		const rows = buildHistoryRows(
			[
				assistant([
					{ type: "text", text: "." },
					{ type: "toolCall", id: "call-check", name: "bash", arguments: { command: "bun check" } },
				]),
				assistant([
					{ type: "thinking", thinking: "The checks passed; tell them the plan." },
					{ type: "text", text: "Checks pass. Next I build and launch the audit; about five minutes." },
					{ type: "toolCall", id: "call-build", name: "bash", arguments: { command: "bun run build" } },
				]),
				{
					role: "custom",
					customType: "async-result",
					content: "<system-notice>Background job bg-1 has completed.\npassed</system-notice>",
					details: { jobs: [{ jobId: "bg-1", type: "bash", label: "tests" }] },
					display: true,
					timestamp: "2026-08-05T04:00:02.000Z",
				},
				{
					...assistant([{ type: "toolCall", id: "call-launch", name: "hub", arguments: { name: "gui-final" } }]),
					timestamp: "2026-08-05T04:00:03.000Z",
				},
				{ ...assistant([{ type: "text", text: "Launched." }]), timestamp: "2026-08-05T04:00:04.000Z" },
			],
			"compact",
		);

		expect(rows.map(row => row.kind)).toEqual(["process", "message", "process", "message"]);
		const [before, narration, after, answer] = rows;
		if (before?.kind !== "process" || narration?.kind !== "message" || after?.kind !== "process")
			throw new Error("rows missing");
		// The card above the text holds the calls of the message that wrote it, and its thinking.
		expect(before.toolCallIds).toEqual(["call-check", "call-build"]);
		expect(before.stepCount).toBe(3);
		expect(narration.message.content).toEqual([
			{ type: "text", text: "Checks pass. Next I build and launch the audit; about five minutes." },
		]);
		// A job note arriving after the text still joins the run it interrupted.
		expect(before.notes).toEqual([expect.objectContaining({ customType: "async-result" })]);
		expect(after.toolCallIds).toEqual(["call-launch"]);
		expect(answer?.kind === "message" && answer.message.content).toEqual([{ type: "text", text: "Launched." }]);
		// While the text's calls run the card above it stays live; the next reply's work starts under the text.
		const running = rows.slice(0, 2);
		expect(liveWorkTail(running, true, false)).toEqual({ liveTail: true, lastWorkRow: 0 });
		expect(liveWorkTail(running, true, true).liveTail).toBe(false);
	});

	it("draws an a2ui view in the chat, its own row under the card and the text, with no copy left in the card", () => {
		const view = { type: "toolCall" as const, id: "call-view", name: "a2ui", arguments: { messages: [] } };
		const rows = buildHistoryRows(
			[
				assistant([
					{ type: "thinking", thinking: "Show them the numbers." },
					{ type: "text", text: "Here is the week." },
					{ type: "toolCall", id: "call-read", name: "read", arguments: { path: "stats.json" } },
					view,
				]),
				{ ...assistant([view]), timestamp: "2026-08-05T04:00:02.000Z" },
				{ ...assistant([{ type: "text", text: "Done." }]), timestamp: "2026-08-05T04:00:03.000Z" },
			],
			"compact",
		);
		expect(rows.map(row => row.kind)).toEqual(["process", "message", "message", "message", "message"]);
		const [card, text, first, second] = rows;
		if (card?.kind !== "process" || text?.kind !== "message" || first?.kind !== "message") {
			throw new Error("rows missing");
		}
		expect(card.toolCallIds).toEqual(["call-read"]);
		expect(text.message.content).toEqual([{ type: "text", text: "Here is the week." }]);
		expect(first.message.content).toEqual([view]);
		// A message holding only views opens no empty card.
		expect(second?.kind === "message" && second.message.content).toEqual([view]);
	});

	it("draws non-OMP MCP and Direct API momo_a2ui calls in their own chat row just like a2ui", () => {
		for (const toolName of ["momo_a2ui", "mcp_momo_momo_a2ui", "mcp__momo__momo_a2ui", "momo/momo_a2ui"]) {
			const view = {
				type: "toolCall" as const,
				id: `call-${toolName}`,
				name: toolName,
				arguments: { messages: [] },
			};
			const rows = buildHistoryRows(
				[assistant([{ type: "toolCall", id: "call-read", name: "read", arguments: { path: "a.ts" } }, view])],
				"compact",
			);
			expect(
				rows.map(row => row.kind),
				toolName,
			).toEqual(["process", "message"]);
			const [card, row] = rows;
			if (card?.kind !== "process" || row?.kind !== "message") throw new Error(`rows missing for ${toolName}`);
			expect(card.toolCallIds).toEqual(["call-read"]);
			expect(row.message.content).toEqual([view]);
		}
	});

	// What omp 18.18.6 recorded when the owner's steers went unanswered on screen (10 Nov 2026): the reply to the person
	// as a narration thinking block (pi-ai `ThinkingContent.narration`) beside plain reasoning and the calls, no text.
	const narrated = (id: string, timestamp: string): AgentMessage => ({
		...assistant([
			{ type: "thinking", thinking: "The person wants CI timing too; split it." },
			{ type: "thinking", thinking: "CI 시간도 같이 볼게요. 먼저 작업을 나눠요.", narration: true },
			{ type: "toolCall", id, name: "bash", arguments: { command: "bun run ci:split" } },
		]),
		timestamp,
	});
	const steer: AgentMessage = {
		role: "user",
		content: [{ type: "text", text: "CI 시간도 봐줘" }],
		steering: true,
		timestamp: "2026-08-05T04:00:01.000Z",
	};
	const answerRow = {
		kind: "message",
		inRun: true,
		message: expect.objectContaining({
			content: [{ type: "text", text: "CI 시간도 같이 볼게요. 먼저 작업을 나눠요." }],
		}),
	};

	it("shows a reply's narration thinking in the chat under its calls' card, never as a step of that card", () => {
		const rows = buildHistoryRows(
			[narrated("call-split", "2026-08-05T04:00:02.000Z"), toolResult("call-split")],
			"compact",
		);
		expect(rows.map(row => row.kind)).toEqual(["process", "message"]);
		const [card, answer] = rows;
		if (card?.kind !== "process") throw new Error("card missing");
		// The plain reasoning and the call stay in the card; the narration is not a third step.
		expect(card.stepCount).toBe(2);
		expect(card.messages.flatMap(message => (Array.isArray(message.content) ? message.content : []))).toEqual([
			{ type: "thinking", thinking: "The person wants CI timing too; split it." },
			expect.objectContaining({ type: "toolCall", id: "call-split" }),
		]);
		expect(answer).toEqual(answerRow);
	});

	it("answers a steer in the chat: the steer, the answering reply's narration, then the card of its calls", () => {
		const rows = buildHistoryRows(
			[
				assistant([{ type: "toolCall", id: "call-check", name: "bash", arguments: { command: "bun check" } }]),
				toolResult("call-check"),
				steer,
				narrated("call-split", "2026-08-05T04:00:02.000Z"),
				toolResult("call-split"),
				{ ...assistant([{ type: "text", text: "Split." }]), timestamp: "2026-08-05T04:00:04.000Z" },
			],
			"compact",
		);
		expect(rows.map(row => row.kind)).toEqual(["process", "message", "message", "process", "message"]);
		expect(rows[1]).toEqual({ kind: "message", message: steer, inRun: true });
		expect(rows[2]).toEqual(answerRow);
		const card = rows[3];
		if (card?.kind !== "process") throw new Error("card missing");
		// The plain reasoning and the call start the card under the answer.
		expect(card.toolCallIds).toEqual(["call-split"]);
		expect(card.stepCount).toBe(2);
	});

	it("reads a reply of plain reasoning and narration thinking alone as the reply that ends the work", () => {
		const rows = buildHistoryRows(
			[
				assistant([{ type: "toolCall", id: "call-check", name: "bash", arguments: { command: "bun check" } }]),
				toolResult("call-check"),
				assistant([
					{ type: "thinking", thinking: "Checks pass." },
					{ type: "thinking", thinking: "다 통과했어요.", narration: true },
				]),
			],
			"compact",
		);
		expect(rows.map(row => row.kind)).toEqual(["process", "message"]);
		expect(rows[0]?.kind === "process" && rows[0].stepCount).toBe(2);
		expect(rows[1]).toEqual({
			kind: "message",
			message: expect.objectContaining({ content: [{ type: "text", text: "다 통과했어요." }] }),
		});
	});
});

describe("full transcript rows", () => {
	it("moves an opening assistant emoji onto the preceding user message", () => {
		const rows = buildHistoryRows(
			[
				{ role: "user", content: [{ type: "text", text: "Ship it?" }], timestamp: at },
				assistant([{ type: "text", text: "👍\nShipped." }]),
			],
			"full",
		);

		expect(rows).toHaveLength(2);
		const user = rows[0];
		const reply = rows[1];
		if (user?.kind !== "message" || reply?.kind !== "message") throw new Error("reaction rows missing");
		expect(user.reaction).toBe("👍");
		expect(reply.message.content).toEqual([{ type: "text", text: "Shipped." }]);
	});

	it("preserves an earlier failure after the user starts another turn", () => {
		const rows = buildHistoryRows(
			[
				{ ...assistant([{ type: "text", text: "Partial reply" }]), errorMessage: "network disconnected" },
				{ role: "user", content: [{ type: "text", text: "Try again" }], timestamp: at },
			],
			"full",
		);

		expect(rows).toHaveLength(2);
		const failed = rows[0];
		if (failed?.kind !== "message") throw new Error("partial reply row missing");
		expect(failed.message.errorMessage).toBe("network disconnected");
		expect(failed.message.content).toEqual([{ type: "text", text: "Partial reply" }]);
	});

	it("keeps individual process messages but removes standalone tool-result transport rows", () => {
		const rows = buildHistoryRows(toolRun, "full");
		expect(rows.map(row => row.kind)).toEqual(["message", "message", "message"]);
		for (const row of rows) {
			if (row.kind !== "message") throw new Error("full mode unexpectedly folded a process row");
			expect(row.message.role).toBe("assistant");
		}
	});

	it("renders one marker per narrated phase and aggregates continuation tool state", () => {
		const phaseRows = buildHistoryRows(
			[
				assistant([
					{ type: "text", text: "Validate the updater." },
					{ type: "toolCall", id: "call-check", name: "bash", arguments: { command: "bun check" } },
				]),
				assistant([
					{ type: "text", text: "." },
					{ type: "toolCall", id: "call-format", name: "bash", arguments: { command: "bun format" } },
				]),
				assistant([
					{ type: "thinking", thinking: "The checks passed; launch the audit build." },
					{ type: "text", text: "Launch the audit build." },
					{ type: "toolCall", id: "call-build", name: "bash", arguments: { command: "bun run build" } },
				]),
				assistant([
					{ type: "text", text: "." },
					{ type: "toolCall", id: "call-hub", name: "hub", arguments: { name: "gui-final" } },
				]),
				assistant([
					{ type: "text", text: "." },
					{ type: "toolCall", id: "call-write", name: "write", arguments: { path: "xd://browser" } },
				]),
				{ role: "custom", customType: "launch-completion", content: "gui-final exited with code 0", timestamp: at },
			],
			"full",
		);

		const markers = buildTimelineMarkers(phaseRows);
		expect(markers.map(marker => marker?.state ?? null)).toEqual(["done", null, "done", null, null, "launch"]);
		expect(markers[0]?.toolIds).toEqual(["call-check", "call-format"]);
		expect(markers[2]?.toolIds).toEqual(["call-build", "call-hub", "call-write"]);
	});
});

describe("streaming transcript visibility", () => {
	const shell = assistant([]);

	it("does not allocate a blank row for punctuation-only deltas", () => {
		expect(hasStreamingTranscriptContent(shell, ".", "…", new Map())).toBe(false);
	});

	it("does not allocate a row for repeated quiet markers in deltas or a full message", () => {
		const text = "NO_REPLY\n\nNO_REPLY";
		expect(hasStreamingTranscriptContent(shell, text, "", new Map())).toBe(false);
		expect(hasStreamingTranscriptContent(assistant([{ type: "text", text }]), "", "", new Map())).toBe(false);
	});

	it("shows a tool-only turn as soon as its live tool starts", () => {
		expect(
			hasStreamingTranscriptContent(
				shell,
				"",
				"",
				new Map([
					[
						"call-read",
						{
							toolName: "read",
							args: { path: "src/a.ts" },
							status: "running",
							streamingArgs: "",
							result: null,
							isError: false,
							startTime: Date.parse(at),
							endTime: null,
						},
					],
				]),
			),
		).toBe(true);
	});
});

describe("virtual transcript identity", () => {
	it("keeps tail following across layout slack and releases on a real scroll-up", () => {
		expect(isTranscriptAtLiveEdge({ scrollHeight: 1000, scrollTop: 800, clientHeight: 200 })).toBe(true);
		// Row re-measurement and fractional scrollTop leave a few pixels under the
		// last row; that gap must not read as "the user scrolled away".
		expect(isTranscriptAtLiveEdge({ scrollHeight: 1000, scrollTop: 790, clientHeight: 200 })).toBe(true);
		expect(
			isTranscriptAtLiveEdge({ scrollHeight: 1000, scrollTop: 800 - LIVE_EDGE_SLACK_PX, clientHeight: 200 }),
		).toBe(false);
		expect(isTranscriptAtLiveEdge({ scrollHeight: 1000, scrollTop: 600, clientHeight: 200 })).toBe(false);
	});

	it("hands the tail back only to a gesture that moved toward it", () => {
		// A tail-follow write that slips into the same frame as an upward gesture
		// leaves the viewport at the live edge. Reading that position as intent clears
		// the gesture latch, so every later append follows and the view the reader just
		// took is lost for the rest of the run.
		expect(shouldRePinTranscript(false, true)).toBe(false);
		expect(shouldRePinTranscript(null, true)).toBe(false);
		// Dragging or flicking to the very bottom re-engages when the gesture ends,
		// not from a position the system itself produced.
		expect(shouldRePinTranscript(true, true)).toBe(true);
		// Toward the tail is not yet on it.
		expect(shouldRePinTranscript(true, false)).toBe(false);
		expect(shouldRePinTranscript(false, false)).toBe(false);
	});

	it("never drags a reader who scrolled up back to the tail after a follow write", () => {
		// A real virtualizer over a fake scroll element: frames run only when flushed,
		// so a wheel can land between the follow write and its reconcile pass.
		const frames: FrameRequestCallback[] = [];
		const flushFrame = () => {
			for (const frame of frames.splice(0)) frame(0);
		};
		let reportOffset: (offset: number, isScrolling: boolean) => void = () => {};
		const transcript = {
			ownerDocument: {
				defaultView: {
					requestAnimationFrame: (frame: FrameRequestCallback) => frames.push(frame),
					cancelAnimationFrame: () => {},
				},
			},
			scrollHeight: 1000,
			clientHeight: 200,
			scrollTop: 800,
			scrollTo({ top = 0 }: ScrollToOptions) {
				transcript.scrollTop = Math.min(top, transcript.scrollHeight - transcript.clientHeight);
				reportOffset(transcript.scrollTop, false);
			},
		};
		// The fake only implements what the virtualizer reads from its scroll element.
		const scrollElement = transcript as unknown as HTMLElement;
		const virtualizer = new Virtualizer<HTMLElement, Element>({
			count: 1,
			estimateSize: () => 1000,
			getScrollElement: () => scrollElement,
			scrollToFn: elementScroll,
			observeElementRect: (_instance, report) => {
				report({ width: 800, height: transcript.clientHeight });
			},
			observeElementOffset: (_instance, report) => {
				reportOffset = report;
				report(transcript.scrollTop, false);
			},
		});
		virtualizer._willUpdate();

		// The streaming row grows and the follower takes the tail.
		transcript.scrollHeight = 1100;
		scrollTranscriptToTail(virtualizer, transcript);
		expect(transcript.scrollTop).toBe(900);

		// The reader wheels up before the next frame, and the stream keeps growing.
		transcript.scrollTop = 300;
		reportOffset(300, true);
		for (let chunk = 0; chunk < 4; chunk++) {
			transcript.scrollHeight += 100;
			flushFrame();
		}
		expect(transcript.scrollTop).toBe(300);
	});

	it("keeps an empty wire message anchored when a tool call finalizes it", () => {
		const message: AgentMessage = {
			role: "assistant",
			content: [],
			timestamp: at,
		};

		const liveKey = buildTranscriptRowKeys([{ kind: "streaming", message }]);
		const finalized: AgentMessage = {
			...message,
			entryId: "persisted-tool",
			content: [{ type: "toolCall", id: "call-finalized", name: "read", arguments: { path: "src/a.ts" } }],
		};
		const finalizedKey = buildHistoryRowKeys(buildHistoryRows([finalized], "full"));

		expect(liveKey).toEqual(finalizedKey);
	});

	it("keeps an expanded live phase separate when compact history absorbs it", () => {
		const first: AgentMessage = {
			role: "assistant",
			timestamp: 1,
			content: [{ type: "thinking", thinking: "First phase" }],
		};
		const next: AgentMessage = {
			role: "assistant",
			timestamp: 2,
			content: [{ type: "thinking", thinking: "Next phase" }],
		};
		const [expandedKey] = buildTranscriptRowKeys([{ kind: "streaming", message: next }]);
		expect(buildHistoryRows([first, next], "compact")).toHaveLength(1);
		const rows = buildHistoryRows([first, next], "compact", new Set([expandedKey]));
		expect(buildHistoryRowKeys(rows)).toContain(expandedKey);
		expect(rows).toHaveLength(2);
	});

	it("anchors compact finalization to the first row produced from the live assistant", () => {
		const cases: AgentMessage[] = [
			{
				id: "assistant-thinking",
				role: "assistant",
				content: [
					{ type: "thinking", thinking: "Inspect the boundary." },
					{ type: "text", text: "Final answer" },
				],
				timestamp: at,
			},
			{
				id: "assistant-tool",
				role: "assistant",
				content: [{ type: "toolCall", id: "call-compact", name: "read", arguments: { path: "src/a.ts" } }],
				timestamp: at,
			},
		];

		for (const message of cases) {
			const [liveKey] = buildTranscriptRowKeys([{ kind: "streaming", message }]);
			const [firstFinalizedKey] = buildHistoryRowKeys(buildHistoryRows([message], "compact"));
			expect(firstFinalizedKey).toBe(liveKey);
		}
	});

	it("keeps existing row keys stable when a new message is inserted before them", () => {
		const existingRows = buildHistoryRows(
			[assistant([{ type: "text", text: "First" }]), assistant([{ type: "text", text: "Second" }])],
			"full",
		);
		const existingKeys = buildHistoryRowKeys(existingRows);
		const prependedRows = buildHistoryRows(
			[
				{ role: "user", content: [{ type: "text", text: "Prompt" }], timestamp: "2026-08-05T03:59:59.000Z" },
				assistant([{ type: "text", text: "First" }]),
				assistant([{ type: "text", text: "Second" }]),
			],
			"full",
		);
		expect(buildHistoryRowKeys(prependedRows).slice(1)).toEqual(existingKeys);
	});
});

describe("conversation navigation anchors", () => {
	it("indexes only user-authored turns and keeps their rendered row targets", () => {
		const rows = buildHistoryRows(
			[
				{ role: "user", content: [{ type: "text", text: "  First\nquestion  " }], timestamp: 100 },
				assistant([{ type: "text", text: "First answer" }]),
				{ role: "user", content: [{ type: "text", text: "Second question" }], timestamp: 300 },
			],
			"full",
		);
		const keys = buildHistoryRowKeys(rows);

		expect(buildConversationAnchors(rows, keys)).toEqual([
			{ key: keys[0], rowIndex: 0, preview: "First question", replyPreview: "First answer", timestamp: 100 },
			{ key: keys[2], rowIndex: 2, preview: "Second question", timestamp: 300 },
		]);
	});

	it("selects the user turn at or immediately before the visible row", () => {
		const anchors = [
			{ key: "one", rowIndex: 2, preview: "One" },
			{ key: "two", rowIndex: 7, preview: "Two" },
			{ key: "three", rowIndex: 12, preview: "Three" },
		];

		expect(findConversationAnchorIndex(anchors, 0)).toBe(0);
		expect(findConversationAnchorIndex(anchors, 7)).toBe(1);
		expect(findConversationAnchorIndex(anchors, 11)).toBe(1);
		expect(findConversationAnchorIndex(anchors, 99)).toBe(2);
		expect(findConversationAnchorIndex([], 3)).toBe(-1);
	});

	it("makes the newest turn current while the reader sits at the bottom", () => {
		// Ten 100px rows in a 300px viewport; the last turns are short, so the top
		// row at the bottom still belongs to an older turn.
		const transcript = {
			ownerDocument: { defaultView: { requestAnimationFrame: () => 0, cancelAnimationFrame: () => {} } },
			scrollHeight: 1000,
			clientHeight: 300,
			scrollTop: 700,
		};
		const virtualizer = new Virtualizer<HTMLElement, Element>({
			count: 10,
			estimateSize: () => 100,
			// The fake only implements what the virtualizer reads from its scroll element.
			getScrollElement: () => transcript as unknown as HTMLElement,
			scrollToFn: elementScroll,
			observeElementRect: (_instance, report) => report({ width: 800, height: transcript.clientHeight }),
			observeElementOffset: (_instance, report) => report(transcript.scrollTop, false),
		});
		virtualizer._willUpdate();
		const anchors = [
			{ key: "one", rowIndex: 0, preview: "One" },
			{ key: "two", rowIndex: 4, preview: "Two" },
			{ key: "three", rowIndex: 8, preview: "Three" },
			{ key: "four", rowIndex: 9, preview: "Four" },
		];
		const range = virtualizer.range;
		if (!range) throw new Error("virtualizer computed no range");
		expect(range.startIndex).toBe(7);

		expect(findConversationAnchorIndex(anchors, conversationReadingRowIndex(range, transcript))).toBe(3);
		// Within the live-edge slack still counts as the bottom.
		expect(conversationReadingRowIndex(range, { ...transcript, scrollTop: 700 - LIVE_EDGE_SLACK_PX + 1 })).toBe(
			range.endIndex,
		);
		// Away from the bottom the top row keeps deciding the current turn.
		expect(conversationReadingRowIndex(range, { ...transcript, scrollTop: 400 })).toBe(range.startIndex);
	});

	it("bounds long prompt previews without changing their target row", () => {
		const rows = buildHistoryRows(
			[{ role: "user", content: [{ type: "text", text: "SQL ".repeat(100) }], timestamp: 100 }],
			"full",
		);
		const [anchor] = buildConversationAnchors(rows, buildHistoryRowKeys(rows));

		expect(anchor?.rowIndex).toBe(0);
		expect(anchor?.preview.length).toBeLessThanOrEqual(180);
		expect(anchor?.preview.endsWith("…")).toBe(true);
	});
});

describe("mergeTodoSnapshots", () => {
	function snapshot(id: string, ts: number): TodoSnapshot {
		return { id, ts, duringTurn: true, phases: [{ name: "Build", tasks: [{ content: "task", status: "pending" }] }] };
	}

	it("interleaves snapshots by timestamp and tails the newest changes", () => {
		const rows = buildHistoryRows(
			[
				{ role: "user", content: [{ type: "text", text: "One" }], timestamp: 100 },
				{ role: "user", content: [{ type: "text", text: "Two" }], timestamp: 300 },
			],
			"full",
		);
		const merged = mergeTodoSnapshots(rows, [snapshot("s1", 50), snapshot("s2", 200), snapshot("s3", 400)]);
		expect(merged.map(row => row.kind)).toEqual([
			"todoSnapshot",
			"message",
			"todoSnapshot",
			"message",
			"todoSnapshot",
		]);
		expect(merged.map(row => (row.kind === "todoSnapshot" ? row.entry.id : null))).toEqual([
			"s1",
			null,
			"s2",
			null,
			"s3",
		]);
	});

	it("passes rows through untouched when there are no snapshots", () => {
		const rows = buildHistoryRows([assistant([{ type: "text", text: "Solo" }])], "full");
		expect(mergeTodoSnapshots(rows, [])).toEqual(rows);
	});

	it("folds a running turn's todo snapshots permanently into its work row", () => {
		const rows = mergeTodoSnapshots(buildHistoryRows(toolRun.slice(0, -1), "compact"), [
			snapshot("s1", 9_999_999_999_999),
		]);
		expect(rows.map(row => row.kind)).toEqual(["process"]);
		expect(rows[0]?.kind === "process" && rows[0].todoSnapshots?.[0]?.id).toBe("s1");
		expect(liveWorkTail(rows, true, false)).toEqual({ liveTail: true, lastWorkRow: 0 });
		expect(liveWorkTail(rows, false, false)).toEqual({ liveTail: false, lastWorkRow: 0 });
	});
	it("keeps the finished reply next to its work and carries the last todo state", () => {
		const rows = mergeTodoSnapshots(buildHistoryRows(toolRun, "compact"), [
			snapshot("first", 9_999_999_999_998),
			snapshot("last", 9_999_999_999_999),
		]);
		expect(rows.map(row => row.kind)).toEqual(["process", "message"]);
		expect(rows[0]?.kind === "process" && rows[0].todoSnapshots?.at(-1)?.id).toBe("last");
	});
	it("leaves idle edits standalone without changing the finished run's last todo", () => {
		const rows = mergeTodoSnapshots(buildHistoryRows(toolRun, "compact"), [
			snapshot("run", 9_999_999_999_998),
			{ ...snapshot("idle", 9_999_999_999_999), duringTurn: false },
		]);
		expect(rows.map(row => row.kind)).toEqual(["process", "message", "todoSnapshot"]);
		expect(rows[0]?.kind === "process" && rows[0].todoSnapshots?.at(-1)?.id).toBe("run");
	});
	it("closes older snapshot ownership at the final assistant reply", () => {
		const { duringTurn: _active, ...idle } = snapshot("legacy-idle", 9_999_999_999_999);
		const rows = mergeTodoSnapshots(buildHistoryRows(toolRun, "compact"), [idle]);
		expect(rows.map(row => row.kind)).toEqual(["process", "message", "todoSnapshot"]);
	});
	it("assigns a first-step todo snapshot to turn two, never turn one's write/edit group", () => {
		const messages: AgentMessage[] = [
			{ role: "user", timestamp: 100, content: [{ type: "text", text: "Write and edit notes.txt" }] },
			{
				role: "assistant",
				timestamp: 110,
				content: [
					{ type: "toolCall", id: "write", name: "write", arguments: { path: "notes.txt" } },
					{ type: "toolCall", id: "edit", name: "edit", arguments: { path: "notes.txt" } },
				],
			},
			// Ownership must not depend on interleaving through reply envelope timestamps.
			{ role: "assistant", timestamp: 400, content: [{ type: "text", text: "Edited notes.txt." }] },
			{ role: "user", timestamp: 200, content: [{ type: "text", text: "Create todos then run ls and wc" }] },
			{
				role: "assistant",
				timestamp: 210,
				content: [
					{ type: "toolCall", id: "todo", name: "todo", arguments: {} },
					{ type: "toolCall", id: "ls", name: "bash", arguments: { command: "ls" } },
					{ type: "toolCall", id: "wc", name: "bash", arguments: { command: "wc -l notes.txt" } },
				],
			},
			{ role: "assistant", timestamp: 300, content: [{ type: "text", text: "Three steps complete." }] },
		];
		const entry = {
			...snapshot("turn-two", 210),
			phases: [
				{
					name: "Work",
					tasks: [
						{ content: "Read", status: "completed" as const },
						{ content: "Count", status: "completed" as const },
						{ content: "Report", status: "completed" as const },
					],
				},
			],
		};
		const rows = mergeTodoSnapshots(buildHistoryRows(messages, "compact"), [entry]);
		const runs = rows.filter(row => row.kind === "process");
		expect(runs).toHaveLength(2);
		expect(runs[0]?.todoSnapshots).toBeUndefined();
		expect(runs[1]?.toolNames).toEqual(["todo", "bash", "bash"]);
		expect(runs[1]?.todoSnapshots).toEqual([entry]);
		// A turn's own boundary remains authoritative even when its user row is invisible.
		const hiddenUserRows = buildHistoryRows(
			messages.map(message =>
				message.role === "user" && message.timestamp === 200 ? { ...message, content: [] } : message,
			),
			"compact",
		);
		const hiddenRuns = mergeTodoSnapshots(hiddenUserRows, [entry]).filter(row => row.kind === "process");
		expect(hiddenRuns[0]?.todoSnapshots).toBeUndefined();
		expect(hiddenRuns[1]?.todoSnapshots).toEqual([entry]);
	});
	it("never folds a pre-tool change into the preceding turn", () => {
		const rows = buildHistoryRows(
			[
				{ ...toolRun[0]!, timestamp: 100 },
				{ role: "user", timestamp: 200, content: [] },
				{ ...toolRun[2]!, timestamp: 300 },
			],
			"compact",
		);
		const merged = mergeTodoSnapshots(rows, [snapshot("before-first-tool", 250)]);
		expect(merged.filter(row => row.kind === "process").every(row => !row.todoSnapshots)).toBe(true);
		expect(merged.some(row => row.kind === "todoSnapshot")).toBe(true);
	});
});

describe("transcript row entrances", () => {
	function claim(
		latch: ReturnType<typeof createRowEntranceState>,
		sessionId: string,
		live: boolean,
		rowKeys: string[],
	) {
		const mounted = rowKeys.map((key, index) => ({ index, key }));
		return claimRowEntrances(latch, { sessionId, live, rowKeys, mounted });
	}

	/** A transcript long enough that its tail is a definite place. */
	function history(count: number): string[] {
		return Array.from({ length: count }, (_, index) => `r${index}`);
	}

	it("leaves a restored transcript alone, however it lands", () => {
		const latch = createRowEntranceState("session-a", []);
		const restored = history(5);
		// Opening a session restores a view, not content arriving: no cascade, even
		// though the row set grew well past its empty baseline.
		expect(claim(latch, "session-a", false, restored)).toEqual([]);
		expect(claim(latch, "session-a", true, restored)).toEqual([]);
	});

	it("claims a row appended at the tail, exactly once", () => {
		const restored = history(20);
		const latch = createRowEntranceState("session-a", restored);
		const next = [...restored, "live"];
		expect(claim(latch, "session-a", true, next)).toEqual(["live"]);
		// The same row keeps mounting as the view follows the run: no replay.
		expect(claim(latch, "session-a", true, next)).toEqual([]);
	});

	it("claims the reply even when it replaces the waiting row", () => {
		const restored = [...history(20), "pending"];
		const latch = createRowEntranceState("session-a", restored);
		// Sending trades the placeholder for the user row, so the row count never
		// grows: arrival has to be read from the tail, not from a delta.
		expect(claim(latch, "session-a", true, [...history(20), "user", "streaming"])).toEqual(["user", "streaming"]);
	});

	it("does not claim history landing above the tail", () => {
		const restored = history(20);
		const latch = createRowEntranceState("session-a", restored);
		// A page of older rows is fetched while the run is live, so `live` alone
		// cannot tell them apart from the reply.
		const older = ["older-1", "older-2"];
		const next = [...older, ...restored, "live"];
		const claims = claimRowEntrances(latch, {
			sessionId: "session-a",
			live: true,
			rowKeys: next,
			mounted: next.map((key, index) => ({ index, key })),
		});
		expect(claims).toEqual(["live"]);
	});

	it("treats a bulk jump as a restore", () => {
		const latch = createRowEntranceState("session-a", history(2));
		const page = [...history(2), ...Array.from({ length: ROW_ENTRANCE_TAIL_ROWS + 8 }, (_, i) => `hydrated-${i}`)];
		expect(claim(latch, "session-a", true, page)).toEqual([]);
		// The hydrate becomes the baseline: the next live row is the only claim.
		expect(claim(latch, "session-a", true, [...page, "live"])).toEqual(["live"]);
	});

	it("rebaselines on a session switch instead of animating the new view", () => {
		const latch = createRowEntranceState("session-a", history(20));
		const other = history(30);
		expect(claim(latch, "session-b", true, other)).toEqual([]);
		expect(claim(latch, "session-b", true, [...other, "a30"])).toEqual(["a30"]);
	});
});

describe("transcript identity", () => {
	const stores = {};
	it("keeps the transcript while a tab learns its first session id, and replaces it on a switch", () => {
		const pending = { sessionId: "", stores, generation: 0 };
		expect(nextTranscriptIdentity(pending, "", stores)).toBe(pending);
		// get_state landing after the empty transcript (and its first-run setup) showed is not a switch.
		const first = nextTranscriptIdentity(pending, "session-a", stores);
		expect(first).toEqual({ sessionId: "session-a", stores, generation: 0 });
		const switched = nextTranscriptIdentity(first, "session-b", stores);
		expect(switched).toEqual({ sessionId: "session-b", stores, generation: 1 });
		// Another session's stores are another transcript, before its id is known too.
		const other = {};
		expect(nextTranscriptIdentity(switched, "", other)).toEqual({ sessionId: "", stores: other, generation: 2 });
	});

	it("keeps it through a restart of the agent and a new CLI conversation's real id (#1009)", () => {
		const shown = { sessionId: "session-a", stores, generation: 3 };
		// A restart leaves the id unknown until the new process answers with the same one.
		const restarting = nextTranscriptIdentity(shown, "", stores);
		expect(restarting).toBe(shown);
		expect(nextTranscriptIdentity(restarting, "session-a", stores)).toBe(shown);
		expect(nextTranscriptIdentity(restarting, "session-b", stores).generation).toBe(4);

		const provisional = { sessionId: "momo-pending-1", stores, generation: 0 };
		expect(nextTranscriptIdentity(provisional, "real-1", stores).generation).toBe(0);
		expect(nextTranscriptIdentity(provisional, "momo-pending-2", stores).generation).toBe(1);
	});
});
