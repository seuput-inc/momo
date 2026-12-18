import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import type { ElectronApplication, Page } from "playwright";
import { exitApp, launchApp } from "./harness";

// omp 18.8.6's per-session worktrees (`worktree.onStart` / `worktree.onExit`)
// in GUI tabs, on the fake omp with the settings switched on
// (MOMO_TEST_WORKTREE_LIFECYCLE) over a real temp git repository. Worktrees
// land under a temp OMP_WORKTREE_DIR, never ~/.omp/wt.

let app: ElectronApplication;
let page: Page;
let profile: string;
let project: string;
let worktreeRoot: string;
let errors: string[];

function git(cwd: string, ...args: string[]): string {
	return execFileSync("git", args, { cwd, encoding: "utf8" }).trim();
}

const exists = (file: string) =>
	fs.stat(file).then(
		() => true,
		() => false,
	);

async function launch(policy: string, language: "en" | "ko" = "en"): Promise<void> {
	profile = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-wt-lifecycle-")));
	project = path.join(profile, "project");
	// Stock's own worktree folder, an older Momo's: `~/.omp/wt` of the app's Momo home.
	worktreeRoot = path.join(profile, ".omp", "wt");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	git(project, "init", "-q", "-b", "main");
	git(project, "config", "user.email", "test@example.com");
	git(project, "config", "user.name", "Test");
	git(project, "config", "commit.gpgsign", "false");
	await fs.writeFile(path.join(project, "README.md"), "hello\n");
	git(project, "add", ".");
	git(project, "commit", "-q", "-m", "init");
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language, firstRunComplete: true }));
	app = await launchApp({
		project,
		desktop,
		agent,
		profile,
		env: {
			OMP_WORKTREE_DIR: worktreeRoot,
			MOMO_TEST_MOMO_HOME: profile,
			MOMO_TEST_WORKTREE_LIFECYCLE: policy,
		},
	});
	page = await app.firstWindow();
	errors = [];
	page.on("pageerror", error => errors.push(error.message));
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status).toBe("ready");
	// The tab's omp can be ready before React mounted (a hosted runner: sidecar-ready 2568 ms, renderer-mounted
	// 2750 ms), and a ⌘T pressed meanwhile reaches no keydown listener.
	await expect(page.locator("[data-composer-input]").first()).toBeVisible({ timeout: 30_000 });
	// The start tab holds a typed command, so opening the next tab does not close it as an empty one left behind.
	const start = (await page.evaluate(() => window.omp.tabs.list())).find(tab => tab.active);
	if (!start) throw new Error("No start tab");
	await typeInto(start.tabId, "Start");
}

/** Something the person typed: a tab nobody wrote to is unstarted, and one shown then left empty is closed. */
async function typeInto(tabId: string, title: string): Promise<void> {
	await page.evaluate(
		([id, name]) => window.omp.rpc.commandForTab(id, { type: "bash", command: `fixture:title:${name}` }),
		[tabId, title] as const,
	);
	await expect.poll(async () => (await tabs()).find(tab => tab.tabId === tabId)?.unstarted).not.toBe(true);
}

test.afterEach(async () => {
	if (app) await exitApp(app);
	if (profile) await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	expect(errors).toEqual([]);
});

function tabs() {
	return page.evaluate(() => window.omp.tabs.list());
}

/** ⌘T from the focused tab; resolves the new tab once it is ready. */
async function openTab() {
	const before = (await tabs()).map(tab => tab.tabId);
	// Sent once (⌘T opens a tab each time it lands); the new tab may be slow to appear on a hosted runner.
	await page.keyboard.press("ControlOrMeta+t");
	await expect.poll(async () => (await tabs()).length, { timeout: 30_000 }).toBe(before.length + 1);
	const created = (await tabs()).find(tab => !before.includes(tab.tabId));
	if (!created) throw new Error("No new tab");
	await expect
		.poll(async () => (await tabs()).find(tab => tab.tabId === created.tabId)?.status, { timeout: 20_000 })
		.toBe("ready");
	await expect.poll(async () => (await tabs()).find(tab => tab.active)?.tabId).toBe(created.tabId);
	const ready = (await tabs()).find(tab => tab.tabId === created.tabId);
	if (!ready) throw new Error("New tab vanished");
	return ready;
}

