/**
 * The state the dev harness (`bun run harness`, e2e/mobile-shell.e2e.ts) shows: a few sessions in two projects, one
 * of them with a transcript that has prose, code, tool calls, a plan and an ask waiting. It stands in for what
 * the app's main process and omp would send, so the mobile layouts can be captured without either.
 */

import type { AdvisorUsage } from "../../../resources/gui-bridge/advisor-stats-contracts";
import type { IpcTabInfo, SessionInfo } from "../../shared/ipc-types";
import type {
	RpcContextInspectResult,
	RpcPrDetail,
	RpcPrListItem,
	RpcSessionState,
	SessionStats,
} from "../../shared/rpc-types";
import type { SidebarProjectsState } from "../../shared/sidebar-projects";
import { BOARD_BUSY, boardTurnMessages, CHILDREN_WAIT } from "./fixture-board";
import { cardTurnMessages } from "./fixture-card";
import {
	CHAT_WAVE_VISUAL_FILE,
	CHAT_WAVE_VISUAL_HTML,
	chatGalleryMessages,
	chatKoFilesMessages,
	chatWaveBCardMessages,
	chatWaveBSubagentMessages,
	chatWaveCPolishMessages,
	chatWaveCRailMessages,
	chatWaveMessages,
	waveCGithubItemPeek,
} from "./fixture-chat-wave";
import { quietMessages, quietScenario } from "./fixture-quiet-bot";
import { REPLY_SHOWCASE } from "./reply-showcase";

const NOW = Date.parse("2026-10-17T09:30:00Z");
const MINUTE = 60_000;

export const PROJECT = "/Users/dev/projects/momo";
const OTHER_PROJECT = "/Users/dev/projects/website";

interface Seed {
	tabId: string;
	sessionId: string;
	title: string;
	cwd: string;
	messageCount: number;
	status: SessionInfo["status"];
}

export const FAMILY_DEMO = typeof location !== "undefined" && new URLSearchParams(location.search).has("families");
const SEEDS: Seed[] = FAMILY_DEMO
	? [
			"Alpha",
			"Bravo: review the updated build after all changes",
			"Charlie",
			"Alpha worker",
			"Bravo worker",
			"Unassigned worker",
		].map((title, i) => ({
			tabId: `tab-${i + 1}`,
			sessionId: `sess-${i + 1}`,
			title,
			cwd: PROJECT,
			messageCount: 4,
			status: "complete",
		}))
	: [
			{
				tabId: "tab-1",
				sessionId: "sess-1",
				title: "Fix the flaky sidebar test",
				cwd: PROJECT,
				messageCount: 14,
				status: "complete",
			},
			{
				tabId: "tab-2",
				sessionId: "sess-2",
				title: "Add dark mode to the settings page",
				cwd: PROJECT,
				messageCount: 8,
				status: "complete",
			},
			{
				tabId: "tab-3",
				sessionId: "sess-3",
				title: "Migrate the blog to Astro",
				cwd: OTHER_PROJECT,
				messageCount: 22,
				status: "complete",
			},
		];

export const sessionPath = (seed: Pick<Seed, "sessionId" | "cwd">) =>
	`${seed.cwd.replace(/\//g, "-")}/${seed.sessionId}.jsonl`;

function familyOpener(index: number) {
	if (!FAMILY_DEMO || (index !== 3 && index !== 4)) return {};
	return {
		openedBy: `tab-${index - 2}`,
		openedBySession: sessionPath({ cwd: PROJECT, sessionId: `sess-${index - 2}` }),
	};
}

export const tabsFixture = (): IpcTabInfo[] =>
	SEEDS.map((seed, index) => ({
		tabId: seed.tabId,
		cwd: seed.cwd,
		...(index === 0 && quietScenario === "bot-items-remote" ? { device: "host-1" } : {}),
		...familyOpener(index),
		status: FAMILY_DEMO && (index === 1 || index >= 3) ? "running" : "ready",
		active: index === 0,
		visible: index === 0,
		kind: "agent" as IpcTabInfo["kind"],
		sessionId: seed.sessionId,
		sessionPath: sessionPath(seed),
		title: seed.title,
	}));

/** `?rows=N`: the sidebar holds N sessions (the three seeds, then saved ones in the project an hour apart). */
const ROWS = typeof location !== "undefined" ? Number(new URLSearchParams(location.search).get("rows") ?? 0) || 0 : 0;

/** `?fork=1`: the second session is a fork of the first (the sidebar's fork mark and parent line). */
const FORK_DEMO = typeof location !== "undefined" && new URLSearchParams(location.search).has("fork");

