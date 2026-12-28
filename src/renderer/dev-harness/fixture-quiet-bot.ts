import type { AgentReviewResult } from "../../shared/agent-control";
import type { Bot, BotWorker, Item } from "../../shared/bots";

import type { ItemsV2Reply } from "../../shared/items-v2";

export const quietScenario = typeof location !== "undefined" ? new URLSearchParams(location.search).get("quiet") : null;
export const isBotItemsScenario = quietScenario === "bot-items" || quietScenario === "bot-items-remote";
/**
 * `?quiet=bot-ask`; `?quiet=bot-asks`: the same chat with three questions waiting, long quick replies among them;
 * `?quiet=bot-steps`: with an item that asks three questions at once; `?quiet=bot-images`: with questions that show
 * pictures, attached and only named in the words (`e2e/question-images.e2e.ts` answers their reads).
 */
const isBotAskScenario = ["bot-ask", "bot-asks", "bot-steps", "bot-images"].includes(quietScenario ?? "");

/**
 * `?quiet=bot-items&review`: another session reviews #755's finished branch in that worker's checkout, opened without
 * naming the item, so #755's row carries it (#762). `&review=done`: the review is over and the row waits for its merge.
 */
const crossReview =
	isBotItemsScenario && typeof location !== "undefined" ? new URLSearchParams(location.search).get("review") : null;
const REVIEWER = "/fixture/sessions/look-755.jsonl";
const CHECKOUT = "/fixture/workspaces/agent-755";

function reviewWorkers(title: string): BotWorker[] {
	if (crossReview === null) return [];
	const since = "2026-11-27T00:00:00Z";
	return [
		{
			session: "/fixture/sessions/done-755.jsonl",
			tabId: "done-755",
			title: "Before starting, reset to the latest dev",
			cwd: CHECKOUT,
			branch: "momo/agent/agent-755",
			worktree: CHECKOUT,
			since,
			state: "idle",
			itemId: "sorted-755",
			itemNumber: 755,
			itemTitle: title,
			holdsItem: true,
		},
		{
			session: REVIEWER,
			tabId: "look-755",
			title:
				new URLSearchParams(location.search).get("lang") === "ko"
					? "스트리밍 저널 교차 리뷰"
					: "Streaming journal cross review",
			cwd: CHECKOUT,
			branch: null,
			since,
			state: crossReview === "done" ? "idle" : "working",
		},
	];
}

const reviewTitle = (ko: boolean) => (ko ? "스트리밍 저널 저장" : "Store the streaming journal");

