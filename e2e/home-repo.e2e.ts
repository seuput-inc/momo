/**
 * The home repo page (home-repo.md) on the dev harness with synthetic documents (`fixture-home-repo.ts`): connecting,
 * the three panes, wiki links and their suggestions under a Hangul input method, the graph, the inbox, conflicts, ⌘K
 * and the phone's one area. `MOMO_HOME_REPO_SHOTS=<dir>` writes the captures there. Add `MOMO_VARIANTS=1` for the
 * curator's and firewall's desktop and phone views in both themes. home-page.test.tsx covers the individual controls.
 */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import {
	type Browser,
	type BrowserContextOptions,
	chromium,
	devices,
	expect,
	type Locator,
	type Page,
	test,
} from "@playwright/test";
import { createServer, type ViteDevServer } from "vite";
import { POST_COMPOSITION_MS } from "../src/renderer/lib/ime";
import { freePort } from "./fixture/test-ports";
import { reassertTouch } from "./fixture/touch-emulation";
import { cssString, variants } from "./harness";

const SHOTS = process.env.MOMO_HOME_REPO_SHOTS;

// A cold Vite dev server can reload once while it optimizes dependencies; a second try is that, not a flake.
test.describe.configure({ retries: 1 });

let server: ViteDevServer | undefined;
let origin = "";
let browser: Browser | undefined;
let faults: string[] = [];

test.beforeAll(async () => {
	const port = await freePort();
	server = await createServer({
		configFile: path.resolve("vite.harness.config.ts"),
		server: { host: "127.0.0.1", port, strictPort: true },
		logLevel: "error",
	});
	await server.listen();
	origin = `http://127.0.0.1:${port}`;
	browser = await chromium.launch();
});
test.afterAll(async () => {
	await browser?.close();
	await server?.close();
});
test.beforeEach(() => {
	faults = [];
});
test.afterEach(async () => {
	for (const context of browser?.contexts() ?? []) await context.close();
	expect(faults, "no uncaught error on the page").toEqual([]);
});

/** Every file and worker a page asked for. */
const requests = new WeakMap<Page, string[]>();
const asked = (page: Page, part: string) => (requests.get(page) ?? []).filter(url => url.includes(part));

interface Opening {
	theme?: "dark" | "light";
	lang?: "en" | "ko";
	home?: string;
	phone?: boolean;
	paired?: boolean;
	options?: BrowserContextOptions;
}

async function openHome({
	theme = "dark",
	lang = "ko",
	home = "connected",
	phone,
	paired,
	options,
}: Opening = {}): Promise<Page> {
	if (!browser) throw new Error("no browser");
	const context = await browser.newContext({
		...(phone
			? { ...devices["iPhone 15"], viewport: { width: 390, height: 844 } }
			: { viewport: { width: 1440, height: 900 }, deviceScaleFactor: 2 }),
		...options,
	});
	const page = await context.newPage();
	const loaded: string[] = [];
	page.on("request", request => loaded.push(request.url()));
	page.on("worker", worker => loaded.push(worker.url()));
	requests.set(page, loaded);
	page.on("pageerror", error => faults.push(error.message));
	const view = phone || paired ? "host=1&quiet=bot" : "platform=darwin";
	await page.goto(`${origin}/harness.html?theme=${theme}&lang=${lang}&nav=all&home=${home}&${view}`);
	if (phone) {
		await reassertTouch(page);
		await page.getByRole("button", { name: lang === "ko" ? "메뉴 열기" : "Open menu" }).click();
	}
	// The first screen asks for nothing of the page but its palette hook, and least of all the graph or an editor.
	for (const part of [
		"GraphView",
		"GraphCanvas",
		"graph.worker",
		"WikiEditor",
		"HomeMarkdown",
		"InboxView",
		"HomeRepoPage",
		"HomePaletteParts",
		"DocumentPeek",
		"MiniGraph",
		"use-mentions",
		"home-mcp-snippet",
	])
		expect(asked(page, `/home-repo/${part}`), part).toEqual([]);
	await page.locator('[data-sidebar-nav-row="home"]:visible').click();
	await expect(page.locator("[data-home-workspace], [data-home-onboarding]")).toBeVisible();
	return page;
}

async function shoot(page: Page, name: string): Promise<void> {
	if (!SHOTS) return;
	await fs.mkdir(SHOTS, { recursive: true });
	await page.screenshot({ path: path.join(SHOTS, `${name}.png`), animations: "disabled" });
}

const document = (page: Page) => page.locator("[data-home-document]");
const showsDocument = (page: Page, file: string) => expect(document(page)).toHaveAttribute("data-home-document", file);
const snapshot = (page: Page) =>
	page.evaluate(async () => {
		const reply = await window.omp.homeRepo.read({ op: "status" });
		if (reply.op !== "status" || !reply.snapshot) throw new Error("no home repo");
		return reply.snapshot;
	});

async function openDocument(page: Page, title: string): Promise<void> {
	const filter = page.locator("[data-home-tree] input");
	await filter.fill(title);
	await page.locator('[data-home-tree] [role="treeitem"]', { hasText: title }).click();
	// A phone's sheet closes with the pick.
	if (!(await page.locator("html").getAttribute("data-shell"))?.startsWith("phone")) await filter.fill("");
}
const setMode = (page: Page, mode: "read" | "edit" | "split") => page.locator(`[data-home-mode="${mode}"]`).click();
const showsMode = (page: Page, mode: "read" | "edit" | "split") =>
	expect(page.locator("[data-home-body]")).toHaveAttribute("data-home-body", mode);
/** Enter as an input method sends it while a syllable is open. */
const pressComposingEnter = (editor: Locator) =>
	editor.evaluate(element =>
		element.dispatchEvent(
			new KeyboardEvent("keydown", {
				key: "Enter",
				keyCode: 229,
				isComposing: true,
				bubbles: true,
				cancelable: true,
			}),
		),
	);
const showsRow = (page: Page, title: string) =>
	expect(page.locator('[data-home-tree] [role="treeitem"]', { hasText: title })).toBeVisible();
const view = (page: Page, name: "document" | "graph" | "inbox" | "history") =>
	page.locator(`[data-home-view="${name}"]`).click();
/** The sync button; a phone has it in the repository's menu. */
const sync = async (page: Page, phone: boolean, menu = "example/home") => {
	if (!phone) return page.locator("[data-home-sync]").click();
	await page.getByRole("button", { name: menu, exact: true }).click();
	await page.getByRole("menuitem", { name: /지금 동기화|Sync now/ }).click();
};
/** Nothing on the page reaches past the window's edge. */
const fitsWindow = async (page: Page) =>
	expect(
		await page.evaluate(
			() =>
				[
					...window.document.querySelectorAll(
						"header button, [data-home-workspace] button, [data-home-workspace] [role=radio]",
					),
				]
					.filter(item => !item.closest(".omp-home-graph-bar, .omp-graph-legend"))
					.map(item => item.getBoundingClientRect())
					.filter(box => box.width > 0 && (box.left < 0 || box.right > innerWidth)).length,
		),
		"controls past the edge",
	).toBe(0);

async function checkInboxBar(page: Page, phone: boolean) {
	const bar = page.locator("[data-home-bar]");
	await expect(bar).toBeInViewport({ ratio: 1 });
	await expect(bar.locator("[data-home-score]")).toBeVisible();
	await expect(bar.locator("[data-home-refactor]")).toBeEnabled();
	const { height, wide } = await bar.evaluate(row => ({
		height: row.getBoundingClientRect().height,
		wide: row.scrollWidth - row.clientWidth,
	}));
	expect(wide).toBeLessThanOrEqual(0);
	if (!phone) expect(height, "one line").toBeLessThan(44);
	await fitsWindow(page);
}

