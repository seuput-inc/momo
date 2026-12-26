/**
 * Work on a paired host's tab, end to end, on two instances with the fake omp
 * (remote-harness.ts): A (the client, in each language and theme) opens a tab on
 * B and every panel of that tab acts on B's machine, never on A's:
 * - the Terminal runs B's shell in B's folder, and "Run in terminal" types into it;
 * - Files lists, edits, saves, keeps file tabs and searches B's project;
 * - Changes commits, pushes and shows the history of B's repository;
 * - the agent's media streams over the link whatever its size, its file cards open B's files,
 *   and a file of B saves to A over the link in parts;
 * - the context inspector reads B's omp.
 * Captures in the test output directory.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type Locator, type Page, test } from "@playwright/test";
import { en } from "../src/renderer/locales/en";
import { ko } from "../src/renderer/locales/ko";
import { tinyPptx, tinyXlsx } from "./file-viewer-fixtures";
import * as native from "./fixture/native-driver";
import { gitSync as git, initRepoWithRemote } from "./fixture/test-repos";
import { FIXTURE_MIN_OMP_VERSION, FIXTURE_NEWER_OMP_VERSION } from "./fixture/version";
import {
	capture,
	cssString,
	exitApp,
	openPanelView,
	openSessionInfo,
	openSettingsAdvanced,
	sessionRow,
	variants,
} from "./harness";
import {
	connectHost,
	type Language,
	launchRemote,
	makeRemoteProfile,
	openHostFolder,
	type RemoteInstance,
	type Theme,
} from "./remote-harness";

test.describe.configure({ mode: "parallel" });

function translate(language: Language, key: string, vars: Record<string, string | number> = {}): string {
	const template = (language === "ko" ? ko : en)[key];
	if (template === undefined) throw new Error(`no ${language} string ${key}`);
	return template.replace(/\{(\w+)\}/g, (_, name: string) => String(vars[name] ?? `{${name}}`));
}

/** B's project has the two test files on main and a tracking branch for the push check. */
async function seedHostProject(root: string, project: string): Promise<string> {
	const remote = path.join(root, "remote.git");
	await initRepoWithRemote(project, remote);
	await fs.mkdir(path.join(project, "src"));
	await fs.writeFile(path.join(project, "notes.md"), "# Notes\n");
	await fs.writeFile(path.join(project, "src", "app.ts"), "export const one = 1;\n");
	git(project, "add", ".");
	git(project, "commit", "-qm", "feat: seed the host project");
	git(project, "push", "-q", "-u", "origin", "main");
	return remote;
}

/** A desktop player's stream, a paired host's file too; WebView2 loads it from `http://momo-media.localhost/`. */
const MEDIA_STREAM_URL = /^(momo-media:\/\/|http:\/\/momo-media\.localhost\/)stream\//;

async function exists(file: string): Promise<boolean> {
	return fs.stat(file).then(
		() => true,
		() => false,
	);
}

