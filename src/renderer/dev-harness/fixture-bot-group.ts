/**
 * `?quiet=bot-group`: six bots, a group of three of them and its room at work, for `e2e/bot-group-captures.e2e.ts`. A
 * post, two answers side by side, a hand-off, and two members answering now; `groupLive` is what `bots:roomLive` pushes
 * of them. `&groups=many`: five more groups, one per number of members, and the work of all of them at hand.
 * `&work=<needs_you,working,waiting,planned>`: Mina has that many more items of each, for a row of long counts.
 * `&groups=talk`: the bots at work among themselves; Ada, writing to Rex, has posted it once the owner posts. Mina had
 * nothing to add to the first post, and one that has left the group could not be asked. `&words=<text>` is what Ada's
 * long post says instead. `&groups=idle`: nobody answers and nothing is in progress. `&workers=1`: the bots carry their
 * workers, as a host lists them: Ada's and Rex's at work, and Mina's finished one with a branch to merge.
 * `&groups=asks`: posts to one, two, four and all of six bots, two of them with long names, for the line that says whom a
 * post is for (`e2e/bot-group-recipients.e2e.ts`). `&names=long` gives those two their long names in any other view.
 */
import type { Bot, BotsRequest, BotsState, Item, Room, RoomLive, RoomMessage, RoomTurn } from "../../shared/bots";
import type { ItemsV2Reply } from "../../shared/items-v2";
import { PROJECT } from "./fixture";
import { moveHarnessFile } from "./harness-files";

const ko = () => new URLSearchParams(location.search).get("lang") === "ko";
/** More groups than one, each with another number of members. */
const many = () => new URLSearchParams(location.search).get("groups") === "many";
/** Bots writing to each other: long, short and still being written, beside what they tell the owner. */
const talk = () => new URLSearchParams(location.search).get("groups") === "talk";
/** Nobody answers and no item is in progress. */
const idle = () => new URLSearchParams(location.search).get("groups") === "idle";
/** Posts to one bot and to many, some with long names. */
const asks = () => new URLSearchParams(location.search).get("groups") === "asks";
/** Two of the bots have names no narrow row holds whole. */
const longNames = () => asks() || new URLSearchParams(location.search).get("names") === "long";
const at = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();

const bot = (id: string, name: string, specialty: string, over: Partial<Bot> = {}): Bot => ({
	id,
	name,
	specialty,
	folder: `/fixture/bots/${id}`,
	home: `/fixture/sessions/${id}-home.jsonl`,
	sessions: [`/fixture/sessions/${id}-home.jsonl`],
	paused: false,
	model: null,
	autoApprove: false,
	reach: [],
	allPaired: true,
	staleDays: null,
	createdAt: "2026-12-01T00:00:00Z",
	...over,
});

/** The model the group's bots run on, as `roomModel` last set it. */
let runs: Bot["runs"] = {
	backend: { kind: "provider_cli", provider: "claude_code" },
	modelId: "claude-opus-5-5",
	effort: "high",
};

export function groupModel({ model }: Extract<BotsRequest, { action: "roomModel" }>): void {
	runs = model;
}

export function groupBots(): Bot[] {
	const text = ko()
		? [
				"제품 흐름과 화면을 설계해요",
				"변경을 검토하고 위험을 찾아요",
				"릴리스와 배포를 맡아요",
				"문서를 정리해요",
				"문의에 답해요",
				"지표를 살펴요",
			]
		: [
				"Designs flows and screens",
				"Reviews changes, finds risks",
				"Ships releases",
				"Keeps the docs",
				"Answers questions",
				"Watches the numbers",
			];
	const team = { runs };
	const staffed = new URLSearchParams(location.search).has("workers");
	const long = ko()
		? ["릴리스 노트와 배포 문서를 함께 챙기는 도도", "고객 문의와 장애 알림을 밤새 살피는 하루"]
		: ["Dodo who keeps the release notes and docs", "Haru who watches support and alerts overnight"];
	const listed = [
		bot("ada", ko() ? "에이다" : "Ada", text[0], { avatarColor: "iris", avatarShape: "orb", ...team }),
		bot("rex", ko() ? "렉스" : "Rex", text[1], { avatarColor: "mint", avatarShape: "cat", ...team }),
		bot("mina", ko() ? "미나" : "Mina", text[2], { avatarColor: "apricot", avatarShape: "cloud", ...team }),
		bot("doc", longNames() ? long[0] : ko() ? "도도" : "Dodo", text[3], {
			avatarColor: "sky",
			avatarShape: "pebble",
		}),
		bot("sora", ko() ? "소라" : "Sora", text[4], { avatarColor: "mint", avatarShape: "orb" }),
		bot("haru", longNames() ? long[1] : ko() ? "하루" : "Haru", text[5], {
			avatarColor: "iris",
			avatarShape: "cloud",
		}),
		// In no group, so Bots still lists one beside the groups.
		...(many() ? [bot("noa", ko() ? "노아" : "Noa", "", { avatarColor: "sky", avatarShape: "orb" })] : []),
	];
	return staffed ? listed.map(known => ({ ...known, workers: groupBotHome(known).workers })) : listed;
}

