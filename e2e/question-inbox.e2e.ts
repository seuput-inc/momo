import * as path from "node:path";
import { expect, type Locator, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { type Bot, type BotsRequest, type BotsState, ITEMS_V2_CHANGED, type Item } from "../src/shared/bots";
import { IPC_EVENTS } from "../src/shared/ipc-types";
import type { EndedQuestion } from "../src/shared/items-v2";
import { openBotTab } from "./bot-tab";
import { freePort } from "./fixture/test-ports";
import { captureTo } from "./harness";
import { type Look, openLook } from "./responsive-audit";
import { SURFACES } from "./responsive-surfaces";
import { openWorkBoardZone } from "./work-rail";

/**
 * The Questions entry's unanswered count: the badge beside the rail's icon where the list docks (the icon itself holds
 * no text), or a drawer cell's own count.
 */
function questionsCount(page: Page): Locator {
	return page
		.locator(
			'[data-rail-badge="questions"]:visible, [data-sidebar-nav-row="questions"]:not([data-app-rail-item]):visible',
		)
		.first();
}

declare global {
	interface Window {
		questionHost(request: BotsRequest): Promise<BotsState>;
	}
}

let server: ViteDevServer;
let origin: string;
test.beforeAll(async () => {
	const port = await freePort();
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port, strictPort: true },
		logLevel: "error",
	});
	await server.listen();
	origin = `http://127.0.0.1:${port}`;
});
test.afterAll(() => server?.close());

function questions(ko: boolean): BotsState {
	const now = Date.now();
	const bots: Bot[] = ["Maple", "Birch", "Cedar"].map((name, i) => ({
		id: name,
		name,
		folder: `/projects/${["Atlas", "Website", "Docs"][i]}`,
		home: null,
		sessions: [],
		paused: false,
		model: null,
		autoApprove: false,
		reach: [],
		staleDays: null,
		quiet: [],
		createdAt: new Date(now - 86400000).toISOString(),
	}));
	const titles = ko
		? ["배포 일정", "첫 화면 문구", "접근성 검토", "도움말 예제", "다음 검토자"]
		: ["Release window", "Welcome message", "Accessibility review", "Help examples", "Next reviewer"];
	const prompts = ko
		? [
				"어느 시간대에 배포할까요?",
				"첫 화면 문구를 확정할까요?",
				"검토 범위를 정해 주세요.",
				"도움말에 예제를 넣을까요?",
				"다음 검토를 누가 맡을까요?",
			]
		: [
				"Which release window should we use?",
				"Use the revised welcome message?",
				"Choose the scope of the review.",
				"Include examples in the help page?",
				"Who should review next?",
			];
	const opts = ko ? ["이번 변경에 포함", "다음으로 미룸"] : ["Include now", "Defer"];
	const items: Item[] = titles.map((title, i) => {
		const bot = bots[[0, 0, 1, 2, 2][i]!]!;
		const at = new Date(now - (6 - i) * 60000).toISOString();
		const text = prompts[i]!;
		const options = i === 4 ? [] : i === 0 ? (ko ? ["오전", "오후"] : ["Morning", "Afternoon"]) : opts;
		return {
			id: `question-${i}`,
			bot: bot.id,
			number: i + 1,
			session: `${bot.folder}/chat`,
			title,
			status: "needs_you",
			question: {
				id: 17 + i,
				text,
				options,
				...(i === 4 ? {} : { recommended: 0 }),
				...(i === 2
					? {
							decisions: (ko ? ["키보드", "화면 읽기", "확대"] : ["Keyboard", "Screen reader", "Zoom"]).map(
								question => ({ question, options: opts, recommended: 0 }),
							),
						}
					: {}),
			},
			links: [],
			createdAt: at,
			updatedAt: at,
			events: [{ id: 17 + i, at, actor: "bot", kind: "asked", text }],
			version: 1,
		};
	});
	return {
		bots: bots.slice(0, 2),
		items: items.slice(0, 3),
		remote: [{ device: "studio", name: "Studio Mac", online: true, bots: bots.slice(2), items: items.slice(3) }],
	};
}