export const sessionsFixture = (): SessionInfo[] => [
	...SEEDS.map((seed, index) => ({
		...(FORK_DEMO && index === 1 && SEEDS[0] ? { parentSessionPath: sessionPath(SEEDS[0]) } : {}),
		path: sessionPath(seed),
		id: seed.sessionId,
		title: seed.title,
		cwd: seed.cwd,
		created: new Date(FAMILY_DEMO ? NOW - (6 - index) * MINUTE : NOW - (index + 1) * 60 * MINUTE).toISOString(),
		modified: new Date(NOW - index * 25 * MINUTE).toISOString(),
		messageCount: seed.messageCount,
		size: 4096 * (index + 2),
		status: seed.status,
		firstMessage:
			FAMILY_DEMO && index === 5
				? '<momo-agent-message from="Charlie">\nCheck status\n</momo-agent-message>'
				: seed.title,
		openedBySession: familyOpener(index).openedBySession,
	})),
	...Array.from({ length: Math.max(0, ROWS - SEEDS.length) }, (_, index) => ({
		path: sessionPath({ sessionId: `sess-row-${index + 1}`, cwd: PROJECT }),
		id: `sess-row-${index + 1}`,
		title: `Saved session ${index + 1}`,
		cwd: PROJECT,
		created: new Date(NOW - (index + 2) * 60 * MINUTE).toISOString(),
		modified: new Date(NOW - (index + 1) * 60 * MINUTE).toISOString(),
		messageCount: 6,
		size: 4096,
		status: "complete" as const,
		firstMessage: `Saved session ${index + 1}`,
	})),
];

/**
 * This computer's project list (src/main/sidebar-projects.ts): the session folders, and with `?projects=1` an empty
 * project the person just opened and one whose folder is gone, as the sidebar shows them.
 */
export const projectsFixture = (): SidebarProjectsState => {
	const extra =
		typeof location !== "undefined" && new URLSearchParams(location.search).get("projects") === "1"
			? [
					{ path: "/Users/dev/projects/api", addedAt: NOW },
					{
						path: "/Users/dev/projects/old-prototype",
						addedAt: NOW - 30 * 24 * 60 * MINUTE,
						missing: true as const,
					},
				]
			: [];
	return {
		projects: [
			{ path: PROJECT, addedAt: NOW - 3 * 60 * MINUTE },
			{ path: OTHER_PROJECT, addedAt: NOW - 4 * 60 * MINUTE },
			...extra,
		],
		removed: [],
		worktrees: {},
	};
};

export const MODEL = {
	provider: "anthropic",
	id: "claude-sonnet-5-5",
	name: "Claude Sonnet 5.5",
	contextWindow: 1_000_000,
	maxTokens: 64_000,
};

/**
 * `?todos=mixed`: a plan whose agent finished some steps out of order (the user's report: done steps after the one in
 * progress), so the board's todo section shows how it folds finished steps wherever they sit.
 */
const MIXED_TODOS: Array<[string, "completed" | "in_progress" | "pending"]> | null =
	typeof location !== "undefined" && new URLSearchParams(location.search).get("todos") === "mixed"
		? [
				["Read the board's code", "completed"],
				["Reproduce the report", "completed"],
				["Write the failing test", "completed"],
				["Fold every finished step", "in_progress"],
				["Update the harness", "completed"],
				["Capture before and after", "completed"],
				["Run the checks", "pending"],
				["Update AGENTS.md", "completed"],
				["Commit the test", "completed"],
				["Commit the fix", "pending"],
				["Push to main", "pending"],
				["Report back", "pending"],
			]
		: null;

/** The owner's long plan: 25 empty phases, 24 open tasks and one completed item. */
function longDockPlan() {
	const open = new Set([0, 5, 10, 15, 20, 24, 28, 32]);
	return Array.from({ length: 33 }, (_, index) => ({
		name: `${index + 1}단계`,
		tasks: !open.has(index)
			? []
			: [
					{ content: `${index + 1}단계 결과 확인`, status: "pending" },
					{
						content: index === 24 ? "휴대폰에서 작업 현황 확인" : `${index + 1}단계 변경 검토`,
						status: index === 24 ? "in_progress" : "pending",
					},
					{ content: index === 20 ? "#52 행 높이 측정" : `${index + 1}단계 검사 실행`, status: "pending" },
					...(index === 24 ? [{ content: "작업 목록 준비", status: "completed" }] : []),
				],
	}));
}

export function stateFixture(tabId: string): RpcSessionState {
	const seed = SEEDS.find(candidate => candidate.tabId === tabId) ?? SEEDS[0];
	return {
		model: MODEL,
		thinkingLevel: "medium",
		thinkingConfigured: "auto",
		availableThinkingLevels: ["low", "medium", "high"],
		isStreaming: false,
		isCompacting: false,
		steeringMode: "one-at-a-time",
		followUpMode: "one-at-a-time",
		interruptMode: "immediate",
		sessionFile: sessionPath(seed),
		cwd: seed.cwd,
		sessionId: seed.sessionId,
		sessionName: seed.title,
		fastModeEnabled: false,
		fastModeActive: false,
		tokensPerSecond: null,
		autoCompactionEnabled: true,
		autoRetryEnabled: true,
		messageCount: seed.messageCount,
		queuedMessageCount: 0,
		todoPhases:
			typeof location !== "undefined" && new URLSearchParams(location.search).get("todos") === "phases"
				? longDockPlan()
				: MIXED_TODOS
					? [
							{
								name: "Ship the board",
								tasks: MIXED_TODOS.map(([content, status]) => ({ content, status })),
							},
						]
					: [
							{
								name: "Fix the test",
								tasks: [
									{ content: "Reproduce the flake", status: "completed" },
									{ content: "Wait for the row to mount before asserting", status: "in_progress" },
									{ content: "Run the sidebar suite ten times", status: "pending" },
								],
							},
						],
		contextUsage: { tokens: 38_400, contextWindow: 1_000_000, percent: 3.8 },
		agentsPaused: false,
	} as RpcSessionState;
}