function groupRoom(): Room {
	const [ada, rex, mina] = groupBots();
	const say = ko();
	const turn = (of: Bot, state: "asked" | "replied") => ({ bot: of.id, name: of.name, state, at: at(2) });
	return {
		id: "room-release",
		name: say ? "릴리스 팀" : "Release crew",
		members: [ada.id, rex.id, mina.id],
		replyMode: `bot:${ada.id}`,
		createdAt: at(600),
		lastSeq: 5,
		seen: {},
		threads: Object.fromEntries([ada, rex, mina].map(of => [of.id, `/fixture/sessions/${of.id}-room.jsonl`])),
		messages: [
			{
				id: "m1",
				seq: 1,
				at: at(9),
				author: "owner",
				name: "",
				text: say
					? `@${ada.name} @${rex.name} 이번 릴리스에 그룹 채팅을 넣어도 될까?`
					: `@${ada.name} @${rex.name} can group chat go in this release?`,
				turns: [turn(ada, "replied"), turn(rex, "replied")],
				hops: 0,
			},
			{
				id: "m2",
				seq: 2,
				at: at(8),
				author: rex.id,
				name: rex.name,
				text: say
					? "막는 문제는 없어요.\n\n- 봇마다 전용 스레드를 써서 홈 채팅이 섞이지 않아요\n- 같은 봇끼리 되풀이해 부르지 않아요"
					: "Nothing blocks it.\n\n- Each bot has its own thread, so home chats stay clean\n- No two bots keep calling each other",
				turns: [],
				hops: 1,
			},
			{
				id: "m3",
				seq: 3,
				at: at(7),
				author: ada.id,
				name: ada.name,
				text: say
					? `화면은 준비됐어요. @${mina.name} 배포 순서를 확인해 주세요. 남은 차례는 이렇습니다.\n\n1. 세 플랫폼 검사 결과를 모아요\n2. 변경 기록에 그룹 채팅 항목을 넣어요\n3. \`release@momo\` 태그 규칙을 확인해요\n4. 이전 버전에서 올라오는 업데이트를 시험해요\n5. 릴리스 노트 초안을 @${rex.name}에게 보여 줘요\n6. 문제가 없으면 올리고 여기에 알려 주세요`
					: `The screens are ready. @${mina.name}, please check the release order. This is what is left.\n\n1. Collect the three platform checks\n2. Add group chat to the changelog\n3. Check the \`release@momo\` tag rule\n4. Try the update from the version before\n5. Show the draft notes to @${rex.name}\n6. Ship it if nothing blocks, and say so here`,
				turns: [turn(mina, "replied")],
				hops: 1,
			},
			{
				id: "m4",
				seq: 4,
				at: at(5),
				author: mina.id,
				name: mina.name,
				text: say
					? "세 플랫폼 검사가 끝나면 바로 올릴 수 있어요."
					: "It can ship as soon as the three platform checks finish.",
				turns: [],
				hops: 2,
			},
			{
				id: "m5",
				seq: 5,
				at: at(1),
				author: "owner",
				name: "",
				text: say ? "@전체 각자 남은 일을 정리해 줘" : "@all list what is left for each of you",
				turns: [
					turn(ada, idle() ? "replied" : "asked"),
					turn(rex, idle() ? "replied" : "asked"),
					turn(mina, "replied"),
				],
				hops: 0,
			},
			{
				id: "m6",
				seq: 6,
				at: at(0),
				author: mina.id,
				name: mina.name,
				text: say ? "변경 기록과 릴리스 노트만 남았어요." : "Only the changelog and the release notes.",
				turns: [],
				hops: 1,
			},
		],
	};
}

