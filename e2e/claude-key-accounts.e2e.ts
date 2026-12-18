/** Real key management and session selection against a strictly local, key-specific Claude API. */
import * as fs from "node:fs/promises";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { _electron as electron } from "playwright";
import { CLAUDE_API_URL } from "../resources/gui-bridge/claude-key-models";
import { en } from "../src/renderer/locales/en";
import type { RpcSessionState, RpcSkillsResult } from "../src/shared/rpc-types";
import { guardProvider, keys, offered, profile, provider, ready, seedKeyModels, shared } from "./claude-key-fixture";
import { E2E_OMP_ACCOUNT_ID } from "./fixture/account-seed";
import { exitApp, pressShortcutUntilVisible, watchExternalOpens } from "./harness";

const keyProviders = ["anthropic-api-key", "anthropic-api-key-2"];

test("two Claude keys share the subscription heading, list their own models and show the billing fallback", async () => {
	test.setTimeout(150_000);
	const { options, project } = await profile(false);
	const fake = await provider();
	await guardProvider(project, options.env, fake.origin);
	const app = await electron.launch({ ...options, cwd: project });
	try {
		const opened = await watchExternalOpens(app);
		const page = await app.firstWindow();
		await ready(page);
		// Add account puts each key into an account of its own (oauth-login.e2e.ts adds one through the dialog). A profile
		// that holds several keys keeps them, so they are saved here with the call the key form makes.
		for (const [index, apiKey] of keys.entries())
			await page.evaluate(provider => window.omp.models.upsertProvider(provider), {
				id: keyProviders[index] as string,
				onlyIfAbsent: true as const,
				baseUrl: CLAUDE_API_URL,
				api: "anthropic-messages" as const,
				auth: "apiKey" as const,
				apiKey,
				models: [],
			});
		const settings = page.locator("[data-settings-page]");
		await pressShortcutUntilVisible(page, "ControlOrMeta+Comma", settings);
		await settings.locator('[data-settings-section="accounts"]').click();
		const list = settings.locator('[data-settings-group="anthropic"] [data-provider-list]');
		await expect(list.getByText(en["providers.apiBalanceUnknown"]).first()).toBeVisible();
		await list.getByRole("button", { name: en["providers.consoleBilling"] }).first().click();
		await expect.poll(async () => (await opened()).at(-1)).toBe("https://platform.claude.com/settings/billing");
		await list.screenshot({ path: test.info().outputPath("connected.png") });
		const headings = await settings
			.locator('[data-provider-list] > [data-provider-row^="anthropic"]')
			.evaluateAll(rows => rows.map(row => row.getAttribute("data-provider-row")));
		const models = await page.evaluate(async () =>
			(await window.omp.models.listProviders()).providers
				.filter(p => p.id.startsWith("anthropic-api-key"))
				.map(p => p.models.map(m => m.id)),
		);
		console.log("#42 settings", { headings, models, lookups: fake.lists, balanceUnknown: true, billingButton: true });
		expect.soft(headings, "One provider heading").toEqual(["anthropic"]);
		expect.soft(models, "Offered model IDs for each key").toEqual(offered);
		expect.soft(new Set(fake.lists), "Both keys queried").toEqual(new Set([0, 1]));
	} finally {
		await exitApp(app);
		fake.close();
	}
});

/** The account Add account would make for the second key. */
const SECOND_ACCOUNT = "acc_e2e00000000000000002";
/** Anthropic's documented refusal for a spent key: an account limit to the core, and nothing stock sends again. */
const SPENT = "Your credit balance is too low to access the Anthropic API";

/**
 * One key per OMP account, as Add account stores them: the seeded account keeps the first key, an isolated one holds
 * the second. Both catalogs are stored as read from their omp, and the mode keeps a chat on its key until a limit.
 */
