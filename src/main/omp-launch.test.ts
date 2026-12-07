import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";
import { copyReleaseGuiEnv, guiEnvNames } from "../../scripts/gui-env";
import {
	CreditSpendRefusal,
	creditSpendRun,
	type OmpLaunch,
	ompArgs,
	SESSION_OWNED_ENV,
	sessionEnv,
	withCreditSpendRuns,
	withoutSessionEnv,
} from "./omp-launch";

/** A launch with every extension, setting and origin there is. */
const FULL: OmpLaunch = {
	open: "new",
	bridge: { dir: "/bridge", address: "/tmp/momo-bridge-1.sock" },
	builtin: {
		args: ["-e", "/builtin"],
		// sidecar-factory.ts `builtinMcp` with every pack and memory on, agent-desktop mounted, and the MCP hub's address.
		env: {
			MOMO_PSTACK: "1",
			MOMO_BOT_TITLE_HOME: "/s/home.jsonl",
			MOMO_ECC: "1",
			MOMO_PONYTAIL_DIR: "/ud/builtin-skill-packs/ponytail/skills",
			PONYTAIL_DEFAULT_MODE: "full",
			MOMO_COMPUTER_USE: "agent-desktop",
			MOMO_AGENT_DESKTOP: "/tools/agent-desktop/agent-desktop",
			MOMO_MEMORY: "/ud/recall.json",
			MOMO_MCP_HUB: "http://127.0.0.1:4100",
			MOMO_MCP_AUTH: "Bearer s",
		},
	},
	userFlags: [],
	settings: {
		replyLanguage: "Korean",
		userProfile: { name: "Seu", experience: "expert" },
		nextPrompt: { suggestions: true, inline: true },
		autoTitle: { enabled: true, evolve: true, suppressed: false },
		judgeAssist: false,
		delegation: "swarm",
		accountRotation: "drain",
		accountRotationLedger: "/ud/rotation.json",
		creditSpend: false,
		momoRolesFile: "/ud/roles.json",
		browser: { kind: "ego" },
	},
	origin: { deviceId: "phone", name: "Phone", hostName: "Desk" },
	processTag: "0123456789abcdef0123456789abcdef",
	scratchDir: "/home/seu/.cache/momo/scratch/0123456789abcdef0123456789abcdef",
	keepCli: "/Applications/Momo.app/Contents/Resources/momo-bin/momo",
	accountId: "acc_omp_1",
};

