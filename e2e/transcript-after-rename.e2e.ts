/**
 * A conversation shown right after its title changed reads its history (#996). A title change leaves the sidecar lane
 * without the session's identity until omp answers the next `get_state`, and a pane opened in that moment reads the
 * transcript beside its own `get_state`. That read was refused, and "Couldn't load earlier messages." stayed over a
 * conversation whose history was there. The moment is held still here, not raced: the fake omp leaves `get_state`
 * unanswered (`MOMO_TEST_START_FILE`) from before the rename until the pane's read has reached the lane.
 *
 * While the read waits, the pane has the shape of a conversation, not the start screen of a new chat.
 *
 * Captures go to the test's output directory on every run: before the rename, while omp is silent, and once it answered
 * (taken before the assertions, so a failing run holds the error it shows).
 *
 * The rest is held elsewhere: which held commands run, wait or are declined once omp names a session, in the lane's
 * tests (`native/momo/crates/agentctl/src/sidecar/tests.rs`); the banner and its Retry in
 * `ChatStream.history-status.test.tsx`; what a pane without rows draws in `ChatStream.history-pending.test.tsx`; a failed or late transcript read in `use-rpc-events.test.tsx`.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import {
	animationsDone,
	capture,
	command,
	cssString,
	dragRowToRightEdge,
	exitApp,
	launchApp,
	readRecords,
} from "./harness";
import { runtimeErrors } from "./runtime-errors";

test("a conversation opened right after its title changed shows its history, not a failed read", async () => {
	const profile = await fs.mkdtemp(path.join(os.tmpdir(), "momo-rename-read-"));
	const project = path.join(profile, "project");
	const desktop = path.join(profile, "desktop");
	const agent = path.join(profile, "agent");
	const recordFile = path.join(profile, "record.jsonl");
	const startFile = path.join(profile, "start.json");
	await Promise.all([fs.mkdir(project), fs.mkdir(desktop), fs.mkdir(agent)]);
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "ko", firstRunComplete: true }));
	const app = await launchApp({
		project,
		desktop,
		agent,
		profile,
		// With session files a tab knows which conversation it shows, as it does on a real omp.
		env: { MOMO_TEST_RECORD: recordFile, MOMO_TEST_START_FILE: startFile, MOMO_TEST_SESSION_FILES: "1" },
	});
	try {
		const page = await app.firstWindow();
		await page.setViewportSize({ width: 1440, height: 900 });
		const errors: string[] = [];
		page.on("pageerror", error => errors.push(error.message));
		await page.waitForFunction(() => window.omp?.rpc != null);
		const tab = async (id: string) =>
			(await page.evaluate(() => window.omp.tabs.list())).find(entry => entry.tabId === id);
		const row = (title: string) => page.locator(".omp-sidebar-session-row", { hasText: title });
		const fixture = async (id: string, line: string) =>
			expect(await command(page, id, { type: "bash", command: line })).toMatchObject({ success: true });

		await expect.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status).toBe("ready");
		const first = (await page.evaluate(() => window.omp.tabs.list())).find(entry => entry.active)?.tabId;
		if (!first) throw new Error("No active tab");
		await fixture(first, "fixture:title:오늘 할 일");

		// A conversation with a history, open in a tab this window has not shown: its pane has nothing to draw until the
		// transcript is read.
		const spawned = await page.evaluate(cwd => window.omp.tabs.spawn({ cwd, kind: "agent" }), project);
		const id = spawned?.tabId;
		if (!id) throw new Error("expected a background tab");
		await expect.poll(async () => (await tab(id))?.status).toBe("ready");
		await fixture(id, "fixture:long-session");
		await fixture(id, "fixture:title:분기 보고서 초안");
		await expect(row("오늘 할 일")).toHaveCount(1);
		await expect(row("분기 보고서 초안")).toHaveCount(1);
		// omp names the session here, so the rename below is all that is unknown about it.
		const named = await command(page, id, { type: "get_state" });
		expect(named).toMatchObject({ success: true, data: { sessionName: "분기 보고서 초안" } });
		const session = (named.data as { sessionId: string }).sessionId;
		await expect.poll(async () => Boolean((await tab(id))?.sessionPath)).toBe(true);
		await capture(page, "1-before-rename");

		// From here omp answers no `get_state`: after the rename nobody knows which session the tab is on.
		await fs.writeFile(startFile, JSON.stringify({ holdGetState: true }));
		const stateReads = async () =>
			(await readRecords(recordFile)).filter(entry => entry.type === "get_state" && entry.recordedBy === session)
				.length;
		const readsBefore = await stateReads();
		// What the window asks of this tab from now on, and what came back.
		const asked = await page.evaluateHandle(id => {
			const seen = { states: 0, pages: 0, settled: 0 };
			const send = window.omp.rpc.commandForTab;
			window.omp.rpc.commandForTab = async (tabId, cmd, timeoutMs) => {
				if (tabId !== id) return send(tabId, cmd, timeoutMs);
				if (cmd.type === "get_state") seen.states++;
				if (cmd.type !== "get_transcript_page") return send(tabId, cmd, timeoutMs);
				seen.pages++;
				try {
					return await send(tabId, cmd, timeoutMs);
				} finally {
					seen.settled++;
				}
			};
			return seen;
		}, id);
		await fixture(id, "fixture:title:분기 보고서 최종");
		const renamed = row("분기 보고서 최종");
		await expect(renamed).toHaveCount(1);
		await animationsDone(renamed);
		await dragRowToRightEdge(page, renamed);
		await page.mouse.up();
		const pane = page.locator(`.omp-session-pane[data-tab-id=${cssString(id)}]`);
		await expect(pane).toBeVisible();

		// The pane's read reached the lane while the session had no name: it was refused at once (before the fix), or the
		// lane keeps it and has asked omp itself, one `get_state` more than the window sent.
		await expect
			.poll(
				async () => {
					// Counted at omp first: a read the window sends in between then never looks like the lane's own.
					const arrived = (await stateReads()) - readsBefore;
					const { states, pages, settled } = await asked.jsonValue();
					return pages > 0 && (settled === pages || arrived > states);
				},
				{ message: "the pane's transcript read reached the renamed session", timeout: 20_000 },
			)
			.toBe(true);
		const silent = {
			newChat: await pane.locator(".omp-empty-canvas").count(),
			conversation: await pane.getByTestId("transcript-skeleton").count(),
		};
		await capture(page, "2-omp-silent");

		await fs.writeFile(startFile, "{}");
		const failure = pane.getByTestId("transcript-history-status").and(pane.getByRole("alert"));
		const history = pane.getByText("Long session answer 249", { exact: true });
		await expect(failure.or(history).first()).toBeVisible({ timeout: 20_000 });
		await animationsDone(failure.or(history));
		await capture(page, "3-omp-answered");

		expect(await failure.allInnerTexts(), "the pane shows a failed history read").toEqual([]);
		await expect(history).toBeVisible();
		expect(silent, "while it is read, the pane keeps the shape of a conversation").toEqual({
			newChat: 0,
			conversation: 1,
		});
		// The other pane's conversation was read and is empty: its start screen stays.
		await expect(page.locator(`.omp-session-pane[data-tab-id=${cssString(first)}] .omp-empty-canvas`)).toBeVisible();
		const refused = (await runtimeErrors(desktop)).filter(error => error.line.includes("transcript-tail"));
		expect(refused.map(error => error.line)).toEqual([]);
		expect(errors).toEqual([]);
	} finally {
		// A failure above may have left omp silent: it answers again before the app closes.
		await fs.writeFile(startFile, "{}").catch(() => undefined);
		await exitApp(app);
		await fs.rm(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});