test("the rail opens the page beside the tabs, and leaving it finds the session as it was", async () => {
	const page = await openHome();
	const row = page.locator('[data-app-rail] [data-sidebar-nav-row="home"]');
	await expect(row).toHaveAttribute("aria-label", "홈 레포");
	const strip = page.getByRole("tablist").filter({ hasText: "Migrate the blog to Astro" });
	const names = await strip.getByRole("tab").allTextContents();
	expect(names.length).toBeGreaterThan(1);
	await showsDocument(page, "index.md");
	await page.locator('[data-app-rail-item="sessions"]').click();
	await expect(page.locator("[data-home-workspace]")).toHaveCount(0);
	expect(await strip.getByRole("tab").allTextContents()).toEqual(names);
	await row.click();
	await showsDocument(page, "index.md");
});

test("two buttons connect a private repo; a public one is refused where it was named", async () => {
	const page = await openHome({ home: "none" });
	const buttons = page.locator("[data-home-onboarding] button");
	await expect(buttons).toHaveText(["기존 Private GitHub 레포 연결", "새 Private 홈 레포 생성"]);
	await shoot(page, "onboarding-dark");
	await buttons.first().click();
	await page.locator("[data-home-onboarding] input").fill("example/public");
	await page.locator("[data-home-repositories] button", { hasText: "example/public" }).click();
	await expect(page.getByRole("alert")).toContainText("Public 레포는 연결할 수 없어요");
	await expect(page.locator("[data-home-organize]")).toHaveCount(0);
	await page.locator("[data-home-onboarding] input").fill("example/home");
	await page.locator("[data-home-repositories] button").click();
	await showsDocument(page, "index.md");
});

test("without a GitHub sign-in the app's own sign-in takes the place of the choice", async () => {
	const page = await openHome({ home: "signin" });
	await page.locator("[data-home-connect]").click();
	await expect(page.locator("[data-home-sign-in]")).toBeVisible();
});

test("a paired choice connects after local GitHub sign-in and a later disconnect returns to onboarding", async () => {
	const page = await openHome({ home: "pending" });
	const waiting = page.locator("[data-home-pending]");
	await expect(waiting).toContainText("example/home 자동 연결 대기 중");
	await expect(page.locator("[data-home-connect], [data-home-create]")).toHaveCount(0);
	const login = waiting.getByRole("button", { name: "GitHub로 로그인" });
	await expect(login).toBeVisible();
	await shoot(page, "pending-dark");
	await login.click();
	await showsDocument(page, "index.md");
	await expect(waiting).toHaveCount(0);
	// A change outside the page must refresh it even without a new document generation.
	await page.evaluate(() => window.omp.homeRepo.manage({ op: "disconnect" }));
	await expect(page.locator("[data-home-connect]")).toBeVisible();
	await expect(waiting).toHaveCount(0);
});

test("a paired phone cannot sign in to the host's waiting repository", async () => {
	const page = await openHome({ home: "pending", phone: true });
	await expect(page.locator("[data-home-pending], [data-testid=github-sign-in-start]")).toHaveCount(0);
	await expect(page.locator("[data-home-connect]")).toBeDisabled();
	await expect(page.locator("[data-home-create]")).toBeDisabled();
	await shoot(page, "pending-phone-dark");
});

for (const device of variants(["desktop", "paired", "phone"])) {
	test(`copy the external MCP config from the repository menu · ${device}`, async () => {
		const lang = device === "paired" ? "en" : "ko";
		const page = await openHome({ lang, theme: "light", phone: device === "phone", paired: device === "paired" });
		await showsDocument(page, "index.md");
		const menu = page.getByRole("button", { name: "example/home", exact: true });
		const copy = page.getByText(lang === "ko" ? "외부 MCP 복사" : "Copy external MCP config", { exact: true });
		// Capture the exact payload without touching the user's clipboard. Refuse the second write.
		await page.evaluate(() => {
			let written = false;
			navigator.clipboard.writeText = async text => {
				if (written) throw new DOMException("Denied", "NotAllowedError");
				written = true;
				sessionStorage.setItem("mcp-copy", text);
			};
		});
		await menu.click();
		await expect(copy).toBeVisible();
		await shoot(page, `external-mcp-${device}`);
		await copy.click();
		await expect(page.getByText(lang === "ko" ? "복사했어요" : "Copied", { exact: true })).toBeVisible();
		const payload = await page.evaluate(() => sessionStorage.getItem("mcp-copy"));
		expect(JSON.parse(payload ?? "")).toEqual({
			mcpServers: { "momo-home": { command: "momo", args: ["home", "mcp"] } },
		});
		await expect(copy).toHaveCount(0);
		await menu.click();
		await copy.click();
		await expect(
			page.getByText(lang === "ko" ? "클립보드에 복사하지 못했어요" : "Couldn't copy to the clipboard", {
				exact: true,
			}),
		).toBeVisible();
	});
}

test("wiki links jump, preview and offer a missing page; code keeps its brackets", async () => {
	const page = await openHome();
	await openDocument(page, "검색 순위 결정");
	await showsDocument(page, "decisions/search-ranking.md");
	await expect(page.locator("[data-home-properties]")).toContainText("#검색");
	await expect(document(page).locator("pre")).toContainText("[[코드 안의 괄호]]");
	await expect(document(page).locator("code", { hasText: "[[예시]]" })).toBeVisible();
	await expect(document(page).locator("pre a, code a")).toHaveCount(0);
	await shoot(page, "document-dark");

	const link = document(page).locator('[data-wiki-link="lessons/search-quality.md"]');
	await link.hover();
	await expect(page.locator("[data-wiki-preview]")).toContainText("질문 40개로");
	await shoot(page, "hover-preview-dark");
	await link.click();
	await showsDocument(page, "lessons/search-quality.md");
	await page.getByRole("button", { name: "뒤로", exact: true }).click();
	await showsDocument(page, "decisions/search-ranking.md");

	await document(page).locator("[data-wiki-missing]").click();
	const dialog = page.getByRole("dialog");
	await expect(dialog.locator("input")).toHaveValue("용량 계획");
	await dialog.getByRole("button", { name: "생성" }).click();
	await expect(page.locator(".cm-content")).toContainText("# 용량 계획");
});

test("the outline moves the text, backlinks lead back, and both side panes fold and resize", async () => {
	const page = await openHome({ theme: "light" });
	await openDocument(page, "검색 순위 결정");
	const aside = page.locator("[data-home-aside]");
	await expect(aside).toContainText("백링크");
	await shoot(page, "document-light");
	await aside.getByRole("button", { name: "확인", exact: true }).click();
	await expect(document(page).getByRole("heading", { name: "확인" })).toBeFocused();
	await expect(aside.locator('[data-panel-section="home-related"]')).toContainText("색인 재구축");
	await setMode(page, "edit");
	await expect(page.locator(".cm-content")).toBeFocused();
	await aside.getByRole("button", { name: "구현", exact: true }).click();
	await page.keyboard.press("Shift+End");
	expect(await page.evaluate(() => getSelection()?.toString())).toBe("## 구현");
	await setMode(page, "read");
	await aside.getByRole("button", { name: "프로젝트 지도", exact: true }).click();
	await showsDocument(page, "projects/project-map.md");

	const divider = page.locator('[data-home-divider="left"]');
	const before = Number(await divider.getAttribute("aria-valuenow"));
	const box = await divider.boundingBox();
	if (!box) throw new Error("no divider");
	await page.mouse.move(box.x, 400);
	await page.mouse.down();
	await page.mouse.move(box.x + 60, 400, { steps: 4 });
	await page.mouse.up();
	expect(Number(await divider.getAttribute("aria-valuenow"))).toBe(Math.min(260, before + 60));
	expect(before).toBeGreaterThanOrEqual(220);
	await page.locator('[data-home-toggle="tree"]').click();
	await page.locator('[data-home-toggle="aside"]').click();
	await expect(page.locator("[data-home-tree]")).toHaveCount(0);
	await expect(aside).toHaveCount(0);
	// With the files folded the header leads to the graph, and the files can be unfolded there.
	await view(page, "graph");
	await page.locator('[data-home-graph] [data-home-toggle="tree"]').click();
	await expect(page.locator("[data-home-tree]")).toBeVisible();
});

