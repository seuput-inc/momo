import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { type ElectronApplication, expect, type Page, test } from "@playwright/test";
import { controlToolCaller, exitApp, launchApp, openedSessions, untilAnswered } from "./harness";

// Opened sessions fold and close like finished subagents (family-fold, auto-close): three children on the fake omp,
// real git. Derived from agent-review.e2e.ts; fan-out into git worktrees, then compare and merge (src/main/agent-control, work board review queue): the fake
// omp's agent calls the control tools (`fixture:host-tool:<name> <json>`) against a real git repository, so the
// worktrees, the merge and the removal are real git. The children's edits are committed by the test, standing in
// for what a real child does.

const GIT_ENV = {
	...process.env,
	GIT_AUTHOR_NAME: "Test",
	GIT_AUTHOR_EMAIL: "test@example.com",
	GIT_COMMITTER_NAME: "Test",
	GIT_COMMITTER_EMAIL: "test@example.com",
	GIT_CONFIG_GLOBAL: "/dev/null",
	GIT_CONFIG_NOSYSTEM: "1",
};
const git = (cwd: string, ...args: string[]) =>
	execFileSync("git", args, { cwd, env: GIT_ENV, encoding: "utf8" }).trim();

let app: ElectronApplication;
let page: Page;
let root: string;
let project: string;
let record: string;
let main: string;
let errors: string[];