for (const lang of ["en", "ko"] as const) {
	test(`${lang}: a failed inbox import keeps the badge; Retry opens without answering, and the chat's board and Open in chat open the item in the side panel`, async ({
		browser,
	}) => {
		const ko = lang === "ko";
		const desktopLook: Look = {
			width: 1280,
			height: 900,
			orientation: "landscape",
			device: "electron",
			theme: "light",
			dpr: 1,
			lang,
		};
		const page = await openLook(browser, desktopLook, { origin });
		try {
			const state = questions(ko);
			const item = state.items[0];
			item.session = await page.evaluate(
				async () => (await window.omp.tabs.list()).find(tab => tab.tabId === "tab-1")!.sessionPath!,
			);
			// tab-1 is Maple's home chat, so the side panel follows Maple beside it.
			state.bots[0]!.home = item.session;
			state.bots[0]!.sessions = [item.session];
			await page.evaluate(
				([channel, state]) => {
					if (!window.__harness) throw new Error("No harness");
					window.__harness.bots = async () => state;
					window.__harness.emit(channel, { device: null, reseed: true });
				},
				[ITEMS_V2_CHANGED, state] as const,
			);
			// The chat's composer stays clear: a bot item's question is never a card above it (the owner's decision A).
			const panelItem = page.locator(`[data-inspector-item="${item.id}"] [data-bot-item-page="${item.id}"]`);
			await expect(page.locator(".omp-ask-dock [data-session-question]")).toHaveCount(0);
			// Closed, the side panel's toggle carries the count; the board's row opens the panel on the item's question.
			await page.evaluate(() => window.__stores!.ui.setState({ panelVisible: false }));
			await expect(page.locator("[data-panel-needs-you]:visible")).toContainText("2");
			const chip = page.locator("[data-work-chip]:visible");
			if (await chip.isVisible()) {
				await chip.click();
			}
			await page.locator(`[data-board-waiting="${item.id}"]:visible`).click();
			await expect(panelItem).toBeVisible();
			await expect(panelItem).toContainText(item.question!.text);
			await expect(page.locator(".omp-ask-dock [data-session-question]")).toHaveCount(0);
			await page.locator("[data-bot-item-back]:visible").click();
			await expect(page.locator(`[data-inspector-needs-you="${item.id}"]`)).toBeVisible();

			let offline = true;
			let failures = 0;
			let hold: Promise<void> | undefined;
			await page.route(/\/QuestionInbox\.tsx(?:\?|$)/, async route => {
				if (!offline) return route.continue();
				failures++;
				await hold;
				return route.abort("internetdisconnected");
			});
			const badge = page.locator('[data-sidebar-nav-row="questions"]:visible');
			await expect(questionsCount(page)).toContainText("5");
			await badge.click();
			const alert = page.getByRole("alert").filter({ hasText: ko ? "불러오지 못했어요" : "Couldn't load this" });
			const retry = alert.getByRole("button", { name: ko ? "다시 시도" : "Retry" });
			await expect(retry).toBeVisible();
			await expect(questionsCount(page)).toContainText("5");
			const firstFailures = failures;
			expect(firstFailures).toBeGreaterThan(0);
			const gate = Promise.withResolvers<void>();
			hold = gate.promise;
			try {
				await retry.press("Enter");
				await expect.poll(() => failures).toBeGreaterThan(firstFailures);
				await expect(retry).toBeHidden();
				await expect(page.getByTestId("page-skeleton")).toBeVisible();
			} finally {
				gate.resolve();
			}
			await expect(retry).toBeVisible();
			offline = false;
			await retry.press("Enter");
			await expect(page.locator("[data-question-inbox]")).toBeVisible();
			// Jumping from Question Inbox back to the chat via "Open in chat" closes the inbox and opens the item in the panel.
			await page.evaluate(() => window.__stores!.ui.setState({ panelVisible: false }));
			await page.locator(`[data-item-id="${item.id}"] [data-inbox-open-chat]`).click();
			await expect(page.locator("[data-question-inbox]")).toHaveCount(0);
			await expect(panelItem).toBeVisible();
			expect(
				await page.evaluate(() =>
					window.__harness!.calls.filter(
						call =>
							call.channel === "extension-ui:respond" ||
							call.channel === "extension-ui:submit-work-question" ||
							(call.channel === "bots:itemsChange" && (call.args[1] as BotsRequest).action === "item"),
					),
				),
			).toEqual([]);
		} finally {
			await page.context().close();
		}
	});
	for (const width of [1280, 390])
		test(`${lang} ${width}: one reviewed send, a replacement and a withdrawal on both viewers`, async ({
			browser,
		}) => {
			test.setTimeout(120000);
			const ko = lang === "ko";
			const views: Look[] = [
				{ width: 1280, height: 900, device: "electron", orientation: "landscape", theme: "light", dpr: 1, lang },
				{ width: 390, height: 844, orientation: "portrait", theme: "light", dpr: 1, lang },
			];
			const surface = SURFACES.find(entry => entry.id === "question-inbox")!;
			const shots = process.env.MOMO_QUESTION_INBOX_SHOTS;
			const pages: Page[] = [];
			let state: BotsState = { bots: [], items: [] };
			const push = () =>
				Promise.all(
					pages.map(page =>
						page.evaluate(
							([channel, sources]) => {
								for (const device of sources) window.__harness?.emit(channel, { device, reseed: true });
							},
							[ITEMS_V2_CHANGED, [null, ...(state.remote ?? []).map(h => h.device)]] as const,
						),
					),
				);
			const items = () => [...state.items, ...(state.remote?.[0]?.items ?? [])];
			const sent: string[] = [];
			const command = async (request: BotsRequest): Promise<BotsState> => {
				if (request.action !== "item" || !request.answer) return state;
				const item = items().find(entry => entry.id === request.id);
				if (!item?.question || item.question.id !== request.answer.question)
					return { ...state, refused: "question_changed" };
				item.events.push({
					id: 100 + sent.length,
					at: new Date().toISOString(),
					actor: "owner",
					kind: "answered",
					text: request.answer.text,
					question: item.question.id,
					request: request.requestId,
				});
				item.status = "working";
				delete item.question;
				sent.push(item.id);
				await push();
				return state;
			};
			try {
				for (const look of views) {
					const page = await openLook(browser, look, { origin });
					pages.push(page);
					await page.exposeFunction("questionHost", command);
					await page.evaluate(() => {
						if (!window.__harness) throw new Error("No harness");
						window.__harness.bots = window.questionHost;
					});
					await surface.open(page, look);
					await expect(page.locator(surface.ready!)).toBeVisible();
					await expect(page.locator("[data-question-row]")).toHaveCount(0);
					if (look.width === width) await captureTo(shots, page, `${lang}-${width}-empty`);
				}
				state = questions(ko);
				await push();
				for (const [i, page] of pages.entries()) {
					await page.evaluate(ko => {
						for (const [id, kind, label] of [
							[
								"tab-1",
								"input",
								ko ? "어느 언어를 먼저 검토할까요?" : "Which language should be reviewed first?",
							],
							["tab-2", "approval", "Allow tool: review"],
						] as const) {
							const request =
								kind === "input"
									? { method: "input", title: label }
									: { method: "select", title: label, options: ["Approve", "Deny"] };
							window.__harness?.emit("extension-ui:request", {
								tabId: id,
								request: { id: `${kind}-request`, type: "extension_ui_request", ...request },
							});
							window.__harness?.summaries.tab(id, {
								status: "running",
								ask: kind,
								requests: [{ id: `${kind}-request`, kind, label, askedAt: Date.now() - 60000 }],
							});
						}
					}, ko);
					await expect(page.locator("[data-question-row]")).toHaveCount(7);
					await expect(page.locator('[data-question-row="item"]')).toHaveCount(5);
					if (views[i]?.width === width) await captureTo(shots, page, `${lang}-${width}-filled`);
				}
				const [desktop, phone] = pages as [Page, Page];
				await expect(questionsCount(desktop)).toContainText("7");
				// A destination keeps the rail and hides the session list, its Bots section included.
				await desktop.locator('[data-app-rail-item="sessions"]').click();
				await openBotTab(desktop, "Maple");
				const botNeeds = desktop.locator('[data-bot-items-group="needs_you"]');
				for (const item of state.items.filter(item => item.bot === "Maple")) {
					await expect(botNeeds.getByText(item.title, { exact: true })).toBeVisible();
				}
				await desktop.locator('[data-sidebar-nav-row="questions"]:visible').click();
				await desktop.locator('[data-question-row="ask"] button').click();
				const board = await openWorkBoardZone(desktop, "needs");
				await expect(board.locator('[data-board-waiting="input-request"]:visible')).toHaveCount(1);
				await desktop.locator('[data-sidebar-nav-row="questions"]:visible').click();
				const sender = width === 390 ? phone : desktop;
				const first = sender.locator('[data-item-id="question-0"] [role="radio"]').first();
				const secondCard = sender.locator('[data-item-id="question-1"] [role="radio"]').first();
				await secondCard.focus();
				await secondCard.press("1");
				await expect(secondCard).toBeChecked();
				await expect(secondCard).toBeFocused();
				await expect(first).not.toBeChecked();
				await secondCard.press("1");
				await expect(secondCard).not.toBeChecked();
				if (width === 390) {
					await phone.locator('[data-item-id="question-4"] textarea').focus();
					await phone.setViewportSize({ width, height: 495 });
					await expect(phone.locator("[data-inbox-send]")).toBeInViewport({ ratio: 1 });
					await phone.setViewportSize({ width, height: 844 });
				}
				await sender.locator("[data-inbox-recommend]").click();
				await expect(sender.locator("[data-inbox-send]")).toContainText("4");
				expect(sent).toEqual([]);
				const changed = items()[1]!;
				const newText = ko ? "새 문구도 번역할까요?" : "Translate the new message too?";
				changed.question = { id: 50, text: newText, options: [] };
				changed.events.push({ id: 50, kind: "asked", actor: "bot", at: new Date().toISOString(), text: newText });
				await push();
				await sender.locator("[data-inbox-send]").click();
				await expect.poll(() => sent.slice().sort()).toEqual(["question-0", "question-2", "question-3"]);
				for (const page of pages) {
					await expect(page.locator("[data-question-row]")).toHaveCount(4);
					await expect(page.getByText(newText, { exact: true }).first()).toBeVisible();
				}
				await expect(sender.locator('[data-inbox-outcome="sent"]')).toHaveCount(3);
				await expect(sender.locator('[data-inbox-outcome="changed"]')).toHaveCount(1);
				await expect(sender.locator("[data-inbox-outcome]").first()).toHaveAttribute(
					"data-inbox-outcome",
					"changed",
				);
				await expect(sender.locator("[data-question-inbox]").getByRole("status")).toHaveText(
					ko ? "전체 답변 4개 중 3개의 전송을 확인했어요." : "Answers confirmed sent: 3 of 4.",
				);
				await captureTo(shots, sender, `${lang}-${width}-partial`);
				await sender.getByRole("button", { name: ko ? "결과 닫기" : "Dismiss results" }).click();
				await expect(sender.locator("[data-inbox-outcome]")).toHaveCount(0);
				await expect(sender.getByText(newText, { exact: true }).first()).toBeVisible();
				const withdrawn = items()[4]!;
				withdrawn.events.push({
					id: 120,
					at: new Date().toISOString(),
					actor: "bot",
					kind: "withdrawn",
					question: withdrawn.question?.id,
					text: "Reviewer already assigned",
				});
				withdrawn.status = "working";
				delete withdrawn.question;
				await push();
				for (const page of pages) await expect(page.locator("[data-question-row]")).toHaveCount(3);
			} finally {
				await Promise.all(pages.map(page => page.context().close()));
			}
		});
}