test("suggestions after [[ leave a composed syllable alone and write the link once it is done", async () => {
	const page = await openHome();
	await openDocument(page, "배포 플레이북");
	await setMode(page, "edit");
	const editor = page.locator(".cm-content");
	await expect(editor).toBeFocused();
	await page.keyboard.press("ControlOrMeta+End");
	await page.keyboard.press("ControlOrMeta+ArrowDown");
	await page.keyboard.type("\n[[");
	const list = page.locator("[data-wiki-suggestions]");
	await expect(list).toBeVisible();
	const cdp = await page.context().newCDPSession(page);
	for (const text of ["ㄱ", "거", "검"])
		await cdp.send("Input.imeSetComposition", { text, selectionStart: 1, selectionEnd: 1 });
	await expect(list.getByRole("option").first()).toContainText("검색");
	await shoot(page, "autocomplete-dark");
	await pressComposingEnter(editor);
	await expect(editor).toContainText("[[검");
	await expect(editor).not.toContainText("[[search-");
	await cdp.send("Input.insertText", { text: "검" });
	await expect(list).toBeVisible();
	// An Enter this soon after the composition still counts as the input method's own.
	await page.waitForTimeout(POST_COMPOSITION_MS * 2);
	await page.keyboard.press("Enter");
	await expect(editor).toContainText(/\[\[search-(?:ranking|quality)\]\]/);
	await expect(list).toHaveCount(0);

	await page.keyboard.press("ControlOrMeta+s");
	await expect(page.locator("[data-home-draft]")).toHaveCount(0);
	await setMode(page, "read");
	await expect(
		document(page).locator('[data-wiki-link^="decisions/search"], [data-wiki-link^="lessons/search"]').last(),
	).toBeVisible();
	await expect(page.locator("[data-home-aside]")).toContainText("문서 수정");
});

test("offline, creates, edits and renames refresh the tree, graph and backlinks without a push", async () => {
	const page = await openHome({ home: "connected&homeOffline=1" });
	const { head, generation } = await snapshot(page);
	expect(head).toBeTruthy();
	const offlineAfter = async (before: number) => {
		const current = await snapshot(page);
		expect(current).toMatchObject({ head, sync: "offline" });
		expect(current.generation).toBeGreaterThan(before);
		return current.generation;
	};
	await page.locator("[data-home-tree]").getByRole("button", { name: "새 문서" }).click();
	const dialog = page.getByRole("dialog");
	await dialog.locator("input").fill("projects/오프라인 메모");
	await dialog.getByRole("button", { name: "생성" }).click();
	await showsRow(page, "오프라인 메모");
	const created = await offlineAfter(generation);
	const editor = page.locator(".cm-content");
	await expect(editor).toBeFocused();
	await page.keyboard.press("ControlOrMeta+a");
	await page.keyboard.type("# 바뀐 제목\n\n[[용어집]]");
	await page.keyboard.press("ControlOrMeta+s");
	await showsRow(page, "바뀐 제목");
	await expect(page.locator("[data-home-state]")).toHaveAttribute("data-home-state", "offline");
	const edited = await offlineAfter(created);
	await setMode(page, "read");
	await page.getByRole("button", { name: "문서 메뉴" }).click();
	await page.getByRole("menuitem", { name: "이름 변경·이동" }).click();
	await dialog.locator("input").fill("lessons/이동한 메모");
	await dialog.getByRole("button", { name: "저장" }).click();
	const moved = "lessons/이동한 메모.md";
	await showsDocument(page, moved);
	const treeRow = (file: string) => page.locator(`[data-tree-id=${cssString(file)}]`);
	await expect(treeRow("projects/오프라인 메모.md")).toHaveCount(0);
	await expect(treeRow(moved)).toHaveText("바뀐 제목");
	const renamed = await offlineAfter(edited);
	await openDocument(page, "용어집");
	const backlinks = page.locator('[data-panel-section="home-backlinks"]');
	await expect(backlinks).toContainText("바뀐 제목");
	await openHomeGraphList(page);
	const graph = page.locator("[data-home-graph-list]");
	await expect(graph.getByRole("button", { name: "바뀐 제목" })).toBeVisible();
	// A save by another window must refresh the graph while it stays open.
	await page.evaluate(async path => {
		const repo = window.omp.homeRepo;
		const doc = await repo.read({ op: "document", path });
		if (doc.op !== "document") throw new Error("no document");
		await repo.save({
			opId: crypto.randomUUID(),
			path,
			expectedBlob: doc.blob,
			markdown: doc.markdown.replace("바뀐 제목", "다른 창에서 수정"),
		});
	}, moved);
	await offlineAfter(renamed);
	await expect(graph.getByRole("button", { name: "다른 창에서 수정" })).toBeVisible();
	await expect(graph.getByRole("button", { name: "바뀐 제목" })).toHaveCount(0);
	await graph.getByRole("button", { name: "용어집" }).click();
	await backlinks.getByRole("button", { name: "다른 창에서 수정" }).click();
	await showsDocument(page, moved);
	await expect(document(page)).toContainText("다른 창에서 수정");
});

test("another device's edit joins typed text, and a line both changed waits for a choice", async () => {
	const page = await openHome();
	await openDocument(page, "용어집");
	await setMode(page, "edit");
	const editor = page.locator(".cm-content");
	await expect(editor).toBeFocused();
	const text = await page.evaluate(async () => {
		const reply = await window.omp.homeRepo.read({ op: "document", path: "references/glossary.md" });
		return reply.op === "document" ? reply.markdown : "";
	});
	const lines = text.trimEnd().split("\n");
	const last = lines.at(-1) ?? "";
	await page.keyboard.press("ControlOrMeta+ArrowDown");
	await page.keyboard.type(" 내 글");
	await page.evaluate(
		([file, theirs]) =>
			(
				window as unknown as { __harness: { homeRepoEdit(path: string, text: string): void } }
			).__harness.homeRepoEdit(file, theirs),
		["references/glossary.md", `${[...lines.slice(0, -1), `${last} 남의 글`].join("\n")}\n`] as const,
	);
	await page.keyboard.press("ControlOrMeta+s");
	const conflict = page.locator("[data-home-pane]");
	await expect(conflict.getByRole("radio", { name: "둘 다" })).toBeVisible();
	await conflict.getByRole("radio", { name: "둘 다" }).click();
	await conflict.getByRole("button", { name: "해결 저장" }).click();
	await expect(editor).toContainText("남의 글");
	await expect(editor).toContainText("내 글");
});

test("the graph opens pages, narrows to the current one, filters, and reads as a list", async () => {
	const page = await openHome();
	await openDocument(page, "오프라인 동기화");
	expect(asked(page, "graph.worker")).toEqual([]);
	await view(page, "graph");
	const canvas = page.locator("[data-graph-nodes]");
	const count = async () => Number(await canvas.getAttribute("data-graph-nodes"));
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	const all = await count();
	await shoot(page, "graph-all-dark");
	await graphSwitch(page, "orphans", false);
	await expect.poll(count).toBeLessThan(all);
	await page.locator('[data-graph-scope="local"]').click();
	await expect(page.locator('[data-graph-hops="1"]')).toBeVisible();
	const near = await count();
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	await shoot(page, "graph-local-dark");
	await page.locator('[data-graph-hops="2"]').click();
	await expect.poll(count).toBeGreaterThan(near);
	await page.locator('[data-graph-scope="all"]').click();
	await page.getByLabel("태그", { exact: true }).selectOption("검색");
	await expect.poll(count).toBeLessThan(all);
	await page.getByLabel("태그", { exact: true }).selectOption("");
	await expect.poll(count).toBeGreaterThan(near);

	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	await canvas.focus();
	await page.keyboard.press("ArrowRight");
	const said = page.locator('[data-home-graph] [aria-live="polite"]');
	await expect(said).toContainText("오프라인 동기화");
	for (const key of ["ArrowRight", "ArrowDown", "ArrowLeft", "ArrowUp"]) await page.keyboard.press(key);
	await page.keyboard.press("Enter");
	// A page opens; one nobody wrote asks for its name.
	const naming = page.getByRole("dialog");
	await expect(document(page).or(naming)).toBeVisible();
	if (await naming.isVisible()) await naming.getByRole("button", { name: "취소" }).click();

	await openHomeGraphList(page);
	await page.locator("[data-home-graph-list]").getByRole("button", { name: "용어집" }).click();
	await showsDocument(page, "references/glossary.md");
});

