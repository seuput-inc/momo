/**
 * An item's row draws its project's picture before the project's name (#1035), in a bot's Items list, a paired
 * computer's bot's and a group's list: the repository's image, the emoji the person chose or the letter mark, 14 px in
 * a line that keeps its height, and nothing on a row without a project. On the dev harness
 * (`vite.harness.config.ts`), a desktop window and a phone, light and dark. `MOMO_ITEM_PROJECT_SHOTS=<dir>` keeps the
 * pictures.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { expect, type Locator, type Page, test } from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { type Bot, type BotsRequest, type BotsState, ITEMS_V2_CHANGED, type Item } from "../src/shared/bots";
import { IPC_EVENTS } from "../src/shared/ipc-types";
import { SIDEBAR_PREFS_KEY } from "../src/shared/sidebar-prefs";
import { openBotTab } from "./bot-tab";

const SHOTS = process.env.MOMO_ITEM_PROJECT_SHOTS;

declare global {
	interface Window {
		markHost(request: BotsRequest): Promise<BotsState>;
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

const CODE = "/Users/dev/projects";

function state(): BotsState {
	const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();
	const bot = (id: string, name: string): Bot => ({
		id,
		name,
		folder: `/fixture/bots/${id}`,
		home: `/fixture/sessions/${id}-home.jsonl`,
		sessions: [],
		paused: false,
		model: null,
		autoApprove: false,
		reach: [],
		staleDays: null,
		createdAt: ago(9000),
	});
	const row = (
		of: string,
		number: number,
		status: Item["status"],
		title: string,
		project?: [string, string],
	): Item => ({
		id: `${of}-${number}`,
		bot: of,
		number,
		session: `/fixture/sessions/${of}-home.jsonl`,
		title,
		status,
		links: [],
		events: [],
		createdAt: ago(400),
		updatedAt: ago(number),
		version: 1,
		...(project && { project: project[0], projectFolder: `${CODE}/${project[1]}` }),
	});
	const items = (of: string) => [
		row(of, 1, "working", "첫 화면 속도 개선", ["momo", "momo"]),
		row(of, 2, "working", "결제 흐름 검토", ["rngan", "rngan"]),
		row(of, 3, "waiting", "디자인 검토 회신", ["오토메이플", "automaple"]),
		row(of, 4, "waiting", "주간 보고서 정리"),
		row(of, 5, "waiting", "검색 색인 다시 만들기", ["아주 긴 이름을 가진 사내 공용 라이브러리 저장소", "spg-engine"]),
	];
	return {
		bots: [bot("maple", "메이플")],
		items: items("maple"),
		remote: [{ device: "host-1", name: "Office", online: true, bots: [bot("cedar", "시더")], items: items("cedar") }],
	};
}

/** The mark is 14 px, centered on the name's line, just before it, and the row is as tall without it. */
async function expectCompact(mark: Locator): Promise<void> {
	const at = await mark.evaluate(node => {
		const box = (node.firstElementChild ?? node).getBoundingClientRect();
		const label = node.nextElementSibling;
		// A narrow group row with a running model and rate keeps just the picture and its title.
		const hidden = label?.matches("[data-inspector-item-project]") && !label.getClientRects().length;
		const name = (hidden ? node.parentElement : label)?.getBoundingClientRect();
		const row = node.closest<HTMLElement>("li, [role=listitem]");
		const height = row?.getBoundingClientRect().height;
		(node as HTMLElement).style.display = "none";
		const without = row?.getBoundingClientRect().height;
		(node as HTMLElement).style.display = "";
		return {
			width: box.width,
			gap: hidden
				? Number.parseFloat(getComputedStyle(node.parentElement!).columnGap)
				: (name?.left ?? 0) - box.right,
			hidden: hidden && {
				title: node.parentElement?.title,
				text: label?.textContent,
				rate: !!row?.querySelector("[data-inspector-item-rate]"),
			},
			off: Math.abs((name ? name.top + name.height / 2 : 0) - (box.top + box.height / 2)),
			grown: (height ?? 0) - (without ?? 0),
		};
	});
	expect(at.width).toBe(14);
	if (at.hidden) {
		expect(at.hidden.title).toBe(at.hidden.text);
		expect(at.hidden.rate).toBe(true);
	}
	expect(at.gap).toBeCloseTo(4, 0);
	expect(at.off).toBeLessThanOrEqual(1);
	expect(at.grown).toBe(0);
}

/** At the device's scale: a 14 px picture says nothing at one pixel per pixel. */
async function capture(page: Page, name: string): Promise<void> {
	if (!SHOTS) return;
	await fs.mkdir(SHOTS, { recursive: true });
	await page.screenshot({ path: path.join(SHOTS, `${name}.png`), animations: "disabled" });
}