test.beforeEach(async () => {
	root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-agent-review-")));
	project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	git(project, "init", "-q", "-b", "main");
	await fs.writeFile(path.join(project, "README.md"), "hello\n");
	git(project, "add", ".");
	git(project, "commit", "-q", "-m", "init");
	record = path.join(root, "rpc.jsonl");
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	app = await launchApp({
		project,
		desktop,
		agent,
		profile: root,
		env: {
			MOMO_HEADLESS: "1",
			MOMO_TEST_RECORD: record,
			MOMO_TEST_AGENT_SWEEP_MS: "500",
			MOMO_TEST_SESSION_FILES: "1",
		},
	});
	page = await app.firstWindow();
	errors = [];
	page.on("pageerror", error => errors.push(error.message));
	await page.setViewportSize({ width: 1600, height: 900 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status).toBe("ready");
	main = (await tabs()).find(tab => tab.active)?.tabId ?? "";
});

test.afterEach(async () => {
	if (app) await exitApp(app);
	if (record) await fs.copyFile(record, test.info().outputPath("rpc.jsonl")).catch(() => {});
	if (root) await fs.rm(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	expect(errors).toEqual([]);
});

const tabs = () => page.evaluate(() => window.omp.tabs.list());

/** The worktree sessions the agent opened, with their checkouts. */
async function children(): Promise<{ tabId: string; path: string; branch: string }[]> {
	return (await tabs())
		.filter(tab => tab.tabId !== main && tab.worktree)
		.map(tab => ({ tabId: tab.tabId, path: tab.worktree?.path ?? "", branch: tab.worktree?.branch ?? "" }));
}

test("finished opened sessions are not listed and their tabs close; unmerged work stays a visible row", async () => {
	test.setTimeout(240_000);
	const call = await controlToolCaller(page, record, main);
	const opened = await call("momo_session_open", {
		sessions: [
			{ message: "Title: plain task\nread only fixture:result-ok" },
			{ message: "attempt b", worktree: true },
			{ message: "attempt c", worktree: true },
		],
	});
	expect(opened.isError).toBe(false);
	// The plain child can finish and close before the next read (the opener is idle, so nothing waits on it: a loaded
	// runner listed only the two worktree children here), so its id comes from the open's own answer.
	const ids = openedSessions(opened.text);
	expect(ids).toHaveLength(3);
	const [b, c] = (await children()) as [
		{ tabId: string; path: string; branch: string },
		{ tabId: string; path: string; branch: string },
	];
	const plain = { tabId: ids.find(id => id !== b.tabId && id !== c.tabId) ?? "" };
	expect(plain.tabId).not.toBe("");
	// The plain session has no branch, so its tab closes on delivery.
	await expect
		.poll(async () => (await tabs()).some(tab => tab.tabId === plain.tabId), { timeout: 60_000 })
		.toBe(false);
	// B commits and lands in the parent (outside the app: only the sweep sees it); C commits and does not.
	for (const [child, file] of [
		[b, "part-b.txt"],
		[c, "part-c.txt"],
	] as const) {
		// A delivered success can retire even an untouched checkout. Commit before reporting success.
		await untilAnswered(page, child.tabId);
		await fs.writeFile(path.join(child.path, file), `work of ${file}\n`);
		git(child.path, "add", file);
		git(child.path, "commit", "-q", "-m", `add ${file}`);
		const sent = await call("momo_session_send", { session: child.tabId, message: "Report fixture:result-ok" });
		expect(sent.isError, sent.text).toBe(false);
		await untilAnswered(page, child.tabId, {
			after: "Report fixture:result-ok",
			text: "Local fixture reply\nResult: ok",
		});
	}
	const results = await call("momo_session_result", { sessions: [b.tabId, c.tabId], wait: true, timeout_seconds: 90 });
	expect(results.isError, results.text).toBe(false);
	expect((await tabs()).some(tab => tab.tabId === b.tabId)).toBe(true);
	git(project, "merge", "-q", "--no-edit", b.branch);
	await expect.poll(async () => (await tabs()).some(tab => tab.tabId === b.tabId), { timeout: 60_000 }).toBe(false);
	// Merged and clean: its worktree and branch are gone. C keeps both.
	await expect
		.poll(
			async () =>
				fs.stat(b.path).then(
					() => true,
					() => false,
				),
			{ timeout: 30_000 },
		)
		.toBe(false);
	// The branch goes after the folder (two steps of the sweep): wait for it, not for the folder only.
	await expect.poll(() => git(project, "branch", "--list", b.branch), { timeout: 30_000 }).toBe("");
	expect((await tabs()).some(tab => tab.tabId === c.tabId)).toBe(true);
	await fs.stat(c.path);
	expect(git(project, "branch", "--list", c.branch)).toContain(c.branch);

	// The family: the two closed sessions (done, landed) are not listed at all; the unmerged one is a visible row with
	// the ready-to-merge mark, never the failed one (29 Oct 2026: it finished cleanly).
	const family = page.locator("[data-sidebar-subagents-toggle]").first();
	if ((await family.getAttribute("aria-expanded")) !== "true") await family.click();
	const row = page.locator('[data-sidebar-opened-session][data-child-status="unmerged"]');
	await expect(row).toHaveCount(1, { timeout: 30_000 });
	await expect(row.locator('[data-family-status="unmerged"]')).toHaveCount(1);
	await expect(row.locator('[data-family-status="failed"]')).toHaveCount(0);
	await expect(page.locator("[data-sidebar-opened-session]")).toHaveCount(1);
	await expect.poll(async () => page.locator("body").innerText()).not.toContain("(untitled)");
	expect(git(project, "status", "--porcelain")).toBe("");
});

/** The children's saved session files (`MOMO_TEST_SESSION_FILES`) whose text holds `marker`; never the opener's. */
async function savedWith(marker: string): Promise<string[]> {
	const dir = path.join(root, "agent", "sessions", "fixture");
	const opener = (await tabs()).find(tab => tab.tabId === main)?.sessionPath;
	const names = (await fs.readdir(dir).catch(() => [] as string[])).filter(
		name => !opener || path.basename(opener) !== name,
	);
	const hits = await Promise.all(
		names.map(async name => ((await fs.readFile(path.join(dir, name), "utf8")).includes(marker) ? name : null)),
	);
	return hits.filter((name): name is string => name !== null);
}

test("a throwaway session is closed and deleted once its answer is in; a kept one stays reachable by its id", async () => {
	test.setTimeout(180_000);
	const call = await controlToolCaller(page, record, main);
	const opened = await call("momo_session_open", {
		sessions: [
			{ message: "Title: throwaway lookup\nread only fixture:result-ok", throwaway: true },
			// Successful one-off workers retire automatically. A problem leaves its evidence for follow-up.
			{ message: "Title: kept lookup\nread only fixture:result-problem" },
		],
	});
	expect(opened.isError).toBe(false);
	expect(opened.text).toContain("throwaway");
	const [throwaway, kept] = openedSessions(opened.text);
	expect(throwaway).toBeTruthy();
	expect(kept).toBeTruthy();

	// Both close once their answers are in; only the throwaway one's saved session goes with its tab.
	await expect
		.poll(async () => (await tabs()).some(tab => tab.tabId === throwaway || tab.tabId === kept), { timeout: 60_000 })
		.toBe(false);
	await expect.poll(() => savedWith("throwaway lookup"), { timeout: 30_000 }).toEqual([]);
	expect(await savedWith("kept lookup")).toHaveLength(1);

	// The kept one's id still names its saved session after its tab closed: read it, then delete it by that id.
	const read = await call("momo_session_read", { session: kept });
	expect(read.isError).toBe(false);
	const deleted = await call("momo_session_stop", { session: kept, delete: true });
	expect(deleted).toMatchObject({ isError: false });
	expect(deleted.text).toContain("Deleted");
	await expect.poll(() => savedWith("kept lookup"), { timeout: 30_000 }).toEqual([]);
});