interface Entry {
	type: "message";
	id: string;
	parentId: string | null;
	timestamp: string;
	message: Record<string, unknown>;
}

/** The journal of the first session, in stock's entry shape (what `get_entries` returns). */
export function entriesFixture(tabId: string): Entry[] {
	const base = NOW - 40 * MINUTE;
	const messages: Record<string, unknown>[] = [
		{
			role: "user",
			content: "The sidebar session test fails about one run in five. Can you find out why and fix it?",
			timestamp: base,
		},
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: "I'll start by looking at the test and the component it renders, then run it a few times to see the failure.",
				},
				{
					type: "toolCall",
					id: "call-1",
					name: "read",
					arguments: { path: "src/renderer/components/layout/sidebar/Sidebar.test.tsx" },
				},
			],
			stopReason: "toolUse",
			model: MODEL.id,
			timestamp: base + 4_000,
		},
		{
			role: "toolResult",
			toolCallId: "call-1",
			toolName: "read",
			content: [
				{
					type: "text",
					text: "describe('Sidebar', () => {\n  it('lists the sessions', async () => {\n    await mount(<Sidebar />);\n    expect(rowFor('Session /work/alpha/mine')).toBeTruthy();\n  });\n});",
				},
			],
			isError: false,
			timestamp: base + 6_000,
		},
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: 'The assertion runs right after `mount`, but the rows render on the next animation frame. That is the flake: when the frame lands first the test passes, otherwise it reads an empty list.\n\n```tsx\nawait mount(<Sidebar />);\nawait waitFor(() => expect(rowFor("Session /work/alpha/mine")).toBeTruthy());\n```\n\nI\'ll make that change and run the suite ten times.',
				},
				{
					type: "toolCall",
					id: "call-2",
					name: "bash",
					arguments: { command: "bunx vitest run src/renderer/components/layout/sidebar --repeat 10" },
				},
			],
			stopReason: "toolUse",
			model: MODEL.id,
			timestamp: base + 20_000,
		},
		{
			role: "toolResult",
			toolCallId: "call-2",
			toolName: "bash",
			content: [
				{
					type: "text",
					text: " ✓ Sidebar.test.tsx (120 tests) 3.1s\n\n Test Files  1 passed (1)\n      Tests  1200 passed (1200)",
				},
			],
			isError: false,
			timestamp: base + 40_000,
		},
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: "Fixed. The test now waits for the row instead of assuming the first frame, and all 1200 repeats pass.\n\n- **Cause:** assertion ran before the rows' first paint\n- **Change:** `waitFor` around the row lookup\n- **Checked:** 10 repeats of the whole sidebar suite",
				},
			],
			stopReason: "stop",
			model: MODEL.id,
			timestamp: base + 44_000,
		},
		{ role: "user", content: "Nice. Does the same race exist in the settings page tests?", timestamp: base + 90_000 },
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: "Checking now — I'll search for tests that assert straight after `mount` and compare them with the ones that already wait.",
				},
			],
			stopReason: "stop",
			provider: MODEL.provider,
			model: MODEL.id,
			// Every segment of the usage row (chat/UsageRow.tsx), the numbers a real turn of this size carries.
			usage: {
				input: 204,
				output: 565,
				cacheRead: 155_200,
				cacheWrite: 0,
				totalTokens: 155_969,
				cost: { input: 0.001, output: 0.008, cacheRead: 0.035, cacheWrite: 0, total: 0.044 },
			},
			duration: 6_500,
			ttft: 6_400,
			timestamp: base + 96_000,
		},
	];
	return messages.map((message, index) => ({
		type: "message",
		id: `${tabId}-entry-${index + 1}`,
		parentId: index === 0 ? null : `${tabId}-entry-${index}`,
		timestamp: new Date(Number(message.timestamp)).toISOString(),
		message,
	}));
}

/** The stress turn's prompt; the fake omp answers it with {@link stressReplyText} too (the parity sheet's `stress`). */
export const STRESS_PROMPT = "Show me everything that tends to overflow on a phone.";

const longLine = `const result = await someVeryLongFunctionName(argumentNumberOne, argumentNumberTwo, argumentNumberThree, argumentNumberFour, argumentNumberFive);`;