/** What Ada writes to Rex and what Rex writes to the owner. */
function talkWords(): Record<"ada" | "rex", string> {
	return ko()
		? {
				ada: "@렉스 휴대폰 화면을 한 번 더 봐 주세요. 멤버 목록 간격을 고쳤고, 확인할 곳은 세 군데예요.\n\n1. 390px에서 이름이 잘리지 않는지\n2. 어두운 테마에서 구분선이 보이는지\n3. 답하는 중에 화면이 튀지 않는지\n\n고친 파일은 `RoomPanel.tsx` 하나예요. 문제가 없으면 미나에게 넘길게요.",
				rex: "검토를 마쳤어요. 막는 문제는 없어요.\n\n- 봇마다 전용 스레드를 써서 홈 채팅이 섞이지 않아요\n- 같은 봇끼리 되풀이해 부르지 않아요\n- 휴대폰 화면도 확인했어요\n\n남은 일은",
			}
		: {
				ada: "@Rex please look at the phone once more. I fixed the member list's spacing, and there are three things to check.\n\n1. No name is cut at 390px\n2. The rule shows in the dark theme\n3. Nothing jumps while a bot answers\n\nOnly `RoomPanel.tsx` changed. If it holds, I hand it to Mina.",
				rex: "The review is done. Nothing blocks it.\n\n- Each bot has its own thread, so home chats stay clean\n- No two bots keep calling each other\n- The phone is checked too\n\nWhat is left is",
			};
}

function talkMessages(): RoomMessage[] {
	const [ada, rex, mina, doc] = groupBots();
	const say = ko();
	const [asks, , handsOn] = groupRoom().messages;
	const turn = (of: Bot, state: RoomTurn["state"], error?: string): RoomTurn => ({
		bot: of.id,
		name: of.name,
		state,
		at: at(2),
		error,
	});
	const failed = turn(doc, "failed", say ? "일시정지된 봇이에요." : "This bot is paused.");
	const done = posted.length > 0;
	return [
		{ ...asks, root: 1, turns: [turn(ada, "replied"), turn(rex, "asked"), turn(mina, "passed"), failed] },
		{ ...handsOn, seq: 2, root: 1, text: new URLSearchParams(location.search).get("words") ?? handsOn.text },
		{
			...handsOn,
			id: "m3-short",
			seq: 3,
			at: at(4),
			author: mina.id,
			name: mina.name,
			text: say
				? `@${ada.name} 순서를 확인했어요. 세 플랫폼 검사가 끝나면 바로 올릴 수 있어요.`
				: `@${ada.name} the order holds. It can ship as soon as the three platform checks finish.`,
			turns: [turn(ada, done ? "replied" : "asked")],
			hops: 2,
			root: 1,
		},
		...(done
			? [
					{
						...handsOn,
						id: "m4-posted",
						seq: 4,
						at: at(0),
						text: talkWords().ada,
						turns: [turn(rex, "asked")],
						hops: 3,
						root: 1,
					},
				]
			: []),
	];
}

/** Whom each post of `&groups=asks` is for, after the owner's first: `[author, ...asked]`. */
const ASKS = [
	["ada", "rex"],
	["ada", "rex", "mina"],
	["ada", "rex", "mina", "sora", "doc"],
	["ada", "doc"],
	["doc", "haru"],
	["haru", "doc", "ada", "rex", "mina", "sora"],
	["rex", "ada"],
] as const;

