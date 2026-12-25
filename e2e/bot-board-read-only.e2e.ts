/**
 * The board is its bot's (#1032): the owner reads a bot's and a group's items, opens one and answers the question it
 * asks, and nothing there checks, moves, closes, snoozes, adds or comments on an item, under the pointer either. On the
 * dev harness (`vite.harness.config.ts`), a desktop window and a phone. `MOMO_BOT_BOARD_SHOTS=<dir>` keeps the pictures.
 */
import * as path from "node:path";
import { expect, type Locator, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { type Bot, type BotsRequest, type BotsState, ITEMS_V2_CHANGED, type Item } from "../src/shared/bots";
import { openBotTab } from "./bot-tab";
import { captureTo } from "./harness";

const SHOTS = process.env.MOMO_BOT_BOARD_SHOTS;

declare global {
	interface Window {
		boardHost(request: BotsRequest): Promise<BotsState>;
	}
}

let server: ViteDevServer;
let origin: string;
test.beforeAll(async () => {
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port: 0, strictPort: false, hmr: false },
		logLevel: "error",
	});
	await server.listen();
	const address = server.httpServer?.address();
	origin = `http://127.0.0.1:${typeof address === "object" && address ? address.port : 0}`;
});
test.afterAll(() => server?.close());

const HOME = "/projects/atlas/home.jsonl";

function board(): BotsState {
	const now = Date.now();
	const ago = (minutes: number) => new Date(now - minutes * 60_000).toISOString();
	const maple: Bot = {
		id: "maple",
		name: "메이플",
		folder: "/projects/atlas",
		home: HOME,
		sessions: [HOME],
		paused: false,
		model: null,
		autoApprove: false,
		reach: [],
		staleDays: 7,
		createdAt: ago(9000),
	};
	const row = (number: number, status: Item["status"], title: string, extra: Partial<Item> = {}): Item => ({
		id: `item-${number}`,
		bot: maple.id,
		number,
		session: HOME,
		title,
		status,
		links: [],
		events: [{ id: number * 10, at: ago(400 - number), actor: "bot", kind: "made", text: status }],
		createdAt: ago(400 - number),
		updatedAt: ago(60 - number),
		version: 1,
		...extra,
	});
	const text = "이번 배포에 새 첫 화면을 포함할까요?";
	return {
		bots: [maple],
		items: [
			row(1, "needs_you", "첫 화면 배포 범위", {
				description: "새 첫 화면은 검증이 끝났고, 도움말 문구만 남아 있어요.",
				doneMeans: "첫 화면과 도움말이 같은 배포에 나간다.",
				links: [
					{ kind: "session", ref: "/projects/atlas/worker.jsonl", title: "첫 화면 작업", state: "done" },
					{ kind: "url", ref: "https://example.com/spec", title: "화면 명세" },
				],
				question: { id: 12, text, options: ["이번에 포함", "다음 배포로"], recommended: 0 },
				events: [
					{ id: 10, at: ago(300), actor: "bot", kind: "made", text: "planned" },
					{ id: 11, at: ago(200), actor: "bot", kind: "status", from: "planned", text: "working" },
					{ id: 12, at: ago(20), actor: "bot", kind: "asked", text },
				],
			}),
			row(2, "working", "가져오기 속도 개선", {
				description: "큰 파일을 나누어 읽어요.",
				doneMeans: "1만 줄 파일을 2초 안에 읽는다.",
				links: [{ kind: "session", ref: "/projects/atlas/import.jsonl", title: "가져오기 작업", state: "working" }],
			}),
			row(3, "waiting", "디자인 검토 회신", { wait: { text: "디자인 팀의 검토 의견", at: ago(90) } }),
			row(4, "planned", "주간 보고서 정리"),
			row(5, "planned", "번역 키 점검", { snoozedUntil: new Date(now + 26 * 3_600_000).toISOString() }),
			row(6, "planned", "오래된 실험 정리", { stale: true }),
			row(7, "done", "릴리스 노트 초안", { closedAt: ago(50) }),
		],
	};
}

/** Every control inside `scope`, by what it is called. */
const controls = (scope: Locator) =>
	scope
		.locator('button:visible, input:visible, textarea:visible, select:visible, [role="checkbox"]:visible')
		.evaluateAll(list => list.map(node => (node.getAttribute("aria-label") ?? node.textContent ?? "").trim()));

/** The pointer over a row leaves its mark in place and brings no control out. */
async function expectReadOnlyRow(page: Page, row: Locator): Promise<void> {
	await row.hover();
	await page.waitForTimeout(250);
	await expect(row.locator('input, [role="checkbox"], [draggable="true"]')).toHaveCount(0);
	await expect(row.locator("[data-item-glyph]").first()).toBeVisible();
}

