import { spawn } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { type SessionStatus, TOKEN_FILE } from "../../shared/control-protocol";
import type { ToolOutcome } from "../agent-control/service";
import { nativeBinPath } from "../native-bin";
import { SidecarManager } from "../sidecar";
import type { TabActivity } from "../sidecar-pool";
import { ANSWERS_COMMANDS, writeFakeOmp } from "../test-fake-omp";
import { testOmpAccount } from "../test-omp-account";
import type { ControlBackend, OutsideCaller } from "./backend";
import { controlEnv } from "./env";
import { type ControlSocketHandle, startControlSocket } from "./index";

// The `momo` CLI (Rust, native/momo/crates/cli) against main's own control socket: what a script sees (output,
// exit code) and what main receives. The command table, flag parsing and the event stream are tested in the crate.

class Backend implements ControlBackend {
	readonly calls: { caller: OutsideCaller; tool: string; args: unknown }[] = [];
	failing = false;

	async run(caller: OutsideCaller, tool: string, args: unknown): Promise<ToolOutcome> {
		this.calls.push({ caller, tool, args });
		return { text: `ran ${tool} ${JSON.stringify(args)}`, isError: this.failing };
	}
	async resolve(): Promise<SessionStatus> {
		throw new Error("no such session");
	}
	async lookup(_caller: OutsideCaller, name?: string): Promise<unknown> {
		return name === undefined ? {} : { refused: { code: "session_not_found", message: "no such session" } };
	}
	snapshots(): [] {
		return [];
	}
	observe(_listener: (activity: TabActivity) => void): () => void {
		return () => undefined;
	}
	onOutsideMail(): () => void {
		return () => undefined;
	}
	release(): void {}
}

interface Run {
	code: number | null;
	stdout: string;
	stderr: string;
}

const binary = nativeBinPath("momo");

