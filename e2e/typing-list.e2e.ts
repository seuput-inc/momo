/**
 * Opt-in size-only list pushes, isolated from the full typing matrix. SessionChrome.test.tsx checks
 * title subscriptions. Here we need Chromium's frames, with the same list and strip in both revisions.
 * NODE_ENV=production MOMO_TYPING_LIST=1 MOMO_TYPING_CPU=4 MOMO_TYPING_BASE=<commit> MOMO_TYPING_ROUNDS=12 \
 *   bunx playwright test typing-list --trace off --output <private-dir>
 */
import { writeFile } from "node:fs/promises";
import { chromium, expect, type Page, test } from "@playwright/test";
import type { SessionListFeed } from "../src/renderer/stores/session-list";
import { IPC_EVENTS } from "../src/shared/ipc-types";
import { closeBrowser } from "./harness";
import { observeMachine, withSubjects } from "./typing-subjects";

async function sample(page: Page, cpu: number, hidden: boolean) {
	await expect(page.locator("[data-composer-input]:visible")).toBeVisible({ timeout: 60_000 });
	await expect(page.locator(".omp-session-sidebar").first()).toBeVisible();
	if (hidden) {
		await page.evaluate(() => window.__stores?.ui.setState({ sidebarVisible: false }));
		await expect(page.locator(".omp-session-sidebar")).toHaveCount(0);
	}
	const cdp = await page.context().newCDPSession(page);
	await cdp.send("Emulation.setCPUThrottlingRate", { rate: cpu });
	const machine = observeMachine();
	const result = await page.evaluate(
		async ({ channel, status, batch }) => {
			const modulePath = "/stores/session-list.ts";
			const { sessionListFeed }: { sessionListFeed: (scope: "global") => SessionListFeed } = await import(
				modulePath
			);
			const { store } = sessionListFeed("global");
			const harness = window.__harness;
			if (!harness) throw new Error("No harness");
			const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
			await document.fonts.ready;
			const tabs = await window.omp.tabs.list();
			// Hold the 13 running sessions and the visible reply constant throughout the size deltas.
			for (const tab of tabs.slice(0, 13)) {
				harness.emit(status, { ...tab, status: "running" });
				harness.summaries.tab(tab.tabId, {
					sessionPath: tab.sessionPath ?? undefined,
					cwd: tab.cwd,
					title: tab.title ?? undefined,
					sessionId: tab.sessionId,
					status: "running",
				});
			}
			harness.summaries.current();
			const text = "Checking **results** for the current build and the next batch.\n\n".repeat(80);
			const message = { role: "assistant", timestamp: Date.now(), content: [{ type: "text", text }] };
			harness.emit(batch, {
				tabId: tabs[0].tabId,
				payload: [
					{ type: "message_start", message: { ...message, content: [] } },
					{
						type: "message_update",
						message,
						assistantMessageEvent: { type: "text_delta", contentIndex: 0, delta: text, partial: message },
					},
				],
			});
			const { version, sessions } = await window.omp.sessions.listShared();
			const seed = sessions[0];
			let base = version;
			let revision = 1;
			const push = (set: typeof sessions) => {
				const version = `harness.${++revision}`;
				harness.emit(channel, { list: { base, version, set, remove: [] } });
				base = version;
			};
			push(
				tabs.slice(sessions.length).map(({ sessionPath, sessionId, cwd, title }) => {
					if (!sessionPath || !sessionId) throw new Error("Missing session");
					return { ...seed, path: sessionPath, id: sessionId, cwd, title: title ?? null };
				}),
			);
			await frame();
			await frame();
			if (!document.querySelector(".omp-streaming")?.textContent?.includes("Checking"))
				throw new Error("Missing foreground reply");
			if (store.getState().sessions.length !== tabs.length) throw new Error("List did not reach the renderer");
			const rows = document.querySelectorAll(".omp-session-sidebar [data-session-path]").length;
			const strip = document.querySelectorAll("[data-session-tab]").length;
			const times = [];
			for (let i = 0; i < 35; i++) {
				const updated = { ...seed, size: seed.size + i + 1 };
				const start = performance.now();
				push([updated]);
				const sync = performance.now() - start;
				await frame();
				const raf = performance.now() - start;
				await new Promise(resolve => setTimeout(resolve, 0));
				const elapsed = performance.now() - start;
				if (store.getState().sessions.find(row => row.path === seed.path)?.size !== updated.size)
					throw new Error("Missed size delta");
				if (i >= 5) times.push({ sync, raf, elapsed });
			}
			return { rows, strip, times };
		},
		{ channel: IPC_EVENTS.SESSIONS_CHANGED, status: IPC_EVENTS.TAB_STATUS, batch: IPC_EVENTS.EVENTS_BATCH },
	);
	const host = machine();
	const sorted = result.times.map(t => t.elapsed).sort((a, b) => a - b);
	return { ...result, host, p95: sorted[Math.ceil(sorted.length * 0.95) - 1] };
}

test("file size changes in a 100-session list", async () => {
	test.skip(process.env.MOMO_TYPING_LIST !== "1", "Explicit list audit");
	test.setTimeout(900_000);
	const cpu = Number(process.env.MOMO_TYPING_CPU ?? 1);
	const hidden = process.env.MOMO_TYPING_HIDE === "1";
	const browser = await chromium.launch();
	const runs: (Awaited<ReturnType<typeof sample>> & { subject: string; round: number })[] = [];
	try {
		await withSubjects(async (origin, subject, round) => {
			const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
			const errors: string[] = [];
			page.on("pageerror", e => errors.push(e.message));
			try {
				await page.goto(`${origin}harness.html?platform=win32&lang=ko&quiet=bot-group&switch=97&turns=1`);
				const result = await sample(page, cpu, hidden);
				const { host, p95, rows, strip } = result;
				expect(rows).toBe(hidden ? 0 : 100);
				expect(strip).toBe(100);
				console.log(JSON.stringify({ subject, round, host, p95, rows, strip }));
				runs.push({ subject, round, ...result });
				expect(errors).toEqual([]);
			} finally {
				await page.context().close();
			}
		});
	} finally {
		await closeBrowser(browser);
		const path = test.info().outputPath("typing-list.json");
		await writeFile(path, JSON.stringify({ chromium: browser.version(), cpu, hidden, runs }));
		await test.info().attach("typing-list.json", { path, contentType: "application/json" });
	}
});