/** The stress turn's reply text: what overflows a narrow screen, one of each. */
export function stressReplyText(): string {
	return [
		"Here is the unbroken link https://example.com/a/very/long/path/that/never/breaks/and/keeps/going/and/going/forever/index.html?query=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa and an identifier `SomeExtremelyLongIdentifierNameThatHasNoSpacesAtAllAndKeepsGoingPastTheEdge`.",
		"",
		"| Name | Status | Duration | Owner | Notes |",
		"| --- | --- | --- | --- | --- |",
		"| Sidebar.test.tsx | passed | 3.1 s | frontend | The first paint is now awaited before asserting |",
		"| Composer.test.tsx | failed | 12.4 s | frontend | Flaky when the menu opens while the field is focused |",
		"| Settings.test.tsx | skipped | 0 s | platform | Waiting on the new section layout to land |",
		"",
		"```ts",
		longLine,
		"```",
		"",
		"```diff",
		"--- a/src/renderer/components/layout/sidebar/Sidebar.test.tsx",
		"+++ b/src/renderer/components/layout/sidebar/Sidebar.test.tsx",
		"@@ -1,3 +1,3 @@",
		"-const a = oldFunctionWithAVeryLongNameThatKeepsGoing(argumentNumberOne, argumentNumberTwo, argumentNumberThree);",
		"+const a = newFunctionWithAVeryLongNameThatKeepsGoing(argumentNumberOne, argumentNumberTwo, argumentNumberThree);",
		"```",
		"",
		"```mermaid",
		"graph TD; Start[Open the sidebar] --> Check{Rows painted yet?}; Check -->|yes| Assert[Assert the row]; Check -->|no| Wait[Wait for the next frame]; Wait --> Check;",
		"```",
		"",
		"1. A numbered item with a long explanation that must wrap inside the column rather than push the page sideways when it is read on a phone.",
		"> A quoted line that also runs long enough to wrap on a narrow screen, with `inline code` in the middle of it.",
	].join("\n");
}

/**
 * `?stress=1` on the harness page appends turns that hold what overflows a narrow screen: an unbroken URL, a wide
 * table, a very long code line, a diff, a mermaid chart and tool calls with long paths and commands. The
 * responsive audit reads it; the default pages never carry it.
 */
function stressMessages(base: number): Record<string, unknown>[] {
	return [
		{ role: "user", content: STRESS_PROMPT, timestamp: base },
		{
			role: "assistant",
			content: [
				{
					type: "toolCall",
					id: "call-s1",
					name: "edit",
					arguments: {
						path: "src/renderer/components/layout/sidebar/some/deeply/nested/directory/structure/WithAVeryLongComponentFileName.tsx",
						edits: [{ old_text: "a", new_text: "b" }],
					},
				},
				{
					type: "toolCall",
					id: "call-s2",
					name: "bash",
					arguments: {
						command:
							"bunx vitest run src/renderer/components/layout/sidebar src/renderer/components/layout/composer --repeat 10 --reporter=verbose --coverage.enabled=true",
					},
				},
			],
			stopReason: "toolUse",
			model: MODEL.id,
			timestamp: base + 4_000,
		},
		{
			role: "toolResult",
			toolCallId: "call-s1",
			toolName: "edit",
			content: [{ type: "text", text: "Updated the file." }],
			isError: false,
			timestamp: base + 5_000,
		},
		{
			role: "toolResult",
			toolCallId: "call-s2",
			toolName: "bash",
			content: [{ type: "text", text: `${longLine}\n${"x".repeat(240)}` }],
			isError: false,
			timestamp: base + 6_000,
		},
		{
			role: "assistant",
			content: [{ type: "text", text: stressReplyText() }],
			stopReason: "stop",
			model: MODEL.id,
			timestamp: base + 10_000,
		},
		{ role: "user", content: "fixture reply components", timestamp: base + 20_000 },
		{
			role: "assistant",
			content: [{ type: "text", text: REPLY_SHOWCASE }],
			stopReason: "stop",
			model: MODEL.id,
			timestamp: base + 24_000,
		},
	];
}
/** `?mail=1` appends three session reports (`momo.mail`): a done, a progress and a question waiting here. */
function mailMessages(base: number): Record<string, unknown>[] {
	const report = (offset: number, details: Record<string, unknown>) => ({
		role: "custom",
		customType: "momo.mail",
		content: "<momo-mail …>",
		display: true,
		details: { from: "child-1", fromTitle: "Settings test race", ...details },
		timestamp: base + offset,
	});
	return [
		report(0, { id: "mail-progress", kind: "progress", text: "Found four tests that assert straight after mount." }),
		report(30_000, {
			id: "mail-done",
			kind: "done",
			text: "All four settings tests now wait for their rows. 20 repeats of the settings suite pass.",
			files: [
				"src/renderer/components/settings/SettingsPage.test.tsx",
				"src/renderer/components/settings/Rows.test.tsx",
			],
			checks: [
				{ command: "bunx vitest run src/renderer/components/settings --repeat 20", passed: true },
				{ command: "bun run check:types", passed: true },
			],
		}),
		report(60_000, {
			id: "mail-question",
			kind: "question",
			from: "child-2",
			fromTitle: "Composer flake",
			text: "The composer test also flakes, but fixing it changes a shared helper. Should I change the helper or only the test?",
		}),
	];
}