for (const language of variants(["en", "ko"] as const))
	for (const theme of variants(["light", "dark"] as const))
		test(`a host's tab works on the host: terminal, files, changes, media, context (${language} ${theme})`, async () => {
			test.setTimeout(240_000);
			const t = (key: string, vars?: Record<string, string | number>) => translate(language, key, vars);
			const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-remote-flows-")));
			let host: RemoteInstance | null = null;
			let client: RemoteInstance | null = null;
			try {
				const hostProfile = await makeRemoteProfile(parent, "b", {
					language: "en",
					theme: "dark",
					// Only B's omp reports a context over its window: the inspector shows whose omp it read.
					env: { MOMO_TEST_CONTEXT_OVER: "1" },
				});
				const clientProfile = await makeRemoteProfile(parent, "a", {
					language,
					theme,
					port: hostProfile.port,
				});
				const origin = await seedHostProject(path.dirname(hostProfile.project), hostProfile.project);
				host = await launchRemote(hostProfile);
				client = await launchRemote(clientProfile);
				const a = client.page;
				const clientApp = client.app;
				const deviceId = await connectHost(host.page, a, "Host B");
				const remoteTab = await openHostFolder(a, deviceId, hostProfile.project);
				const hostFile = (rel: string) => path.join(hostProfile.project, rel);
				const clientFile = (rel: string) => path.join(clientProfile.project, rel);

				await test.step("terminal and Run in terminal", async () => {
					if (process.platform === "win32") return;
					const aside = await openPanelView(a, "terminal");
					const viewport = aside.locator("[data-terminal-viewport]");
					// Keys typed before xterm has mounted its input reach nothing: wait for it, then type.
					await viewport.locator(".xterm-helper-textarea").focus();
					await a.keyboard.type("echo where=$PWD\n");
					await expect(viewport).toContainText(`where=${hostProfile.project}`, { timeout: 20_000 });
					// A fence in the agent's reply runs in that same shell on B.
					const input = a.locator("textarea").first();
					await input.fill("fixture reply actions");
					await input.press("Enter");
					const block = a.locator(".omp-code-block").last();
					await expect(block).toContainText("echo momo-run-in-terminal", { timeout: 30_000 });
					await block.hover();
					await block.getByRole("button", { name: t("codeblock.runInTerminal") }).click();
					// The panel is narrow: xterm wraps the command, so the rows are read joined.
					await expect
						.poll(async () => (await aside.locator(".xterm-rows").innerText()).replaceAll("\n", ""), {
							timeout: 20_000,
						})
						.toMatch(/echo momo-run-in-terminal\s*momo-run-in-terminal/);
					await capture(a, `${language}-${theme}-terminal`);
				});

				await test.step("files: edit, save, file tabs, content search", async () => {
					const aside = await openPanelView(a, "files");
					const row = (id: string) => aside.locator(`[data-tree-id="${id}"]`);
					await row("file:notes.md").click();
					await aside.getByRole("button", { name: t("fileViewer.edit"), exact: true }).click();
					const editor = aside.getByRole("textbox", { name: t("fileViewer.editorLabel", { name: "notes.md" }) });
					await expect(editor).toBeFocused();
					await a.keyboard.press("ControlOrMeta+End");
					await a.keyboard.type("Edited from A\n");
					const status = aside.locator("[data-editor-status]");
					await expect(status).toHaveText(t("common.unsaved"));
					await a.keyboard.press("ControlOrMeta+s");
					await expect(status).toHaveText(t("common.saved"));
					expect(await fs.readFile(hostFile("notes.md"), "utf8")).toBe("# Notes\nEdited from A\n");
					expect(await exists(clientFile("notes.md"))).toBe(false);
					await capture(a, `${language}-${theme}-files-edit`);

					// A second file opens beside it: two file tabs, each read from B.
					await aside.getByRole("button", { name: t("filesPanel.back"), exact: true }).click();
					await row("dir:src").click();
					await row("file:src/app.ts").click();
					const tabs = aside.locator("[data-file-tabs] [data-file-tab]");
					await expect(tabs).toHaveCount(2);
					await expect(aside.locator("[data-file-preview-title]")).toContainText("app.ts");
					await expect(aside.getByText("export const one = 1;")).toBeVisible();
					await capture(a, `${language}-${theme}-files-tabs`);
					await tabs.first().click();
					await expect(aside.getByText("Edited from A")).toBeVisible();

					// Content search runs stock grep on B.
					await a.keyboard.press("Alt+ControlOrMeta+f");
					const query = aside.getByRole("searchbox", { name: t("filesPanel.contentSearch.query") });
					await expect(query).toBeFocused();
					await query.fill("export const one");
					await expect(aside.locator('[data-content-search-file="src/app.ts"]')).toBeVisible({ timeout: 15_000 });
					await capture(a, `${language}-${theme}-files-search`);
					await aside.getByRole("button", { name: /export const one/ }).click();
					await expect(aside.locator("[data-viewer-kind]")).toBeVisible();
					await aside.getByRole("button", { name: t("filesPanel.back"), exact: true }).click();
					const names = aside.getByRole("radio", { name: t("filesPanel.names"), exact: true });
					await names.click();
					await expect(names).toBeChecked();
				});

				await test.step("changes: commit, push, history", async () => {
					const aside = await openPanelView(a, "diff");
					await expect(aside.locator("[data-scm-bar]")).toBeVisible({ timeout: 20_000 });
					await aside.getByRole("checkbox", { name: t("scm.stageFile", { path: "notes.md" }) }).click();
					await aside.getByRole("textbox", { name: t("scm.commit.messageLabel") }).fill("docs: edited from A");
					await aside.getByRole("button", { name: t("scm.commit.submit", { count: 1, branch: "main" }) }).click();
					await expect
						.poll(() => git(hostProfile.project, "log", "-1", "--format=%s"))
						.toBe("docs: edited from A");
					const push = aside
						.locator("[data-scm-bar]")
						.getByRole("button", { name: new RegExp(`^${t("scm.remote.push")}`) });
					await expect(push).toHaveText(`${t("scm.remote.push")}1`);
					await capture(a, `${language}-${theme}-changes`);
					await push.click();
					await expect(push).toHaveText(t("scm.remote.push"));
					expect(git(path.dirname(origin), "--git-dir", origin, "log", "-1", "--format=%s", "main")).toBe(
						"docs: edited from A",
					);
					await aside.getByRole("combobox", { name: t("diffPanel.title") }).selectOption("commits");
					const history = aside.locator("[data-commit-history]");
					await history.getByRole("button", { name: /docs: edited from A/ }).click();
					await history.getByRole("button", { name: /notes\.md/ }).click();
					await expect(history).toContainText("Edited from A");
					await capture(a, `${language}-${theme}-history`);
					await aside.getByRole("combobox", { name: t("diffPanel.title") }).selectOption("repository");
				});

				await test.step("media streams over the link; file cards read the host", async () => {
					await a.locator("aside[data-docked] [data-panel-close]").click();
					await expect(a.locator("aside[data-docked]")).toHaveCount(0);
					const input = a.locator("textarea").first();
					await input.fill("fixture media");
					await input.press("Enter");
					const reply = a.locator('.markdown-body:has(a[href="out/clip.webm"])');
					await expect(reply).toBeVisible({ timeout: 30_000 });
					const player = (name: string) => reply.locator(".omp-chat-media").filter({ hasText: name });
					// Each player reads its file from the host in ranges once it nears the screen (#1011), and none has it on A.
					const ready = (media: Locator) =>
						expect
							.poll(
								() =>
									media.evaluate(element => {
										const { readyState, preload, duration } = element as HTMLMediaElement;
										// A video whose computer drew a poster reads nothing until it is asked for more.
										if (preload === "none") (element as HTMLMediaElement).preload = "metadata";
										return readyState >= 1 && duration > 0;
									}),
								{ timeout: 20_000 },
							)
							.toBe(true);
					const clip = player("clip.webm").locator("video");
					await player("clip.webm").scrollIntoViewIfNeeded();
					await expect(clip).toHaveAttribute("src", MEDIA_STREAM_URL, { timeout: 20_000 });
					await ready(clip);
					const tone = player("tone.mp3").locator("audio");
					await player("tone.mp3").scrollIntoViewIfNeeded();
					await expect(tone).toHaveAttribute("src", MEDIA_STREAM_URL, { timeout: 20_000 });
					await ready(tone);
					// The 40 MB take plays and seeks the same way: no cap, no chip in its place.
					const long = player("long.mp4");
					await long.scrollIntoViewIfNeeded();
					const take = long.locator("video");
					await expect(take).toHaveAttribute("src", MEDIA_STREAM_URL, { timeout: 20_000 });
					await ready(take);
					await take.evaluate(element => {
						(element as HTMLVideoElement).currentTime = 1;
					});
					await expect
						.poll(
							() =>
								take.evaluate(element => {
									const { seeking, currentTime } = element as HTMLVideoElement;
									return !seeking && currentTime >= 0.9;
								}),
							{ timeout: 20_000 },
						)
						.toBe(true);
					await expect(reply.locator("[data-chat-media-too-large]")).toHaveCount(0);
					await reply.locator("[data-file-card='pdf']").scrollIntoViewIfNeeded();
					await expect(reply.locator("[data-file-card='pdf']")).toHaveAttribute("data-state", "ready", {
						timeout: 20_000,
					});
					expect(await exists(clientFile("out/clip.webm"))).toBe(false);
					await capture(a, `${language}-${theme}-media`);

					// A file of the host's tab saves to this computer: the 40 MB take comes over the link in parts,
					// byte for byte, into the place this computer's save dialog picks (stubbed: no native sheet in a test).
					const saved = path.join(clientProfile.project, "..", "saved-long.mp4");
					await native.save(clientApp, saved);
					await expect(long.locator("[data-file-card-action='reveal']")).toHaveCount(0);
					await long.getByRole("button", { name: t("fileCard.saveHere") }).click();
					await expect
						.poll(async () => (await fs.stat(saved).catch(() => null))?.size ?? 0, { timeout: 60_000 })
						.toBe((await fs.stat(hostFile("out/long.mp4"))).size);
					expect(Buffer.compare(await fs.readFile(saved), await fs.readFile(hostFile("out/long.mp4")))).toBe(0);
					await expect(a.getByText(t("fileCard.saved", { path: saved }))).toBeVisible();

					await fs.mkdir(hostFile("docs"));
					await Promise.all([
						fs.writeFile(hostFile("docs/q3.xlsx"), await tinyXlsx()),
						fs.writeFile(hostFile("docs/deck.pptx"), await tinyPptx()),
						fs.writeFile(hostFile("docs/table.csv"), "Region,Total\nNorth,1234.5\nSouth,980\n"),
					]);
					await input.fill("fixture documents");
					await input.press("Enter");
					const cards = a.locator('.markdown-body:has(a[href="docs/deck.pptx"])');
					await expect(cards.locator("[data-file-card]")).toHaveCount(3, { timeout: 30_000 });
					await expect(cards.locator('[data-file-card="spreadsheet"][data-state="ready"]')).toContainText(
						"Excel · ",
					);
					await expect(cards.locator('[data-file-card="csv"][data-state="ready"]')).toContainText("North");
					// The deck includes a raster, so its card uses that thumbnail ahead of the text excerpt.
					const deck = cards.locator('[data-file-card="presentation"][data-state="ready"]');
					await expect(deck).toContainText(language === "en" ? "2 slides" : "2장");
					await expect(deck.locator("img")).toHaveJSProperty("naturalWidth", 120);
					await expect(cards.locator('[data-file-card][data-state="missing"]')).toHaveCount(0);
					await expect(a.locator("[data-reply-files]")).toHaveCount(0);
					await cards.scrollIntoViewIfNeeded();
					await capture(a, `${language}-${theme}-file-cards`);
				});

				await test.step("the context inspector reads the host's omp", async () => {
					const info = await openSessionInfo(a);
					await expect(info.getByText(t("contextInspector.cat.memoryFiles"), { exact: true })).toBeVisible({
						timeout: 15_000,
					});
					await info.getByRole("button", { name: t("contextInspector.open") }).click();
					const sheet = a.getByRole("dialog", { name: t("contextInspector.title") });
					await expect(sheet.getByTestId("context-grid").locator("span")).toHaveCount(200);
					// Only B's omp runs with the oversized context.
					await expect(sheet).toContainText(t("contextInspector.overWindow"));
					await capture(a, `${language}-${theme}-inspector`);
					await a.keyboard.press("Escape");
					await expect(sheet).toHaveCount(0);
					// Closing the inspector returns to the session info it was opened from.
					await expect(info).toBeVisible();
					await a.keyboard.press("Escape");
					await expect(info).toHaveCount(0);
				});

				expect((await a.evaluate(() => window.omp.tabs.list())).find(tab => tab.tabId === remoteTab)?.device).toBe(
					deviceId,
				);
				expect(client.errors).toEqual([]);
				expect(host.errors).toEqual([]);
			} finally {
				if (client) await exitApp(client.app);
				if (host) await exitApp(host.app);
				await fs.rm(parent, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
			}
		});

/** A session typed on the host itself, for a device to open: its prompt carries no origin. */
async function seedHostSession(agentDir: string, project: string): Promise<string> {
	const dir = path.join(agentDir, "sessions", "fixture");
	await fs.mkdir(dir, { recursive: true });
	const file = path.join(dir, "shared-session.jsonl");
	const at = Date.now() - 60_000;
	const lines = [
		{ type: "title", v: 1, title: "Shared session", updatedAt: new Date(at).toISOString() },
		{ type: "session", version: 3, id: "shared-session", timestamp: new Date(at).toISOString(), cwd: project },
		{
			type: "message",
			id: "host-1",
			parentId: null,
			timestamp: new Date(at).toISOString(),
			message: { role: "user", content: [{ type: "text", text: "Typed on the host" }], timestamp: at },
		},
		{
			type: "message",
			id: "host-2",
			parentId: "host-1",
			timestamp: new Date(at + 1).toISOString(),
			message: {
				role: "assistant",
				content: [{ type: "text", text: "Answered on the host" }],
				timestamp: at + 1,
				provider: "fixture",
				model: "local-fixture",
				stopReason: "stop",
			},
		},
	];
	await fs.writeFile(file, `${lines.map(line => JSON.stringify(line)).join("\n")}\n`);
	return file;
}

async function sendPrompt(page: Page, text: string): Promise<void> {
	const input = page.locator("textarea").first();
	await input.fill(text);
	await input.press("Enter");
}

for (const language of variants(["en", "ko"] as const))
	for (const theme of variants(["light", "dark"] as const))
		test(`a host's tab shows the host: settings rows, its appearance, prompt origins, daily limits (${language} ${theme})`, async () => {
			test.setTimeout(240_000);
			const t = (key: string, vars?: Record<string, string | number>) => translate(language, key, vars);
			// B speaks the other language in the other theme, so whose appearance shows is visible.
			const hostLanguage: Language = language === "en" ? "ko" : "en";
			const hostTheme: Theme = theme === "light" ? "dark" : "light";
			const tb = (key: string, vars?: Record<string, string | number>) => translate(hostLanguage, key, vars);
			const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-remote-host-")));
			let host: RemoteInstance | null = null;
			let client: RemoteInstance | null = null;
			try {
				const versionFile = path.join(parent, "host-omp-version");
				await fs.writeFile(versionFile, `${FIXTURE_MIN_OMP_VERSION}\n`);
				const hostProfile = await makeRemoteProfile(parent, "b", {
					language: hostLanguage,
					theme: hostTheme,
					// B's omp: signed in to Anthropic with Sonnet as the default role, at the floor with a newer release out.
					env: {
						MOMO_TEST_LOGIN: "1",
						MOMO_TEST_MODELS: "1",
						MOMO_TEST_VERSION_FILE: versionFile,
						MOMO_TEST_LATEST_OMP: FIXTURE_NEWER_OMP_VERSION,
					},
				});
				const clientProfile = await makeRemoteProfile(parent, "a", {
					language,
					theme,
					port: hostProfile.port,
				});
				const shared = await seedHostSession(path.join(hostProfile.root, "agent"), hostProfile.project);
				host = await launchRemote(hostProfile);
				client = await launchRemote(clientProfile);
				const a = client.page;
				const b = host.page;
				await a.evaluate(() => window.omp.remote.setDeviceName("Laptop A"));
				const deviceId = await connectHost(b, a, "Host B");
				const localTab = (await a.evaluate(() => window.omp.tabs.list())).find(tab => tab.device === undefined);
				if (!localTab) throw new Error("expected A's own tab");
				// A's own tab holds work (an empty new session has no row, and is closed once left, `unstarted`).
				await a.evaluate(
					id => window.omp.rpc.commandForTab(id, { type: "bash", command: "fixture:title:Local work" }),
					localTab.tabId,
				);

				// ── A opens the session B's user typed in, from B's section of the sidebar ──
				const section = a.locator(`[data-sidebar-device="${deviceId}"]`);
				await section.locator(`[data-device-session=${cssString(shared)}] button[data-roving-item]`).click();
				let remoteTab = "";
				await expect
					.poll(
						async () => {
							const tab = (await a.evaluate(() => window.omp.tabs.list())).find(tab => tab.device === deviceId);
							remoteTab = tab?.tabId ?? "";
							return tab?.status;
						},
						{ timeout: 60_000 },
					)
					.toBe("ready");
				await expect(a.getByText("Typed on the host")).toBeVisible({ timeout: 20_000 });

				await test.step("prompt origin: the host's prompt reads 'from Host B' on A", async () => {
					await sendPrompt(a, "Typed on the laptop");
					await expect(a.locator("[data-transcript-kind]").filter({ hasText: "Local fixture reply" })).toHaveCount(
						1,
						{
							timeout: 30_000,
						},
					);
					// The labels come with the transcript B's omp reads back, as after any reload.
					await a.reload();
					await a.waitForFunction(() => window.omp?.remote != null);
					const from = a.locator("[data-prompt-from]");
					await expect(from).toHaveCount(1, { timeout: 30_000 });
					await expect(from).toHaveText(t("chat.promptFrom", { device: "Host B" }));
					await capture(a, `${language}-${theme}-prompt-origin`);
				});

				const settings = a.locator("[data-settings-page]");
				const openSection = async (id: string) => {
					if (!(await settings.isVisible())) await a.keyboard.press("ControlOrMeta+Comma");
					await settings.locator(`[data-settings-section="${id}"]`).click();
				};
				const closeSettings = async () => {
					await a.keyboard.press("Escape");
					await expect(settings).toHaveCount(0);
				};
				const focusTab = async (tabId: string, row: Locator) => {
					await row.locator("button[data-roving-item]").click();
					await expect
						.poll(async () => (await a.evaluate(() => window.omp.tabs.list())).find(tab => tab.active)?.tabId)
						.toBe(tabId);
				};

				// Model roles sit in Orchestration's folded Advanced (#58).
				const openRoles = async () => {
					await openSection("orchestration");
					await openSettingsAdvanced(settings.locator("#settings-orchestration"));
				};

				await test.step("model roles and omp rows are the host's", async () => {
					await openRoles();
					await expect(a.locator(`[data-settings-device-banner="${deviceId}"]`)).toBeVisible();
					// B's omp: Anthropic signed in, Sonnet on the default role (A's fixture has only its own model).
					const roles = settings.locator("#settings-models-roles");
					await expect(roles.getByText(/Sonnet/).first()).toBeVisible({ timeout: 20_000 });
					await roles.scrollIntoViewIfNeeded();
					await capture(a, `${language}-${theme}-model-roles-host`);

					await openSection("updates");
					// The selected device owns the only CLI tools card.
					const hostTools = settings.locator(`[data-cli-tools-device="${deviceId}"]`);
					await expect(settings.locator("[data-cli-tools-device]")).toHaveCount(1);
					await expect(a.locator(`[data-settings-device="${deviceId}"]`)).toHaveAttribute("aria-selected", "true");
					const ompRow = hostTools.locator("[data-cli-tools-row='omp']");
					await expect(ompRow).toContainText(FIXTURE_MIN_OMP_VERSION, { timeout: 30_000 });
					await expect(ompRow).toContainText(FIXTURE_NEWER_OMP_VERSION);
					await expect(ompRow.getByRole("button", { name: t("cliTools.updateNow") })).toBeVisible();
					// B26: the host's Momo, with the version the host reports (the app's own, package.json).
					const desktopRow = settings.locator("#setting-updates-host");
					await expect(desktopRow).toContainText(t("updates.host.name"));
					const hostVersion = JSON.parse(await fs.readFile(path.resolve("package.json"), "utf8")).version;
					await expect(desktopRow.locator("[data-host-desktop-version]")).toContainText(hostVersion);
					await ompRow.scrollIntoViewIfNeeded();
					await capture(a, `${language}-${theme}-updates-host`);
					const toolsSwitch = hostTools.getByRole("switch");
					const localPref = await a.evaluate(() => window.omp.prefs.get("toolsAutoUpdate"));
					const hostEnabled = (await b.evaluate(() => window.omp.prefs.get("toolsAutoUpdate"))) !== false;
					await expect(toolsSwitch).toHaveAttribute("aria-checked", String(hostEnabled));
					await toolsSwitch.click();
					await expect(toolsSwitch).toHaveAttribute("aria-checked", String(!hostEnabled));
					expect(await b.evaluate(() => window.omp.prefs.get("toolsAutoUpdate"))).toBe(!hostEnabled);
					expect(await a.evaluate(() => window.omp.prefs.get("toolsAutoUpdate"))).toEqual(localPref);
					await closeSettings();

					// A's own tab: A's roles, and nothing of the host's Momo in the app card.
					// A's own tab's row: its session file once omp named one, else the live tab.
					await focusTab(localTab.tabId, await sessionRow(a, localTab.tabId));
					await openRoles();
					const ownRoles = settings.locator("#settings-models-roles");
					// The role pickers ("Model for {role}") are loaded once the first one shows.
					const picker = new RegExp(t("modelRoles.select", { role: ".+" }));
					await expect(ownRoles.getByRole("button", { name: picker }).first()).toBeVisible({ timeout: 20_000 });
					await expect(ownRoles).not.toContainText(/sonnet/i);
					await openSection("updates");
					await expect(settings.locator(`[data-device-chip="${deviceId}"]`)).toHaveCount(0);
					await closeSettings();
					await focusTab(remoteTab, section.locator(`[data-device-session=${cssString(shared)}]`));
				});

				await test.step("the host's theme and language while its tab is focused", async () => {
					const scheme = () => a.evaluate(() => document.documentElement.getAttribute("data-theme"));
					expect(await scheme()).toBe(theme);
					await openSection("connections");
					const appearance = settings.locator("#setting-remote-host-appearance");
					await appearance.scrollIntoViewIfNeeded();
					await appearance.getByRole("switch").click();
					await expect.poll(scheme).toBe(hostTheme);
					await expect(settings.locator('[data-settings-section="general"]')).toContainText(
						tb("settings.section.general"),
					);
					await capture(a, `${language}-${theme}-host-appearance`);
					await closeSettings();
					// A local tab brings A's own back, and nothing of B's was saved.
					await focusTab(localTab.tabId, await sessionRow(a, localTab.tabId));
					await expect.poll(scheme).toBe(theme);
					expect(
						JSON.parse(await fs.readFile(path.join(clientProfile.desktop, "prefs.json"), "utf8")),
					).toMatchObject({ language, themeName: theme, useHostAppearance: true });
					await focusTab(remoteTab, section.locator(`[data-device-session=${cssString(shared)}]`));
					await expect.poll(scheme).toBe(hostTheme);
					await openSection("connections");
					await appearance.getByRole("switch").click();
					await expect.poll(scheme).toBe(theme);
					await closeSettings();
				});

				await test.step("daily limits: B caps A's requests, A is told why", async () => {
					const peer = (await b.evaluate(() => window.omp.remote.getState())).host.peers[0];
					if (!peer) throw new Error("expected A among B's devices");
					const used = peer.usage.requests;
					// A typed prompt costs one of A's requests on B: the turn.
					const limit = used + 1;
					await b.keyboard.press("ControlOrMeta+Comma");
					await b.locator('[data-settings-page] [data-settings-section="connections"]').click();
					const row = b.locator(`[data-remote-peer="${peer.deviceId}"]`);
					await row.getByRole("button", { name: tb("remote.peerMenu", { name: "Laptop A" }) }).click();
					await b.getByRole("menuitem", { name: tb("remote.limits.button") }).click();
					const dialog = b.getByRole("dialog", { name: tb("remote.limits.title", { name: "Laptop A" }) });
					await dialog.getByLabel(tb("remote.limits.requests")).fill(String(limit));
					await dialog.getByRole("button", { name: tb("common.save"), exact: true }).click();
					await expect(dialog).toHaveCount(0);

					await sendPrompt(a, "Within the limit");
					await expect(a.locator("[data-transcript-kind]").filter({ hasText: "Local fixture reply" })).toHaveCount(
						2,
						{
							timeout: 30_000,
						},
					);
					await sendPrompt(a, "Over the limit");
					const toast = a.getByRole("alert").filter({ hasText: t("input.sendFailed") });
					await expect(toast).toContainText(t("ipcError.remote_limit_reached"));
					// The refused prompt stays in the composer, not in the transcript.
					await expect(a.locator("textarea").first()).toHaveValue("Over the limit");
					await capture(a, `${language}-${theme}-limit-reached`);
					// A spent request reaches B's Settings with its next tailnet poll, 15 s apart (`TAILNET_POLL_MS`).
					await expect(row.locator("[data-peer-usage]")).toContainText(`${limit}/${limit}`, { timeout: 20_000 });
					await row.scrollIntoViewIfNeeded();
					await capture(b, `${language}-${theme}-host-limits`);
					await b.keyboard.press("Escape");
				});

				await test.step("prompt origin: on B, A's prompt reads 'from Laptop A'", async () => {
					// A's tab closes; its omp kept writing the session it continued, as stock does: the shared file.
					await a.keyboard.press("ControlOrMeta+w");
					await expect
						.poll(async () =>
							(await a.evaluate(() => window.omp.tabs.list())).some(tab => tab.device === deviceId),
						)
						.toBe(false);
					await expect.poll(() => fs.readFile(shared, "utf8")).toContain("Typed on the laptop");
					await b.locator(`[data-session-path=${cssString(shared)}] button[data-roving-item]`).click();
					const from = b.locator("[data-prompt-from]");
					await expect(from.first()).toBeVisible({ timeout: 30_000 });
					await expect(from.first()).toHaveText(tb("chat.promptFrom", { device: "Laptop A" }));
					await capture(b, `${language}-${theme}-host-prompt-origin`);
				});

				expect(client.errors).toEqual([]);
				expect(host.errors).toEqual([]);
			} finally {
				if (client) await exitApp(client.app);
				if (host) await exitApp(host.app);
				await fs.rm(parent, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
			}
		});
