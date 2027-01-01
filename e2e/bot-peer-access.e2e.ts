import { randomUUID } from "node:crypto";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { startBotHome } from "./bot-tab";
import { controlToolCaller, exitApp, pressShortcutUntilVisible, readRecords } from "./harness";
import { connectHost, launchRemote, makeRemoteProfile, type RemoteInstance } from "./remote-harness";

test("paired bots can message existing and new bots until the peer is blocked", async () => {
	test.setTimeout(300_000);
	const root = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-bot-peer-access-")));
	let owner: RemoteInstance | undefined;
	let peer: RemoteInstance | undefined;
	try {
		const a = await makeRemoteProfile(root, "owner", { language: "en", theme: "light" });
		const b = await makeRemoteProfile(root, "peer", {
			language: "en",
			theme: "light",
			port: a.port,
			prefs: { agentControlManage: true },
		});
		const fixture = [
			{ id: "bot-ada", name: "Ada", reach: [] },
			{ id: "bot-bess", name: "Bess", reach: [], legacyPeerRequest: "Notebook" },
			{ id: "bot-blocked", name: "Closed", reach: [], allPaired: false },
			{ id: "bot-list", name: "List", reach: ["another-peer"] },
		].map(bot => ({ ...bot, folder: path.join(root, bot.id) }));
		for (const bot of fixture) await fs.mkdir(bot.folder);
		await fs.writeFile(path.join(a.desktop, "bots.json"), JSON.stringify(fixture));
		const senderFolder = path.join(b.root, "courier");
		await fs.mkdir(senderFolder);
		await fs.writeFile(
			path.join(b.desktop, "bots.json"),
			JSON.stringify([{ id: "sender", name: "Courier", folder: senderFolder, allPaired: true }]),
		);
		owner = await launchRemote(a);
		await owner.page.evaluate(() => window.omp.bots.command({ action: "update", id: "bot-list", name: "Renamed" }));
		await exitApp(owner.app);
		owner = await launchRemote(a);
		const local = owner.page;
		const settings = local.locator("[data-settings-page]");
		await pressShortcutUntilVisible(local, "ControlOrMeta+Comma", settings);
		await settings.locator('[data-settings-section="bots"]').click();
		await expect(settings.locator("[data-settings-bot]")).toHaveCount(fixture.length);
		await expect(settings.getByRole("button", { name: "Set up paired access for existing bots" })).toHaveCount(0);
		await expect(local.locator("[data-legacy-peer-request]")).toHaveCount(0);
		await local.getByRole("button", { name: "Back to session" }).click();
		const freshFolder = path.join(root, "new");
		const made = await local.evaluate(
			folder => window.omp.bots.command({ action: "create", name: "New", folder }),
			freshFolder,
		);
		const homes = new Map<string, string>();
		for (const name of ["Ada", "Bess", "Closed", "Renamed", "New"]) {
			const receiver = made.bots.find(bot => bot.name === name);
			if (!receiver) throw new Error(`No bot named ${name}`);
			const tabId = await startBotHome(local, receiver.id, "Start the bot home chat");
			const file = (await local.evaluate(() => window.omp.tabs.list())).find(
				tab => tab.tabId === tabId,
			)?.sessionPath;
			if (!file) throw new Error(`Missing home journal for ${name}`);
			await expect
				.poll(
					async () =>
						(await local.evaluate(() => window.omp.bots.command({ action: "get" }))).bots.find(
							bot => bot.name === name,
						)?.home,
				)
				.toBe(file);
			homes.set(name, file);
		}
		peer = await launchRemote(b);
		const client = peer.page;
		const sender = await startBotHome(client, "sender", "Start Courier");
		await client.evaluate(() => window.omp.remote.setDeviceName("Notebook"));
		await connectHost(local, client, "Studio");
		await expect
			.poll(async () => (await client.evaluate(() => window.omp.remote.getState())).hosts[0]?.state)
			.toBe("online");
		const call = await controlToolCaller(client, b.record, sender);
		const send = (bot: string, message: string, requestId = randomUUID()) =>
			call("momo_session_send", { session: `bot:${bot}@Studio`, message, request_id: requestId });
		const delivered = async (bot: string) => {
			const id = randomUUID();
			const message = `Courier delivery ${id}`;
			for (let attempt = 0; attempt < 2; attempt++) {
				const result = await send(bot, message, id);
				expect(result.isError, result.text).toBe(false);
			}
			const file = homes.get(bot);
			if (!file) throw new Error(`No receiving journal for ${bot}`);
			await expect
				.poll(
					async () =>
						(await readRecords(file)).filter(
							entry => entry.type === "message" && JSON.stringify(entry.message).includes(message),
						).length,
				)
				.toBe(1);
		};
		for (const name of homes.keys()) await delivered(name);
		for (const page of [local, client]) await expect(page.locator("[data-legacy-peer-request]")).toHaveCount(0);

		const id = (await local.evaluate(() => window.omp.remote.getState())).host.peers[0].deviceId;
		await local.evaluate(id => window.omp.remote.blockPeer(id), id);
		await expect
			.poll(async () => (await client.evaluate(() => window.omp.remote.getState())).hosts[0]?.state)
			.not.toBe("online");
		const revoked = await send("Ada", "revoked peer delivery");
		expect(revoked.isError, revoked.text).toBe(true);
		expect(await fs.readFile(homes.get("Ada") ?? "", "utf8")).not.toContain("revoked peer delivery");
	} finally {
		if (peer) await exitApp(peer.app);
		if (owner) await exitApp(owner.app);
		await fs.rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
	}
});