describe("momo CLI", () => {
	let userData: string;
	let handle: ControlSocketHandle | undefined;
	let backend: Backend;

	beforeEach(() => {
		userData = mkdtempSync(join(tmpdir(), "momo-cli-"));
		backend = new Backend();
	});
	afterEach(async () => {
		await handle?.close();
		handle = undefined;
		rmSync(userData, { recursive: true, force: true });
	});

	async function start(): Promise<ControlSocketHandle> {
		handle = (await startControlSocket({ userData, backend })) ?? undefined;
		if (!handle) throw new Error("control socket did not start");
		return handle;
	}

	/** `momo <args>` as a shell outside Momo runs it, finding the app through `dir`. */
	function momo(dir: string, args: string[], options: { env?: NodeJS.ProcessEnv; stdin?: string } = {}) {
		const env: NodeJS.ProcessEnv = { ...process.env, MOMO_CONTROL_DIR: dir, ...options.env };
		// A test run from inside an Momo session must never reach that app.
		for (const name of ["MOMO_CLI_COMMAND", "MOMO_SOCKET", "MOMO_CALLER", "MOMO_SESSION_LEASE"])
			if (options.env?.[name] === undefined) delete env[name];
		const { promise, resolve, reject } = Promise.withResolvers<Run>();
		const child = spawn(env.MOMO_CLI_COMMAND ?? binary, args, {
			env,
			cwd: userData,
			stdio: ["pipe", "pipe", "pipe"],
		});
		let stdout = "";
		let stderr = "";
		child.stdout.setEncoding("utf8").on("data", (text: string) => {
			stdout += text;
		});
		child.stderr.setEncoding("utf8").on("data", (text: string) => {
			stderr += text;
		});
		child.on("error", reject);
		child.on("close", code => resolve({ code, stdout, stderr }));
		// A command that ends before it reads stdin (a usage error, a refusal) closes the pipe under this write.
		child.stdin.on("error", () => undefined);
		child.stdin.end(options.stdin ?? "");
		return promise;
	}

	it("discovers the running app and embedded skills from an isolated provider home", async () => {
		const { dir } = await start();
		const isolated = join(userData, "accounts", "antigravity", "acc-1");
		mkdirSync(isolated, { recursive: true });
		const env = { ...controlEnv(), HOME: isolated, USERPROFILE: isolated };
		expect((await momo(dir, ["app", "sidebar.projects"], { env })).code).toBe(0);
		expect(backend.calls[0]?.args).toEqual({ action: "sidebar.projects" });
		const legacy = await momo(dir, ["app", "sidebar.projects"], {
			env: { ...env, MOMO_CONTROL_DIR: undefined, MOMO_SOCKET: undefined },
		});
		expect(legacy.code).toBe(0);
		expect((await momo(dir, ["skills", "get", "momo"], { env })).stdout).toContain("## Tools");
	});

	it("gives each stock omp its own lease and rejects inherited or unregistered callers", async () => {
		const { dir } = await start();
		const accountId = await testOmpAccount();
		const bin = await writeFakeOmp(
			userData,
			`import { execFileSync } from "node:child_process";
            if (!process.env.MOMO_SESSION_LEASE || process.env.MOMO_SESSION_LEASE === "inherited-parent") throw Error("missing fresh lease");
            try { execFileSync(process.env.MOMO_CLI_COMMAND, ["open", "hello"], {stdio:["ignore","pipe","pipe"]}); throw Error("unregistered caller accepted"); }
            catch (error) { if (!error.stderr?.toString().includes("lease was revoked")) throw error; }
            console.log(JSON.stringify({type:"ready"}));
            ${ANSWERS_COMMANDS}`,
		);
		for (const label of ["home-tab", "worker-tab"]) {
			const lane = new SidecarManager({
				cwd: userData,
				itemWorkerTab: label,
				accountId,
				omp: async () => ({
					ok: true,
					runtime: { bin, version: "19.2.0", run: async () => ({ code: 0, stdout: "", stderr: "" }) },
				}),
				controlEnv: () => ({ ...controlEnv(), MOMO_SESSION_LEASE: "inherited-parent" }),
			});
			try {
				lane.start();
				await expect.poll(() => lane.statusPayload.status, { timeout: 15000 }).toBe("ready");
				expect(backend.calls).toHaveLength(0);
			} finally {
				lane.dispose();
				await lane.whenExited();
			}
		}
		const invalid = await momo(dir, ["open", "hello"], {
			env: { ...controlEnv(), MOMO_SESSION_LEASE: "inherited-parent" },
		});
		expect(invalid.code).not.toBe(0);
		expect(invalid.stderr).toContain("This session lease has expired");
		expect(invalid.stderr).not.toContain("inherited-parent");
		expect(backend.calls).toHaveLength(0);
	}, 45000);

	it("runs a tool as the named caller from its folder and prints the tool's text", async () => {
		const { dir } = await start();
		const run = await momo(dir, ["sessions", "--scope", "app", "--limit", "5"], {
			env: { MOMO_CALLER: "ci" },
		});
		expect(run).toEqual({ code: 0, stdout: 'ran momo_sessions {"scope":"app","limit":5}\n', stderr: "" });
		expect(backend.calls).toEqual([
			{
				caller: {
					id: expect.stringMatching(/^outside:ci#\d+$/),
					name: "ci",
					title: 'outside process "ci" (self-declared)',
					cwd: realpathSync(userData),
				},
				tool: "momo_sessions",
				args: { scope: "app", limit: 5 },
			},
		]);
	});

	it("reads a message from stdin for `-`, keeping what a person typed", async () => {
		const { dir } = await start();
		const run = await momo(dir, ["open", "-", "--folder", "/x"], { stdin: '첫 줄 "quoted"\n둘째 줄 🙂\n' });
		expect(run.code).toBe(0);
		expect(backend.calls[0]?.args).toEqual({ message: '첫 줄 "quoted"\n둘째 줄 🙂', folder: "/x" });
	});

	it("prints the raw result with --json", async () => {
		const { dir } = await start();
		const run = await momo(dir, ["merge", "a", "--json"]);
		expect(run.code).toBe(0);
		expect(JSON.parse(run.stdout)).toEqual({ text: 'ran momo_merge {"session":"a"}', isError: false });
	});

	it("exits 1 when the tool reports a failure, its text on stderr", async () => {
		const { dir } = await start();
		backend.failing = true;
		const run = await momo(dir, ["merge", "x"]);
		expect(run).toEqual({ code: 1, stdout: "", stderr: 'momo: ran momo_merge {"session":"x"}\n' });
	});

	it("exits 1 on main's error response, with --json showing it", async () => {
		const { dir } = await start();
		const run = await momo(dir, ["state", "nope", "--json"]);
		expect(run.code).toBe(1);
		expect(JSON.parse(run.stdout)).toEqual({
			ok: false,
			error: {
				code: "session_not_found",
				message: "no such session",
				reason: "session_not_found",
				nextSteps: [{ argv: ["momo", "sessions", "--json"], why: "The sessions you can reach." }],
			},
		});
		expect(run.stderr).toBe("momo: session_not_found: no such session\n");
	});

	it("exits 3 when main refuses its token", async () => {
		const { dir } = await start();
		writeFileSync(join(dir, TOKEN_FILE), "not-the-token\n", { mode: 0o600 });
		const run = await momo(dir, ["sessions"]);
		expect(run.code).toBe(3);
		expect(run.stderr).toContain("unauthorized");
		expect(backend.calls).toEqual([]);
	});

	it("exits 3 when Momo is not running", async () => {
		const run = await momo(userData, ["sessions"]);
		expect(run.code).toBe(3);
		expect(run.stderr).toContain("not running");
	});

	it("runs in a session Momo hosts for a paired computer or the phone page as in a local one (item 216)", async () => {
		const { dir } = await start();
		// Such a session's env (`controlEnv`, one for every spawn) from an isolated provider home, plus the marker an
		// older Momo exported: the CLI reads neither as a refusal.
		const isolated = join(userData, "accounts", "claude", "acc-2");
		mkdirSync(isolated, { recursive: true });
		const env = { ...controlEnv(), HOME: isolated, USERPROFILE: isolated, MOMO_CONTROL_OFF: "1" };
		for (const args of [["sessions"], ["repo", "list"], ["device", "list"]]) {
			const run = await momo(dir, args, { env });
			expect({ args, code: run.code, stderr: run.stderr }).toEqual({ args, code: 0, stderr: "" });
		}
		expect(backend.calls.map(call => call.tool)).toEqual(["momo_sessions", "momo_app", "momo_app"]);
		expect(backend.calls.slice(1).map(call => (call.args as { action?: string }).action)).toEqual([
			"sidebar.projects",
			"remote.devices",
		]);
	});

	it.skipIf(process.platform === "win32")(
		"never uses a socket, a folder or a token that is not this user's alone",
		async () => {
			const { dir, socket } = await start();
			const cases: [string, string, number, number][] = [
				["socket open to others", socket, 0o666, 0o600],
				["folder open to others", dirname(socket), 0o755, 0o700],
				["token open to others", join(dir, TOKEN_FILE), 0o644, 0o600],
			];
			for (const [what, path, loose, tight] of cases) {
				chmodSync(path, loose);
				const run = await momo(dir, ["sessions"]);
				chmodSync(path, tight);
				expect(run.code, what).toBe(3);
				expect(run.stderr, what).toContain("refused");
			}
			expect(backend.calls).toEqual([]);
			expect((await momo(dir, ["sessions"])).code).toBe(0);
		},
	);

	it("exits 2 on a usage error and 0 on help, without Momo", async () => {
		const usage = await momo(userData, ["send", "only-session"]);
		expect(usage.code).toBe(2);
		expect(usage.stderr).toContain("Run `momo help` for the commands.");
		const help = await momo(userData, ["help"]);
		expect(help.code).toBe(0);
		expect(help.stdout).toContain("Exit codes");
	});
});
