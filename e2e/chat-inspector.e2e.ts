import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { expectFlatBotRows } from "./bot-tab";
import { exitApp, untilAnswered } from "./harness";
import { launchRemote, makeRemoteProfile } from "./remote-harness";
import { closeSidePanel } from "./work-rail";

test("project and bot conversations keep their own inspector on reopen and on return", async () => {
	test.setTimeout(150_000);
	const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "chat-inspector-")));
	const home = path.join(parent, "home");
	// Where Momo keeps its bots: one left in an older Momo's `~/.omp/bots` is moved here at launch, and its chats with it.
	const folder = path.join(home, ".momo", "bots", "courier");
	await fs.mkdir(folder, { recursive: true });
	const profile = await makeRemoteProfile(parent, "ordinary", {
		language: "en",
		theme: "dark",
		env: { HOME: home, USERPROFILE: home },
	});
	await fs.writeFile(
		path.join(profile.desktop, "bots.json"),
		JSON.stringify([{ id: "bot-courier", name: "Courier", folder }]),
	);
	const { app, page } = await launchRemote(profile);
	try {
		const active = () => page.evaluate(async () => (await window.omp.tabs.list()).find(tab => tab.active));
		const say = async (message: string) => {
			const tab = await active();
			if (!tab) throw new Error("Missing conversation");
			await page.locator("[data-composer-input]:visible").first().fill(message);
			await page.getByRole("button", { name: "Send", exact: true }).click();
			await untilAnswered(page, tab.tabId, { after: message });
		};
		const panel = page.locator('aside.omp-inspector[data-side="right"]');
		const toggle = page.getByRole("button", { name: "Side panel", exact: true }).first();
		const views = panel.locator("[data-panel-views]");
		const selected = (name: string) =>
			expect(views.getByRole("button", { name, exact: true })).toHaveAttribute("aria-pressed", "true");
		// The Home inspector uses the same Items and Settings tabs as the bot page.
		const botTabs = panel.locator("[data-bot-views]");
		const selectedTab = (name: string) =>
			expect(botTabs.getByRole("tab", { name, exact: true })).toHaveAttribute("aria-selected", "true");
		const capture = async (name: string) => {
			await expect(panel).toHaveCSS("width", "280px");
			await expect(panel).toHaveAttribute("aria-busy", "false");
			await expect.poll(async () => Math.round((await panel.boundingBox())?.x ?? -1)).toBe(1000);
			await page.evaluate(() => document.fonts.ready.then(() => true));
			await page.mouse.move(640, 430);
			const geometry = await panel.evaluate(element => ({
				viewport: [innerWidth, innerHeight],
				dpr: devicePixelRatio,
				bounds: element.getBoundingClientRect().toJSON(),
				controls: [...element.querySelectorAll("button, button > svg, summary, input, header .truncate, p")].map(
					node => {
						const style = getComputedStyle(node);
						return {
							label: node.getAttribute("aria-label") ?? node.getAttribute("class") ?? node.tagName,
							bounds: node.getBoundingClientRect().toJSON(),
							textLines:
								node.childNodes.length === 1 && node.firstChild?.nodeType === Node.TEXT_NODE
									? (() => {
											const range = document.createRange();
											range.selectNodeContents(node);
											return [...range.getClientRects()].map(rect => rect.width);
										})()
									: undefined,
							font: [style.fontFamily, style.fontSize, style.lineHeight, style.fontWeight],
						};
					},
				),
			}));
			const fonts: string[] = [];
			if (process.platform === "win32") {
				const cdp = await page.context().newCDPSession(page);
				await cdp.send("DOM.enable");
				await cdp.send("CSS.enable");
				const { root } = await cdp.send("DOM.getDocument");
				const selector =
					'aside.omp-inspector :is([data-files-search-mode], [data-bot-views] [role="tab"][aria-selected="true"])';
				const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector });
				const result = await cdp.send("CSS.getPlatformFontsForNode", { nodeId });
				fonts.push(...result.fonts.map(font => font.postScriptName));
				await cdp.detach();
			}
			expect(geometry.viewport).toEqual([1280, 860]);
			expect(geometry.dpr).toBe(1);
			const dir = path.join("test-results", "chat-inspector");
			await fs.mkdir(dir, { recursive: true });
			await fs.writeFile(path.join(dir, `${name}.json`), JSON.stringify({ ...geometry, fonts }));
			await page.screenshot({ path: path.join(dir, `${name}.png`), animations: "disabled", scale: "css" });
		};
		await expect.poll(async () => path.normalize((await active())?.cwd ?? "")).toBe(path.normalize(profile.project));
		await say("Show the project status.");
		const project = await active();
		// A window this wide opens with the panel (#47).
		await closeSidePanel(page);
		await toggle.click();
		await selected("Work");
		await views.getByRole("button", { name: "Explorer", exact: true }).click();
		await selected("Explorer");
		await expect(panel.getByRole("radio", { name: "Names" })).toBeChecked();
		await expect(panel.getByText("No files in this workspace", { exact: true })).toBeVisible();
		await capture("project-open");
		await panel.getByRole("button", { name: "File actions", exact: true }).click();
		await expect(page.getByRole("menuitem", { name: "New file…", exact: true })).toBeVisible();
		await page.keyboard.press("Escape");
		const menuButton = panel.getByRole("button", { name: "File actions", exact: true });
		const row = (name: string) => panel.locator(`[data-tree-id="file:${name}"]`);
		const filter = async (name: string, checked: boolean) => {
			await menuButton.click();
			const item = page.getByRole("menuitemcheckbox", { name, exact: true });
			await expect(item).toHaveAttribute("aria-checked", String(checked));
			await item.click();
		};
		await fs.mkdir(path.join(profile.project, "nested"));
		for (const [name, contents] of [
			["ordinary.txt", "visible"],
			[".dot.txt", "dot"],
			[".gitignore", "ignored.txt\n.hidden-ignored.txt\n"],
			["ignored.txt", "ignored"],
			[".hidden-ignored.txt", "both"],
			["nested/.gitignore", "/private.txt\n!ignored.txt\n"],
			["nested/private.txt", "ignored here only"],
			["nested/ignored.txt", "included by the nested rule"],
		]) {
			await fs.writeFile(path.join(profile.project, name), contents);
		}
		await panel.getByRole("button", { name: "Refresh file tree" }).click();
		await expect(row(".dot.txt")).toBeVisible();
		await expect(row("ignored.txt")).toHaveCount(0);
		const nested = panel.locator('[data-tree-id="dir:nested"]');
		await nested.press("ArrowRight");
		await expect(row("nested/ignored.txt")).toBeVisible();
		await expect(row("nested/private.txt")).toHaveCount(0);
		await filter("Show dotfiles", true);
		await expect(row(".dot.txt")).toHaveCount(0);
		await filter("Show Git ignored files", false);
		await expect(row("ignored.txt")).toBeVisible();
		await nested.press("ArrowRight");
		await expect(row("nested/private.txt")).toBeVisible();
		await expect(row("nested/.gitignore")).toHaveCount(0);
		await expect(row(".hidden-ignored.txt")).toHaveCount(0);
		await filter("Show dotfiles", false);
		await expect(row(".hidden-ignored.txt")).toBeVisible();
		await filter("Show Git ignored files", true);
		await expect(row(".hidden-ignored.txt")).toHaveCount(0);
		await expect(row("ordinary.txt")).toBeVisible();
		await menuButton.click();
		await page.getByRole("menuitem", { name: "Open in file manager", exact: true }).click();
		await expect(page.getByText("Sent the workspace folder to the file manager.", { exact: true })).toBeVisible();
		await views.getByRole("button", { name: "Source Control" }).click();
		const courier = page.locator('[data-bot-row="bot-courier"]');
		await courier.click();
		await expect.poll(async () => path.normalize((await active())?.cwd ?? "")).toBe(path.normalize(folder));
		await expectFlatBotRows(page);
		await say("Show the project status.");
		await selectedTab("Items");
		await expect(botTabs.getByRole("tab")).toHaveText(["Items", "Settings"]);
		await expect(panel.locator('[data-inspector-bot="bot-courier"]')).toContainText("Courier");
		await expect(panel.getByRole("button", { name: "SOUL.md", exact: true })).toBeVisible();
		await expect(panel.getByRole("button", { name: "MEMORY", exact: true })).toBeVisible();
		await capture("bot-open");
		await botTabs.getByRole("tab", { name: "Settings", exact: true }).click();
		await selectedTab("Settings");
		const settings = panel.locator('[data-bot-settings="bot-courier"]');
		await expect(settings.getByRole("switch", { name: /Look around|Memory upkeep/ })).toHaveCount(0);
		await expect(settings.locator('input[type="time"]')).toHaveCount(0);
		await expect(settings.getByRole("button", { name: "Copy path", exact: true })).toBeVisible();
		const botSession = (await active())?.sessionPath;
		expect(botSession).toBeTruthy();
		const draft = page.locator("[data-composer-input]:visible").first();
		await draft.fill("Keep my unfinished request.");
		const add = settings.getByRole("button", { name: "New automation", exact: true });
		await add.focus();
		await page.keyboard.press("Enter");
		await expect(draft).toHaveValue("Keep my unfinished request.\n\nSet up an automation that ");
		expect((await active())?.sessionPath).toBe(botSession);
		const activeBot = settings.getByRole("switch", { name: "Active", exact: true });
		const paused = settings.locator("[data-bot-paused-banner]");
		await expect(activeBot).toBeChecked();
		await activeBot.click();
		await expect(paused).toContainText("Paused");
		await expect(activeBot).not.toBeChecked();
		await paused.getByRole("button", { name: "Resume", exact: true }).click();
		await expect(activeBot).toBeChecked();
		await expect(paused).toHaveCount(0);
		await panel.locator("[data-panel-close]").click();
		await expect(panel).toHaveCount(0);
		await toggle.click();
		await selectedTab("Settings");
		if (!project?.sessionPath) throw new Error("Project conversation was not saved");
		const projectRow = page.locator(`[data-session-path=${JSON.stringify(project.sessionPath)}]`).first();
		await projectRow.click();
		await selected("Source Control");
		await courier.click();
		await selectedTab("Settings");
		expect((await active())?.sessionPath).toBe(botSession);
		expect(
			(await page.evaluate(() => window.omp.tabs.list())).filter(
				tab => path.normalize(tab.cwd) === path.normalize(folder),
			),
		).toHaveLength(1);

		const grip = panel.getByRole("separator", { name: "Resize side panel" });
		await grip.focus();
		await page.keyboard.press("ArrowLeft");
		await expect(panel).toHaveCSS("width", "304px");
		await expect.poll(() => page.evaluate(() => window.omp.prefs.get("gui.panelWidth"))).toBe(304);
		await panel.locator("[data-panel-close]").click();
		await expect(panel).toHaveCount(0);
		await toggle.click();
		await expect(panel).toHaveCSS("width", "304px");
		await projectRow.click();
		const note = path.join(profile.project, "notes.md");
		await fs.writeFile(note, "# Original\n");
		await views.getByRole("button", { name: "Explorer", exact: true }).click();
		await panel.getByRole("button", { name: "Refresh file tree", exact: true }).click();
		await panel.locator('[data-tree-id="file:notes.md"]').click();
		await panel.getByRole("button", { name: "Edit", exact: true }).click();
		const editor = panel.getByRole("textbox", { name: "Contents of notes.md" });
		await editor.press("End");
		await page.keyboard.type("unsaved");
		await expect(panel.locator("[data-editor-status]")).toHaveText("Unsaved");
		await courier.click();
		await expect(editor).toContainText("unsaved");
		await panel.locator("[data-panel-close]").click();
		const guard = page.getByRole("dialog").filter({ hasText: "notes.md" });
		await guard.getByRole("button", { name: "Cancel", exact: true }).click();
		await expect(editor).toContainText("unsaved");
		await panel.locator("[data-panel-close]").click();
		await guard.getByRole("button", { name: "Discard", exact: true }).click();
		await expect(editor).toHaveCount(0);
		await expect.poll(async () => path.normalize((await active())?.cwd ?? "")).toBe(path.normalize(folder));
		await projectRow.click();
		await expect.poll(async () => (await active())?.sessionPath).toBe(project.sessionPath);
		await expect(page.getByText("Show the project status.", { exact: true }).first()).toBeVisible();
		expect(await fs.readFile(note, "utf8")).toBe("# Original\n");
	} finally {
		await exitApp(app);
		await fs.rm(parent, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
	}
});