/** A second session's journal is short: enough for a pane that reads as a conversation. */
/** `?long=N`: the first session holds N messages (alternating prompts and replies), read in pages of 200. */
export const LONG_TRANSCRIPT =
	typeof location !== "undefined" ? Number(new URLSearchParams(location.search).get("long") ?? 0) || 0 : 0;

const LONG_WORDS =
	"the row waits for its data before the assertion reads it and the suite passes ten times in a row".split(" ");

function longText(seed: number, words: number): string {
	return Array.from({ length: words }, (_, k) => LONG_WORDS[(seed * 7 + k) % LONG_WORDS.length]).join(" ");
}

/** The `?long` transcript: deterministic, so a measurement and a capture read the same rows every time. */
function longEntries(count: number): Entry[] {
	const start = NOW - count * 30_000;
	return Array.from({ length: count }, (_, i) => {
		const timestamp = start + i * 30_000;
		const message =
			i % 2 === 0
				? {
						role: "user",
						content: [{ type: "text", text: `Turn ${i / 2}: ${longText(i, 12 + (i % 5) * 6)}` }],
						timestamp,
					}
				: {
						role: "assistant",
						content: [
							{
								type: "text",
								text:
									Array.from({ length: (i % 3) + 1 }, (_, p) => longText(i + p, 30 + ((i + p) % 7) * 10)).join(
										"\n\n",
									) +
									(i % 10 === 1
										? `\n\n- one item\n- two item\n\n\`\`\`ts\nconst row${i} = await find(${i});\n\`\`\``
										: ""),
							},
						],
						stopReason: "stop",
						model: MODEL.id,
						provider: MODEL.provider,
						timestamp,
					};
		return {
			type: "message",
			id: `long-${i + 1}`,
			parentId: i === 0 ? null : `long-${i}`,
			timestamp: new Date(timestamp).toISOString(),
			message,
		} as Entry;
	});
}

export function entriesFor(tabId: string): Entry[] {
	if (tabId === "tab-1" && LONG_TRANSCRIPT > 0) return longEntries(LONG_TRANSCRIPT);
	if (tabId !== "tab-1") return entriesFixture(tabId).slice(0, 4);
	const params = typeof location !== "undefined" ? new URLSearchParams(location.search) : new URLSearchParams();
	const card = params.get("card");
	if (card === "claude-refusal") {
		const messages = [
			{ role: "user", content: "이번 주 작업을 정리해 줘.", timestamp: NOW - MINUTE },
			{
				role: "assistant",
				provider: "anthropic-api-key",
				content: [],
				stopReason: "aborted",
				errorMessage: "Claude API thinking probe returned HTTP 429; no answer was sent",
				timestamp: NOW,
				claudeApiRoute: {
					provider: "anthropic-api-key",
					skipped: [],
					refusal: { kind: "transient", retryAfterSeconds: 12 },
				},
			},
		];
		return messages.map((message, i) => ({
			type: "message",
			id: `refusal-${i}`,
			parentId: i ? "refusal-0" : null,
			timestamp: new Date(message.timestamp).toISOString(),
			message,
		}));
	}
	const chatwave = params.get("chatwave");
	if (!quietScenario && !params.has("stress") && !params.has("mail") && !BOARD_BUSY && !card && !chatwave)
		return entriesFixture(tabId);
	const all = quietScenario
		? quietMessages(NOW - 8 * MINUTE)
		: chatwave === "wavec-rail"
			? chatWaveCRailMessages(NOW - 30 * MINUTE)
			: chatwave === "wavec-polish"
				? chatWaveCPolishMessages(NOW - 12 * MINUTE)
				: chatwave === "ko-files"
					? chatKoFilesMessages(NOW - 3 * MINUTE)
					: [
							...entriesFixture(tabId).map(entry => entry.message),
							...(params.has("stress") ? stressMessages(NOW - 20 * MINUTE) : []),
							...(card || chatwave === "stream"
								? cardTurnMessages(
										card === "live" ? Date.now() - 50_000 : NOW - 30 * MINUTE,
										card === "fail" || card === "cmd" || card === "one" || card === "live" ? card : "pass",
									)
								: []),
							...(chatwave === "waveb-cards"
								? chatWaveBCardMessages(NOW - 5 * MINUTE)
								: chatwave === "waveb-subagents"
									? chatWaveBSubagentMessages(NOW - 5 * MINUTE)
									: chatwave === "gallery"
										? chatGalleryMessages(NOW - 5 * MINUTE)
										: chatwave
											? chatWaveMessages(NOW - 5 * MINUTE)
											: []),
							...(params.has("mail") ? mailMessages(NOW - 10 * MINUTE) : []),
							// The live wait (`&children=wait`) is the turn running now: its clock reads from real time, not the fixture's day.
							...(BOARD_BUSY
								? boardTurnMessages(CHILDREN_WAIT ? Date.now() - 3 * MINUTE : NOW - 8 * MINUTE)
								: []),
						];
	return all.map((message, index) => ({
		type: "message",
		id: `${tabId}-entry-${index + 1}`,
		parentId: index === 0 ? null : `${tabId}-entry-${index}`,
		timestamp: new Date(Number(message.timestamp)).toISOString(),
		message,
	}));
}

