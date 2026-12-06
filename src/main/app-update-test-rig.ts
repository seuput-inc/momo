import { type HubItem, hub } from "./core/hub";
import { core } from "./core/process";
import type { UpdateLogDetails, UpdateReceipt } from "./shell-host/shell-calls";
import { type ShellPolicyFixture, shellPolicyFixture } from "./shell-policy-test-rig";

export async function updateOwner(
	profile: string,
	ask: (question: string, item: HubItem) => unknown,
	mode = "automatic",
) {
	await core().waitReady();
	const id = hub().nextId();
	hub().open(
		id,
		"appUpdate",
		{ manual: true, checkEnabled: true, userData: profile, version: "0.1.0", mode },
		{ ask, item() {}, lost() {} },
	);
	return {
		call: <T>(method: string, params?: unknown) => hub().callLater<T>(id, method, params),
		close: () => hub().close(id),
	};
}

/** In-process test windows feed the same receipt writer the quit chain runs in the shell. */
export function receiptFixture(profile: () => string, current: () => string, windows: () => boolean[][]) {
	let fixture: Promise<ShellPolicyFixture> | undefined;
	let tail: Promise<unknown> = Promise.resolve();
	return {
		receipt(request: UpdateReceipt): Promise<UpdateLogDetails> {
			fixture ??= shellPolicyFixture();
			const params = {
				...request,
				profile: profile(),
				current: current(),
				now: Date.now(),
				pid: process.pid,
				windows: windows(),
			};
			const result = tail.then(async () => (await fixture!).call<UpdateLogDetails>("app.updateReceipt", params));
			tail = result.catch(() => {});
			return result;
		},
		async flush() {
			await tail;
		},
		async close() {
			await tail;
			await (await fixture)?.close();
			fixture = undefined;
		},
	};
}
