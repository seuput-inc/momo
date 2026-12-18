/**
 * InputArea.queue-shorthand.test.tsx exercises the send gate in isolation. Here the picker, native
 * selection queue and fake omp run in the Windows app. Count turns at the receiving process.
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { type ElectronApplication, expect, type Page, test } from "@playwright/test";
import { READY_WAIT_CAP_MS } from "../src/renderer/stores/tab-ready-gate";
import { E2E_OMP_ACCOUNT_ID, seedOmpAccount } from "./fixture/account-seed";
import { exitApp, launchApp, readRecords, recordsOfType } from "./harness";
import { connectHost, launchRemote, linkProxy, makeRemoteProfile, openHostFolder } from "./remote-harness";

const local = { id: "local-fixture", name: "Local fixture" };
const other = { id: "handoff-fixture", name: "Handoff fixture" };
const sonnet = { id: "claude-sonnet-4-5", name: "Claude Sonnet 4.5" };
const isolated = "acc_e2e11111111111111111";
const history = "Keep the blue notebook";
const draft = "Send the next chapter";
const input = (page: Page) => page.locator("textarea[data-composer-input]:visible").first();
const label = (page: Page) => page.locator("[data-model-chip]:visible .omp-composer-model-label").first();
const dialog = (page: Page) => page.locator("[data-coordinator-model-picker]");
let root: string;
let control: string;
let record: string;
const apps: ElectronApplication[] = [];

test.beforeEach(async () => {
	test.setTimeout(150_000);
	root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-pick-")));
	control = path.join(root, "control.json");
	record = path.join(root, "record.jsonl");
});

test.afterEach(async () => {
	for (const app of apps.splice(0).reverse()) await exitApp(app);
	const events = (await readRecords(record)).filter(row =>
		["get_messages", "set_model", "prompt", "steer", "follow_up", "abort_and_prompt"].includes(String(row.type)),
	);
	console.log(
		"Model switch RPCs",
		JSON.stringify(
			events.map(({ type, id, modelId, recordedBy, receivedAt, receivedModel, message }) => ({
				type,
				id,
				modelId,
				recordedBy,
				receivedAt,
				receivedModel,
				message,
			})),
		),
	);
	if (test.info().status === "passed") expect(await turns()).toHaveLength(1);
	await fs.rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
});

const script = (flags: Record<string, boolean>) => fs.writeFile(control, JSON.stringify(flags));
const turns = async () =>
	(await readRecords(record)).filter(
		row =>
			["prompt", "steer", "follow_up", "abort_and_prompt"].includes(String(row.type)) &&
			String(row.message).includes(draft),
	);

async function seedModels(desktop: string, crossAccount = false) {
	await seedOmpAccount(desktop);
	const file = path.join(desktop, "accounts.json");
	const data = JSON.parse(await fs.readFile(file, "utf8"));
	data.accounts[0].cachedModels = [
		{ ...local, provider: "fixture", subProvider: "fixture" },
		{ ...sonnet, provider: "anthropic", subProvider: "anthropic" },
	];
	if (crossAccount) {
		const relative = `omp/${isolated}`;
		await fs.mkdir(path.join(desktop, "accounts", relative), { recursive: true });
		data.accounts.push({
			...data.accounts[0],
			id: isolated,
			label: "Second profile",
			storageSpec: { kind: "omp_profile", isolated: true, relative_dir: relative },
			cachedModels: [{ ...other, provider: "fixture", subProvider: "fixture" }],
		});
	}
	await fs.writeFile(file, JSON.stringify(data));
}

async function launch(crossAccount = false) {
	const desktop = path.join(root, "desktop");
	const agent = path.join(root, "agent");
	const project = path.join(root, "project");
	await Promise.all([fs.mkdir(agent), fs.mkdir(project), seedModels(desktop, crossAccount)]);
	await fs.writeFile(path.join(desktop, "prefs.json"), JSON.stringify({ language: "en", firstRunComplete: true }));
	const app = await launchApp({
		desktop,
		agent,
		project,
		profile: root,
		env: {
			MOMO_TEST_RECORD: record,
			MOMO_TEST_START_FILE: control,
			MOMO_TEST_SESSION_FILES: "1",
			MOMO_TEST_LOGIN: "1",
			MOMO_TEST_MODELS: "1",
		},
	});
	apps.push(app);
	const page = await app.firstWindow();
	await page.setViewportSize({ width: 1280, height: 860 });
	await page.waitForFunction(() => window.omp?.rpc != null);
	await expect
		.poll(async () => (await page.evaluate(() => window.omp.sidecar.getStatus())).status, { timeout: 60_000 })
		.toBe("ready");
	await expect(label(page)).toHaveText(local.name);
	return page;
}

async function pick(page: Page, model: typeof local) {
	await page.locator("[data-model-chip]:visible").first().click();
	await dialog(page).getByRole("combobox").fill(model.name);
	const row = dialog(page).locator(`[data-model-id="${model.id}"]`);
	await expect(row).toHaveAttribute("data-model-account-id", model === other ? isolated : E2E_OMP_ACCOUNT_ID, {
		timeout: 30_000,
	});
	await row.click();
}

async function dismiss(page: Page) {
	await page.keyboard.press("Escape");
	await expect(dialog(page)).toBeHidden();
}

async function send(page: Page, text: string) {
	await input(page).fill(text);
	await expect(page.locator('[data-slot="send"] button:visible').first()).toBeEnabled();
	await input(page).press("Enter");
	await expect(input(page)).toHaveValue("");
}

async function received(page: Page, model: typeof local) {
	await expect.poll(turns, { timeout: 30_000 }).toMatchObject([{ type: "prompt", receivedModel: model.id }]);
	await expect(input(page)).toHaveValue("");
	await expect(page.locator(".omp-composer-toolbar[data-turn-running]")).toHaveCount(0);
	await expect(label(page)).toHaveText(model.name);
	expect(await turns()).toHaveLength(1);
}

async function direct(page: Page, model: typeof local) {
	await expect(label(page)).toHaveText(model.name);
	await expect(input(page)).toHaveValue(draft);
	await expect(page.locator('[data-slot="send"] button:visible').first()).toBeEnabled();
	expect(await turns()).toEqual([]);
	await input(page).press("Enter");
	await received(page, model);
}

for (const fault of ["slow", "refuseMessages", "throwMessages", "loseMessages"] as const) {
	test(`get_messages ${fault} preserves history and routes exactly one turn`, async () => {
		const page = await launch(true);
		await send(page, history);
		const reply = page.getByText("Local fixture reply", { exact: true }).first();
		await expect(reply).toBeVisible();
		await expect(page.locator(".omp-composer-toolbar[data-turn-running]")).toHaveCount(0);
		const reads = async () => recordsOfType(record, "get_messages");
		const before = (await reads()).length;
		await script({ holdMessages: true, [fault]: true });
		await pick(page, other);
		await expect.poll(async () => (await reads()).length).toBe(before + 1);
		await dismiss(page);
		if (fault !== "slow") await send(page, draft);
		expect(await turns()).toEqual([]);
		if (fault === "slow" || fault === "loseMessages") {
			await expect.poll(async () => (await reads()).length, { timeout: 15_000 }).toBe(before + 2);
			const [a, b] = (await reads()).slice(before);
			expect(b.recordedBy).toBe(a.recordedBy);
			expect(b.id).not.toBe(a.id);
			expect(Number(b.receivedAt) - Number(a.receivedAt)).toBeGreaterThan(4500);
		}
		if (fault !== "loseMessages") await script({});
		if (fault !== "slow") {
			await expect(input(page)).toHaveValue(draft, { timeout: 25_000 });
			if (fault === "loseMessages") await script({});
			await expect(reply).toBeVisible();
			await expect(label(page)).toHaveText(local.name);
			expect(await turns()).toEqual([]);
			await pick(page, other);
			await expect(dialog(page)).toBeHidden({ timeout: 30_000 });
		} else {
			await expect(label(page)).toHaveText(other.name, { timeout: 30_000 });
			await input(page).fill(draft);
		}
		await expect(reply).toBeVisible();
		await direct(page, other);
		const [prompt] = await turns();
		expect(prompt.message).toContain(history);
		expect(prompt.message).toContain("Local fixture reply");
	});
}

// The core serializes mutations. Delay the *receipts* at the preload boundary so either one
// can reach the picker first. Fire the picker's deadline without advancing the native clock.
async function holdReceipts(page: Page) {
	return page.evaluateHandle(cap => {
		const replies: boolean[] = [];
		const release: Array<() => void> = [];
		const select = window.omp.tabs.setSelection;
		let expire: (() => void) | undefined;
		const timer = window.setTimeout;
		window.setTimeout = ((callback: TimerHandler, delay?: number, ...args: unknown[]) => {
			if (delay === cap && typeof callback === "function") expire = () => callback();
			return timer(callback, delay, ...args);
		}) as typeof window.setTimeout;
		window.omp.tabs.setSelection = async request => {
			window.setTimeout = timer;
			const index = release.length;
			const wait = new Promise<void>(resolve => release.push(resolve));
			const reply = await select(request);
			replies[index] = reply.ok;
			await wait;
			return reply;
		};
		return {
			replies,
			release,
			expire() {
				if (!expire) throw new Error("No pending picker deadline");
				expire();
			},
		};
	}, READY_WAIT_CAP_MS);
}

for (const success of [false, true]) {
	for (const olderFirst of [true, false]) {
		test(`expired A ${success ? "succeeds" : "fails"}, B fails, ${olderFirst ? "A" : "B"} answers first`, async () => {
			const page = await launch();
			const held = await holdReceipts(page);
			await script({ refuseModel: !success });
			await pick(page, sonnet);
			await expect.poll(() => held.evaluate(h => h.replies)).toEqual([success]);
			await dismiss(page);
			await send(page, draft);
			await held.evaluate(h => h.expire());
			await expect(input(page)).toHaveValue(draft);
			await script({ refuseModel: true });
			await pick(page, local);
			await expect.poll(() => held.evaluate(h => h.replies)).toEqual([success, false]);
			await dismiss(page);
			await held.evaluate((h, i) => h.release[i](), olderFirst ? 0 : 1);
			expect(await turns()).toEqual([]);
			if (!olderFirst) {
				await input(page).press("Enter");
				await expect(input(page)).toHaveValue(draft);
			}
			await held.evaluate((h, i) => h.release[i](), olderFirst ? 1 : 0);
			if (success) {
				await expect(label(page)).toHaveText(sonnet.name);
				const state = await page.evaluate(async () => {
					const [tab] = await window.omp.tabs.list();
					const response = await window.omp.rpc.commandForTab(tab.tabId, { type: "get_state", brief: true });
					const data = response.data as {
						accountId?: string;
						model?: { id: string; subProvider?: string; provider: string };
					};
					return {
						tabAccount: tab.accountId,
						account: data.accountId,
						model: data.model?.id,
						provider: data.model?.provider,
						subProvider: data.model?.subProvider,
					};
				});
				console.log("State after delayed success", JSON.stringify(state));
			}
			await direct(page, success ? sonnet : local);
		});
	}
}

test("a lost success receipt and refused retry require another confirmed pick", async () => {
	const page = await launch();
	const held = await holdReceipts(page);
	await pick(page, sonnet);
	await expect.poll(() => held.evaluate(h => h.replies)).toEqual([true]);
	await dismiss(page);
	await send(page, draft);
	await held.evaluate(h => h.expire());
	await expect(input(page)).toHaveValue(draft);
	await script({ refuseModel: true });
	await pick(page, local);
	await expect.poll(() => held.evaluate(h => h.replies)).toEqual([true, false]);
	await dismiss(page);
	await held.evaluate(h => h.release[1]());
	await input(page).press("Enter");
	await expect(input(page)).toHaveValue(draft);
	expect(await turns()).toEqual([]);
	await script({});
	await pick(page, sonnet);
	await expect.poll(() => held.evaluate(h => h.replies)).toEqual([true, false, true]);
	await held.evaluate(h => h.release[2]());
	await expect(dialog(page)).toBeHidden();
	await direct(page, sonnet);
});

for (const accepted of [true, false]) {
	test(`return to the original model after queued dispatch (accepted: ${accepted})`, async () => {
		const page = await launch();
		await send(page, "fixture running");
		await expect(page.locator(".omp-composer-toolbar[data-turn-running]")).toBeVisible();
		const held = await holdReceipts(page);
		await pick(page, sonnet);
		await expect(dialog(page)).toBeHidden();
		await page.getByRole("button", { name: "Stop", exact: true }).click();
		await expect.poll(() => held.evaluate(h => h.replies)).toEqual([true]);
		await send(page, draft);
		await script({ refuseModel: !accepted });
		await pick(page, local);
		await expect(dialog(page)).toBeHidden();
		await held.evaluate(h => h.release[0]());
		await expect.poll(() => held.evaluate(h => h.replies)).toEqual([true, accepted]);
		expect(await turns()).toEqual([]);
		await held.evaluate(h => h.release[1]());
		if (accepted) await received(page, local);
		else await direct(page, sonnet);
	});
}

test("reconnected outbox requests a new pick and delivers once after confirmation", async () => {
	const profile = { language: "en", theme: "light" } as const;
	const host = await makeRemoteProfile(root, "host", {
		...profile,
		env: {
			MOMO_TEST_LOGIN: "1",
			MOMO_TEST_MODELS: "1",
			MOMO_TEST_START_FILE: control,
		},
	});
	record = host.record;
	await seedModels(host.desktop);
	const proxy = await linkProxy(host.port);
	try {
		const client = await makeRemoteProfile(root, "client", { ...profile, port: Number(proxy.address.split(":")[1]) });
		const b = await launchRemote(host);
		apps.push(b.app);
		const a = await launchRemote(client);
		apps.push(a.app);
		const page = a.page;
		const device = await connectHost(b.page, page, "Host B");
		await openHostFolder(page, device, host.project);
		await script({ holdModel: true });
		await pick(page, sonnet);
		await expect.poll(async () => (await recordsOfType(record, "set_model")).at(-1)?.modelId).toBe(sonnet.id);
		await dismiss(page);
		await proxy.drop();
		const offline = page.locator(`[data-remote-reconnecting="${device}"]`);
		await expect(offline).toBeVisible({ timeout: 30_000 });
		await send(page, draft);
		const tray = page.locator("[data-composer-outbox]");
		await expect(tray).toContainText(draft);
		await script({});
		await proxy.restore();
		await expect(offline).toHaveCount(0, { timeout: 60_000 });
		await expect(tray.locator("[data-outbox-note]")).toHaveText("Select the model again.", { timeout: 30_000 });
		expect(await turns()).toEqual([]);
		await pick(page, sonnet);
		await expect(dialog(page)).toBeHidden();
		await expect(tray).toHaveCount(0, { timeout: 30_000 });
		// The remote chip shows the Anthropic mark and omits the family name.
		await received(page, { ...sonnet, name: "Sonnet 4.5" });
	} finally {
		await proxy.close();
	}
});
