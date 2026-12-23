import { execFileSync } from "node:child_process";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, type Page, test } from "@playwright/test";
import type { ElectronApplication } from "playwright";
import { exitApp, launchApp } from "./harness";
import { dockedPanel } from "./work-rail";

// The side panel opening by itself on the fake omp's `fixture flow` run, which is opt-in (`autoOpenChanges`
// off by default): with the switch on, a turn that edited files opens Changes at its end, never mid-stream,
// through the real event path; with the default, it stays closed. The rest of the rules (the dev server
// Preview, once per address, the off switches, staying closed after the user closed it) are unit-tested in
// src/renderer/lib/panel-auto-open.test.ts.
test.describe.configure({ mode: "parallel" });

interface Launched {
	app: ElectronApplication;
	page: Page;
	tab: string;
}

async function launch(root: string, prefs: Record<string, unknown> = {}): Promise<Launched> {
	const project = path.join(root, "project");
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	await Promise.all([project, desktop, agent].map(dir => fs.mkdir(dir, { recursive: true })));
	// A checkout with an uncommitted edit, so Changes has something to show.
	const git = (...args: string[]) => execFileSync("git", args, { cwd: project, stdio: "ignore" });
	git("init", "-q");
	git("config", "user.email", "e2e@example.com");
	git("config", "user.name", "e2e");
	await fs.writeFile(path.join(project, "a.txt"), "one\n");
	git("add", ".");
	git("commit", "-q", "-m", "init");
	await fs.writeFile(path.join(project, "a.txt"), "one\ntwo\n");
	await fs.writeFile(
		path.join(desktop, "prefs.json"),
		JSON.stringify({ language: "en", firstRunComplete: true, ...prefs }),
	);
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile: root,
	});
	const page = await app.firstWindow();
	// A wide window opens Work on its own. Start below that threshold to isolate the opt-in edit rule.
	await page.setViewportSize({ width: 1000, height: 900 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
		.toBe("ready");
	const tab = (await page.evaluate(() => window.omp.tabs.list())).find(entry => entry.active)?.tabId;
	if (!tab) throw new Error("No active tab");
	return { app, page, tab };
}

function driver(page: Page, tab: string) {
	const op = async (spec: Record<string, unknown>) => {
		const response = await page.evaluate(
			([id, line]) => window.omp.rpc.commandForTab(id, { type: "bash", command: line }),
			[tab, `fixture:flow:${JSON.stringify(spec)}`] as const,
		);
		if (!response.success) throw new Error(`flow op ${JSON.stringify(spec)}: ${response.error}`);
	};
	const start = async () => {
		const input = page.locator("textarea").first();
		await input.fill("fixture flow");
		await input.press("Enter");
		// The composer can show Stop before the fixture receives its prompt.
		await expect
			.poll(
				async () => (await page.evaluate(id => window.omp.rpc.commandForTab(id, { type: "get_state" }), tab)).data,
			)
			.toMatchObject({ isStreaming: true });
	};
	return { op, start };
}

async function withApp(prefs: Record<string, unknown>, body: (launched: Launched) => Promise<void>): Promise<void> {
	const root = await fs.mkdtemp(path.join(os.tmpdir(), "momo-auto-open-"));
	const launched = await launch(root, prefs);
	try {
		await expect(launched.page.locator('[data-tour="panel"]')).toBeVisible();
		await expect(dockedPanel(launched.page)).toHaveCount(0);
		await body(launched);
	} finally {
		await exitApp(launched.app);
		await fs.rm(root, { recursive: true, force: true });
	}
}

test("an edit turn opens Changes at its end, not before, once the switch is on", async () => {
	await withApp({ autoOpenChanges: true }, async ({ page, tab }) => {
		const flow = driver(page, tab);
		await flow.start();
		await flow.op({ op: "call", id: "e1", name: "edit", args: { path: "a.txt" } });
		await flow.op({ op: "end", id: "e1", text: "Edited a.txt" });
		const live = page.locator('.omp-execution-group[data-state="running"][data-live-steps]');
		await expect(live.locator(".omp-tool-header")).toHaveCount(1);
		await expect(live.locator('[data-tool-call-id="e1"] [data-step-state="done"]')).toBeVisible();
		await expect(live.locator('.omp-thinking-block--pulse [data-step-state="running"]')).toBeVisible();
		await expect(live.locator(".omp-work-head, .omp-execution-group-header")).toHaveCount(0);
		await expect(dockedPanel(page)).toHaveCount(0);
		await flow.op({ op: "reply", text: "done" });
		await expect(dockedPanel(page).locator('[data-inspector-tab="diff"]')).toHaveAttribute("aria-pressed", "true");
		await expect(dockedPanel(page).getByText("a.txt").first()).toBeVisible();
	});
});

test("by default an edit turn leaves the panel closed", async () => {
	await withApp({}, async ({ page, tab }) => {
		const flow = driver(page, tab);
		await flow.start();
		await flow.op({ op: "call", id: "e1", name: "edit", args: { path: "a.txt" } });
		await flow.op({ op: "end", id: "e1", text: "Edited a.txt" });
		await flow.op({ op: "reply", text: "done" });
		await expect
			.poll(
				async () =>
					(await page.evaluate(() => window.omp.tabs.list())).find(entry => entry.tabId === tab)?.lastRun?.reply,
			)
			.toBe("done");
		await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0);
		await expect(dockedPanel(page)).toHaveCount(0);
	});
});
