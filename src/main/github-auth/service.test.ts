/**
 * GitHub sign-in against a fake gh (a bun script with gh's output and prompts)
 * and the real git on a temp HOME / GIT_CONFIG_GLOBAL, so the user's own gh
 * login and git config are never read or written. Status, identity, sign-out,
 * switch and star run in the real core process (`gh.auth*`, `gh.star`), which
 * starts the fake as any gh (a `.cmd` shim on Windows). The PTY is a plain
 * pipe here; the stock PtySession path runs in e2e/github-sign-in.e2e.ts.
 */
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { GithubAuthState } from "../../shared/github-auth";
import type { SetupItemState } from "../../shared/setup";
import { core } from "../core/process";
import type { CoreRunner } from "../local/git/exec";
import { RM_TEMP } from "../test-fake-omp";
import { IPC_POLICY } from "../web/ipc-policy";
import { createGithubAuthService } from "./ipc";
import type { PtyChunk, PtyLauncher } from "./pty";
import { type FakeGhAccount, seedFakeGh, writeFakeGh } from "./test-fake-gh";
import { type GithubAuthDeps, GithubAuthService } from "./test-service";

/** The pipe PTY runs the fake gh as `bun <script>`; git is the real one. */
function argv(bin: string, args: string[]): [string, string[]] {
	return bin === gh ? ["bun", [script, ...args]] : [bin, args];
}
let root: string;
/** The fake's bun script, and the executable the core starts (the script itself on POSIX, a `.cmd` on Windows). */
let script: string;
let gh: string;
let env: Record<string, string>;
const states: GithubAuthState[] = [];
const services: GithubAuthService[] = [];

function run(bin: string, args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
	const { promise, resolve, reject } = Promise.withResolvers<{ code: number; stdout: string; stderr: string }>();
	const [command, commandArgs] = argv(bin, args);
	const child = spawn(command, commandArgs, { env, stdio: ["ignore", "pipe", "pipe"], windowsHide: true });
	let stdout = "";
	let stderr = "";
	child.stdout.setEncoding("utf8").on("data", chunk => (stdout += chunk));
	child.stderr.setEncoding("utf8").on("data", chunk => (stderr += chunk));
	child.on("error", reject);
	child.on("close", code => resolve({ code: code ?? 1, stdout, stderr }));
	return promise;
}

/** A pipe "PTY": the fake gh prompts on stdout and reads answers from stdin. */
const pipePty: PtyLauncher = async ({ application, args, cwd, env: spawnEnv }) => {
	const [command, commandArgs] = argv(application, args);
	const child = spawn(command, commandArgs, {
		cwd,
		env: spawnEnv,
		stdio: ["pipe", "pipe", "pipe"],
		windowsHide: true,
	});
	const queue: PtyChunk[] = [];
	let wake: (() => void) | null = null;
	const push = (chunk: PtyChunk) => {
		queue.push(chunk);
		wake?.();
	};
	child.stdout.setEncoding("utf8").on("data", (data: string) => push({ data, exited: false }));
	child.stderr.setEncoding("utf8").on("data", (data: string) => push({ data, exited: false }));
	child.on("close", code => push({ data: "", exited: true, exitCode: code ?? 1 }));
	return {
		async read() {
			while (queue.length === 0) {
				const { promise, resolve } = Promise.withResolvers<void>();
				wake = resolve;
				await promise;
			}
			const chunk = queue.shift();
			if (!chunk) throw new Error("empty queue");
			return chunk;
		},
		write: data => child.stdin.write(data.replace(/\r/g, "\n")),
		kill: () => child.kill(),
	};
};

/** gh and git as the core runs them, with the test's environment as it is when the request goes out. */
async function runner(bin: string): Promise<CoreRunner> {
	return { bin, args: [], env: { ...env }, timeoutMs: 60_000, maxBytes: 8 * 1024 * 1024 };
}

function service(extra: Record<string, string> = {}, deps: Partial<GithubAuthDeps> = {}): GithubAuthService {
	Object.assign(env, extra);
	const created = new GithubAuthService({
		resolveGh: async () => gh,
		resolveGit: async () => "git",
		runner,
		pty: pipePty,
		loginEnv: async () => env,
		home: root,
		onState: state => states.push(state),
		...deps,
	});
	services.push(created);
	return created;
}

async function seed(accounts: FakeGhAccount[]): Promise<void> {
	await seedFakeGh(env.FAKE_GH_STATE, accounts);
}

const gitConfig = async (key: string) => (await run("git", ["config", "--global", "--get", key])).stdout.trim();

