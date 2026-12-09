/**
 * Test-only: the core starts an omp tab only for a registered account (explicit account binding,
 * `crates/agentctl/src/sidecar/lane.rs` `resolve_omp_account_isolation`). A test that starts omp tabs through the real core
 * binds them to one isolated OMP account of a throwaway profile. The app's shell configures the profile in every core
 * it starts (`ipc.start`); here the profile is subscribed again in a core that started since (`core().generation`
 * changed), so a restarted core knows the same account.
 */
import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { core } from "./core/process";

let state: { userData: string; id: Promise<string>; generation: number } | undefined;

/** The id of an isolated OMP account registered in the running core (a call starts one when none runs). */
export async function testOmpAccount(): Promise<string> {
	const client = core();
	if (!state) {
		const userData = mkdtempSync(join(tmpdir(), "momo-test-accounts-"));
		// As index.ts: every core started from now on knows the profile before its first request.
		client.userDataDir = userData;
		const entry = { userData, generation: -1, id: Promise.resolve("") };
		entry.id = (async () => {
			await client.call("accounts.subscribe", { userData });
			const added = await client.call<{ ok: boolean; account?: { id: string }; error?: string }>("accounts.addOmp", {
				label: "Test OMP",
				mode: "isolated",
			});
			const id = added.result?.account?.id;
			if (!added.result?.ok || !id) throw new Error(`No test OMP account: ${added.result?.error ?? "no answer"}`);
			return id;
		})();
		state = entry;
	}
	const id = await state.id;
	if (client.generation === 0 || client.generation !== state.generation) {
		const subscribed = await client.call("accounts.subscribe", { userData: state.userData });
		state.generation = subscribed.generation;
	}
	return id;
}

/** The selection a local sidecar factory binds new tabs to (`defaultCoordinatorSelection`), for `testOmpAccount()`. */
export function testOmpSelection(accountId: string) {
	return { accountId, backend: { kind: "omp" as const }, modelSpec: "", subProvider: null, env: {} };
}