export const MODELS = [
	MODEL,
	{ provider: "anthropic", id: "claude-opus-5", name: "Claude Opus 5", contextWindow: 1_000_000, maxTokens: 64_000 },
	{ provider: "openai", id: "gpt-6", name: "GPT-6", contextWindow: 800_000, maxTokens: 64_000 },
];

/** The messages `get_transcript_page` returns for a tab: the journal's messages, oldest first. */
export const transcriptFor = (tabId: string): Record<string, unknown>[] =>
	entriesFor(tabId).map(entry => entry.message);

export const PROVIDERS = [
	{ id: "anthropic", name: "Anthropic", authenticated: true, loginAvailable: true, disabled: false, modelCount: 2 },
	{ id: "openai", name: "OpenAI", authenticated: true, loginAvailable: true, disabled: false, modelCount: 1 },
];

/** What `get_git_changes` answers: a repository with three changed files. */
export const GIT_CHANGES = {
	isRepo: true,
	root: PROJECT,
	base: "HEAD",
	files: [
		{ path: "src/renderer/components/layout/sidebar/Sidebar.test.tsx", status: "M", added: 4, removed: 1 },
		{ path: "src/renderer/components/layout/sidebar/Sidebar.tsx", status: "M", added: 12, removed: 3 },
		{ path: "src/renderer/lib/wait-for.ts", status: "A", added: 21, removed: 0 },
	],
	truncated: false,
	head: {
		branch: "fix/sidebar-flake",
		upstream: "origin/main",
		ahead: 1,
		behind: 0,
		operation: null,
		stashes: 0,
		hasRemote: true,
	},
};

const SIDEBAR_TEST = "src/renderer/components/layout/sidebar/Sidebar.test.tsx";

/** What `get_git_diff` answers per changed file (unified diffs, as git prints them). */
export const GIT_DIFFS: Record<string, string> = {
	[SIDEBAR_TEST]: [
		`diff --git a/${SIDEBAR_TEST} b/${SIDEBAR_TEST}`,
		`--- a/${SIDEBAR_TEST}`,
		`+++ b/${SIDEBAR_TEST}`,
		"@@ -12,7 +12,10 @@ describe('Sidebar', () => {",
		"   it('lists the sessions', async () => {",
		"     await mount(<Sidebar />);",
		"-    expect(rowFor('Session /work/alpha/mine')).toBeTruthy();",
		"+    await waitFor(() => expect(rowFor('Session /work/alpha/mine')).toBeTruthy());",
		"   });",
		"+",
		"+  it('keeps the open session highlighted', async () => {",
		"+    await mount(<Sidebar active='mine' />);",
		"+    await waitFor(() => expect(rowFor('mine').dataset.active).toBe('true'));",
		"+  });",
		" });",
		"",
	].join("\n"),
};

interface FileTreeNode {
	name: string;
	path: string;
	kind: "dir" | "file";
	children?: FileTreeNode[];
}

/** The project's files; `FILE_TREE` nests them by path in first-seen order (src first, then the three root files the specs open). */
const PROJECT_FILES = [
	"src/renderer/lib/wait-for.ts",
	"package.json",
	"README.md",
	"page.html",
	"src/renderer/lib/format.ts",
	"src/renderer/App.tsx",
	"src/renderer/main.tsx",
	"src/renderer/components/layout/sidebar/Sidebar.tsx",
	"src/renderer/components/layout/Composer.tsx",
	"src/renderer/components/panels/FilesPanel.tsx",
	"src/renderer/components/panels/SessionTreeSheet.tsx",
	"src/renderer/components/settings/SettingsPage.tsx",
	"src/renderer/hooks/use-stats.ts",
	"src/renderer/stores/ui.ts",
	"src/renderer/stores/tabs.ts",
	"src/main/index.ts",
	"src/main/ipc.ts",
	"src/main/updater.ts",
	"src/main/schedules.ts",
	"src/shared/ipc-types.ts",
	"src/shared/rpc-types.ts",
	"src/shared/stats-types.ts",
	"tsconfig.json",
	"biome.json",
	"bun.lock",
	"vite.config.ts",
	"e2e/sidebar.e2e.ts",
	"e2e/settings.e2e.ts",
	"e2e/composer.e2e.ts",
	"docs/architecture.md",
	"docs/releasing.md",
	"docs/images/board.png",
	"scripts/build-memory.ts",
	"scripts/parity.ts",
	// The notebook unit 5's captures edit and run (e2e/notebook-exec-captures.e2e.ts).
	"docs/analysis.ipynb",
];