async function splitKeys(agent: string, project: string): Promise<void> {
	const desktop = path.join(path.dirname(project), "desktop");
	const isolated = path.join(desktop, "accounts", "omp", SECOND_ACCOUNT);
	await fs.mkdir(isolated, { recursive: true });
	const { providers } = JSON.parse(await fs.readFile(path.join(agent, "models.yml"), "utf8"));
	for (const [index, dir] of [agent, isolated].entries()) {
		const id = keyProviders[index] as string;
		await fs.writeFile(path.join(dir, "models.yml"), JSON.stringify({ providers: { [id]: providers[id] } }));
	}
	await fs.copyFile(path.join(agent, "config.yml"), path.join(isolated, "config.yml"));

	const accountsFile = path.join(desktop, "accounts.json");
	const stored = JSON.parse(await fs.readFile(accountsFile, "utf8"));
	const [seeded] = stored.accounts;
	const catalog = (index: number) => ({
		modelsSource: "live",
		cachedModels: offered[index]?.map(id => ({
			id,
			name: id,
			provider: keyProviders[index],
			subProvider: keyProviders[index],
		})),
	});
	stored.accounts = [
		{ ...seeded, ...catalog(0) },
		{
			...seeded,
			...catalog(1),
			id: SECOND_ACCOUNT,
			storageSpec: { kind: "omp_profile", isolated: true, relative_dir: `omp/${SECOND_ACCOUNT}` },
			ompProviders: [keyProviders[1]],
		},
	];
	await fs.writeFile(accountsFile, JSON.stringify(stored));
	const orchestrationFile = path.join(desktop, "orchestration.json");
	const orchestration = JSON.parse(await fs.readFile(orchestrationFile, "utf8"));
	orchestration.config.rotationStrategy = "drain";
	await fs.writeFile(orchestrationFile, JSON.stringify(orchestration));
}