/** The checkouts git lists, as native paths: git prints `C:/x/wt` on Windows, the app and `path` use `C:\x\wt`. */
function worktreeList(): string[] {
	return git(project, "worktree", "list", "--porcelain")
		.split("\n")
		.filter(line => line.startsWith("worktree "))
		.map(line => path.normalize(line.slice("worktree ".length).trim()));
}

/** What is left of a removed worktree: its folder and its entry in git's list (git drops the folder first). */
async function leftOf(folder: string) {
	return { folder: await exists(folder), listed: worktreeList().includes(folder) };
}

/** A missing lifecycle binding must fail before any relative file write can land in the runner's checkout. */
function testWorktreePath(tab: Awaited<ReturnType<typeof openTab>>): string {
	const folder = tab.worktree?.path;
	if (!folder || path.dirname(folder) !== worktreeRoot) throw new Error(`Missing test worktree for ${tab.tabId}`);
	return folder;
}

test.describe("worktree.onStart = create, worktree.onExit = remove", () => {
	test.beforeEach(async () => {
		await launch("create:remove");
	});

	test("GUI worktree removal recognises legacy directory names and keeps branches", async () => {
		const created = await page.evaluate(() =>
			window.omp.rpc.command({ type: "worktree_create", name: "gui-feature" }),
		);
		expect(created).toMatchObject({ success: true, data: { branch: "momo/gui-feature" } });
		const data = created.data;
		if (
			!created.success ||
			!data ||
			typeof data !== "object" ||
			!("path" in data) ||
			typeof data.path !== "string" ||
			!("branch" in data) ||
			typeof data.branch !== "string"
		) {
			throw new Error("GUI worktree was not created");
		}
		expect(path.dirname(data.path)).toBe(path.join(profile, "momo", "workspaces", "project"));
		const removed = await page.evaluate(target => window.omp.rpc.worktreeRemove(target), data.path);
		expect(removed.success).toBe(true);
		expect(await exists(data.path)).toBe(false);
		expect(git(project, "branch", "--list", data.branch)).toContain(data.branch);
		const legacy = path.join(worktreeRoot, "gui-old-sha-7654321");
		git(project, "worktree", "add", "-q", "-b", "omp/gui/legacy", legacy);
		const legacyRemoved = await page.evaluate(target => window.omp.rpc.worktreeRemove(target), legacy);
		expect(legacyRemoved.success).toBe(true);
		expect(await exists(legacy)).toBe(false);
		expect(await exists(path.join(project, "README.md"))).toBe(true);
	});

	test("a new tab lands in a fresh worktree, and closing it removes a clean one", async () => {
		// Opened on the project from the command line: not a new session, so no worktree.
		const [first] = await tabs();
		expect(first?.cwd).toBe(project);
		expect(first?.worktree).toBeUndefined();

		const tab = await openTab();
		const worktree = tab.worktree;
		expect(worktree).toMatchObject({ baseCwd: project, lifecycle: true });
		expect(worktree?.branch).toMatch(/^wt\/\d{8}-\d{6}/);
		expect(tab.cwd).toBe(worktree?.path);
		expect(path.dirname(worktree?.path ?? "")).toBe(worktreeRoot);
		expect(worktreeList()).toContain(worktree?.path);
		expect(git(project, "branch", "--list", worktree?.branch ?? "")).toContain(worktree?.branch);
		// A tab opened from it starts from the source checkout and gets its own worktree.
		const second = await openTab();
		expect(second.worktree?.baseCwd, JSON.stringify(second)).toBe(project);
		expect(second.worktree?.path).not.toBe(worktree?.path);

		// ⌘W skips the worktree close prompt: the renderer holds the lifecycle binding too.
		await page.keyboard.press("ControlOrMeta+w");
		await expect.poll(async () => (await tabs()).length).toBe(2);
		await expect(page.getByRole("dialog")).toHaveCount(0);
		// The first worktree tab is in the background now; close it from main's side.
		await page.evaluate(id => window.omp.tabs.close(id), tab.tabId);
		for (const removed of [worktree, second.worktree]) {
			// The app removes the folder and its list entry in one git call and the branch in a later one: a folder
			// that is gone is not yet a removal that is done.
			await expect
				.poll(() => leftOf(removed?.path ?? ""), { timeout: 15_000 })
				.toEqual({ folder: false, listed: false });
			await expect.poll(() => git(project, "branch", "--list", removed?.branch ?? ""), { timeout: 15_000 }).toBe("");
		}
		await expect(page.getByRole("dialog")).toHaveCount(0);
		expect(await exists(path.join(project, "README.md"))).toBe(true);
	});

	test("closing a dirty worktree's tab asks; Keep leaves it, Remove deletes it", async () => {
		const kept = await openTab();
		const keptPath = testWorktreePath(kept);
		await fs.writeFile(path.join(keptPath, "work.txt"), "unsaved");
		await page.keyboard.press("ControlOrMeta+w");

		const dialog = page.getByRole("dialog", { name: "Remove worktree?" });
		await expect(dialog).toBeVisible();
		await expect(dialog).toContainText("It has uncommitted changes.");
		await expect(dialog).toContainText(keptPath);
		await dialog.getByRole("button", { name: "Keep" }).click();
		await expect(dialog).toBeHidden();
		expect(await fs.readFile(path.join(keptPath, "work.txt"), "utf8")).toBe("unsaved");
		expect(worktreeList()).toContain(keptPath);

		const removed = await openTab();
		const removedPath = testWorktreePath(removed);
		await fs.writeFile(path.join(removedPath, "work.txt"), "scratch");
		await page.keyboard.press("ControlOrMeta+w");
		await expect(dialog).toBeVisible();
		await dialog.getByRole("button", { name: "Remove" }).click();
		await expect.poll(() => leftOf(removedPath), { timeout: 15_000 }).toEqual({ folder: false, listed: false });
	});
});

