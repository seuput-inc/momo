import { access, mkdir, writeFile } from "node:fs/promises";
import * as path from "node:path";

/** The registered account a test profile's tabs run under (`seedOmpAccount`). */
export const E2E_OMP_ACCOUNT_ID = "acc_e2e00000000000000000";

/**
 * A tab starts omp only for a registered account (the core's explicit account binding), and a profile with none holds
 * every tab at "needs an account". A test profile without `accounts.json` gets what Settings › Accounts writes for the
 * host's own omp (`accounts.addOmp {mode: "existing_host"}`: the fixture's agent dir, no isolation) and makes it the
 * coordinator new tabs use. A test that wants another profile writes its own `accounts.json` first.
 */
export async function seedOmpAccount(desktop: string): Promise<void> {
	const accounts = path.join(desktop, "accounts.json");
	if (
		await access(accounts).then(
			() => true,
			() => false,
		)
	)
		return;
	await mkdir(desktop, { recursive: true });
	const at = Date.now();
	await writeFile(
		accounts,
		JSON.stringify({
			version: 1,
			revision: 1,
			accounts: [
				{
					id: E2E_OMP_ACCOUNT_ID,
					kind: "omp",
					backend: { kind: "omp" },
					label: "OMP",
					enabled: true,
					identity: {},
					storageSpec: { kind: "omp_profile", isolated: false },
					cachedModels: [],
					status: { state: "ready" },
					createdAtMs: at,
					updatedAtMs: at,
					lastVerifiedAtMs: at,
				},
			],
		}),
	);
	await writeFile(
		path.join(desktop, "orchestration.json"),
		JSON.stringify({
			version: 1,
			revision: 1,
			config: {
				defaultCoordinator: { accountId: E2E_OMP_ACCOUNT_ID, modelId: "@default" },
				fallback: { enabled: false, triggers: [], defaultChain: [], roleChains: {} },
			},
		}),
	);
}