// #518: the picker lists a model once, whichever accounts serve it (models-accounts.md, the account picker), and the
// limit of the account in use moves the turn to the other one by itself, in one continuation and never a replay.
test("one row stands for the model both Claude keys serve, and a spent key hands the turn to the other once", async () => {
	test.setTimeout(240_000);
	const { options, agent, project } = await profile(true);
	let refusals = 0;
	const fake = await provider(res => {
		refusals++;
		res.writeHead(400, { "content-type": "application/json" }).end(
			JSON.stringify({ type: "error", error: { type: "invalid_request_error", message: SPENT } }),
		);
	});
	await guardProvider(project, options.env, fake.origin);
	await seedKeyModels(agent);
	await splitKeys(agent, project);
	const app = await electron.launch({ ...options, cwd: project });
	try {
		const page = await app.firstWindow();
		const accounts = [E2E_OMP_ACCOUNT_ID, SECOND_ACCOUNT];
		const input = page.locator(".omp-composer-input:visible").first();
		const chip = page.locator("[data-model-chip]:visible").first();
		const badge = page.locator("[data-claude-key-used]:visible").last();
		const state = () => page.evaluate(async () => (await window.omp.rpc.getState()).data as RpcSessionState);
		/** Requests of `key` that carried a turn: every POST but stock's skill descriptions. */
		const turnPosts = (key: number) =>
			fake.posts.filter(account => account === key).length - fake.hints.filter(hint => hint.account === key).length;
		const eligibleSkills = () =>
			page.evaluate(async () => {
				const response = await window.omp.rpc.getSkills();
				if (!response.success) throw new Error(response.error);
				return (response.data as RpcSkillsResult).skills
					.filter(s => s.enabled && !s.hidden && s.description.replace(/\s+/g, " ").trim().length > 100)
					.map(s => s.name);
			});
		/** The tab runs on `key`: the session's route, its account, and the one row the picker shows for the model. */
		const expectRoute = async (key: number, pick: boolean) => {
			await expect
				.poll(state, { timeout: 60_000 })
				.toMatchObject({ model: { provider: keyProviders[key], id: shared } });
			await expect
				.poll(() => page.evaluate(async () => (await window.omp.tabs.list()).find(tab => tab.active)?.accountId))
				.toBe(accounts[key]);
			await expect(chip).toContainText(shared);
			await chip.click();
			const row = page.locator("[data-model-option]").filter({ hasText: shared });
			await expect(row).toHaveCount(1);
			await expect(row).toHaveAttribute("data-model-account-id", accounts[key] as string);
			await expect(row).toHaveAttribute("data-model-sub-provider", keyProviders[key] as string);
			// Each key's own model is offered beside it, so neither account's catalog was dropped for the shared row.
			for (const [index, [, own]] of offered.entries()) {
				const only = page.locator(`[data-model-option][data-model-id="${own}"]`);
				await expect(only).toHaveCount(1);
				await expect(only).toHaveAttribute("data-model-account-id", accounts[index] as string);
			}
			if (pick) await row.click();
			else await page.keyboard.press("Escape");
			await expect(row).toBeHidden();
			await expect.poll(state).toMatchObject({ model: { provider: keyProviders[key], id: shared } });
		};
		const expectBadge = async (key: number) => {
			await expect(badge).toHaveAttribute("data-claude-key-used", keyProviders[key] as string, { timeout: 60_000 });
			await expect(badge).toContainText(`API key ${key + 1}`);
		};

		const skills: string[][] = [];
		for (const n of [1, 2]) {
			if (n === 2) {
				await page.keyboard.press("ControlOrMeta+t");
				await expect.poll(() => page.evaluate(() => window.omp.tabs.list().then(tabs => tabs.length))).toBe(2);
			}
			await ready(page);
			// No click that can check a key and no prompt until this session's stock process has installed the guard.
			await expect.poll(() => fake.guards.size).toBe(n);
			await expectRoute(0, true);
			await input.fill("test-key-turn-2");
			await input.press("Enter");
			await expect(page.getByText("Local answer 2", { exact: true }).filter({ visible: true }).first()).toBeVisible({
				timeout: 60_000,
			});
			await expectBadge(0);
			await expect.poll(() => turnPosts(0)).toBe(n);
			expect(turnPosts(1), "The key not in use sent nothing").toBe(0);
		}
		skills.push(await eligibleSkills());
		await badge.screenshot({ path: test.info().outputPath("served-1.png") });

		// The first key's limit: the tab moves to the second account and goes on there, with nobody picking.
		await input.fill("test-key-turn-1");
		await input.press("Enter");
		await expect.poll(() => fake.guards.size, { timeout: 90_000 }).toBe(3);
		await expect.poll(() => turnPosts(1), { timeout: 60_000 }).toBe(1);
		await expect.poll(state, { timeout: 60_000 }).toMatchObject({ isSettled: true, queuedMessageCount: 0 });
		await expectBadge(1);
		await expectRoute(1, false);
		const continuations = await page.evaluate(async () => {
			const tab = (await window.omp.tabs.list()).find(row => row.active);
			if (!tab) throw new Error("No active tab");
			const response = await window.omp.rpc.commandForTab(tab.tabId, { type: "get_messages" });
			if (!response.success) throw new Error(response.error);
			const { messages } = response.data as { messages: { role: string; content: unknown }[] };
			return messages.filter(
				message =>
					message.role === "user" &&
					JSON.stringify(message.content).includes("Continue the interrupted request in the conversation above."),
			).length;
		});
		expect(continuations, "One continuation, not the refused prompt again").toBe(1);
		expect(refusals, "The refused request was sent once").toBe(1);
		expect(turnPosts(0), "The spent key is asked nothing more").toBe(3);
		skills.push(await eligibleSkills());

		// The chat stays on the key that serves it.
		await input.fill("test-key-turn-2");
		await input.press("Enter");
		await expect.poll(() => turnPosts(1), { timeout: 60_000 }).toBe(2);
		await expect.poll(state, { timeout: 60_000 }).toMatchObject({
			isSettled: true,
			queuedMessageCount: 0,
			model: { provider: keyProviders[1], id: shared },
		});
		await expectBadge(1);
		await badge.screenshot({ path: test.info().outputPath("served-2.png") });

		expect(fake.turns.filter(turn => turn.account === 0)).toEqual([
			{ prompt: "test-key-turn-2", account: 0 },
			{ prompt: "test-key-turn-2", account: 0 },
			{ prompt: "test-key-turn-1", account: 0 },
		]);
		expect(fake.turns.at(-1)).toEqual({ prompt: "test-key-turn-2", account: 1 });
		await expect
			.poll(() => [refusals, turnPosts(0), turnPosts(1)], "Every POST is a turn or a stock skill description")
			.toEqual([1, 3, 2]);
		expect(new Set(fake.posts), "Only the two keys sent anything").toEqual(new Set([0, 1]));

		// Each account's profile is cold once: its first process asks for the routing hints, no later one does.
		const guards = [...fake.guards];
		expect(fake.hints.length, "Cold profile requests stock routing hints").toBeGreaterThan(0);
		for (const [key, cold] of [guards[0], guards[2]].entries()) {
			const hints = fake.hints.filter(hint => hint.account === key);
			expect(new Set(hints.map(h => h.skill)).size, "No skill is compressed twice").toBe(hints.length);
			for (const hint of hints) {
				expect(skills[key]).toContain(hint.skill);
				expect(hint.model).toBe(shared);
				expect(`/guard/${hint.process}`, "Warm session sends no compression requests").toBe(cold);
			}
		}
	} finally {
		console.log("#42 loopback request ordinals", {
			verifiedKeys: fake.lists,
			postedKeys: fake.posts,
			sent: fake.turns,
			refusals,
			skillDescriptions: fake.hints,
		});
		await exitApp(app);
		fake.close();
	}
});