describe("omp launch", () => {
	it("hands a fresh role session its effort and lets restored sessions keep their own", () => {
		expect(ompArgs({ ...FULL, effort: "auto" }).slice(-2)).toEqual(["--thinking", "auto"]);
		expect(ompArgs({ ...FULL, effort: "low" }).slice(-2)).toEqual(["--thinking", "low"]);
		expect(ompArgs({ ...FULL, open: { session: "existing" }, effort: "auto" })).not.toContain("--thinking");
	});
	// A variable a spawn sets but never strips from what it inherits leaks one Momo session's plumbing (its bridge
	// socket, delegation, memory file) into a tab started from that session's shell; a stale entry hides a removed one.
	it("strips exactly the variables a spawn sets for its session from what it inherits", () => {
		expect(Object.keys(sessionEnv(FULL)).sort()).toEqual([...SESSION_OWNED_ENV].sort());
		const control = { MOMO_CLI_COMMAND: "momo", MOMO_SOCKET: "sock", MOMO_CONTROL_DIR: "dir" };
		const inherited = {
			...sessionEnv(FULL),
			...control,
			MOMO_TEST_FUTURE: "host",
			momo_test_mixed: "host",
			PATH: "/bin",
			HOME: "/home/seu",
		};
		expect(withoutSessionEnv(inherited)).toEqual({ ...control, PATH: "/bin", HOME: "/home/seu" });
	});

	it("isolates GUI settings for VM recipes and translates just those settings for a released app", () => {
		expect(guiEnvNames).toEqual(expect.arrayContaining(SESSION_OWNED_ENV.filter(key => key.startsWith("MOMO_"))));
		const env: NodeJS.ProcessEnv = { MOMO_BRIDGE: "child", MOMO_CLI_COMMAND: "cli" };
		copyReleaseGuiEnv(env, "to-release");
		expect(Object.values(env).sort()).toEqual(["child", "child", "cli"]);
		delete env.MOMO_BRIDGE;
		copyReleaseGuiEnv(env, "from-release");
		expect(env.MOMO_BRIDGE).toBe("child");
	});

	it("leaves out each setting at its default", () => {
		const bare: OmpLaunch = { open: "default", builtin: { args: [] }, userFlags: [], settings: {} };
		expect(sessionEnv(bare)).toEqual({});
		expect(
			sessionEnv({ ...bare, settings: { delegation: "default", userProfile: { name: "", experience: null } } }),
		).toEqual({});
		expect(ompArgs(bare)).toEqual(["--mode", "rpc-ui"]);
	});

	it("passes the credit-use switch both ways, so an omp never falls back to a default the person did not pick", () => {
		const bare: OmpLaunch = { open: "default", builtin: { args: [] }, userFlags: [], settings: {} };
		expect(sessionEnv({ ...bare, settings: { creditSpend: false } })).toEqual({ MOMO_CREDIT_SPEND: "0" });
		expect(sessionEnv({ ...bare, settings: { creditSpend: true } })).toEqual({ MOMO_CREDIT_SPEND: "1" });
	});

	const recorded = () => {
		const calls: Array<{ args: string[]; env?: Record<string, string> }> = [];
		const runtime = {
			bin: "/bin/omp",
			version: "19.0.0",
			run: async (args: string[], opts?: { env?: Record<string, string> }) => {
				calls.push({ args, ...(opts?.env ? { env: opts.env } : {}) });
				return { code: 0, stdout: "", stderr: "" };
			},
		};
		return { calls, runtime };
	};

	it("gives an `omp -p` run beside the sessions the credit-use extension and the switch, and no other omp command", async () => {
		const { calls, runtime } = recorded();
		let enabled = false;
		const commitCheck = vi.fn(async () => ({}));
		const omp = withCreditSpendRuns(runtime, { bridgeDir: "/bridge", enabled: () => enabled, commitCheck });
		await omp.run(["-p", "--no-session"], { env: { PI_NOTIFICATIONS: "off" } });
		// The switch is read at each run, as the person left it.
		enabled = true;
		await omp.run(["-p"]);
		await omp.run(["commit", "--dry-run"], { env: { A: "1" } });
		await omp.run(["plugin", "list"]);
		const entry = ["-e", join("/bridge", "credit-spend-run.ts")];
		expect(calls).toEqual([
			{ args: ["-p", "--no-session", ...entry], env: { PI_NOTIFICATIONS: "off", MOMO_CREDIT_SPEND: "0" } },
			{ args: ["-p", ...entry], env: { MOMO_CREDIT_SPEND: "1" } },
			{ args: ["commit", "--dry-run"], env: { A: "1" } },
			{ args: ["plugin", "list"] },
		]);
		expect(creditSpendRun("/bridge", false)).toEqual({ args: entry, env: { MOMO_CREDIT_SPEND: "0" } });
		// On: `omp commit` runs as stock does, unasked.
		expect(commitCheck).not.toHaveBeenCalled();
	});

	it("with the switch off runs `omp commit` only after the tab's omp checked the plan, and never past a refusal or a check that could not run", async () => {
		const refusal =
			"usage_limit_reached: this ChatGPT account reached its plan's usage limit, which resets in about 3 hours, and Momo's Credit use setting is off, so it does not run on credits. retry-after-ms=10800000";
		const answers: Array<() => Promise<unknown>> = [
			async () => ({}),
			async () => {
				throw new Error(refusal);
			},
			async () => {
				throw new Error("Unknown bridge method: credit_spend_commit_check");
			},
		];
		const { calls, runtime } = recorded();
		const commitCheck = vi.fn(() => (answers.shift() ?? (async () => ({})))());
		const omp = withCreditSpendRuns(runtime, { bridgeDir: "/bridge", enabled: () => false, commitCheck });
		await omp.run(["commit", "--dry-run"]);
		expect(calls).toEqual([{ args: ["commit", "--dry-run"] }]);
		const refused = await omp.run(["commit", "--dry-run"]).catch((error: unknown) => error);
		expect(refused).toBeInstanceOf(CreditSpendRefusal);
		expect((refused as Error).message).toBe(
			"Commit message not generated: this ChatGPT account reached its plan's usage limit, which resets in about 3 hours, and Momo's Credit use setting is off, so it does not run on credits.",
		);
		const unchecked = await omp.run(["commit", "--dry-run"]).catch((error: unknown) => error);
		expect(unchecked).toBeInstanceOf(CreditSpendRefusal);
		expect((unchecked as Error).message).toMatch(
			/could not check the account's plan first\. Write the message yourself/,
		);
		// Neither refused press started omp.
		expect(calls).toHaveLength(1);
		expect(commitCheck).toHaveBeenCalledTimes(3);
	});
});