/** Sets a switch of the graph's settings and closes them again. */
async function graphSwitch(page: Page, name: "orphans" | "missing", on: boolean): Promise<void> {
	await page.locator("[data-graph-settings]").click();
	const toggle = page.locator(`[data-graph-${name}]`);
	if ((await toggle.getAttribute("aria-checked")) !== String(on)) await toggle.click();
	await expect(toggle).toHaveAttribute("aria-checked", String(on));
	await page.keyboard.press("Escape");
	await expect(toggle).toHaveCount(0);
}

async function openHomeGraphList(page: Page): Promise<void> {
	if ((await page.locator("[data-home-graph]").count()) === 0) await view(page, "graph");
	await graphSwitch(page, "orphans", true);
	await page.locator("[data-graph-list]").click();
}

test("a search in the graph finds a page, and its inspector leads to what it is linked to", async () => {
	const page = await openHome({ options: { reducedMotion: "reduce" } });
	await view(page, "graph");
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	const canvas = page.locator("[data-graph-nodes]");
	const all = Number(await canvas.getAttribute("data-graph-nodes"));
	const inspector = page.locator("[data-graph-inspector]");
	const search = page.locator("[data-graph-search]");
	await canvas.focus();
	await page.keyboard.press("/");
	await expect(search).toBeFocused();
	await search.pressSequentially("검색 순위");
	await expect(page.locator("[data-graph-matches]")).not.toHaveAttribute("data-graph-matches", "0");
	await expect(inspector).toHaveCount(0);
	await page.keyboard.press("Enter");
	await expect(inspector).toHaveAttribute("data-graph-inspector", "decisions/search-ranking.md");
	await expect(inspector).toContainText("제목과 별칭 일치를 본문 일치보다 먼저");
	await expect(inspector).toContainText("#검색");
	await expect(inspector.locator("[data-graph-links-out]")).toHaveAttribute("data-graph-links-out", "4");
	await expect(inspector.locator("[data-graph-links-in]")).toHaveAttribute("data-graph-links-in", "5");
	await shoot(page, "graph-inspector-dark");

	await search.fill("");
	await inspector.getByRole("button", { name: "프로젝트 지도" }).click();
	await expect(inspector).toContainText("프로젝트 지도");
	await page.locator("[data-graph-focus]").click();
	await expect(page.locator('[data-graph-hops="2"]')).toBeVisible();
	await expect(page.locator("[data-graph-around]")).toBeVisible();
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	await expect(page.locator("[data-graph-focus]")).toHaveCount(0);
	expect(Number(await canvas.getAttribute("data-graph-nodes"))).toBeLessThan(all);
	await page.locator("[data-graph-around]").getByRole("button").click();
	await expect(canvas).toHaveAttribute("data-graph-nodes", String(all));

	// Escape lets the page go; Space picks the focused one again and the button opens it.
	await canvas.focus();
	await page.keyboard.press("Escape");
	await expect(inspector).toHaveCount(0);
	await page.keyboard.press("ArrowRight");
	await page.keyboard.press("Space");
	await expect(inspector).toBeVisible();
	await search.fill("오프라인 동기화");
	await search.press("Enter");
	await expect(inspector).toContainText("오프라인 동기화");
	await page.locator("[data-graph-open]").click();
	await expect(document(page)).toBeVisible();
});

test("a press picks a page and a double press opens it", async () => {
	const page = await openHome({ options: { reducedMotion: "reduce" } });
	await view(page, "graph");
	const canvas = page.locator("[data-graph-nodes]");
	const inspector = page.locator("[data-graph-inspector]");
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	const search = page.locator("[data-graph-search]");
	await search.fill("검색 순위 결정");
	await search.press("Enter");
	await expect(inspector).toHaveAttribute("data-graph-inspector", "decisions/search-ranking.md");
	// A found page stands in the middle of what the inspector, 288 px with its gaps, leaves free.
	const box = await canvas.boundingBox();
	if (!box) throw new Error("no canvas");
	const found = { x: (box.width - 288) / 2, y: box.height / 2 };
	await search.fill("");
	await inspector.getByRole("button", { name: "닫기" }).click();
	await expect(inspector).toHaveCount(0);
	await canvas.click({ position: found });
	await expect(inspector).toHaveAttribute("data-graph-inspector", "decisions/search-ranking.md");
	await page.locator('[data-graph-mode="radial"]').click();
	await expect(page.locator('[data-graph-layout="radial"][data-graph-resting]')).toBeVisible();
	await shoot(page, "graph-radial-dark");
	await page.locator('[data-graph-mode="force"]').click();
	await expect(page.locator('[data-graph-layout="force"][data-graph-resting]')).toBeVisible();
	await search.fill("검색 순위 결정");
	await search.press("Enter");
	await canvas.dblclick({ position: found });
	await showsDocument(page, "decisions/search-ranking.md");
});

test("the graph's types, highlights, layouts and minimap are switches that this device keeps", async () => {
	const page = await openHome({ options: { reducedMotion: "reduce" } });
	await view(page, "graph");
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	const lesson = page.locator('[data-graph-type="lessons"]');
	await lesson.click();
	await expect(lesson).toHaveAttribute("aria-pressed", "true");
	// The list shows the same choice in words.
	await page.locator("[data-graph-list]").click();
	const rows = page.locator("[data-home-graph-list] li");
	await expect(rows).toHaveCount(2);
	await expect(rows.first()).toContainText("교훈");
	await page.locator("[data-graph-list]").click();
	await lesson.click();

	await page.locator('[data-graph-highlight="gaps"]').click();
	await page.locator("[data-graph-list]").click();
	await expect(rows).toHaveCount(1);
	await expect(rows).toContainText("용량 계획");
	await page.locator('[data-graph-highlight="recent"]').click();
	// The documents of the commits the curator made, and no other.
	await expect(rows).toHaveCount(7);
	await expect(rows.locator("button", { hasText: "한글 입력 교훈" })).toHaveCount(1);
	await expect(rows.locator("button", { hasText: "용어집" })).toHaveCount(0);
	await page.locator('[data-graph-highlight="recent"]').click();
	await page.locator("[data-graph-list]").click();

	await expect(page.locator("[data-graph-minimap]")).toHaveCount(0);
	await page.locator("[data-graph-settings]").click();
	const panel = page.locator("[data-graph-settings-panel]");
	await panel.getByRole("switch", { name: "미니맵" }).click();
	await expect(page.locator("[data-graph-minimap]")).toBeVisible();
	await shoot(page, "graph-settings-dark");
	await page.keyboard.press("Escape");
	await page.locator('[data-graph-mode="cluster"]').click();
	await expect(page.locator('[data-graph-layout="cluster"][data-graph-resting]')).toBeVisible();
	await view(page, "inbox");
	await view(page, "graph");
	await expect(page.locator('[data-graph-layout="cluster"]')).toBeVisible();
	await expect(page.locator("[data-graph-minimap]")).toBeVisible();
});

