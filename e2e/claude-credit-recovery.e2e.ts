/**
 * Real shell, stock process and HTTP receiver. A key's explicit limit moves the turn to the account's other key with one
 * continuation, never the refused prompt again (.momo/rules/models-accounts.md, Account rotation). A lost response is no
 * limit: stock asks the same key again until it answers or a person stops the turn.
 */
import { expect, test } from "@playwright/test";
import { _electron as electron } from "playwright";
import { en } from "../src/renderer/locales/en";
import type { RpcSessionState } from "../src/shared/rpc-types";
import { guardProvider, profile, provider, ready, seedKeyModels, shared } from "./claude-key-fixture";
import { exitApp } from "./harness";

const refusals = {
	lowCredit: {
		status: 400,
		error: { type: "invalid_request_error", message: "Your credit balance is too low to access the Anthropic API" },
	},
	monthly: {
		status: 429,
		error: {
			type: "rate_limit_error",
			message: "Monthly spend limit reached",
			details: { error_code: "enforced_spend_limit_reached" },
		},
	},
	transient: { status: 429, error: { type: "rate_limit_error", message: "Too many requests" } },
};

/** The turn card's title for each refusal (src/renderer/lib/messages.ts `describeTurnError`). */
const expectedTitle = {
	lowCredit: "turnError.lowCredit.title",
	monthly: "turnError.spendLimit.title",
	transient: "turnError.rateLimit.title",
} as const;

for (const scenario of ["lowCredit", "monthly", "transient", "lost response"] as const) {
	test(`${scenario}: going on with the other Claude key after a restart never resends the first turn`, async () => {
		test.skip(
			process.platform !== "win32" || process.env.RUNNER_ENVIRONMENT !== "github-hosted",
			"Isolated Windows stock host only",
		);
		test.setTimeout(240_000);
		const { options, agent, project } = await profile(true);
		const fake = await provider(res => {
			if (scenario === "lost response") {
				res.destroy();
				return;
			}
			const { status, error } = refusals[scenario];
			if (scenario === "transient") res.setHeader("retry-after", "86400"); // Outside stock's same-key retry budget.
			res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify({ type: "error", error }));
		});
		try {
			await guardProvider(project, options.env, fake.origin);
			await seedKeyModels(agent);
			const app = await electron.launch({ ...options, cwd: project });
			let expectedPosts = 0;
			try {
				const page = await app.firstWindow();
				await ready(page);
				await expect.poll(() => fake.guards.size).toBe(1);
				const chip = page.locator("[data-model-chip]:visible").first();
				await expect(chip).toContainText(shared);
				const providers = ["anthropic-api-key", "anthropic-api-key-2"];
				const [selected, other] = [0, 1];
				// #518: the picker lists the model once, on the key the chat uses.
				const row = page.locator("[data-model-option]").filter({ hasText: shared });
				const openPicker = async (key: number) => {
					await chip.click();
					await expect(row).toHaveCount(1);
					await expect(row).toHaveAttribute("data-model-sub-provider", providers[key] as string);
				};
				await openPicker(selected);
				await row.click();
				await expect(row).toBeHidden();
				const state = () => page.evaluate(async () => (await window.omp.rpc.getState()).data as RpcSessionState);
				await expect.poll(state).toMatchObject({ model: { provider: providers[selected], id: shared } });
				const first = { prompt: "test-key-turn-1", account: selected };
				const input = page.locator(".omp-composer-input:visible").first();
				await input.fill(first.prompt);
				await input.press("Enter");
				const stop = page.getByRole("button", { name: "Stop", exact: true });
				if (scenario === "lost response") {
					await expect.poll(() => fake.turns.length, { timeout: 60_000 }).toBeGreaterThan(0);
					await stop.click();
				} else {
					await expect.poll(() => fake.posts, { timeout: 60_000 }).toEqual([selected, other]);
				}
				const idle = { isSettled: true, queuedMessageCount: 0 };
				await expect.poll(state, { timeout: 60_000 }).toMatchObject(idle);
				await expect(stop).toHaveCount(0);
				// What was asked stays in the chat, whatever became of it.
				await expect(page.locator(".omp-user-bubble").filter({ hasText: first.prompt })).toHaveCount(1);
				const route = scenario === "lost response" ? selected : other;
				if (scenario === "lost response") {
					expect(new Set(fake.posts), "The other key was asked nothing").toEqual(new Set([selected]));
				} else {
					// The refusal stays above the continuation that follows it.
					const notice = page.locator(".omp-message-error");
					await expect(notice).toHaveCount(1);
					await expect(notice).toContainText(en[expectedTitle[scenario]]);
					expect(fake.turns, "The refused prompt was sent once").toEqual([first]);
				}
				await expect.poll(state).toMatchObject({ model: { provider: providers[route], id: shared } });
				const { sessionId, sessionFile } = await state();
				expect(sessionId).toBeTruthy();
				expect(sessionFile).toBeTruthy();
				const beforeRestart = fake.posts.length;
				const sent = [...fake.turns];
				await page.evaluate(() => window.omp.sidecar.restart());
				await expect.poll(() => fake.guards.size, { timeout: 90_000 }).toBe(2);
				await ready(page);
				await expect
					.poll(state)
					.toMatchObject({ ...idle, sessionId, sessionFile, model: { provider: providers[route], id: shared } });
				await openPicker(route);
				await page.keyboard.press("Escape");
				await expect(row).toBeHidden();
				// A limit has moved the chat already. Otherwise choose the other key with the call the picker makes: its one
				// row stands for both.
				if (route !== other) {
					const chosen = await page.evaluate(
						async pick => {
							const tab = (await window.omp.tabs.list()).find(entry => entry.active);
							if (!tab?.accountId) throw new Error("The tab names no account");
							return window.omp.tabs.setSelection({ tabId: tab.tabId, accountId: tab.accountId, ...pick });
						},
						{ modelId: shared, subProvider: providers[other] },
					);
					expect(chosen).toMatchObject({ ok: true });
				}
				await expect.poll(state).toMatchObject({ ...idle, model: { provider: providers[other], id: shared } });
				expect(fake.posts).toHaveLength(beforeRestart);
				const second = { prompt: "test-key-turn-2", account: other };
				await input.fill(second.prompt);
				await input.press("Enter");
				await expect(page.getByText("Local answer 2", { exact: true }).first()).toBeVisible({ timeout: 60_000 });
				await expect.poll(state).toMatchObject({ ...idle, sessionId, sessionFile });
				expect(fake.turns).toEqual([...sent, second]);
				expectedPosts = beforeRestart + 1;
			} finally {
				await exitApp(app);
			}
			expect(fake.posts).toHaveLength(expectedPosts);
		} finally {
			fake.close();
		}
	});
}