function nestFiles(paths: string[]): FileTreeNode[] {
	const roots: FileTreeNode[] = [];
	for (const path of paths) {
		const parts = path.split("/");
		let level = roots;
		parts.forEach((name, index) => {
			const nodePath = parts.slice(0, index + 1).join("/");
			const isFile = index === parts.length - 1;
			let node = level.find(entry => entry.path === nodePath);
			if (!node) {
				node = isFile
					? { name, path: nodePath, kind: "file" }
					: { name, path: nodePath, kind: "dir", children: [] };
				level.push(node);
			}
			level = node.children ?? level;
		});
	}
	return roots;
}

/** The workspace tree `fs:list` answers. */
export const FILE_TREE = nestFiles(PROJECT_FILES);

/** What `fs:read` answers per path. */
export const FILE_CONTENTS: Record<string, string> = {
	"src/renderer/lib/wait-for.ts":
		"/** Poll `check` until it stops throwing, or fail with its last error after `timeoutMs`. */\nexport async function waitFor(check: () => void, timeoutMs = 1000): Promise<void> {\n\tconst end = Date.now() + timeoutMs;\n\tfor (;;) {\n\t\ttry {\n\t\t\treturn check();\n\t\t} catch (error) {\n\t\t\tif (Date.now() > end) throw error;\n\t\t\tawait new Promise(resolve => setTimeout(resolve, 20));\n\t\t}\n\t}\n}\n",
	"package.json": '{\n\t"name": "momo",\n\t"private": true\n}\n',
	// The changed file of `GIT_CHANGES` the audit's Files viewer opens (e2e/responsive-surfaces.ts `panel-files-viewer`).
	"src/renderer/components/layout/sidebar/Sidebar.tsx":
		'import { useEffect, useState } from "react";\nimport { waitFor } from "../../../lib/wait-for";\n\n/** The session list beside the transcript. */\nexport function Sidebar({ sessions }: { sessions: string[] }) {\n\tconst [rows, setRows] = useState<string[]>([]);\n\tuseEffect(() => {\n\t\tsetRows(sessions);\n\t}, [sessions]);\n\treturn (\n\t\t<nav aria-label="Sessions">\n\t\t\t{rows.map(row => (\n\t\t\t\t<a href={row} key={row}>\n\t\t\t\t\t{row}\n\t\t\t\t</a>\n\t\t\t))}\n\t\t</nav>\n\t);\n}\n\nexport { waitFor };\n',
	"README.md": "# Momo\n\nA desktop for the omp agent.\n",
	"page.html":
		'<!doctype html><html><body style="margin:0;font:16px sans-serif"><h1>Report</h1><p style="height:2000px">A page an agent wrote.</p></body></html>\n',
	"src/renderer/components/chat/CodeBlock.tsx": "export function CodeBlock() { return null; }\n",
	"src/renderer/components/tools/ToolCard.tsx": "export function ToolCard() { return null; }\n",
	[CHAT_WAVE_VISUAL_FILE]: CHAT_WAVE_VISUAL_HTML,
	// A Ghostty config Settings › Appearance › Terminal finds and imports (unit 12; terminal-settings-captures.e2e.ts).
	"~/.config/ghostty/config":
		"# Ghostty\nfont-family = JetBrains Mono\nfont-size = 15\ntheme = tokyonight # dark\nbackground = #1a1b26\nforeground = #c0caf5\npalette = 0=#15161e\npalette = 1=#f7768e\npalette = 2=#9ece6a\npalette = 3=#e0af68\npalette = 4=#7aa2f7\npalette = 5=#bb9af7\npalette = 6=#7dcfff\npalette = 7=#a9b1d6\ncursor-style = bar\nkeybind = ctrl+a=select_all\n",
	"docs/analysis.ipynb":
		'{\n "cells": [\n  {\n   "cell_type": "markdown",\n   "metadata": {},\n   "source": [\n    "# Weekly numbers\\n",\n    "Sessions and tokens per day."\n   ]\n  },\n  {\n   "cell_type": "code",\n   "execution_count": null,\n   "metadata": {},\n   "outputs": [],\n   "source": [\n    "sessions = [12, 18, 9, 22, 15]\\n",\n    "sum(sessions)"\n   ]\n  },\n  {\n   "cell_type": "code",\n   "execution_count": null,\n   "metadata": {},\n   "outputs": [],\n   "source": [\n    "from IPython.display import HTML\\n",\n    "HTML(\'<table><tr><th>day</th><th>sessions</th></tr><tr><td>Mon</td><td>12</td></tr></table>\')"\n   ]\n  }\n ],\n "metadata": {\n  "kernelspec": {\n   "display_name": "Python 3",\n   "language": "python",\n   "name": "python3"\n  },\n  "language_info": {\n   "name": "python"\n  }\n },\n "nbformat": 4,\n "nbformat_minor": 5\n}\n',
};

/** The first screen of the harness terminal. */
export const TERMINAL_OUTPUT =
	"\u001b[32mseuput@laptop\u001b[0m:\u001b[34m~/momo\u001b[0m$ bun test\r\n 1200 passed\r\n$ ";

/** The repository and pull requests the PR center (Agents › Pull requests) shows. */
export const PR_REPO = { available: true as const, repo: "seuput/momo", defaultBranch: "main" };