test("the inbox curates in one press, shows each commit's changes and undoes one", async () => {
	const page = await openHome();
	await view(page, "inbox");
	await shoot(page, "inbox-dark");
	await page.locator("[data-home-curate]").click();
	await expect(page.locator('[data-home-part="proposals"]')).toHaveCount(0);
	await view(page, "history");
	const commits = page.locator("[data-home-commits] button");
	// One pass is one commit: the row names what was learned, its kind, project and documents.
	await expect(commits.first()).toHaveAccessibleName(/^색인은 동기화 뒤에 만든다 외 1건/);
	await expect(page.locator("[data-home-commits]")).not.toContainText(/Integrate|Revert|Update|Organize|Initialize/);
	const before = await commits.count();
	await expect(page.locator("[data-home-commit]")).toContainText("+");
	await expect(page.locator("[data-home-commit-curator]")).toHaveText("규칙 기반");
	await shoot(page, "history-dark");
	await page.locator("[data-home-revert]").click();
	await expect(commits).toHaveCount(before + 1);
	await expect(commits.first()).toHaveAccessibleName(/되돌림/);

	await view(page, "inbox");
	const work = page.locator('[data-home-part="documents"]');
	await expect(work.getByRole("button", { name: /용량 계획.*끊긴 링크/ })).toBeVisible();
	await expect(work.getByRole("button", { name: /YAML 오류/ })).toBeVisible();
	// One document, one row, whatever was found in it.
	await work.getByRole("button", { name: /용어집.*고립.*오래됨/ }).click();
	await showsDocument(page, "references/glossary.md");
});

for (const phone of [false, true]) {
	test(`the inbox says what stopped turns and what waiting proposals need · ${phone ? "phone" : "desktop"}`, async () => {
		const options = { reducedMotion: "reduce" } as const;
		const fits = (page: Page) =>
			page.locator("[data-home-inbox]").evaluate(inbox => {
				const { left, right } = inbox.getBoundingClientRect();
				return [
					...inbox.querySelectorAll(
						"[data-home-pipeline], [data-home-drop], [data-home-figure], [data-home-next-run], [data-home-quorum]",
					),
				]
					.map(item => item.getBoundingClientRect())
					.filter(box => box.width > 0)
					.every(box => box.left >= left && box.right <= right);
			});
		const dropped = await openHome({ phone, home: "connected&homePipeline=dropped", options });
		await view(dropped, "inbox");
		const flow = dropped.locator("[data-home-pipeline]");
		await expect(flow).toHaveText("턴 48 · 검증 9 · 후보 3 · 게시 1");
		const drops = dropped.locator("[data-home-drop]:visible");
		await expect(drops).toHaveText(phone ? ["검증 없음 32"] : ["검증 없음 32", "미지원 명령 7"]);
		expect(await fits(dropped)).toBe(true);
		const [line, reason] = [await flow.boundingBox(), await drops.first().boundingBox()];
		if (!line || !reason) throw new Error("no line");
		// A phone's bar is two lines: the reason starts the second, beside the curator and the repair button.
		const engine = await dropped.locator("[data-home-curator]").boundingBox();
		const beside = phone ? engine : line;
		if (!beside) throw new Error("no curator");
		expect(reason.y, "the first reason stands beside what is on its line").toBeLessThan(beside.y + beside.height);
		expect(reason.y + reason.height).toBeGreaterThan(beside.y);
		await flow.click();
		await expect(flow).toHaveAttribute("aria-expanded", "true");
		await expect(dropped.locator("[data-home-figure]")).toHaveCount(13);
		await expect(dropped.locator('[data-home-figure="firewall_blocked"]')).toHaveText("방화벽 차단 1");
		expect(await fits(dropped)).toBe(true);
		expect((await flow.boundingBox())?.y, "opening leaves the line in place").toBe(line.y);

		// A newer host counts the last hours, and why a turn saved nothing.
		const recent = await openHome({ phone, home: "connected&homePipeline=dropped&homeSummary=1", options });
		await view(recent, "inbox");
		await expect(recent.locator("[data-home-pipeline]")).toHaveText("최근 12시간 · 게시 3");
		await expect(recent.locator("[data-home-drop]:visible")).toHaveText(
			phone ? ["근거 없음 32"] : ["근거 없음 32", "제출 안 함 21"],
		);
		await recent.locator("[data-home-pipeline]").click();
		await expect(recent.locator('[data-home-figure="duplicates"]')).toHaveText("중복 4");
		expect(await fits(recent)).toBe(true);

		const waiting = await openHome({ phone, home: "connected&homePipeline=waiting", options });
		await view(waiting, "inbox");
		await expect(waiting.locator("[data-home-next-run]")).toHaveText(/^다음 실행 \d+분 뒤$/);
		await expect(waiting.locator("[data-home-quorum]")).toHaveText("투표 1 · 필요 2 · 오프라인");
		await expect(waiting.locator("[data-home-pipeline]")).toHaveCount(0);
		expect(await fits(waiting)).toBe(true);
		await waiting.locator("[data-home-curate]").click();
		await expect(waiting.locator("[data-home-pipeline]")).toHaveText("턴 6 · 검증 2 · 후보 2 · 게시 2");
		await expect(waiting.locator("[data-home-next-run], [data-home-quorum]")).toHaveCount(0);
	});
}

for (const device of variants(["desktop", "paired", "phone"])) {
	test(`one cleanup repairs existing documents, leaves proposals queued and can be undone · ${device}`, async () => {
		const phone = device === "phone";
		const page = await openHome({ lang: "en", theme: "light", phone, paired: device === "paired" });
		await view(page, "inbox");
		await checkInboxBar(page, phone);
		const orphans = page.locator('[data-home-finding="orphans"]');
		await expect(orphans).toHaveCount(1);
		await shoot(page, `${device}-light-health-en`);
		await page.locator("[data-home-refactor]").click();
		await expect(page.locator("[data-toast-stack]")).toContainText("Applied 1 change");
		await expect(orphans).toHaveCount(0);
		await expect(page.locator('[data-home-part="proposals"] h3')).toHaveText("Proposals2");
		await view(page, "history");
		if (phone) await page.locator("[data-home-commits] button").first().click();
		await expect(page.locator("[data-home-commit-curator]")).toHaveText("Rule-based");
		await expect(page.locator("[data-home-commit]")).toContainText("[[references/conflict-order.md]]");
		await page.locator("[data-home-revert]").click();
		await view(page, "inbox");
		await expect(orphans).toHaveCount(1);
	});
}

test("a refused save keeps the draft and shows only its safe path and reason in the inbox", async () => {
	const page = await openHome();
	await showsDocument(page, "index.md");
	await setMode(page, "edit");
	const editor = page.locator(".cm-content");
	await expect(editor).toBeFocused();
	// Synthetic marker recognized by the harness. The editor keeps it, no diagnostic may echo it.
	const marker = ["AKIA", "EXAMPLE", "SENTINEL"].join("");
	let leaked = false;
	page.on("console", event => {
		if (event.text().includes(marker)) leaked = true;
	});
	await page.keyboard.insertText(marker);
	await page.keyboard.press("ControlOrMeta+s");
	const firewall = page.locator('[data-home-firewall="blocked"]');
	await expect(firewall).toBeVisible();
	await firewall.click();
	const list = page.locator("[data-home-inbox] [data-home-blocked]");
	await expect(list.locator("li [data-path-text]")).toHaveText(["index.md"]);
	await expect(list.locator('[data-home-reason="secret"]')).toHaveText("시크릿·인증 정보");
	await expect(list.locator("[data-home-more]")).toHaveCount(0);
	expect((await page.content()).includes(marker)).toBe(false);
	await expect(page.locator("[data-home-automation]")).toHaveAccessibleName(/사서 실행 기기 로컬/);
	await page.locator('[data-tree-id="index.md"]').click();
	await expect(editor).toContainText(marker);
	expect(leaked).toBe(false);
});

