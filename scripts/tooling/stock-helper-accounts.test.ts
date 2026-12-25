/**
 * The stock helper's `accounts.providers` (resources/gui-bridge/stock-helper/accounts.ts): the providers with a
 * stored credential, read through stock's own `discoverAuthStorage`, ids only. A fake install checks the shaping
 * (deduplicated, no token or identity leaves the worker, the store is closed); the real omp, when this machine
 * has one, runs against a throwaway agent dir seeded with two API-key credentials.
 */
import { type ChildProcessWithoutNullStreams, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { existsSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { afterEach, describe, expect, it } from "vitest";
import { stockFixtureEnv, withoutAwsCredentials } from "./test-bridge-probe";

const tempDirs: string[] = [];
const children: ChildProcessWithoutNullStreams[] = [];
afterEach(async () => {
	// Windows refuses to delete a file a live worker holds (the agent dir's databases, the native module it loaded from
	// a private HOME): every worker is gone before its folders go.
	await Promise.all(
		children.splice(0).map(async child => {
			if (child.exitCode !== null || child.signalCode !== null) return;
			const exited = once(child, "exit");
			child.kill();
			await exited;
		}),
	);
	await Promise.all(tempDirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

/** One request to a stock worker over its stdio protocol; the answer line, parsed. */
async function ask(
	root: string,
	env: Record<string, string> = {},
	method = "accounts.providers",
	base: Record<string, string | undefined> = process.env,
): Promise<{ result?: unknown; error?: string }> {
	const child = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts"), "stock"], {
		stdio: ["pipe", "pipe", "pipe"],
		env: { ...base, ...env, OMP_PACKAGE_ROOT: root },
	});
	children.push(child);
	child.stderr.resume();
	const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
	child.stdin.write(`${JSON.stringify({ id: 1, method })}\n`);
	const { value } = await lines.next();
	return JSON.parse(value as string) as { result?: unknown; error?: string };
}

async function fakeInstall(sdk: string | null): Promise<{ root: string; closed: string }> {
	const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-accounts-"));
	tempDirs.push(dir);
	const root = path.join(dir, "node_modules", "@oh-my-pi", "pi-coding-agent");
	await fs.mkdir(root, { recursive: true });
	await fs.writeFile(
		path.join(root, "package.json"),
		JSON.stringify({
			name: "@oh-my-pi/pi-coding-agent",
			type: "module",
			exports: { "./sdk": "./sdk.ts", "./mcp/oauth-flow": "./oauth-flow.ts" },
		}),
	);
	// Stock's predicate for an MCP server's sign-in in the shared credential store.
	await fs.writeFile(
		path.join(root, "oauth-flow.ts"),
		'export const isManagedMCPOAuthCredentialId = id => typeof id === "string" && id.startsWith("mcp_oauth:");\n',
	);
	const closed = path.join(dir, "closed");
	if (sdk) await fs.writeFile(path.join(root, "sdk.ts"), sdk.replaceAll("__CLOSED__", JSON.stringify(closed)));
	return { root, closed };
}

describe("accounts.providers", () => {
	it("lists each connected provider once, without any credential field, and closes the store", async () => {
		const { root, closed } = await fakeInstall(`
import { writeFileSync } from "node:fs";
export async function discoverAuthStorage() {
	return {
		credentials: {
			reload: async () => {},
			list: () => [
				{ id: 1, provider: "anthropic", credential: { type: "oauth", access: "SECRET-ACCESS", refresh: "SECRET-REFRESH" } },
				{ id: 2, provider: "anthropic", credential: { type: "api_key", key: "SECRET-KEY" } },
				{ id: 3, provider: "github-copilot", email: "me@example.com" },
				{ id: 4 },
				{ id: 5, provider: "mcp_oauth:profile:default:https://mcp.example/mcp", credential: { access: "SECRET-MCP" } },
			],
		},
		close: () => writeFileSync(__CLOSED__, ""),
	};
}
`);
		const answer = await ask(root);
		expect(answer).toEqual({ id: 1, result: { providers: ["anthropic", "github-copilot"] } });
		expect(JSON.stringify(answer)).not.toContain("SECRET");
		expect(existsSync(closed)).toBe(true);
	});

	it("says so when the installed omp has no discoverAuthStorage", async () => {
		const { root } = await fakeInstall("export const other = 1;\n");
		expect((await ask(root)).error).toBe("Installed omp has no discoverAuthStorage");
	});

	it("says so when OMP_PACKAGE_ROOT is missing", async () => {
		const child = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts"), "stock"], {
			stdio: ["pipe", "pipe", "pipe"],
			env: { ...process.env, OMP_PACKAGE_ROOT: "" },
		});
		children.push(child);
		child.stderr.resume();
		const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
		child.stdin.write(`${JSON.stringify({ id: 1, method: "accounts.providers" })}\n`);
		const { value } = await lines.next();
		expect(JSON.parse(value as string)).toEqual({ id: 1, error: "OMP_PACKAGE_ROOT is required" });
	});
});

const realRoot = path.join(os.homedir(), ".bun", "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent");
describe.skipIf(!existsSync(path.join(realRoot, "package.json")))("the real stock omp", () => {
	it("offers exactly the available login IDs accepted by the same installed omp's RPC", async () => {
		const dir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-login-roster-"));
		tempDirs.push(dir);
		const env = { ...stockFixtureEnv(dir), ANTHROPIC_API_KEY: "throwaway-test-only" };
		// An RPC session joins stock's agent mesh, which starts omp's daemon: a process of its own that outlives omp and
		// still writes its log and Bun's transpiler cache into this HOME while the cleanup removes it (ENOTEMPTY).
		await fs.mkdir(path.join(dir, "agent"));
		await fs.writeFile(path.join(dir, "agent", "config.yml"), "task:\n  crossInstance: false\n");
		const child = spawn(
			"bun",
			[
				path.join(realRoot, "dist", "cli.js"),
				"--mode",
				"rpc",
				"--no-session",
				"--no-extensions",
				"--no-skills",
				"--no-rules",
			],
			{ cwd: dir, env },
		);
		children.push(child);
		child.stderr.resume();
		const lines = createInterface({ input: child.stdout });
		child.stdin.write('{"id":"roster","type":"get_login_providers"}\n');
		for await (const line of lines) {
			const reply = JSON.parse(line);
			if (reply.id !== "roster") continue;
			expect(reply.success).toBe(true);
			const expected = reply.data.providers
				.filter((row: { available: boolean }) => row.available)
				.map(({ id, name }: { id: string; name: string }) => ({ id, name }));
			const answer = await ask(realRoot, {}, "catalog.roster", env);
			expect(answer.error).toBeUndefined();
			expect((answer.result as { loginProviders: unknown[] }).loginProviders).toEqual(expected);
			// Made before a daemon is started: nothing but the two children above works in this HOME.
			expect(existsSync(path.join(dir, "run", "daemon"))).toBe(false);
			return;
		}
		throw new Error("Stock exited before answering get_login_providers");
	}, 60_000);

	it("reads the providers of a throwaway agent dir's agent.db, and never the user's", async () => {
		const agentDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-accounts-real-"));
		tempDirs.push(agentDir);
		const env = { PI_CODING_AGENT_DIR: agentDir, PI_CONFIG_DIR: "omp-config", OMP_PROFILE: "", PI_PROFILE: "" };
		const seed = spawnSync(
			"bun",
			[
				"-e",
				`import { discoverAuthStorage } from ${JSON.stringify(path.join(realRoot, "src", "sdk.ts"))};
const auth = await discoverAuthStorage();
await auth.credentials.set("anthropic", { type: "api_key", key: "sk-test-1" });
await auth.credentials.set("github-copilot", { type: "api_key", key: "sk-test-2" });
const { mcpOAuthCredentialId } = await import(${JSON.stringify(path.join(realRoot, "src", "mcp", "oauth-flow.ts"))});
await auth.credentials.set(mcpOAuthCredentialId("https://mcp.example.test/mcp"), { type: "oauth", access: "a", refresh: "r", expires: Date.now() + 3600000 });
auth.close();`,
			],
			{ env: { ...process.env, ...env }, encoding: "utf8" },
		);
		expect(seed.status).toBe(0);
		const answer = await ask(realRoot, env);
		expect(answer.error).toBeUndefined();
		// An MCP server's sign-in shares the store but is no model provider.
		expect((answer.result as { providers: string[] }).providers.sort()).toEqual(["anthropic", "github-copilot"]);
	}, 60_000);

	it("counts an agent dir holding only an MCP sign-in as not signed in to any model", async () => {
		const agentDir = await fs.mkdtemp(path.join(os.tmpdir(), "momo-accounts-mcp-"));
		tempDirs.push(agentDir);
		// No model key from the developer's environment: only PATH and a private HOME, and no AWS host's instance role.
		const base: Record<string, string | undefined> = {
			PATH: process.env.PATH,
			HOME: agentDir,
			USERPROFILE: agentDir,
		};
		withoutAwsCredentials(base, agentDir);
		const env = { PI_CODING_AGENT_DIR: agentDir, PI_CONFIG_DIR: "omp-config", OMP_PROFILE: "", PI_PROFILE: "" };
		const seed = spawnSync(
			"bun",
			[
				"-e",
				`import { discoverAuthStorage } from ${JSON.stringify(path.join(realRoot, "src", "sdk.ts"))};
import { mcpOAuthCredentialId } from ${JSON.stringify(path.join(realRoot, "src", "mcp", "oauth-flow.ts"))};
const auth = await discoverAuthStorage();
await auth.credentials.set(mcpOAuthCredentialId("https://mcp.example.test/mcp"), { type: "oauth", access: "a", refresh: "r", expires: Date.now() + 3600000 });
auth.close();`,
			],
			{ env: { ...base, ...env }, encoding: "utf8" },
		);
		expect(seed.status, seed.stderr).toBe(0);
		const answer = await ask(realRoot, env, "accounts.signedIn", base);
		expect(answer.error).toBeUndefined();
		expect(answer.result).toEqual({ signedIn: false });
	}, 60_000);
});