export const PR_LIST: RpcPrListItem[] = [
	{
		number: 412,
		title: "Stack settings rows above a full-width control on a phone",
		url: "https://github.com/seuput/momo/pull/412",
		isDraft: false,
		authorLogin: "seuput",
		headRefName: "mobile/settings-master-detail",
		baseRefName: "main",
		additions: 214,
		deletions: 38,
		updatedAt: "2026-10-17T08:50:00Z",
		reviewDecision: null,
		checks: { success: 5, failure: 0, pending: 1 },
	},
	{
		number: 409,
		title: "Keep the model picker's search pinned while the list scrolls",
		url: "https://github.com/seuput/momo/pull/409",
		isDraft: true,
		authorLogin: "mina",
		headRefName: "picker/pinned-search",
		baseRefName: "main",
		additions: 31,
		deletions: 4,
		updatedAt: "2026-10-16T21:10:00Z",
		reviewDecision: null,
		checks: { success: 2, failure: 1, pending: 0 },
	},
];

export const PR_DETAIL: RpcPrDetail = {
	number: 412,
	title: "Stack settings rows above a full-width control on a phone",
	url: "https://github.com/seuput/momo/pull/412",
	isDraft: false,
	authorLogin: "seuput",
	body: "Settings opens as a list on a phone and each section is a pushed page.\n\n- rows stack label and control\n- the back gesture closes the page",
	baseRefName: "main",
	headRefName: "mobile/settings-master-detail",
	mergeStateStatus: "CLEAN",
	state: "OPEN",
	additions: 214,
	deletions: 38,
	reviewDecision: null,
	files: [
		{
			path: "src/renderer/components/settings/SettingsPage.tsx",
			changeType: "MODIFIED",
			additions: 120,
			deletions: 30,
		},
		{ path: "src/renderer/components/common/MasterDetail.tsx", changeType: "ADDED", additions: 94, deletions: 0 },
	],
	checks: [
		{ name: "check", status: "COMPLETED", conclusion: "SUCCESS" },
		{ name: "e2e (mobile)", status: "IN_PROGRESS", conclusion: null },
	],
};

/**
 * The GitHub center's and the PR detail's `github` answers: one host and the checkout's repository, an empty
 * conversation and stack, no files viewed and no rows in any list; any other operation answers `{}`.
 */
export function githubFixture(op: string, request?: Record<string, unknown>): unknown {
	switch (op) {
		case "item_peek":
			return waveCGithubItemPeek(request ?? {});
		case "hosts":
			return { hosts: ["github.com"], repo: PR_REPO.repo };
		case "pr_conversation":
			return { id: "PR_412", bodyImages: {}, comments: [], reviews: [], threads: [], timeline: [] };
		case "pr_files_viewed":
			return { id: "PR_412", files: [] };
		case "pr_stack":
		case "assignable":
		case "rate_limit":
			return [];
		case "pr_for_branch":
			return null;
		case "pr_template":
			return { body: null };
		case "project_list":
			return {
				projects: [
					{
						id: "PVT_1",
						owner: "dev",
						ownerType: "user",
						number: 3,
						title: "Session work",
						url: "https://github.com/users/dev/projects/3",
					},
				],
				partialFailure: null,
			};
		default:
			return op.endsWith("_list") ? [] : {};
	}
}

/** What `get_advisor_stats` answers: an advisor on another vendor's model, three notes delivered (Run popover, Insights). */
export const ADVISOR_USAGE: AdvisorUsage = {
	configured: true,
	active: true,
	subscription: false,
	cost: 0.454,
	calls: 18,
	tokens: { input: 96_400, output: 3_100, cacheRead: 71_000, total: 170_500 },
	advisories: { total: 3, blocker: 0, concern: 2, nit: 1, other: 0 },
	advisors: [{ name: "default", status: "running", model: "openai/gpt-6.1-sol", calls: 18, cost: 0.454 }],
};

/** What `get_session_stats` answers: the open session's figures (Insights › Activity › This session). */
export const SESSION_STATS: SessionStats = {
	sessionId: "sess-1-harness-fixture",
	userMessages: 7,
	assistantMessages: 7,
	toolCalls: 18,
	toolResults: 18,
	totalMessages: 14,
	tokens: { input: 48_200, output: 9_400, reasoning: 2_100, cacheRead: 310_000, cacheWrite: 12_000, total: 381_700 },
	premiumRequests: 0,
	cost: 1.84,
};

/** What `get_context_inspect` answers: category totals only. */
export const CONTEXT_INSPECT: RpcContextInspectResult = {
	model: "claude-sonnet-4-5",
	contextWindow: 200_000,
	usedTokens: 61_000,
	anchored: true,
	categories: {
		systemPrompt: 4_200,
		systemContext: 1_100,
		memoryFiles: 2_400,
		builtinTools: 9_800,
		mcpTools: 0,
		extensionTools: 1_500,
		skills: 3_000,
		messages: 39_000,
	},
	entries: [],
};