for (const look of variants([
	{ lang: "en", theme: "light", phone: false },
	{ lang: "ko", theme: "light", phone: false },
	{ lang: "ko", theme: "dark", phone: false },
	{ lang: "ko", theme: "light", phone: true },
	{ lang: "ko", theme: "dark", phone: true },
] as const)) {
	const { lang, theme, phone } = look;
	const name = `${phone ? "mobile" : "desktop"}-${theme}`;
	test(`the firewall and activity fit on screen on connect and sync · ${name} ${lang}`, async () => {
		const options = { reducedMotion: "reduce" } as const;
		const checkBlocked = async (page: Page) => {
			const list = page.locator("[data-home-blocked]");
			await expect(list).toContainText(lang === "ko" ? "방화벽 차단 7건" : "Firewall blocked 7 files");
			await expect(list.locator("li [data-path-text]")).toHaveText([
				".cache/index.md",
				"assets/logo.png",
				"notes/dump.md",
				"notes/login.md",
				"team/setup.md",
			]);
			await expect(list.locator("li [data-home-reason]")).toHaveText(
				lang === "ko"
					? ["숨김 경로", "마크다운 아님", "256 KiB 초과", "시크릿·인증 정보", "개인 홈 경로"]
					: ["Hidden path", "Not Markdown", "Over 256 KiB", "Secret or credential", "Home directory"],
			);
			await expect(list.locator("[data-home-more]")).toHaveText(lang === "ko" ? "외 2건" : "2 more");
			await expect(list).toBeInViewport({ ratio: 1 });
			expect(await list.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(0);
		};
		// A paired phone cannot connect. At phone width, exercise the owner's view of that refusal.
		const onboarding = await openHome({ theme, lang, home: "none&homeBlocked=1", options });
		await onboarding.locator("[data-home-connect]").click();
		const input = onboarding.locator("[data-home-onboarding] input");
		const organize = onboarding.locator("[data-home-blocked] + [data-home-organize]");
		await onboarding.locator("[data-home-repositories] button", { hasText: "studio/handbook" }).click();
		await expect(organize).toBeVisible();
		await expect(input).toHaveValue("studio/handbook");
		await input.fill("example/notes");
		await expect(onboarding.locator("[data-home-blocked], [data-home-organize]")).toHaveCount(0);
		await onboarding.locator("[data-home-repositories] button", { hasText: "example/notes" }).click();
		if (phone) await onboarding.setViewportSize({ width: 390, height: 844 });
		await checkBlocked(onboarding);
		await expect(organize).toHaveAccessibleName(
			lang === "ko" ? "사서가 호환 레포로 정리·연결" : "Let the curator create and connect a compatible copy",
		);
		await expect(organize).toHaveAccessibleDescription("example/notes");
		await expect(organize).toBeInViewport({ ratio: 1 });
		await onboarding.mouse.move(0, 0);
		if (lang === "ko") await shoot(onboarding, `${phone ? "narrow" : "desktop"}-${theme}-firewall`);
		await organize.click();
		await showsDocument(onboarding, "index.md");
		await expect(onboarding.getByRole("button", { name: "example/notes-home", exact: true })).toBeVisible();
		await expect(onboarding.locator("[data-home-onboarding]")).toHaveCount(0);
		if (!phone) await expect(onboarding.locator('[data-home-firewall="on"]')).toBeVisible();
		expect(await snapshot(onboarding)).toMatchObject({ sync: "clean" });
		await onboarding.mouse.move(0, 0);
		if (lang === "ko" && !phone) await shoot(onboarding, `${name}-connected`);

		const paired = await openHome({ ...look, paired: true, home: "none&homeBlocked=1", options });
		await expect(paired.locator("[data-home-connect]")).toBeDisabled();
		await expect(paired.locator("[data-home-create]")).toBeDisabled();
		await expect(paired.locator("[data-home-organize]")).toHaveCount(0);
		await paired.mouse.move(0, 0);
		if (lang === "ko") await shoot(paired, `${phone ? "mobile" : "paired"}-${theme}-onboarding`);

		const page = await openHome({ ...look, home: "organized&homeBlocked=1", options });
		await showsDocument(page, "index.md");
		await expect(page.getByRole("button", { name: "example/notes-home", exact: true })).toBeVisible();
		await expect(page.locator("[data-home-organize]")).toHaveCount(0);
		expect(await snapshot(page)).toMatchObject({ binding: "home-4", sync: "clean" });
		await page.mouse.move(0, 0);
		if (lang === "ko" && phone) await shoot(page, `${name}-connected`);
		await view(page, "inbox");
		const chip = page.locator("[data-home-automation]");
		await expect(chip).toBeInViewport({ ratio: 1 });
		await expect(chip).toHaveAccessibleName(
			lang === "ko"
				? /\d+시 \d+분.*사서 실행 기기 Mac Studio.*\(24시간\) 12.*자동 스킬 3/s
				: /\d{2}:\d{2}.*Curator runs on Mac Studio.*\(24h\) 12.*Automatic skills 3/s,
		);
		await page.mouse.move(0, 0);
		if (lang === "ko") await shoot(page, `${name}-automation`);
		await sync(page, phone, "example/notes-home");
		await checkBlocked(page);
		await expect(page.locator("[data-home-organize]")).toHaveCount(0);
		expect(await snapshot(page)).toMatchObject({ sync: "blocked", blocked: { total: 7 } });
		await expect(
			page.locator("[data-toast-stack]", {
				hasText: lang === "ko" ? "쓸 수 없는 경로예요." : "This path can't be used.",
			}),
		).toHaveCount(0);
		if (phone) await view(page, "document");
		else await page.locator('[data-tree-id="index.md"]').click();
		await expect(page.locator("[data-home-inbox]")).toHaveCount(0);
		await view(page, "inbox");
		await checkBlocked(page);
		await expect(chip).toHaveAccessibleName(/Mac Studio/);
		await page.mouse.move(0, 0);
		if (lang === "ko") await shoot(page, `${name}-sync-blocked`);
	});
	test(`the curator badge opens its role, follows a model change and keeps the commit's model · ${name} ${lang}`, async () => {
		const page = await openHome({ ...look, options: { reducedMotion: "reduce" } });
		const capture = async (view: string) => {
			if (!SHOTS || lang !== "ko") return;
			await page.mouse.move(0, 0);
			await shoot(page, `${name}-${view}`);
		};
		const returnHome = async () => {
			if (phone)
				await page.getByRole("button", { name: lang === "ko" ? "사이드바 전환" : "Toggle sidebar" }).click();
			await page.locator('[data-sidebar-nav-row="home"]:visible').click();
			await expect(page.locator("[data-home-inbox]")).toBeVisible();
		};
		const rules = lang === "ko" ? "규칙 기반" : "Rule-based";
		const badge = page.locator("[data-home-curator]");
		const curator = lang === "ko" ? "사서: " : "Curator: ";
		const role = page.locator("#settings-orchestration-curator");
		const model = role.locator('[data-role-cell="model"] button');
		await view(page, "inbox");
		await expect(badge).toHaveText(`${curator}${rules}`);
		await expect(badge).toHaveAccessibleName(
			lang === "ko" ? "사서 설정 · 규칙 기반" : "Curator settings · Rule-based",
		);
		await checkInboxBar(page, phone);
		await capture("inbox-rules");

		await badge.click();
		await expect(model).toHaveText(rules);
		await expect(model).toBeInViewport({ ratio: 1 });
		// Show the whole pool list together in captures, after verifying the shortcut reached its own row.
		if (SHOTS)
			await page.locator(".settings-content").evaluate(content => {
				content.scrollTop = 0;
			});
		await capture("settings-rules");
		await model.click();
		const picker = page.locator("[data-provider-model-picker]");
		await expect(picker.locator("[data-model-provider-tab]")).toHaveText(["Anthropic", "Google", "OpenAI"]);
		// The two Claude accounts offer this model. The picker gives it one row.
		await expect(picker.locator('[data-model-id="claude-opus-4-6"]')).toHaveCount(1);
		await picker.locator("input").fill("gpt-5.4-mini");
		await picker.locator('[data-model-id="gpt-5.4-mini"]').click();
		await expect(model).toHaveText("GPT-5.4 Mini");
		await expect(model).toBeEnabled();
		await capture("settings-ai");

		await returnHome();
		await expect(badge).toHaveText(`${curator}AI · GPT-5.4 Mini`);
		await expect(badge).toBeInViewport({ ratio: 1 });
		await capture("inbox-ai");
		// Only status includes the engine. A sync reply and its change event must keep the last selection.
		await sync(page, phone);
		await expect(badge).toHaveText(`${curator}AI · GPT-5.4 Mini`);
		await page.locator("[data-home-curate]").click();
		await expect(page.locator('[data-home-part="proposals"]')).toHaveCount(0);
		await expect(badge).toHaveText(`${curator}AI · GPT-5.4 Mini`);

		await badge.click();
		await role.locator("[data-role-model-remove]").click();
		await expect(model).toHaveText(rules);
		await returnHome();
		await expect(badge).toHaveText(`${curator}${rules}`);
		// Another window changes the role while the inbox is open. The head and generation are unchanged.
		await page.evaluate(async () => {
			const { config } = await window.omp.orchestration.get();
			await window.omp.orchestration.update({ config: { ...config, curator: config.worker } });
		});
		await expect(badge).toHaveText(`${curator}AI · GPT-5.4`);
		await view(page, "history");
		if (phone) await page.locator("[data-home-commits] button").first().click();
		await expect(page.locator("[data-home-commit-curator]")).toHaveText("AI · GPT-5.4 Mini");
		await capture("history-ai");
	});
}

test("a conflict with GitHub is settled part by part", async () => {
	const page = await openHome({ home: "connected&homeConflict=1" });
	await view(page, "inbox");
	const conflict = page.locator("[data-home-conflict]");
	const resolve = conflict.getByRole("button", { name: "해결 저장" });
	await expect(resolve).toBeDisabled();
	await conflict.getByRole("radio", { name: "원격" }).click();
	await shoot(page, "conflict-dark");
	await resolve.click();
	await expect(conflict).toHaveCount(0);
	await openDocument(page, "오프라인 동기화");
	await expect(document(page)).toContainText("저장은 로컬 커밋이 먼저다");
	await expect(document(page)).toContainText("5분마다");
});

test("⌘K finds documents here and commands after >", async () => {
	const page = await openHome();
	await page.keyboard.press("ControlOrMeta+k");
	const palette = page.getByRole("dialog");
	await palette.locator("input").fill("한글");
	await expect(palette.getByRole("option").first()).toContainText("한글 입력 교훈");
	await shoot(page, "quick-switcher-dark");
	await page.keyboard.press("Enter");
	await showsDocument(page, "lessons/hangul-input.md");
	await page.keyboard.press("ControlOrMeta+k");
	await palette.locator("input").fill(">설정");
	await expect(palette.locator('[data-command-name^="home-document:"]')).toHaveCount(0);
	await expect(palette.getByRole("option").first()).toBeVisible();
});

test("three views follow ⌘E and keep the reading place; split draws what is typed", async () => {
	const page = await openHome({ options: { viewport: { width: 1440, height: 420 } } });
	await openDocument(page, "검색 순위 결정");
	await showsDocument(page, "decisions/search-ranking.md");
	const aside = page.locator("[data-home-aside]");
	const active = aside.locator('[data-panel-section="home-outline"] [aria-current]');
	await expect(active).toHaveText("검색 순위 결정");
	const drawn = page.locator("[data-home-drawn]");
	await drawn.hover();
	await expect(async () => {
		await page.mouse.wheel(0, 120);
		await expect(active).toHaveText("구현", { timeout: 200 });
	}).toPass();
	await page.keyboard.press("ControlOrMeta+e");
	await showsMode(page, "edit");
	const editor = page.locator(".cm-content");
	await expect(editor.locator(".cm-line", { hasText: "구현" })).toBeInViewport();
	await expect(drawn).toHaveCount(0);
	await page.keyboard.press("ControlOrMeta+e");
	await showsMode(page, "split");
	const [left, right] = [await page.locator(".cm-editor").boundingBox(), await drawn.boundingBox()];
	if (!left || !right) throw new Error("no split");
	expect(left.x + left.width).toBeLessThanOrEqual(right.x + 1);
	await expect(document(page).getByRole("heading", { name: "구현" })).toBeInViewport();

	await editor.click();
	await page.keyboard.press("ControlOrMeta+ArrowDown");
	await page.keyboard.type("\n## 새 절\n\n바로 [[용어집]] 보기");
	await expect(document(page).getByRole("heading", { name: "새 절" })).toBeInViewport();
	await expect(document(page).locator('[data-wiki-link="references/glossary.md"]')).toBeVisible();
	await expect(document(page).locator("pre")).toContainText("[[코드 안의 괄호]]");
	await page.keyboard.press("ControlOrMeta+s");
	await expect(page.locator("[data-home-draft]")).toHaveCount(0);
	await page.keyboard.press("ControlOrMeta+e");
	await showsMode(page, "read");
	// The chosen way of editing is kept for the next document.
	await setMode(page, "split");
	await expect(editor).toBeFocused();
	await openDocument(page, "용어집");
	await showsDocument(page, "references/glossary.md");
	await showsMode(page, "split");
	await page.keyboard.press("ControlOrMeta+[");
	await showsDocument(page, "decisions/search-ranking.md");
	await page.keyboard.press("ControlOrMeta+]");
	await showsDocument(page, "references/glossary.md");

	// Two columns need room: a narrow pane puts the drawn text under the editor.
	await page.setViewportSize({ width: 900, height: 700 });
	await expect(async () => {
		const [above, below] = [await page.locator(".cm-editor").boundingBox(), await drawn.boundingBox()];
		expect(above && below && above.y + above.height <= below.y + 1).toBe(true);
	}).toPass();
});

test("[[document#heading]] and #tag complete, and brackets in code offer nothing", async () => {
	const page = await openHome();
	await openDocument(page, "배포 플레이북");
	await setMode(page, "edit");
	const editor = page.locator(".cm-content");
	const list = page.locator("[data-wiki-suggestions]");
	await expect(editor).toBeFocused();
	await page.keyboard.press("ControlOrMeta+ArrowDown");
	await page.keyboard.type("\n[[검색 순위 결정#확");
	await expect(list.getByRole("option")).toHaveText([/확인/]);
	await page.keyboard.press("Enter");
	await expect(editor).toContainText("[[검색 순위 결정#확인]]");
	await page.keyboard.type(" #");
	await expect(list).toBeVisible();
	const cdp = await page.context().newCDPSession(page);
	for (const text of ["ㅊ", "츠", "측"])
		await cdp.send("Input.imeSetComposition", { text, selectionStart: 1, selectionEnd: 1 });
	await expect(list.getByRole("option").first()).toContainText("측정");
	await pressComposingEnter(editor);
	await expect(editor).toContainText("#측");
	await expect(editor).not.toContainText("#측정");
	await cdp.send("Input.insertText", { text: "측" });
	await expect(list).toBeVisible();
	await page.waitForTimeout(POST_COMPOSITION_MS * 2);
	await page.keyboard.press("Enter");
	await expect(editor).toContainText("#측정");
	await expect(list).toHaveCount(0);
	await page.keyboard.type(" `[[검색");
	await expect(editor).toContainText("`[[검색");
	await expect(list).toHaveCount(0);
});

test("one press links an unlinked mention and leaves code as it is; the small graph leads on", async () => {
	const page = await openHome();
	await openDocument(page, "검색 순위 결정");
	const aside = page.locator("[data-home-aside]");
	const mentions = aside.locator("[data-home-mention]");
	await expect(mentions).toHaveCount(2);
	const reindex = aside.locator('[data-home-mention="playbooks/reindex.md"]');
	await expect(reindex).toContainText("검색 순위 결정을 바꾼 날에도");
	const graph = aside.locator("[data-home-mini-graph]");
	await expect(graph.locator('[data-home-neighbour="playbooks/reindex.md"]')).toHaveCount(0);
	expect(asked(page, "graph.worker")).toEqual([]);
	if (SHOTS) {
		await setMode(page, "split");
		await page.locator(".cm-content").click({ position: { x: 5, y: 5 } });
		await expect(document(page)).toBeVisible();
		await shoot(page, "desktop-dark-split");
		await setMode(page, "read");
	}
	await reindex.locator("[data-home-link-mention]").click();
	await expect(mentions).toHaveCount(1);
	await expect(aside.locator('[data-panel-section="home-backlinks"]')).toContainText("색인 재구축");
	const text = await page.evaluate(async () => {
		const reply = await window.omp.homeRepo.read({ op: "document", path: "playbooks/reindex.md" });
		return reply.op === "document" ? reply.markdown : "";
	});
	expect(text).toContain("[[검색 순위 결정]]을 바꾼 날에도");
	expect(text).toContain("# 검색 순위 결정\n```");
	expect(text).toContain("`검색 순위 결정`의 예시");
	expect(text.match(/\[\[검색 순위 결정\]\]/g)).toHaveLength(1);

	const neighbour = graph.locator('[data-home-neighbour="playbooks/reindex.md"]');
	await expect(neighbour).toBeVisible();
	await aside.locator("[data-home-mini-toggle]").click();
	await expect(graph).toHaveCount(0);
	await aside.locator("[data-home-mini-toggle]").click();
	await neighbour.click();
	await showsDocument(page, "playbooks/reindex.md");
	expect(asked(page, "graph.worker")).toEqual([]);
});

test("the hover shows a document's marks and words, the outline follows, starred and recent files lead the tree", async () => {
	const page = await openHome({ theme: "light" });
	for (const title of ["배포 플레이북", "오프라인 동기화", "검색 순위 결정"]) {
		await openDocument(page, title);
		if (title !== "오프라인 동기화") await page.locator(".omp-home-favourite").click();
	}
	const tree = page.locator("[data-home-tree]");
	await expect(tree.locator('[data-folder-count="decisions"]')).toHaveText("2");
	await tree.locator("[data-home-recents]").click();
	await expect(page.getByRole("menuitem")).toHaveText([/오프라인 동기화/, /배포 플레이북/]);
	await page.keyboard.press("Escape");
	const link = document(page).locator('[data-wiki-link="lessons/search-quality.md"]');
	await link.hover();
	const peek = page.locator("[data-wiki-preview]");
	await expect(peek).toContainText("검색 품질 측정");
	await expect(peek).toContainText("#측정");
	await expect(peek).toContainText(/수정 \d{4}-\d{2}-\d{2}/);
	await expect(peek).toContainText("질문 40개로 검색 순위 결정의 전후를 비교했다.");
	await expect(peek).not.toContainText("[[");
	await shoot(page, "desktop-light-doc");
});

test("⌘K narrows by type, project and tag, and shows the words of the focused result", async () => {
	const page = await openHome();
	await page.keyboard.press("ControlOrMeta+k");
	const palette = page.getByRole("dialog");
	const input = palette.locator("input");
	await expect(palette.locator("[data-home-filters]")).toHaveCSS("display", "flex");
	await palette.locator('[data-home-filter="type:decision"]').click();
	await expect(input).toHaveValue("type:decision ");
	await expect(palette.getByRole("option")).toHaveText([/오프라인 동기화/, /검색 순위 결정/]);
	await input.focus();
	await input.fill("type:decision #검");
	await palette.locator('[data-home-filter="tag:검색"]').click();
	await expect(input).toHaveValue("type:decision #검색 ");
	await expect(palette.getByRole("option")).toHaveText([/검색 순위 결정/]);
	const preview = palette.locator("[data-home-palette-preview]");
	await expect(preview).toContainText("제목과 별칭 일치를");
	await input.fill("project:atlas type:decision ");
	await expect(palette.getByRole("option")).toHaveCount(2);
	await expect(preview).toContainText("저장은 로컬 커밋이 먼저다");
	await page.keyboard.press("ArrowDown");
	await expect(preview).toContainText("제목과 별칭 일치를");
	await shoot(page, "desktop-dark-palette");
	await page.keyboard.press("Enter");
	await showsDocument(page, "decisions/search-ranking.md");
});

test("a phone reads and edits in one column", async () => {
	const page = await openHome({ phone: true });
	await page.locator('[data-home-toggle="tree"]').click();
	await openDocument(page, "검색 순위 결정");
	await showsDocument(page, "decisions/search-ranking.md");
	await expect(page.getByRole("dialog")).toHaveCount(0);
	await expect(page.locator('[data-home-mode="split"]')).toHaveCount(0);
	await shoot(page, "mobile-dark-doc");
	await setMode(page, "edit");
	await expect(page.locator(".cm-content")).toBeVisible();
	await setMode(page, "read");
	await showsDocument(page, "decisions/search-ranking.md");
});

test("a phone shows one area and puts the side panes in sheets", async () => {
	const page = await openHome({ phone: true, theme: "light" });
	await expect(page.locator("[data-home-tree]")).toHaveCount(0);
	await page.locator('[data-home-toggle="tree"]').click();
	await openDocument(page, "검색 순위 결정");
	await showsDocument(page, "decisions/search-ranking.md");
	await expect(page.getByRole("dialog")).toHaveCount(0);
	await shoot(page, "phone-document-light");
	await page.locator('[data-home-toggle="aside"]').click();
	await expect(page.locator("[data-home-aside]")).toContainText("백링크");
	await shoot(page, "phone-info-light");
	await page.locator("[data-home-aside]").getByRole("button", { name: "순서", exact: true }).click();
	await expect(page.locator("[data-home-aside]")).toHaveCount(0);
	await view(page, "graph");
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	await expect(page.locator("[data-graph-list]")).toBeInViewport();
	await shoot(page, "phone-graph-light");
	const overflow = await page.evaluate(() => window.document.documentElement.scrollWidth - window.innerWidth);
	expect(overflow).toBeLessThanOrEqual(0);
});

test("a large graph starts as its projects and opens into their pages", async () => {
	const page = await openHome({ home: "connected&homeDocs=1000", options: { reducedMotion: "reduce" } });
	await showsDocument(page, "index.md");
	await view(page, "graph");
	const canvas = page.locator("[data-graph-nodes]");
	const said = page.locator('[data-home-graph] [aria-live="polite"]');
	await expect(page.locator("[data-graph-resting]")).toBeVisible();
	// Eight projects of the added documents hold atlas and orbit too; the rest state none.
	await expect(canvas).toHaveAttribute("data-graph-clusters", "9");
	await expect(page.locator("[data-graph-minimap]")).toBeVisible();
	await shoot(page, "graph-clusters-dark");
	await canvas.focus();
	await page.keyboard.press("ArrowRight");
	await expect(said).toContainText(/, 문서 \d+개/);
	await page.keyboard.press("Enter");
	await expect(canvas).not.toHaveAttribute("data-graph-clusters");
	await shoot(page, "graph-cluster-open-dark");
	await page.keyboard.press("ArrowRight");
	await expect(said).toContainText(/, 링크 \d+개/);
	await page.keyboard.press("0");
	await expect(canvas).toHaveAttribute("data-graph-clusters", "9");
	const box = await canvas.boundingBox();
	if (!box) throw new Error("no canvas");
	await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
	for (let turn = 0; turn < 4; turn++) await page.mouse.wheel(0, -300);
	await expect(canvas).not.toHaveAttribute("data-graph-clusters");
});

test("five thousand documents stay usable: the tree is cut, the graph settles off the page's thread", async () => {
	const page = await openHome({ home: "connected&homeDocs=5000" });
	await showsDocument(page, "index.md");
	expect(await page.locator('[data-home-tree] [role="treeitem"]').count()).toBeLessThan(1500);
	await view(page, "graph");
	await expect(page.locator("[data-graph-nodes]")).toBeVisible();
	// While the worker lays the graph out, the page answers in time.
	const longest = await page.evaluate(async () => {
		let last = performance.now();
		let worst = 0;
		for (let frame = 0; frame < 60; frame++) {
			await new Promise(requestAnimationFrame);
			worst = Math.max(worst, performance.now() - last);
			last = performance.now();
		}
		return worst;
	});
	expect(longest).toBeLessThan(500);
});