/** Questions that ended here (`""`) and on the paired Studio Mac, each its own way. */
function endedQuestions(ko: boolean): Record<string, EndedQuestion[]> {
	const now = Date.now();
	const minutes = (n: number) => now - n * 60_000;
	const say = (korean: string, english: string) => (ko ? korean : english);
	const session = { session: "/fixture/sessions/docs.jsonl", cwd: "/projects/Docs" };
	const item = (bot: string, number: number) => ({
		source: "item" as const,
		key: `${bot}/item:${number}`,
		bot,
		botName: bot,
		item: `ended-${number}`,
		number,
		session: `/projects/${bot}/chat`,
	});
	return {
		"": [
			{
				...item("Maple", 12),
				title: say("배포 일정", "Release window"),
				question: {
					text: say(
						"새 버전을 언제 배포할까요?\n\n- 오전: 지원 인력이 모두 있어요\n- 오후: 번역 검토를 끝낼 수 있어요",
						"When should the new version ship?\n\n- Morning: everyone on support is in\n- Afternoon: the translation review can finish",
					),
					options: ko ? ["오전", "오후", "내일"] : ["Morning", "Afternoon", "Tomorrow"],
					recommended: 1,
				},
				outcome: "answered",
				answer: say("오후", "Afternoon"),
				askedAt: minutes(26),
				at: minutes(12),
			},
			{
				source: "approval",
				key: "local/approval:1",
				title: say("빌드 스크립트 정리", "Tidy the build scripts"),
				...session,
				question: { text: "Allow tool: bash", options: [] },
				outcome: "answered",
				confirmed: true,
				askedAt: minutes(41),
				at: minutes(40),
			},
			{
				...item("Birch", 7),
				title: say("첫 화면 문구", "Welcome message"),
				question: {
					text: say("첫 화면 문구를 짧게 줄일까요?", "Shorten the welcome message?"),
					options: ko ? ["줄이기", "그대로"] : ["Shorten", "Keep it"],
				},
				outcome: "withdrawn",
				answer: say("시안이 바뀌어 더 묻지 않아도 돼요", "The draft changed, so this no longer matters"),
				askedAt: minutes(150),
				at: minutes(95),
			},
			{
				source: "ask",
				key: "local/ask:2",
				title: say("의존성 업데이트", "Dependency update"),
				...session,
				question: { text: say("잠금 파일도 함께 올릴까요?", "Update the lock file too?"), options: [] },
				outcome: "expired",
				askedAt: minutes(320),
				at: minutes(260),
			},
		],
		studio: [
			{
				source: "ask",
				key: "studio/ask:1",
				title: say("도움말 예제", "Help examples"),
				...session,
				question: {
					text: "",
					options: [],
					decisions: [
						{
							question: say("어떤 예제를 넣을까요?", "Which examples go in?"),
							options: ko ? ["설치", "페어링", "질문함"] : ["Install", "Pairing", "Question inbox"],
							multi: true,
						},
						{
							question: say("화면 캡처도 넣을까요?", "Add screenshots?"),
							options: ko ? ["넣기", "글만"] : ["Yes", "Text only"],
						},
					],
				},
				outcome: "answered",
				answer: say("설치, 질문함 · 넣기, 다크 화면도", "Install, Question inbox · Yes, dark ones too"),
				answers: ko ? ["설치, 질문함", "넣기, 다크 화면도"] : ["Install, Question inbox", "Yes, dark ones too"],
				askedAt: minutes(33),
				at: minutes(21),
			},
			{
				...item("Cedar", 31),
				key: "studio/item:31",
				title: say("다음 검토자", "Next reviewer"),
				question: { text: say("다음 검토를 누가 맡을까요?", "Who should review next?"), options: [] },
				outcome: "self_decided",
				decidedBy: "Cedar",
				answer: say("기존 검토자가 이어서 맡아요", "The same reviewer carries on"),
				askedAt: minutes(80),
				at: minutes(60),
			},
		],
	};
}