function asksRoom(room: Room): Room {
	const bots = groupBots().slice(0, 6);
	const say = ko();
	const of = (id: string) => bots.find(entry => entry.id === id) ?? bots[0];
	const post = (seq: number, author: Bot, to: readonly Bot[], text: string): RoomMessage => ({
		id: `ask-${seq}`,
		seq,
		at: at(40 - seq * 4),
		author: author.id,
		name: author.name,
		text,
		turns: to.map(({ id, name }) => ({ bot: id, name, state: "replied", at: at(1) })),
		hops: 2,
		root: 1,
	});
	const words = say ? "확인할 곳을 정리했어요." : "here is what to check.";
	const messages = ASKS.map(([author, ...to], index) =>
		post(index + 2, of(author), to.map(of), `${to.map(id => `@${of(id).name}`).join(" ")} ${words}`),
	);
	const [ada, ...rest] = bots;
	const everyone = post(9, ada, rest, say ? `@전체 ${words}` : `@all ${words}`);
	everyone.turns[0].state = "asked";
	return {
		...room,
		members: bots.map(({ id }) => id),
		threads: {},
		messages: [
			{ ...room.messages[0], root: 1, turns: [{ bot: ada.id, name: ada.name, state: "replied", at: at(39) }] },
			...messages,
			everyone,
		],
	};
}

/** The members' items, of two projects and of none. */
function groupItems(): Item[] {
	const say = ko();
	const item = (number: number, of: string, status: Item["status"], title: string, project?: string): Item => ({
		id: `group-item-${number}`,
		bot: of,
		number,
		session: `/fixture/sessions/${of}-home.jsonl`,
		title,
		status,
		links: [],
		events: [],
		createdAt: at(300),
		updatedAt: at(number),
		version: 1,
		project,
		projectFolder: project && (project === "momo" ? PROJECT : "/Users/dev/projects/storefront"),
	});
	const shop = say ? "쇼핑몰" : "storefront";
	const more = (new URLSearchParams(location.search).get("work") ?? "").split(",").map(Number);
	const extra = (["needs_you", "working", "waiting", "planned"] as const).flatMap((status, kind) =>
		Array.from({ length: more[kind] || 0 }, (_, n) =>
			item(100 + kind * 100 + n, "mina", status, `${say ? "할 일" : "Work"} ${kind + 1}-${n + 1}`, "momo"),
		),
	);
	const done = (number: number, of: string, title: string, tokens: number, project?: string): Item => ({
		...item(number, of, "done", title, project),
		closedAt: at(number * 3),
		usageTotal: tokens,
	});
	const inProgress = [
		item(31, "ada", "working", say ? "그룹 채팅 화면 다듬기" : "Polish the group chat", "momo"),
		item(12, "rex", "working", say ? "결제 흐름 검토" : "Review the checkout flow", shop),
	];
	return [
		...extra,
		...(idle() ? [] : inProgress),
		item(8, "mina", "waiting", say ? "릴리스 노트 확인 받기" : "Get the release notes checked", "momo"),
		item(32, "ada", "planned", say ? "장바구니 빈 화면 그리기" : "Draw the empty cart", shop),
		item(9, "mina", "planned", say ? "주간 회고 정리" : "Write up the weekly review"),
		done(28, "rex", say ? "로그인 오류 고치기" : "Fix the login error", 412_000, shop),
		done(27, "ada", say ? "알림 화면 그리기" : "Draw the notices", 96_400, "momo"),
		done(29, "mina", say ? "지난 릴리스 되짚기" : "Look back at the last release", 58_200, "momo"),
		done(33, "ada", say ? "아이콘 정리" : "Tidy the icons", 21_000, "momo"),
		done(34, "rex", say ? "검사 시간 줄이기" : "Shorten the checks", 133_000, "momo"),
	];
}

/** What was posted in this page, after the fixture's own posts. */
const posted: RoomMessage[] = [];

export function groupPost({ messageId, text, attachments }: Extract<BotsRequest, { action: "roomPost" }>): void {
	const seq = 7 + posted.length;
	posted.push({
		id: messageId,
		seq,
		at: at(0),
		author: "owner",
		name: "",
		text,
		attachments: attachments?.map(({ path }, n) => {
			const name = path.slice(path.lastIndexOf("/") + 1);
			const kept = `room-release/${seq}-${n}/${name}`;
			return { name, path: kept, ...moveHarnessFile(path, kept) };
		}),
		turns: [],
		hops: 0,
	});
}

const LIVE = {
	ada: {
		usageTotal: 1_284_000,
		tokensPerSecond: 58.4,
		tool: "Edit",
		detail: "BotRoom.tsx",
		model: "anthropic/claude-opus-5-5",
		elapsed: 194_000,
	},
	rex: {
		usageTotal: 342_700,
		tokensPerSecond: 41.2,
		estimatedRate: true,
		tool: "Bash",
		detail: "bun run test:checkout",
		model: "anthropic/claude-opus-5-5",
		elapsed: 47_000,
	},
} as const;