const kinds = (list: Locator) =>
	list
		.locator("[data-item-project-mark]")
		.evaluateAll(nodes =>
			nodes.map(
				node =>
					node.querySelector("[data-project-artwork]")?.getAttribute("data-project-artwork") ?? node.textContent,
			),
		);

async function open(page: Page, query: string): Promise<void> {
	await page.goto(`${origin}/harness.html?${query}`);
	await page.locator("#root > *").first().waitFor({ timeout: 90_000 });
	// Headless Chromium draws no backdrop blur: the app's own look for a computer without a GPU.
	await page.evaluate(() => document.documentElement.setAttribute("data-gpu", "software"));
}

for (const [size, viewport] of [
	["desktop", { width: 1440, height: 900 }],
	["mobile", { width: 390, height: 844 }],
] as const)
	for (const theme of ["light", "dark"] as const) {
		const mobile = size === "mobile";
		const look = `theme=${theme}&lang=ko${mobile ? "&web=1" : "&platform=darwin"}`;
		const context = { viewport, hasTouch: mobile, reducedMotion: "reduce", deviceScaleFactor: 2 } as const;

		test(`${size} ${theme}: a bot's list here and on a paired computer`, async ({ browser }) => {
			test.setTimeout(120_000);
			const view = await browser.newContext(context);
			const page = await view.newPage();
			const board = state();
			try {
				await page.exposeFunction("markHost", () => board);
				await open(page, look);
				await page.evaluate(
					async ([items, prefs, key, folder]) => {
						if (window.__harness) window.__harness.bots = window.markHost;
						window.__harness?.emit(items, { device: null, reseed: true });
						const chosen = { op: "set-entry", field: "projectEmoji", key: folder, value: "🍁" } as const;
						await window.omp.prefs.updateSidebar(chosen);
						window.__harness?.emit(prefs, { key });
					},
					[ITEMS_V2_CHANGED, IPC_EVENTS.PREFS_CHANGED, SIDEBAR_PREFS_KEY, `${CODE}/automaple`] as const,
				);
				for (const [bot, chosen] of [
					["maple", "🍁"],
					// The emoji is this computer's: the paired one has its own projects.
					["cedar", "letter"],
				] as const) {
					if (mobile) await page.evaluate(() => window.__stores?.ui.setState({ sidebarVisible: true }));
					const list = (await openBotTab(page, bot)).locator("[data-bot-items]");
					await expect(list.locator("[data-bot-item]")).toHaveCount(5);
					await expect.poll(() => kinds(list)).toEqual(["image", "letter", chosen, "letter"]);
					await expect(list.locator('[data-bot-item="4"] [data-item-project-mark]')).toHaveCount(0);
					for (const mark of await list.locator("[data-item-project-mark]").all()) await expectCompact(mark);
					await capture(page, `items-${bot === "maple" ? "local" : "paired"}-${size}-${theme}`);
				}
			} finally {
				await view.close();
			}
		});

		test(`${size} ${theme}: a group's list`, async ({ browser }) => {
			test.setTimeout(120_000);
			const view = await browser.newContext(context);
			const page = await view.newPage();
			try {
				await open(page, `${look}&quiet=bot-group`);
				if (mobile) await page.evaluate(() => window.__stores?.ui.setState({ sidebarVisible: true }));
				await page.locator("[data-bot-group-row]").click();
				await page.locator("[data-bot-room]").waitFor();
				if (mobile) await page.locator("[data-page-tab-bar] [data-panel-toggle] button").click();
				const list = page.locator("[data-room-items]");
				await expect.poll(() => kinds(list)).toContain("image");
				const names = await list.locator("[data-inspector-item-project]").count();
				await expect(list.locator("[data-item-project-mark]")).toHaveCount(names);
				for (const mark of await list.locator("[data-item-project-mark]").all()) await expectCompact(mark);
				await capture(page, `group-${size}-${theme}`);
				// A panel in little room keeps the line's height and lets nothing out of the row.
				await list.evaluate(node => {
					node.style.width = "240px";
				});
				for (const mark of await list.locator("[data-item-project-mark]").all()) await expectCompact(mark);
				const out = await list
					.locator("li")
					.evaluateAll(rows =>
						rows
							.filter(row => row.scrollWidth > row.clientWidth)
							.map(row => `${row.textContent}: ${row.scrollWidth} > ${row.clientWidth}`),
					);
				expect(out).toEqual([]);
				await capture(page, `group-narrow-${size}-${theme}`);
			} finally {
				await view.close();
			}
		});
	}