for (const [name, look] of [
	["desktop-dark", { width: 1280, height: 860, device: "electron", orientation: "landscape", theme: "dark" }],
	["desktop-light", { width: 1280, height: 860, device: "electron", orientation: "landscape", theme: "light" }],
	["phone-dark", { width: 390, height: 844, orientation: "portrait", theme: "dark" }],
	["phone-light", { width: 390, height: 844, orientation: "portrait", theme: "light" }],
] as const)
	test(`history ${name}: ended questions of both computers in one folded list, one opened`, async ({ browser }) => {
		const full: Look = { ...look, dpr: 2, lang: "ko" };
		const page = await openLook(browser, full, { origin });
		const surface = SURFACES.find(entry => entry.id === "question-inbox")!;
		const shots = process.env.MOMO_QUESTION_INBOX_SHOTS;
		try {
			const open = questions(true);
			open.items = open.items.slice(0, 1);
			open.remote![0]!.items = [];
			await page.evaluate(
				async ([open, history, itemsChanged, remoteChanged]) => {
					const harness = window.__harness;
					if (!harness) throw new Error("No harness");
					harness.bots = async () => open;
					harness.questionHistory = history;
					harness.emit(remoteChanged, {
						...(await window.omp.remote.getState()),
						hosts: [
							{ deviceId: "studio", name: "Studio Mac", state: "online", platform: "darwin" },
							// Older than the history: it answers with an error and lists nothing.
							{ deviceId: "attic", name: "Attic PC", state: "online", platform: "win32" },
						],
					});
					harness.emit(itemsChanged, { device: null, reseed: true });
				},
				[open, endedQuestions(true), ITEMS_V2_CHANGED, IPC_EVENTS.REMOTE_STATE] as const,
			);
			await surface.open(page, full);
			const rows = page.locator("[data-history-row]");
			await expect(rows).toHaveCount(6);
			await expect(page.locator("[data-question-row]")).toHaveCount(1);
			// Newest first, the two computers' rows between each other, every one folded to one line.
			expect(await rows.evaluateAll(list => list.map(row => row.getAttribute("data-history-row")))).toEqual([
				"Maple/item:12",
				"studio/ask:1",
				"local/approval:1",
				"studio/item:31",
				"Birch/item:7",
				"local/ask:2",
			]);
			await expect(page.locator("[data-history-details]")).toHaveCount(0);
			for (const row of await rows.all()) {
				const box = await row.boundingBox();
				expect(box!.height).toBeLessThanOrEqual(36);
			}
			await expect(rows.nth(1)).toContainText("Studio Mac");
			const shoot = async (state: string) => {
				if (!shots) return;
				await page.locator("[data-question-history]").scrollIntoViewIfNeeded();
				await page.screenshot({ path: path.join(shots, `history-${name}-${state}.png`), animations: "disabled" });
			};
			await shoot("folded");
			await rows.nth(1).getByRole("button").first().click();
			await expect(page.locator("[data-history-details]")).toHaveCount(1);
			await expect(rows.nth(1).locator('[data-history-option="picked"]')).toHaveText(["설치", "질문함", "넣기"]);
			await expect(rows.nth(1).locator("[data-history-open]")).toBeVisible();
			expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
			await shoot("open");
			await expect(page.locator("[data-history-row] > button [data-history-by]")).toHaveText([
				"내가 답함",
				"내가 답함",
				"내가 답함",
				"봇 결정",
				"철회",
				"만료",
			]);
			// Several open at once stay dense: what a bot decided, an item's list and a withdrawal in a few lines each.
			for (const at of [0, 3, 4]) await rows.nth(at).getByRole("button").first().click();
			await expect(page.locator("[data-history-details]")).toHaveCount(4);
			await expect(rows.nth(3).locator("[data-history-words]")).toHaveText(/Cedar.*기존 검토자가 이어서 맡아요/);
			for (const [at, most] of look.width === 390
				? [
						[1, 150],
						[3, 110],
					]
				: [
						[1, 90],
						[3, 60],
					]) {
				const details = rows.nth(at!).locator("[data-history-details]");
				await expect.poll(async () => (await details.boundingBox())!.height).toBeLessThanOrEqual(most!);
			}
			await shoot("several");
		} finally {
			await page.context().close();
		}
	});