test.describe("worktree.onStart = ask, worktree.onExit = keep", () => {
	test.beforeEach(async () => {
		await launch("ask:keep");
	});

	test("a new tab asks first; the worktree it creates is kept on close", async () => {
		const question = page.getByRole("dialog", { name: "Create a worktree for this session?" });

		await page.keyboard.press("ControlOrMeta+t");
		await expect(question).toBeVisible();
		await expect(question).toContainText(project);
		await question.getByRole("button", { name: "Use this checkout" }).click();
		await expect.poll(async () => (await tabs()).filter(tab => tab.status === "ready").length).toBe(2);
		await typeInto((await tabs()).find(tab => tab.active)?.tabId ?? "", "Plain");
		const plain = (await tabs()).find(tab => tab.active);
		expect(plain?.cwd).toBe(project);
		expect(plain?.worktree).toBeUndefined();

		await page.keyboard.press("ControlOrMeta+t");
		await expect(question).toBeVisible();
		await question.getByRole("button", { name: "Create worktree" }).click();
		await expect.poll(async () => (await tabs()).filter(tab => tab.worktree?.lifecycle).length).toBe(1);
		const owned = (await tabs()).find(tab => tab.worktree?.lifecycle);
		await expect.poll(async () => (await tabs()).find(tab => tab.tabId === owned?.tabId)?.status).toBe("ready");
		const ownedPath = owned?.worktree?.path ?? "";
		expect(owned?.cwd).toBe(ownedPath);

		await page.evaluate(id => window.omp.tabs.setActive(id), owned?.tabId ?? "");
		await page.keyboard.press("ControlOrMeta+w");
		await expect.poll(async () => (await tabs()).length).toBe(2);
		await page.waitForTimeout(500);
		await expect(page.getByRole("dialog")).toHaveCount(0);
		expect(await exists(ownedPath)).toBe(true);
		expect(worktreeList()).toContain(ownedPath);
	});
});
