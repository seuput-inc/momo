/**
 * `?quiet=bot-group`: six bots, a group of three of them and its room at work, for `e2e/bot-group-captures.e2e.ts`. A
 * post, two answers side by side, a hand-off, and two members answering now; `groupLive` is what `bots:roomLive` pushes
 * of them.
 */
import type { Bot, BotsRequest, BotsState, Item, Room, RoomLive, RoomMessage } from "../../shared/bots";
import { moveHarnessFile } from "./harness-files";

const ko = () => new URLSearchParams(location.search).get("lang") === "ko";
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
	return [
		bot("ada", ko() ? "에이다" : "Ada", text[0], { avatarColor: "iris", avatarShape: "orb" }),
		bot("rex", ko() ? "렉스" : "Rex", text[1], { avatarColor: "mint", avatarShape: "cat" }),
		bot("mina", ko() ? "미나" : "Mina", text[2], { avatarColor: "apricot", avatarShape: "cloud" }),
		bot("doc", ko() ? "도도" : "Dodo", text[3], { avatarColor: "sky", avatarShape: "pebble" }),
		bot("sora", ko() ? "소라" : "Sora", text[4], { avatarColor: "mint", avatarShape: "orb" }),
		bot("haru", ko() ? "하루" : "Haru", text[5], { avatarColor: "iris", avatarShape: "cloud" }),
	];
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
					? `화면은 준비됐어요. @${mina.name} 배포 순서를 확인해 주세요.`
					: `The screens are ready. @${mina.name}, please check the release order.`,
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
				turns: [turn(ada, "asked"), turn(rex, "asked"), turn(mina, "replied")],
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
	});
	const shop = say ? "쇼핑몰" : "storefront";
	return [
		item(31, "ada", "working", say ? "그룹 채팅 화면 다듬기" : "Polish the group chat", "momo"),
		item(12, "rex", "working", say ? "결제 흐름 검토" : "Review the checkout flow", shop),
		item(8, "mina", "waiting", say ? "릴리스 노트 확인 받기" : "Get the release notes checked", "momo"),
		item(32, "ada", "planned", say ? "장바구니 빈 화면 그리기" : "Draw the empty cart", shop),
		item(9, "mina", "planned", say ? "주간 회고 정리" : "Write up the weekly review"),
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

export function groupState(): BotsState {
	const room = groupRoom();
	const messages = [...room.messages, ...posted];
	return {
		bots: groupBots(),
		items: groupItems(),
		rooms: [{ ...room, messages, lastSeq: messages.length }],
	};
}

export function groupLive(): RoomLive {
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
