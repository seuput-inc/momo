import type { Bot, Item } from "../../shared/bots";

export const quietScenario = typeof location !== "undefined" ? new URLSearchParams(location.search).get("quiet") : null;

export function quietBots(home: string, dockWorkers = false): Bot[] {
	return quietScenario === "bot" || quietScenario === "bot-ask" || quietScenario === "peer-request" || dockWorkers
		? [
				{
					id: "fixture-quiet",
					name: "Synthetic bot",
					folder: "/fixture/renamed-bot",
					home,
					sessions: [home],
					paused: false,
					model: null,
					autoApprove: false,
					reach: [],
					...(quietScenario === "peer-request" && { legacyPeerRequest: "PC-A" }),
					staleDays: null,
					lookAround: null,
					tidy: null,
					quiet: [],
					createdAt: "2026-10-01T00:00:00Z",
					// `?workers`: item #52 names `child-1` (transport.ts), so its row reads by the item; the other keeps its
					// session's title (#71).
					...(dockWorkers && {
						workers: [
							{
								session: "child-1",
								tabId: "child-1",
								title: "Before starting, reset to the latest dev",
								cwd: "/fixture/renamed-bot",
								branch: "momo/agent/agent-52",
								since: "2026-11-27T00:00:00Z",
								state: "working" as const,
							},
							{
								session: "/fixture/sessions/plain-worker.jsonl",
								title: "Skill packs bump themselves daily",
								cwd: "/fixture/renamed-bot",
								branch: "momo/agent/agent-skills",
								since: "2026-11-27T00:00:00Z",
								state: "idle" as const,
							},
						],
					}),
				},
			]
		: [];
}

/** `?quiet=bot-ask`: the bot asked the owner on item #3 from its home chat (the chip in the transcript, Needs you in the panel). */
export function quietItems(bot: string, session: string): Item[] {
	if (quietScenario !== "bot-ask") return [];
	const at = "2026-11-27T00:00:00Z";
	const ko = new URLSearchParams(location.search).get("lang") === "ko";
	const asked = ko ? "릴리스를 언제 배포할까요?" : "When should the release go out?";
	return [
		{
			bot,
			id: "ask-3",
			number: 3,
			session,
			title: ko ? "배포 시간 정하기" : "Pick the release window",
			status: "needs_you",
			question: {
				id: 31,
				text: asked,
				options: ko ? ["오늘 오후", "내일 오전"] : ["This afternoon", "Tomorrow morning"],
				recommended: 0,
			},
			links: [],
			events: [{ id: 31, at, actor: "bot", kind: "asked", text: asked }],
			createdAt: at,
			updatedAt: at,
			version: 2,
		},
		{
			bot,
			id: "work-2",
			number: 2,
			session,
			title: ko ? "변경 기록 정리" : "Tidy the changelog",
			status: "working",
			links: [],
			events: [],
			createdAt: at,
			updatedAt: at,
			version: 1,
		},
	];
}

function askMessages(base: number): Record<string, unknown>[] {
	const ko = new URLSearchParams(location.search).get("lang") === "ko";
	const title = ko ? "배포 시간 정하기" : "Pick the release window";
	const asked = ko ? "릴리스를 언제 배포할까요?" : "When should the release go out?";
	return [
		{ role: "user", content: ko ? "이번 릴리스 배포 준비해 줘" : "Get this release ready to ship" },
		{
			role: "assistant",
			stopReason: "toolUse",
			content: [
				{
					type: "toolCall",
					name: "momo_item",
					id: "ask-call",
					arguments: {
						action: "set",
						item: "#3",
						ask: asked,
						options: ko ? ["오늘 오후", "내일 오전"] : ["This afternoon", "Tomorrow morning"],
						recommended: 0,
					},
				},
			],
		},
		{
			role: "toolResult",
			toolName: "momo_item",
			toolCallId: "ask-call",
			isError: false,
			content: [{ type: "text", text: `Item #3 [needs_you] ${title} — asks: ${asked} [question 31]` }],
		},
		{
			role: "assistant",
			content: [
				{
					type: "text",
					text: ko
						? "배포 시간만 정해 주시면 바로 진행할게요. 질문은 #3에 올려 두었어요."
						: "I'll ship as soon as you pick a time. The question is on #3.",
				},
			],
			stopReason: "stop",
			usage: { input: 23, output: 12, totalTokens: 35 },
		},
	].map((message, i) => ({ ...message, timestamp: base + i * 1000 }));
}

export function quietMessages(base: number): Record<string, unknown>[] {
	if (quietScenario === "bot-ask") return askMessages(base);
	const answer = (text: string) => ({
		role: "assistant",
		content: [{ type: "text", text }],
		stopReason: "stop",
		usage: { input: 23, output: 12, totalTokens: 35 },
	});
	const quiet = (id: string) => [
		{
			role: "developer",
			content:
				"<system-reminder>\nYou stopped with 1 incomplete todo item(s):\n- Test\n  - Check fixture\n\nPlease continue working on these tasks or mark them complete if finished.\n(Reminder 1/3)\n</system-reminder>",
		},
		{
			role: "custom",
			customType: "advisor",
			content: "Synthetic suggestion",
			details: { notes: [{ severity: "nit", note: "Synthetic suggestion" }] },
		},
		{
			role: "assistant",
			stopReason: "toolUse",
			content: [{ type: "toolCall", name: "read", id, arguments: { path: "fixture.txt" } }],
		},
		{
			role: "toolResult",
			toolName: "read",
			toolCallId: id,
			isError: false,
			content: [{ type: "text", text: "fixture" }],
		},
		answer("NO_REPLY"),
	];
	return [
		{ role: "user", content: "NO_REPLY를 인용한 사용자 메시지" },
		answer("보존할 사용자 결과"),
		...quiet("r1"),
		...quiet("r2"),
		{
			role: "custom",
			customType: "momo.mail",
			display: true,
			details: { id: "question-control", kind: "question", from: "child", text: "응답할 질문" },
			content: "응답할 질문",
		},
	].map((message, i) => ({ ...message, timestamp: base + i * 1000 }));
}