beforeEach(async () => {
	root = await mkdtemp(join(tmpdir(), "momo-github-auth-"));
	script = await writeFakeGh(root);
	gh = script;
	if (process.platform === "win32") {
		gh = join(dirname(script), "gh.cmd");
		await writeFile(gh, `@bun "${script}" %*\r\n`);
	}
	env = {
		PATH: process.env.PATH ?? "",
		...(process.env.SystemRoot ? { SystemRoot: process.env.SystemRoot } : {}),
		HOME: root,
		USERPROFILE: root,
		GIT_CONFIG_GLOBAL: join(root, "gitconfig"),
		GIT_CONFIG_NOSYSTEM: "1",
		FAKE_GH_STATE: join(root, "gh-state.json"),
	};
	await writeFile(env.GIT_CONFIG_GLOBAL, "");
	await seed([]);
	states.length = 0;
});

afterEach(async () => {
	for (const created of services) await created.dispose();
	services.length = 0;
	await rm(root, RM_TEMP);
});

describe("GithubAuthService", () => {
	it("binds the desktop without a main PTY port and detaches it on close", async () => {
		await core().call("ipc.start", { policy: IPC_POLICY, userData: root });
		const auth = createGithubAuthService(() => {});
		const cancel = () =>
			core().call("ipc.call", {
				channel: "github-auth:login-cancel",
				caller: { key: "w1", window: 1 },
				dir: "invoke",
				args: [],
			});
		try {
			auth.bindIpc();
			auth.bindIpc();
			await expect(cancel()).resolves.toMatchObject({ result: { value: { flow: null } } });
		} finally {
			await auth.dispose();
		}
		await expect(cancel()).rejects.toMatchObject({ code: "github_auth_unavailable" });
	});

	it("dispatches the eight page commands to the bound service", async () => {
		const auth = service();
		auth.bindIpc();
		await core().call("ipc.start", { policy: IPC_POLICY, userData: root });
		async function invoke(command: string, ...args: unknown[]) {
			const { result } = await core().call<{ value: unknown }>("ipc.call", {
				channel: `github-auth:${command}`,
				caller: { key: "w1", window: 1, connId: null, deviceId: null },
				dir: "invoke",
				args,
			});
			return result.value;
		}
		expect(await invoke("refresh", true)).toEqual(auth.state());
		await invoke("login-start");
		await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
		expect(await invoke("login-open")).toMatchObject({ flow: { state: "code", opened: true } });
		await vi.waitFor(() => expect(auth.state().flow?.state).toBe("success"), { timeout: 10_000 });
		expect(await invoke("login-cancel")).toMatchObject({ flow: { state: "success" } });
		// The auto-fill may already be writing the same Git config.
		const fills = await Promise.all([invoke("fill-identity"), invoke("fill-identity")]);
		for (const fill of fills) expect(fill).toMatchObject({ error: null, busy: null });
		expect(await gitConfig("user.name")).toBe("The Octocat");
		expect(await invoke("product-star", true)).toEqual({ starred: true, error: null });
		expect(await invoke("switch")).toMatchObject({ error: { message: "Not a signed-in GitHub account: undefined" } });
		expect(await invoke("logout")).toMatchObject({ status: { authenticated: false } });
	});
	it("reports a signed-out gh with its version", async () => {
		const state = await service().refresh(true);
		expect(state.status).toEqual({
			installed: true,
			version: "2.62.0",
			authenticated: false,
			login: null,
			otherAccounts: [],
		});
		expect(state.identity).toEqual({ name: null, email: null });
	});

	it("falls back to plain `gh auth status` on a gh without --active", async () => {
		await seed([{ login: "octocat", id: 1, name: null, email: null }]);
		const state = await service({ FAKE_GH_OLD: "1" }).refresh(true);
		expect(state.status).toMatchObject({ version: "2.30.0", authenticated: true, login: "octocat" });
	});

	it("reports a missing gh without running anything", async () => {
		const created = service({}, { resolveGh: async () => null });
		expect((await created.refresh(true)).status).toMatchObject({ installed: false, authenticated: false });
		expect((await created.startLogin()).flow).toEqual({ state: "failed", reason: "gh_missing" });
	});

	describe("with gh missing at the sign-in", () => {
		const item = (phase: SetupItemState["phase"]): SetupItemState => ({
			id: "gh",
			required: false,
			phase,
			presence: phase === "present" ? { kind: "present", version: "2.62.0", path: gh } : { kind: "missing" },
			method: "brew",
			command: null,
			location: null,
			prompt: null,
			progress: null,
			output: "",
			failure: phase === "failed" ? { reason: "exit", exitCode: 1 } : null,
			manualCommands: [],
			manualUrl: "https://cli.github.com",
		});
		function missingGh(installGh: () => Promise<SetupItemState>, cancelGhInstall = vi.fn()) {
			let installed = false;
			return service(
				{},
				{
					resolveGh: async () => (installed ? gh : null),
					installGh: async () => {
						const result = await installGh();
						installed = result.phase === "present";
						return result;
					},
					cancelGhInstall,
				},
			);
		}

		it("installs gh through setup right then, shows that it installs, and carries on to the device code", async () => {
			const install = Promise.withResolvers<SetupItemState>();
			const installGh = vi.fn(() => install.promise);
			const auth = missingGh(installGh);
			// The click answers at once; the install runs on.
			expect((await auth.startLogin()).flow).toEqual({ state: "installing" });
			expect(installGh).toHaveBeenCalledTimes(1);
			// A second click while it installs keeps that install.
			expect((await auth.startLogin()).flow).toEqual({ state: "installing" });
			expect(installGh).toHaveBeenCalledTimes(1);
			install.resolve(item("present"));
			await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
			await vi.waitFor(() => expect(auth.state().status).toMatchObject({ installed: true, version: "2.62.0" }));
			const flows = states.map(state => state.flow?.state);
			expect(flows.indexOf("installing")).toBeLessThan(flows.lastIndexOf("starting"));
		});

		it("fails with the install's own failure (setup's gh item says why), and Retry installs again", async () => {
			const installGh = vi.fn(async () => item("failed"));
			const auth = missingGh(installGh);
			await auth.startLogin();
			await vi.waitFor(() => expect(auth.state().flow).toEqual({ state: "failed", reason: "gh_install_failed" }));
			installGh.mockResolvedValueOnce(item("present"));
			await auth.startLogin();
			await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
			expect(installGh).toHaveBeenCalledTimes(2);
		});

		it("says gh is missing when nothing here can install it", async () => {
			for (const phase of ["unavailable", "idle"] as const) {
				const auth = missingGh(async () => item(phase));
				await auth.startLogin();
				await vi.waitFor(() => expect(auth.state().flow).toEqual({ state: "failed", reason: "gh_missing" }));
			}
		});

		it("stops the install when the user cancels the sign-in while it runs", async () => {
			const install = Promise.withResolvers<SetupItemState>();
			const cancelGhInstall = vi.fn();
			const auth = missingGh(() => install.promise, cancelGhInstall);
			await auth.startLogin();
			expect((await auth.cancelLogin()).flow).toBeNull();
			expect(cancelGhInstall).toHaveBeenCalledTimes(1);
			install.resolve(item("cancelled"));
			expect((await auth.refresh(true)).flow).toBeNull();
		});

		it("cancels the install and ignores its late result after a new sign-in starts", async () => {
			const first = Promise.withResolvers<SetupItemState>();
			const retry = Promise.withResolvers<SetupItemState>();
			const installGh = vi.fn(() => retry.promise).mockImplementationOnce(() => first.promise);
			const cancelGhInstall = vi.fn();
			const auth = missingGh(installGh, cancelGhInstall);

			expect((await auth.startLogin()).flow).toEqual({ state: "installing" });
			expect((await auth.cancelLogin()).flow).toBeNull();
			expect(cancelGhInstall).toHaveBeenCalledTimes(1);
			expect((await auth.startLogin()).flow).toEqual({ state: "installing" });
			expect(installGh).toHaveBeenCalledTimes(2);

			first.resolve(item("cancelled"));
			await auth.refresh(true);
			expect(auth.state().flow).toEqual({ state: "installing" });
			retry.resolve(item("present"));
			await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
			expect(states.some(state => state.flow?.state === "failed")).toBe(false);
		});
	});

	it("signs in by device code, holds gh's Enter until GitHub is opened, then fills only an empty identity", async () => {
		await run("git", ["config", "--global", "user.name", "Already Set"]);
		const auth = service();
		await auth.startLogin();
		expect(states.some(state => state.flow?.state === "starting")).toBe(true);
		await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
		expect(auth.state().flow).toEqual({
			state: "code",
			code: "ABCD-1234",
			url: "https://github.com/login/device",
			opened: false,
		});
		// The Git-credentials question is answered on its own; "Press Enter to open" is not.
		expect(existsSync(`${env.FAKE_GH_STATE}.git-answered`)).toBe(true);
		expect(existsSync(`${env.FAKE_GH_STATE}.opened`)).toBe(false);

		expect((await auth.openLogin()).flow).toMatchObject({ state: "code", opened: true });
		await vi.waitFor(() => expect(auth.state().flow).toEqual({ state: "success", login: "octocat" }), {
			timeout: 10_000,
		});
		await vi.waitFor(() => expect(auth.state().busy).toBeNull(), { timeout: 10_000 });
		expect(auth.state().error).toBeNull();
		expect(auth.state().status).toMatchObject({ authenticated: true, login: "octocat" });
		expect(auth.state().identityFilled).toEqual(["email"]);
		expect(await gitConfig("user.name")).toBe("Already Set");
		expect(await gitConfig("user.email")).toBe("octocat@example.com");
		expect(auth.state().identity).toEqual({ name: "Already Set", email: "octocat@example.com" });
		// Nothing outside the temp HOME was touched.
		expect(await readFile(env.GIT_CONFIG_GLOBAL, "utf8")).toContain("octocat@example.com");
	});

	it("uses the noreply address when the account has no public email", async () => {
		const auth = service({ FAKE_GH_EMAIL: "none" });
		await auth.startLogin();
		await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
		await auth.openLogin();
		await vi.waitFor(() => expect(auth.state().identityFilled).toEqual(["name", "email"]), { timeout: 10_000 });
		expect(await gitConfig("user.name")).toBe("The Octocat");
		expect(await gitConfig("user.email")).toBe("583231+octocat@users.noreply.github.com");
	});

	it("switches between signed-in accounts and signs out the active one", async () => {
		await seed([
			{ login: "octocat", id: 1, name: null, email: null },
			{ login: "hubot", id: 2, name: null, email: null },
		]);
		const auth = service();
		expect((await auth.refresh(true)).status).toMatchObject({ login: "octocat", otherAccounts: ["hubot"] });

		const refused = await auth.switchAccount("nobody");
		expect(refused.error?.action).toBe("switch");
		expect(refused.status?.login).toBe("octocat");

		const switched = await auth.switchAccount("hubot");
		expect(switched.error).toBeNull();
		expect(switched.status).toMatchObject({ authenticated: true, login: "hubot", otherAccounts: ["octocat"] });

		// Two accounts: gh wants --user, which the service adds on its own.
		const out = await auth.logout();
		expect(out.error).toBeNull();
		expect(out.status).toMatchObject({ authenticated: true, login: "octocat", otherAccounts: [] });
		const gone = await auth.logout();
		expect(gone.status).toMatchObject({ authenticated: false, login: null });
	});

	it("ends a sign-in that outlives its code, and a cancel kills gh", async () => {
		const slow = service({ FAKE_GH_HANG: "1" }, { loginTimeoutMs: 1 });
		await slow.startLogin();
		await vi.waitFor(() => expect(slow.state().flow).toEqual({ state: "failed", reason: "timeout" }), {
			timeout: 10_000,
		});

		const auth = service({ FAKE_GH_HANG: "0" });
		await auth.startLogin();
		await vi.waitFor(() => expect(auth.state().flow?.state).toBe("code"), { timeout: 10_000 });
		expect((await auth.cancelLogin()).flow).toBeNull();
		expect(auth.state().status?.authenticated ?? false).toBe(false);
	});

	it("runs gh's device flow for sign-in and requests project scopes when asked", async () => {
		const pty = vi.fn(pipePty);
		const auth = service({}, { pty });
		await auth.startLogin();
		await auth.startLogin("project");
		expect(pty.mock.calls.map(([launch]) => launch.args)).toEqual([
			["auth", "login", "--hostname", "github.com", "--git-protocol", "https", "--web"],
			["auth", "refresh", "--hostname", "github.com", "--scopes", "read:project,project"],
		]);
	});

	it("reads and sets the account's star on Momo's repository, and says why when it can't", async () => {
		expect(await service().productStar(false)).toEqual({ starred: null, error: "not_signed_in" });
		await seed([{ login: "octocat", id: 1, name: null, email: null }]);
		const auth = service();
		await auth.refresh(true);
		expect(await auth.productStar(false)).toEqual({ starred: false, error: null });
		expect(await auth.productStar(true)).toEqual({ starred: true, error: null });
		const state = JSON.parse(await readFile(env.FAKE_GH_STATE, "utf8"));
		expect(state.accounts[0].starred).toEqual(["seuput-inc/momo"]);
		expect(await auth.productStar(false)).toEqual({ starred: true, error: null });
		const noGh = service({}, { resolveGh: async () => null });
		expect(await noGh.productStar(true)).toEqual({ starred: null, error: "gh_missing" });
	});

	it("reports nothing of a token a failing gh prints", async () => {
		const token = "ghp_Z9y8Z9y8Z9y8Z9y8Z9y8Z9y8Z9y8Z9y8Z9y8";
		await seed([
			{ login: "octocat", id: 1, name: null, email: null },
			{ login: "hubot", id: 2, name: null, email: null },
		]);
		const auth = service({ GH_TOKEN: token, FAKE_GH_LEAK: "1" });
		expect((await auth.refresh(true)).status).toMatchObject({ authenticated: true, login: "octocat" });
		const messages = [
			(await auth.logout()).error?.message,
			(await auth.switchAccount("hubot")).error?.message,
			(await auth.fillIdentity()).error?.message,
			(await auth.productStar(true)).message,
			(await auth.productStar(false)).message,
		];
		expect(messages).toEqual(Array(5).fill("HTTP 401: Bad credentials ***"));
		expect(JSON.stringify(states)).not.toContain(token);
	});
});
