/** A shared composer submits follow-ups to the host with a matching typed prompt note. */
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { expect, test } from "@playwright/test";
import { exitApp, readRecords } from "./harness";
import { connectHost, launchRemote, makeRemoteProfile, openHostFolder, type RemoteInstance } from "./remote-harness";

const QUESTION = "어느정도 됐어?";
const SENDS: Record<string, true> = { prompt: true, steer: true, follow_up: true, typed_prompt: true };

test("a message a paired computer's tab sends into a running host turn is noted as a follow-up before delivery", async () => {
	test.setTimeout(240_000);
	const parent = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-answer-first-remote-")));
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
		const a = client.page;
		const deviceId = await connectHost(host.page, a, "PC-B");
		await openHostFolder(a, deviceId, hostProfile.project);

		const input = a.locator("textarea").first();
		await input.fill("fixture running");
		await input.press("Enter");
		await expect(a.getByRole("button", { name: "Stop", exact: true })).toBeVisible({ timeout: 30_000 });
		await expect(a.locator(".omp-composer-toolbar[data-turn-running]")).toBeVisible({ timeout: 30_000 });

		await input.fill(QUESTION);
		await expect(a.getByRole("button", { name: "Send", exact: true })).toBeEnabled();
		await input.press("Enter");

		const sends = async () =>
			(await readRecords(hostProfile.record)).filter(
				record => typeof record.type === "string" && SENDS[record.type] === true,
			);
		const textOf = (record: Record<string, unknown>) =>
			record.type === "typed_prompt" ? record.text : record.message;
		await expect
			.poll(
				async () => (await sends()).some(record => record.type !== "typed_prompt" && textOf(record) === QUESTION),
				{
					timeout: 30_000,
				},
			)
			.toBe(true);

		const frames = await sends();
		const first = frames.findIndex(record => record.type === "typed_prompt" && record.text === "fixture running");
		expect(first).toBeGreaterThanOrEqual(0);
		expect(frames[first]).toMatchObject({ steer: false });
		expect(frames[first + 1]).toMatchObject({ type: "prompt", message: "fixture running" });

		const note = frames.findIndex(record => record.type === "typed_prompt" && record.text === QUESTION);
		expect(note).toBeGreaterThan(first);
		expect(frames[note]).toMatchObject({ steer: false });
		// The next frame carries the queued text.
		const joined = frames[note + 1];
		expect(joined).toBeDefined();
		expect(joined?.message).toBe(QUESTION);
		const asFollowUp =
			joined?.type === "follow_up" || (joined?.type === "prompt" && joined.streamingBehavior === "followUp");
		expect(asFollowUp, JSON.stringify(joined)).toBe(true);
		expect(host.errors).toEqual([]);
		expect(client.errors).toEqual([]);
	} finally {
		if (client) await exitApp(client.app);
		if (host) await exitApp(host.app);
		await fs.rm(parent, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
	}
});
