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
			version: 2,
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

/** Only the settings the fake omp consumes, kept in this launch's private test profile. */
export async function writeFixtureSettings(desktop: string, env: NodeJS.ProcessEnv): Promise<void> {
	const keys = [
		"MOMO_TEST_AUTOPILOT",
		"MOMO_TEST_AUTO_TITLE",
		"MOMO_TEST_BACKGROUND_JOB",
		"MOMO_TEST_BOOT_DELAY_MS",
		"MOMO_TEST_BOOT_LOG",
		"MOMO_TEST_CONFIG_YML",
		"MOMO_TEST_CONTEXT_OVER",
		"MOMO_TEST_FALLBACK",
		"MOMO_TEST_FEATURED",
		"MOMO_TEST_GOAL_TURN",
		"MOMO_TEST_HISTORY",
		"MOMO_TEST_JOB_TREE",
		"MOMO_TEST_JUDGE_ASSIST",
		"MOMO_TEST_LATER_MS",
		"MOMO_TEST_LATEST_OMP",
		"MOMO_TEST_LOGIN",
		"MOMO_TEST_LONG_SESSION",
		"MOMO_TEST_MANY_PROVIDERS",
		"MOMO_TEST_MODELS",
		"MOMO_TEST_NEXT_PROMPT",
		"MOMO_TEST_OPENROUTER",
		"MOMO_TEST_PANEL_JOBS",
		"MOMO_TEST_PREVIEW_START",
		"MOMO_TEST_PSTACK",
		"MOMO_TEST_RECAP",
		"MOMO_TEST_RECORD",
		"MOMO_TEST_REPLAY_FRAMES",
		"MOMO_TEST_RESET_TICKETS",
		"MOMO_TEST_RETRY_AFTER_MS",
		"MOMO_TEST_SEED_SESSION",
		"MOMO_TEST_SESSION_COST",
		"MOMO_TEST_SESSION_FILES",
		"MOMO_TEST_SESSION_SPEND",
		"MOMO_TEST_SIGNED_OUT",
		"MOMO_TEST_SLOW_MODE",
		"MOMO_TEST_SOCKET_ANSWER_MS",
		"MOMO_TEST_SOCKET_RETRY_MS",
		"MOMO_TEST_STAND_IN",
		"MOMO_TEST_START_FILE",
		"MOMO_TEST_STATS_BINARY",
		"MOMO_TEST_STOCK_CONFIG",
		"MOMO_TEST_UNAVAILABLE_AFTER_UPDATE",
		"MOMO_TEST_UPDATE_CHECK_LOG",
		"MOMO_TEST_USAGE_ACCOUNTS",
		"MOMO_TEST_USAGE_DRIFT",
		"MOMO_TEST_USAGE_RESET_MS",
		"MOMO_TEST_VERSION_FILE",
		"MOMO_TEST_VOICE_FILE",
		"MOMO_TEST_WORKTREE_LIFECYCLE",
		"MOMO_TEST_WORK_AGENTS",
		"MOMO_TEST_WORK_RICH",
		"MOMO_TEST_WORK_TYPES_FAIL",
		"OMP_E2E_RELAY_FILE",
		"OMP_E2E_STOCK_RELAY",
	];
	await mkdir(desktop, { recursive: true });
	await writeFile(
		path.join(desktop, "fixture-omp.json"),
		JSON.stringify(Object.fromEntries(keys.filter(key => env[key] !== undefined).map(key => [key, env[key]]))),
		{ mode: 0o600 },
	);
}