export function quietBots(home: string, dockWorkers = false): Bot[] {
	return quietScenario === "bot" ||
		isBotAskScenario ||
		isBotItemsScenario ||
		quietScenario === "peer-request" ||
		dockWorkers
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
					specialty: "Ships Momo updates and checks builds.",
					createdAt: "2026-10-01T00:00:00Z",
					// `?quiet=bot-items` / `?quiet=bot-items-remote`: #42 and #46 each name a worker at work, #44 one that finished on a branch (#79, #140).
					...(isBotItemsScenario && {
						workers: [
							{
								session: "/fixture/sessions/live-42.jsonl",
								tabId: "live-42",
								title: "Before starting, reset to the latest dev",
								cwd: "/fixture/renamed-bot",
								branch: "momo/agent/agent-42",
								worktree: "/fixture/workspaces/agent-42",
								since: "2026-11-27T00:00:00Z",
								state: "working" as const,
								itemId: "sorted-42",
								itemNumber: 42,
								itemTitle:
									new URLSearchParams(location.search).get("lang") === "ko"
										? "항목 섹션 정렬"
										: "Sort the Items section",
							},
							{
								session: "/fixture/sessions/done-44.jsonl",
								title: "Before starting, reset to the latest dev",
								cwd: "/fixture/renamed-bot",
								branch: "momo/agent/agent-44",
								worktree: "/fixture/workspaces/agent-44",
								since: "2026-11-27T00:00:00Z",
								state: "idle" as const,
								itemId: "sorted-44",
								itemNumber: 44,
								itemTitle:
									new URLSearchParams(location.search).get("lang") === "ko"
										? "완료 목록 내부 스크롤"
										: "Scroll the done list in place",
							},
							{
								session: "/fixture/sessions/live-46.jsonl",
								tabId: "live-46",
								title: "Before starting, reset to the latest dev",
								cwd: "/fixture/renamed-bot",
								branch: "momo/agent/agent-46",
								worktree: "/fixture/workspaces/agent-46",
								since: "2026-11-27T00:00:00Z",
								state: "working" as const,
								itemId: "sorted-46",
								itemNumber: 46,
								itemTitle:
									new URLSearchParams(location.search).get("lang") === "ko"
										? "진행 중 항목 실시간 표현"
										: "Show items in progress live",
							},
							...reviewWorkers(reviewTitle(new URLSearchParams(location.search).get("lang") === "ko")),
						],
					}),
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

/**
 * `?quiet=bot-items`: a bot with items in every state, given out of order: two in progress, three waiting, and
 * twenty-seven done (three shown, the earlier ones behind the fold) with a canceled one among them (#76).
 */
function sortedItems(bot: string, session: string): Item[] {
	const ko = new URLSearchParams(location.search).get("lang") === "ko";
	const start = Date.parse("2026-11-01T00:00:00Z");
	const row = (number: number, status: Item["status"], title: string, extra: Partial<Item> = {}): Item => {
		const at = new Date(start + number * 3_600_000).toISOString();
		return {
			bot,
			id: `sorted-${number}`,
			number,
			session,
			title,
			status,
			links: [],
			events: [],
			createdAt: at,
			updatedAt: at,
			version: 1,
			...((status === "done" || status === "canceled") && { closedAt: at }),
			...extra,
		};
	};
	const done = ko
		? ["릴리스 노트 초안", "의존성 점검", "빌드 캐시 정리", "접근성 검사", "번역 키 동기화", "스크린샷 갱신"]
		: [
				"Draft the release notes",
				"Audit dependencies",
				"Clear the build cache",
				"Run the accessibility audit",
				"Sync locale keys",
				"Refresh screenshots",
			];
	return [
		row(41, "waiting", ko ? "디자인 검토 회신 기다리기" : "Wait for the design review", {
			wait: { text: ko ? "디자인 검토" : "Design review" },
		}),
		row(42, "working", ko ? "항목 섹션 정렬" : "Sort the Items section", {
			links: [{ kind: "session", ref: "/fixture/sessions/live-42.jsonl" }],
		}),
		row(43, "planned", ko ? "모바일 시트 점검" : "Check the phone sheet"),
		row(44, "working", ko ? "완료 목록 내부 스크롤" : "Scroll the done list in place", {
			usageTotal: 18_400,
			links: [{ kind: "session", ref: "/fixture/sessions/done-44.jsonl" }],
		}),
		row(45, "planned", ko ? "주간 보고서 작성" : "Write the weekly report"),
		row(46, "working", ko ? "진행 중 항목 실시간 표현" : "Show items in progress live", {
			links: [{ kind: "session", ref: "/fixture/sessions/live-46.jsonl" }],
		}),
		...(crossReview === null
			? []
			: [
					row(755, "working", reviewTitle(ko), {
						usageTotal: 2_400_000,
						links: [{ kind: "session", ref: "/fixture/sessions/done-755.jsonl" }],
					}),
				]),
		...Array.from({ length: 27 }, (_, i) =>
			row(10 + i, "done", `${done[i % done.length]} ${Math.floor(i / done.length) + 1}`),
		),
		row(40, "canceled", ko ? "취소된 실험" : "A canceled experiment"),
	];
}

/** `?quiet=bot-items`: main's review list of the bot's chat, what its two workers at work do now and run on (#79). */
export function quietReview(): AgentReviewResult {
	if (quietScenario !== "bot-items") return { items: [] };
	const ko = new URLSearchParams(location.search).get("lang") === "ko";
	const now = Date.now();
	const item = (tabId: string, step: string, ago: number): AgentReviewResult["items"][number] => ({
		tabId,
		title: "",
		state: "running",
		commitsAhead: 0,
		files: 0,
		added: 0,
		removed: 0,
		uncommitted: 0,
		answer: "",
		step,
		runningSince: now - ago,
	});
	return {
		items: [
			item("live-42", ko ? "bun test BotInspectorHome 실행 중" : "Running bun test BotInspectorHome", 194_000),
			item("live-46", ko ? "BotInspectorHome.tsx 수정 중" : "Editing BotInspectorHome.tsx", 47_000),
		],
		usage: {
			"live-42": { model: "openai/gpt-5.4", cost: 0 },
			"live-46": { model: "anthropic/claude-sonnet-5-5", cost: 0 },
		},
	};
}

/**
 * `?quiet=bot-items`: what the bot's host reads of its two workers at work (#109, `itemsLive`): a Claude Code worker in
 * a shell call and a Codex worker editing a file, each with its model and its turn's clock.
 */
export function quietLive(): ItemsV2Reply<{ protocol: 2; action: "itemsLive"; bot: string }> {
	if (!isBotItemsScenario) return { protocol: 2, live: [] };
	return {
		protocol: 2,
		live: [
			{
				item: "sorted-42",
				tool: "Bash",
				detail: "cargo test -p momo-core",
				model: "anthropic/claude-opus-5-5",
				elapsed: 194_000,
			},
			{ item: "sorted-46", tool: "Edit", detail: "BotInspectorHome.tsx", model: "openai/gpt-5.4", elapsed: 47_000 },
		],
	};
}

/**
 * `?quiet=bot-items` / `?quiet=bot-items-remote`: host-authoritative `botHome` snapshot (#140),
 * identical on local and paired-remote hosts.
 */
export function quietBotHome(bot: Bot): ItemsV2Reply<{ protocol: 2; action: "botHome"; bot: string }> {
	if (!isBotItemsScenario) {
		return {
			protocol: 2,
			bot: bot.id,
			workers: bot.workers ?? [],
			live: [],
			routines: [],
			backgroundTasks: [],
			identity: { specialty: bot.specialty ?? null, soulExists: true, memoryExists: true },
		};
	}
	const params = new URLSearchParams(location.search);
	const ko = params.get("lang") === "ko";
	const now = Date.now();
	const backgroundTasks =
		params.get("bg") === "2"
			? [
					{
						id: "job:bot1:push",
						title: "git push origin dev",
						kind: "terminal" as const,
						startedAtMs: now - 45_000,
					},
					{
						id: "schedule:gh-actions",
						title: ko ? "GitHub Actions 감시" : "GitHub Actions watch",
						kind: "schedule" as const,
						startedAtMs: now - 130_000,
					},
				]
			: [];
	const live42 = {
		usageTotal: 7_800_000,
		tokensPerSecond: 63.2,
		tool: "Bash",
		detail: "cargo test -p momo-core",
		model: "anthropic/claude-opus-5-5",
		progress: "2/3",
		elapsed: 194_000,
	};
	const live46 = {
		usageTotal: 142_300,
		tokensPerSecond: 36.7,
		estimatedRate: true,
		tool: "Edit",
		detail: "BotInspectorHome.tsx",
		model: "openai/gpt-5.4",
		elapsed: 47_000,
	};
	const look755 = {
		usageTotal: 384_000,
		tokensPerSecond: 48.1,
		tool: "Bash",
		detail: "cargo test -p momo-agentctl",
		model: "openai/gpt-5.4",
		elapsed: 252_000,
	};
	const lives = new Map([
		["live-42", live42],
		["live-46", live46],
		["look-755", look755],
	]);
	return {
		protocol: 2,
		bot: bot.id,
		workers: (bot.workers ?? []).map(w => ({
			...w,
			...(w.state === "working" && { live: lives.get(w.tabId ?? "") }),
			...(w.session === REVIEWER && { since: new Date(now - look755.elapsed).toISOString() }),
		})),
		live: [
			{ item: "sorted-42", session: "/fixture/sessions/live-42.jsonl", ...live42 },
			{ item: "sorted-46", session: "/fixture/sessions/live-46.jsonl", ...live46 },
		],
		routines: [
			{
				id: "routine-report",
				name: ko ? "주간 보고" : "Weekly report",
				state: "scheduled",
				next: "2026-12-08T09:00:00Z",
			},
		],
		backgroundTasks,
		identity: {
			specialty: bot.specialty ?? "Ships Momo updates and checks builds.",
			soulExists: true,
			memoryExists: true,
		},
	};
}

/** `?quiet=bot-images`: one attached picture, an older question whose words name two files, and two questions at once. */
function pictureItems(bot: string, session: string, at: string, ko: boolean): Item[] {
	const folder = "C:\\Users\\me\\AppData\\Local\\Studio-Previews\\v2-long-folder-name\\accounts-screen\\round-2\\";
	const kept = (digit: string, name: string) => ({ name, url: `momo-image:${digit.repeat(64)}` });
	const ask = (number: number, title: string, question: Omit<NonNullable<Item["question"]>, "id">): Item => ({
		bot,
		id: `ask-${number}`,
		number,
		session,
		title,
		status: "needs_you",
		question: { id: number * 10 + 1, ...question },
		links: [],
		events: [{ id: number * 10 + 1, at, actor: "bot", kind: "asked", text: title }],
		createdAt: at,
		updatedAt: at,
		version: 2,
	});
	const choices = ko ? ["이대로 확정", "수정 요청"] : ["Approve as is", "Ask for changes"];
	return [
		ask(126, ko ? "계정 화면 시안" : "Accounts screen draft", {
			text: ko
				? `계정 화면 시안(계정 탭 신설, 공급자 탭 정리)을 이대로 확정할까요? 비교 이미지: ${folder}01-compare-accounts-ko.png, 02-compare-providers-ko.png`
				: `Approve the accounts screen draft (a new Accounts tab, a tidier Providers tab)? Comparison: ${folder}01-compare-accounts-ko.png, 02-compare-providers-ko.png`,
			options: choices,
			recommended: 0,
		}),
		ask(127, ko ? "시작 화면" : "Start screen", {
			text: ko ? "새 시작 화면으로 바꿀까요?" : "Switch to the new start screen?",
			options: choices,
			recommended: 0,
			images: [kept("1", ko ? "시작 화면.png" : "start screen.png")],
		}),
		ask(128, ko ? "아이콘 세트" : "Icon set", {
			text: ko ? "두 가지만 정해 주세요." : "Two things to settle.",
			options: [],
			decisions: [
				{
					question: ko ? "어느 아이콘으로 할까요?" : "Which icons?",
					options: ["A", "B", "C"],
					images: ["1", "2", "3", "4", "5"].map(digit => kept(digit, `icon-${digit}.png`)),
				},
				{
					question: ko
						? "이 배너도 같이 바꿀까요? /Users/me/시안 모음/배너 최종.png"
						: "Change this banner too? /Users/me/final drafts/banner v2.png",
					options: ko ? ["네", "아니요"] : ["Yes", "No"],
				},
			],
		}),
	];
}

/** `?quiet=bot-ask`: the bot asked the owner on item #3 from its home chat (the chip in the transcript, Needs you in the panel). */
export function quietItems(bot: string, session: string): Item[] {
	if (isBotItemsScenario) return sortedItems(bot, session);
	if (!isBotAskScenario) return [];
	const at = "2026-11-27T00:00:00Z";
	const ko = new URLSearchParams(location.search).get("lang") === "ko";
	const asked = ko ? "릴리스를 언제 배포할까요?" : "When should the release go out?";
	if (quietScenario === "bot-images") return pictureItems(bot, session, at, ko);
	const more: Item[] =
		quietScenario === "bot-asks"
			? [
					{
						bot,
						id: "ask-5",
						number: 5,
						session,
						title: ko ? "캐시 범위" : "Cache scope",
						status: "needs_you",
						question: {
							id: 51,
							text: ko
								? "CI 캐시를 브랜치끼리 공유할까요?\n\n공유하면 빌드가 빨라지지만 오래된 산출물이 섞일 수 있어요."
								: "Share the CI cache across branches?\n\nSharing speeds builds up but can mix in stale artifacts.",
							options: ko
								? [
										"브랜치마다 캐시를 따로 두고, main에서만 매일 밤 새로 만들어 공유 캐시로 내려받게 하기",
										"모든 브랜치가 하나의 캐시를 공유하되, lockfile 해시가 바뀌면 그 브랜치 캐시만 새로 만들기",
										"캐시 끄기",
									]
								: [
										"Keep one cache per branch, and rebuild a shared one from main every night for branches to pull",
										"Share one cache across every branch, rebuilding a branch's own only when its lockfile hash changes",
										"Turn the cache off",
									],
							recommended: 1,
						},
						links: [],
						events: [{ id: 51, at, actor: "bot", kind: "asked", text: "cache" }],
						createdAt: at,
						updatedAt: at,
						version: 2,
					},
					{
						bot,
						id: "ask-6",
						number: 6,
						session,
						title: ko ? "변경 기록 문체" : "Changelog voice",
						status: "needs_you",
						question: {
							id: 61,
							text: ko ? "변경 기록을 어떤 문체로 쓸까요?" : "Which voice should the changelog use?",
							options: ko
								? ["사용자 관점 요약", "개발자용 상세 목록"]
								: ["User-facing summary", "Developer detail list"],
						},
						links: [],
						events: [{ id: 61, at, actor: "bot", kind: "asked", text: "voice" }],
						createdAt: at,
						updatedAt: at,
						version: 2,
					},
				]
			: quietScenario === "bot-steps"
				? [
						{
							bot,
							id: "ask-7",
							number: 7,
							session,
							title: ko ? "0.19 릴리스 준비" : "Prepare release 0.19",
							status: "needs_you",
							question: {
								id: 71,
								text: ko ? "릴리스 전에 세 가지만 정해 주세요." : "Three things to settle before the release.",
								options: [],
								decisions: [
									{
										question: ko ? "언제 배포할까요?" : "When should it go out?",
										options: ko ? ["오늘 오후", "내일 오전"] : ["This afternoon", "Tomorrow morning"],
										recommended: 1,
									},
									{
										question: ko ? "어떤 검사를 돌릴까요?" : "Which checks should run?",
										options: ko
											? ["스모크 테스트", "전체 E2E", "실기기 페어링"]
											: ["Smoke tests", "Full E2E", "Pairing on real devices"],
										multi: true,
									},
									{
										question: ko
											? "변경 기록 첫 줄에 무엇을 넣을까요?"
											: "What should the changelog open with?",
										options: [],
									},
								],
							},
							links: [],
							events: [{ id: 71, at, actor: "bot", kind: "asked", text: "release" }],
							createdAt: at,
							updatedAt: at,
							version: 2,
						},
					]
				: [];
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
		...more,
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
	if (isBotAskScenario) return askMessages(base);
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