/** What the group's bots do now: Ada and Rex each have a worker on an item. */
export function groupBotHome(bot: Bot): ItemsV2Reply<{ protocol: 2; action: "botHome"; bot: string }> {
	const live = LIVE[bot.id as keyof typeof LIVE];
	const item = live && groupItems().find(known => known.bot === bot.id && known.status === "working");
	return {
		protocol: 2,
		bot: bot.id,
		workers: item
			? [
					{
						session: `/fixture/sessions/${bot.id}-worker.jsonl`,
						tabId: `worker-${bot.id}`,
						title: item.title,
						cwd: "/fixture",
						branch: `momo/${bot.id}`,
						since: at(4),
						state: "working",
						itemId: item.id,
						holdsItem: true,
						live,
					},
				]
			: bot.id === "mina" && new URLSearchParams(location.search).has("workers") && !idle()
				? [
						{
							session: "/fixture/sessions/mina-worker.jsonl",
							tabId: "worker-mina",
							title: ko() ? "변경 기록 정리" : "Tidy the changelog",
							cwd: "/fixture",
							branch: "momo/mina",
							since: at(12),
							state: "idle",
						},
					]
				: [],
		live: item ? [{ item: item.id, session: `/fixture/sessions/${bot.id}-worker.jsonl`, ...live }] : [],
		routines: [],
		backgroundTasks: [],
		identity: { specialty: bot.specialty ?? null, soulExists: true, memoryExists: true },
	};
}

/** One more group for one, two, four, five and six members. */
function moreRooms(room: Room): Room[] {
	const names = ko()
		? ["문서", "디자인 검토", "고객 지원", "주간 회고", "전체 회의"]
		: ["Docs", "Design review", "Support", "Weekly review", "All hands"];
	const members = [["doc"], ["sora", "haru"], ["doc", "sora", "haru", "rex"]];
	const all = groupBots()
		.map(({ id }) => id)
		.slice(0, 6);
	return [...members, all.slice(0, 5), all].map((ids, index) => ({
		...room,
		id: `room-${index}`,
		name: names[index],
		members: ids,
		replyMode: "all",
		messages: room.messages.slice(3, 4),
		lastSeq: 1,
		threads: {},
	}));
}

export function groupState(): BotsState {
	const room = asks() ? asksRoom(groupRoom()) : groupRoom();
	const messages = [...(talk() ? talkMessages() : room.messages), ...posted];
	return {
		bots: groupBots(),
		items: groupItems(),
		rooms: [{ ...room, messages, lastSeq: messages.length }, ...(many() ? moreRooms(room) : [])],
	};
}

export function groupLive(): RoomLive {
	if (idle()) return { room: "room-release", reset: true, live: [] };
	if (asks()) {
		const [, , mina, doc, , haru] = groupBots();
		const text = `@${haru.name} @${mina.name} @${doc.name} ${ko() ? "이어서 봐 주세요" : "please carry on"}`;
		const tool = "mcp__storefront__search_every_order_of_the_week";
		return {
			room: "room-release",
			reset: true,
			live: [{ bot: "rex", tabId: "room-rex", phase: "tool", tool, at: 0, text }],
		};
	}
	if (talk())
		return {
			room: "room-release",
			reset: true,
			live: (["ada", "rex"] as const).map(bot => ({
				bot,
				tabId: `room-${bot}`,
				phase: "writing",
				at: 0,
				text: talkWords()[bot],
			})),
		};
	const text = ko()
		? "남은 일은 두 가지예요.\n\n1. 휴대폰에서 멤버 고르기 간격 맞추기\n2. 빈 방 화면의"
		: "Two things are left.\n\n1. Spacing of the member list on a phone\n2. The empty room's";
	return {
		room: "room-release",
		reset: true,
		live: [
			{ bot: "ada", tabId: "room-ada", phase: "writing", at: 0, text },
			{ bot: "rex", tabId: "room-rex", phase: "tool", tool: "bash", at: 0, text: "" },
		],
	};
}