for (const [size, viewport] of [
	["desktop", { width: 1440, height: 900 }],
	["mobile", { width: 390, height: 844 }],
] as const) {
	const mobile = size === "mobile";
	const look = `theme=dark&lang=ko${mobile ? "&web=1" : "&platform=darwin"}`;

	test(`${size}: a bot's list and an item read only, and the question it asks is answered there`, async ({
		browser,
	}) => {
		test.setTimeout(120_000);
		const context = await browser.newContext({ viewport, hasTouch: mobile, reducedMotion: "reduce" });
		const page = await context.newPage();
		const state = board();
		const sent: BotsRequest[] = [];
		const push = () =>
			page.evaluate(channel => window.__harness?.emit(channel, { device: null, reseed: true }), ITEMS_V2_CHANGED);
		const shot = (name: string) => captureTo(SHOTS, page, `bot-board-${name}-${size}-dark`);
		try {
			await page.exposeFunction("boardHost", async (request: BotsRequest): Promise<BotsState> => {
				if (request.action !== "item" && request.action !== "itemBatch") return state;
				sent.push(request);
				const item = state.items.find(entry => "id" in request && entry.id === request.id);
				if (request.action !== "item" || !request.answer || !item?.question) return state;
				item.events.push({
					id: 100,
					at: new Date().toISOString(),
					actor: "owner",
					kind: "answered",
					text: request.answer.text,
					question: item.question.id,
				});
				item.status = "working";
				item.version++;
				delete item.question;
				await push();
				return state;
			});
			await page.goto(`${origin}/harness.html?${look}`);
			await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
			// Headless Chromium draws no backdrop blur: the app's own look for a computer without a GPU.
			await page.evaluate(() => {
				document.documentElement.setAttribute("data-gpu", "software");
				if (window.__harness) window.__harness.bots = window.boardHost;
			});
			await push();
			if (mobile) await page.evaluate(() => window.__stores?.ui.setState({ sidebarVisible: true }));
			await expect(page.locator('[data-bot-row="maple"]:visible')).toBeVisible();
			const pane = await openBotTab(page, "maple");
			const list = pane.locator("[data-bot-items]");
			for (const group of ["planned", "snoozed", "stale", "closed"])
				await list.locator(`[data-bot-items-group="${group}"] [aria-expanded="false"]`).click();
			const rows = list.locator("[data-bot-item]");
			await expect(rows).toHaveCount(7);
			for (const row of await rows.all()) await expectReadOnlyRow(page, row);
			// The filter, a fold for each of the seven groups, and one button for each row: nothing else to press.
			expect(await controls(list)).toHaveLength(1 + 7 + 7);
			await list.locator('[data-bot-item="2"]').hover();
			await shot("list-hover");

			await list.locator('[data-bot-item="2"] button').click();
			const item = pane.locator("[data-bot-item-page]");
			await expect(item.locator('[data-bot-item-status="working"]')).toBeVisible();
			await expect(item.locator('input, textarea, select, [aria-haspopup="menu"]')).toHaveCount(0);
			await shot("item-working");
			await item.locator("[data-bot-item-back]").click();

			await list.locator('[data-bot-item="1"] button').click();
			await expect(item.locator('[data-bot-item-question="12"] [data-choice]')).toHaveCount(2);
			await expect(item.locator('[aria-haspopup="menu"]')).toHaveCount(0);
			const box = item.locator("[data-bot-item-answer-box] textarea");
			await expect(box).toBeVisible();
			await shot("item-question");
			await box.fill("첫 화면만 이번에 포함해 주세요");
			await item.locator("[data-bot-item-answer-box] button").click();
			await expect(item.locator('[data-bot-item-status="working"]')).toBeVisible();
			await expect(item.locator("[data-bot-item-answer-box]")).toHaveCount(0);
			await expect(item.locator('[data-bot-item-comment="100"]')).toContainText("첫 화면만 이번에 포함해 주세요");
			await shot("item-answered");
			expect(sent).toEqual([
				expect.objectContaining({
					action: "item",
					id: "item-1",
					answer: { text: "첫 화면만 이번에 포함해 주세요", question: 12 },
				}),
			]);
		} finally {
			await context.close();
		}
	});

	test(`${size}: a group's list and the board of all sessions offer nothing that edits an item`, async ({
		browser,
	}) => {
		test.setTimeout(120_000);
		const context = await browser.newContext({ viewport, hasTouch: mobile, reducedMotion: "reduce" });
		const page = await context.newPage();
		const shot = (name: string) => captureTo(SHOTS, page, `bot-board-${name}-${size}-dark`);
		try {
			await page.goto(`${origin}/harness.html?${look}&quiet=bot-group`);
			await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
			await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
			if (mobile) await page.evaluate(() => window.__stores?.ui.setState({ sidebarVisible: true }));
			await page.locator("[data-bot-group-row]:visible").click();
			await expect(page.locator("[data-bot-room]")).toBeVisible();
			if (mobile) await page.locator("[data-page-tab-bar] [data-panel-toggle] button").click();
			const list = page.locator("[data-room-item-list]:visible");
			const rows = list.locator("li");
			await expect(rows.first()).toBeVisible();
			for (const row of await rows.all()) await expectReadOnlyRow(page, row);
			await rows.first().hover();
			await shot("group-hover");
			await list.locator("[data-inspector-open-item] button").first().click();
			const item = page.locator("[data-bot-item-page]:visible");
			await expect(item.locator("[data-bot-item-status]")).toBeVisible();
			await expect(item.locator('[aria-haspopup="menu"]')).toHaveCount(0);
			await shot("group-item");

			await page.evaluate(() => {
				const ui = window.__stores?.ui.getState() as { openBoard(view: "board"): void } | undefined;
				ui?.openBoard("board");
			});
			const lanes = page.locator("[data-board-lanes]:visible");
			await expect(lanes.locator("[data-board-card]").first()).toBeVisible();
			await lanes.locator("[data-board-card]").first().hover();
			await expect(lanes.locator('input, [role="checkbox"], [draggable="true"]')).toHaveCount(0);
			await shot("sessions");
		} finally {
			await context.close();
		}
	});
}
