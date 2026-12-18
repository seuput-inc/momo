/**
 * One place everywhere for a host's no-project sessions (two apps on the fake omp, remote-harness.ts). A session in a
 * computer's own `~/momo/chats` (where `momo_session_open {device}` without a folder starts one) sits in that
 * computer's Chats section; a paired device's section for it puts the row in that host's Chats section too, by the
 * host's workspace it asks over the link, never as a project. Before, the device listed it as a project while the
 * host showed it only among chats, so each side "lost" the other's session. The rule is unit-tested in
 * Sidebar.test.tsx ("Sidebar device sections").
 */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { controlToolCaller, cssString, exitApp, openedSessions } from "./harness";
import { connectHost, launchRemote, makeRemoteProfile, openHostFolder, type RemoteInstance } from "./remote-harness";

test("a host's work-folder sessions sit among the chats on the host and on the device", async () => {
	test.setTimeout(240_000);
	const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-host-lanes-")));
	let host: RemoteInstance | undefined;
	let client: RemoteInstance | undefined;
	try {
		const hostProfile = await makeRemoteProfile(parent, "host", { language: "en", theme: "light" });
		const clientProfile = await makeRemoteProfile(parent, "client", {
			language: "en",
			theme: "light",
			port: hostProfile.port,
		});
		host = await launchRemote(hostProfile);
		client = await launchRemote(clientProfile);
		const b = host.page;
		const a = client.page;
		await a.evaluate(() => window.omp.remote.setDeviceName("PC-A"));
		const deviceId = await connectHost(b, a, "PC-B");
		await expect
			.poll(async () => (await a.evaluate(() => window.omp.remote.getState())).hosts[0]?.state, { timeout: 30_000 })
			.toBe("online");

		const hostWork = await b.evaluate(() => window.omp.sidecar.defaultWorkspace());
		expect(await a.evaluate(id => window.omp.sidecar.defaultWorkspace(id), deviceId)).toBe(hostWork);

		// The user's flow: the device's agent opens a session on the host with no folder.
		const call = await controlToolCaller(a, clientProfile.record);
		const open = await call("momo_session_open", {
			device: "PC-B",
			message: "Title: Lanes\nHello",
			show: "background",
		});
		expect(open.isError, open.text).toBe(false);
		const [child] = openedSessions(open.text);
		await call("momo_session_result", { session: child, wait: true, timeout_seconds: 60 });
		await expect
			.poll(
				async () =>
					(
						await b.evaluate(() =>
							window.omp.sessions
								.summaries()
								.then(all => all?.sessions.filter(row => row.openFor !== undefined) ?? []),
						)
					).length,
				{ timeout: 30_000 },
			)
			.toBe(1);
		const [hosted] = await b.evaluate(() =>
			window.omp.sessions.summaries().then(all => all?.sessions.filter(row => row.openFor !== undefined) ?? []),
		);
		expect(hosted?.cwd).toBe(hostWork);
		const hostRow = b.locator(`.omp-sidebar-session-row[data-session-path=${cssString(hosted?.sessionPath ?? "")}]`);
		await expect(b.locator('[data-sidebar-chats="local"] [data-chat-lane]').locator(hostRow)).toHaveCount(1, {
			timeout: 30_000,
		});
		await expect(b.locator("[data-session-group]").locator(hostRow)).toHaveCount(0);

		// The device opens its own tab in the host's work folder: its section follows the host's rule.
		const tabId = await openHostFolder(a, deviceId, hostWork);
		const section = a.locator(`[data-sidebar-device="${deviceId}"]`);
		// A new session lists nothing until something is written to it (Sidebar's `unstarted` rule).
		await expect
			.poll(async () => (await a.evaluate(() => window.omp.tabs.list())).find(tab => tab.tabId === tabId)?.status, {
				timeout: 30_000,
			})
			.toBe("ready");
		await a.evaluate(id => window.omp.rpc.commandForTab(id, { type: "prompt", message: "hello" }), tabId);
		// Match the host's saved session, since a transient live row can change keys after the first prompt.
		await expect
			.poll(
				async () => {
					const tab = (await a.evaluate(() => window.omp.tabs.list())).find(entry => entry.tabId === tabId);
					if (!tab?.sessionPath) return 0;
					const deviceRowSelector = `[data-device-session=${cssString(tab.sessionPath)}]`;
					return section.locator(`[data-sidebar-chats="${deviceId}"] ${deviceRowSelector}`).count();
				},
				{ timeout: 30_000 },
			)
			.toBe(1);
		await expect(section.locator(`[data-device-group=${cssString(hostWork)}]`)).toHaveCount(0);
	} finally {
		for (const instance of [client, host]) if (instance) await exitApp(instance.app);
		for (const instance of [client, host]) expect(instance?.errors ?? []).toEqual([]);
		await fs.rm(parent, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});
