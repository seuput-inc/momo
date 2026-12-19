import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { controlToolCaller, exitApp } from "./harness";
import { connectHost, launchRemote, makeRemoteProfile, type RemoteInstance } from "./remote-harness";

let parent: string;
let host: RemoteInstance | undefined;
let client: RemoteInstance | undefined;

test.beforeEach(async () => {
	parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-agent-remote-")));
});

test.afterEach(async () => {
	for (const instance of [client, host]) if (instance) await exitApp(instance.app);
	for (const instance of [client, host]) expect(instance?.errors ?? []).toEqual([]);
	await fs.rm(parent, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 });
});

test("changes a paired device's settings from a session there", async () => {
	test.setTimeout(300_000);
	const hostProfile = await makeRemoteProfile(parent, "host", {
		language: "en",
		theme: "light",
	});
	const repo = hostProfile.project;
	const clientProfile = await makeRemoteProfile(parent, "client", {
		language: "en",
		theme: "light",
		port: hostProfile.port,
		prefs: { agentControlManage: true },
	});
	host = await launchRemote(hostProfile);
	client = await launchRemote(clientProfile);
	const deviceId = await connectHost(host.page, client.page, "PC-B");
	await expect
		.poll(async () => (await client?.page.evaluate(() => window.omp.remote.getState()))?.hosts[0]?.state, {
			timeout: 30_000,
		})
		.toBe("online");
	// A session of A's that runs on B: its agent's momo_app reaches B's account rotation, not A's.
	const before = await client.page.evaluate(() => window.omp.accountRotation.get());
	const spawned = await client.page.evaluate(([cwd, device]) => window.omp.tabs.spawn({ cwd, device }), [
		repo,
		deviceId,
	] as const);
	const onHost = spawned?.tabId ?? "";
	expect(onHost).not.toBe("");
	await expect
		.poll(
			async () =>
				(await client?.page.evaluate(() => window.omp.tabs.list()))?.find(tab => tab.tabId === onHost)?.status,
			{
				timeout: 60_000,
			},
		)
		.toBe("ready");
	const there = await controlToolCaller(client.page, hostProfile.record, onHost);
	const changed = await there("momo_app", { action: "settings.rotation", args: { value: "drain" } });
	expect(changed.isError, changed.text).toBe(false);
	expect(changed.text).toContain("Account rotation is now drain.");
	expect((await host.page.evaluate(() => window.omp.accountRotation.get())).mode).toBe("drain");
	expect((await client.page.evaluate(() => window.omp.accountRotation.get())).mode).toBe(before.mode);
});
