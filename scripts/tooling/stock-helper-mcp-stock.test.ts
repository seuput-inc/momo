/**
 * MCP without a session (resources/gui-bridge/stock-helper/mcp.ts): what a tab on another backend (Claude Code, Codex
 * CLI, Antigravity, a direct API) runs to add a remote server and sign in to it, on the installed stock omp.
 *
 * The fake is shaped like Mobbin's (`https://api.mobbin.com/mcp`, 9 Dec 2026): the MCP endpoint answers 401 with a
 * JSON body that says "Authorization header" and `WWW-Authenticate: Bearer resource_metadata="…/oauth-protected-
 * resource/mcp"` (path-inserted RFC 9728 metadata, nothing at the origin root), and the authorization server is
 * another origin with an issuer path (`…/auth/v1`, Supabase) whose metadata sits at the RFC 8414 path-inserted URL.
 * It registers clients dynamically, checks PKCE S256 and the redirect URI, issues a token that expires at once and
 * refreshes it. The "browser" is an `open`/`xdg-open` on PATH that follows the authorize page to the loopback callback.
 */
import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as http from "node:http";
import type { AddressInfo } from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import { afterEach, describe, expect, it } from "vitest";

const realRoot = path.join(os.homedir(), ".bun", "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent");

const cleanups: Array<() => unknown> = [];
afterEach(async () => {
	for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
});

function listen(handler: http.RequestListener): Promise<{ origin: string }> {
	const server = http.createServer(handler);
	cleanups.push(() => new Promise(resolve => server.close(resolve)));
	return new Promise(resolve =>
		server.listen(0, "127.0.0.1", () =>
			resolve({ origin: `http://127.0.0.1:${(server.address() as AddressInfo).port}` }),
		),
	);
}

function readBody(req: http.IncomingMessage): Promise<string> {
	return new Promise(resolve => {
		let body = "";
		req.on("data", chunk => {
			body += String(chunk);
		});
		req.on("end", () => resolve(body));
	});
}

function json(res: http.ServerResponse, status: number, value: unknown) {
	res.writeHead(status, { "Content-Type": "application/json" });
	res.end(JSON.stringify(value));
}

const base64url = (bytes: Buffer) => bytes.toString("base64url");

/**
 * A Mobbin-shaped resource server and a Supabase-shaped authorization server on another origin. A refreshed token
 * lives `refreshedFor` seconds.
 */
async function fakeMobbin({ refreshedFor = 3600 }: { refreshedFor?: number } = {}) {
	const log = {
		registered: [] as Array<Record<string, unknown>>,
		grants: [] as string[],
		bearers: [] as string[],
		resources: [] as Array<string | null>,
	};
	const clients = new Map<string, string[]>();
	const codes = new Map<string, { challenge: string; redirect: string; client: string }>();
	const tokens = new Set<string>();
	let issued = 0;

	const as = await listen(async (req, res) => {
		const body = await readBody(req);
		const url = new URL(req.url ?? "/", as.origin);
		const issuer = `${as.origin}/auth/v1`;
		if (
			url.pathname === "/.well-known/oauth-authorization-server/auth/v1" ||
			url.pathname === "/auth/v1/.well-known/oauth-authorization-server"
		)
			return json(res, 200, {
				issuer,
				authorization_endpoint: `${issuer}/oauth/authorize`,
				token_endpoint: `${issuer}/oauth/token`,
				registration_endpoint: `${issuer}/oauth/clients/register`,
				scopes_supported: ["openid", "offline_access"],
				response_types_supported: ["code"],
				grant_types_supported: ["authorization_code", "refresh_token"],
				token_endpoint_auth_methods_supported: ["none"],
				code_challenge_methods_supported: ["S256"],
			});
		if (url.pathname === "/auth/v1/oauth/clients/register" && req.method === "POST") {
			const request = JSON.parse(body) as { redirect_uris?: string[] };
			log.registered.push(request);
			if (!request.redirect_uris?.length) return json(res, 400, { error: "invalid_redirect_uri" });
			const client = `client-${clients.size + 1}`;
			clients.set(client, request.redirect_uris);
			return json(res, 201, { client_id: client, token_endpoint_auth_method: "none", ...request });
		}
		if (url.pathname === "/auth/v1/oauth/authorize") {
			const q = url.searchParams;
			const client = q.get("client_id") ?? "";
			const redirect = q.get("redirect_uri") ?? "";
			if (!clients.get(client)?.includes(redirect)) return json(res, 400, { error: "invalid_client" });
			if (q.get("code_challenge_method") !== "S256" || !q.get("code_challenge"))
				return json(res, 400, { error: "invalid_request", error_description: "PKCE required" });
			log.resources.push(q.get("resource"));
			const code = `code-${codes.size + 1}`;
			codes.set(code, { challenge: q.get("code_challenge") ?? "", redirect, client });
			const back = new URL(redirect);
			back.searchParams.set("code", code);
			back.searchParams.set("state", q.get("state") ?? "");
			res.writeHead(302, { Location: back.toString() }).end();
			return;
		}
		if (url.pathname === "/auth/v1/oauth/token" && req.method === "POST") {
			const form = new URLSearchParams(body);
			const grant = form.get("grant_type") ?? "";
			log.grants.push(grant);
			if (grant === "authorization_code") {
				const pending = codes.get(form.get("code") ?? "");
				codes.delete(form.get("code") ?? "");
				const verifier = form.get("code_verifier") ?? "";
				if (
					!pending ||
					pending.redirect !== form.get("redirect_uri") ||
					pending.client !== form.get("client_id") ||
					base64url(createHash("sha256").update(verifier).digest()) !== pending.challenge
				)
					return json(res, 400, { error: "invalid_grant" });
				const access = `access-${++issued}`;
				tokens.add(access);
				// Expires at once: the next use must refresh it.
				return json(res, 200, {
					access_token: access,
					token_type: "bearer",
					expires_in: 1,
					refresh_token: "refresh-1",
				});
			}
			if (grant === "refresh_token" && form.get("refresh_token") === "refresh-1") {
				const access = `access-${++issued}`;
				tokens.add(access);
				return json(res, 200, {
					access_token: access,
					token_type: "bearer",
					expires_in: refreshedFor,
					refresh_token: "refresh-1",
				});
			}
			return json(res, 400, { error: "invalid_grant" });
		}
		json(res, 404, { error: "requested path is invalid" });
	});

	const rs = await listen(async (req, res) => {
		const body = await readBody(req);
		const url = new URL(req.url ?? "/", rs.origin);
		if (url.pathname === "/.well-known/oauth-protected-resource/mcp")
			return json(res, 200, {
				resource: `${rs.origin}/mcp`,
				authorization_servers: [`${as.origin}/auth/v1`],
				scopes_supported: ["openid"],
			});
		if (url.pathname !== "/mcp") return json(res, 404, { error: "not found" });
		const bearer = /^Bearer (.+)$/.exec(req.headers.authorization ?? "")?.[1];
		if (!bearer || !tokens.has(bearer)) {
			res.writeHead(401, {
				"Content-Type": "application/json",
				"WWW-Authenticate": `Bearer resource_metadata="${rs.origin}/.well-known/oauth-protected-resource/mcp"`,
			});
			res.end(
				JSON.stringify({ error: { code: "unauthorized", message: "Missing or invalid Authorization header" } }),
			);
			return;
		}
		log.bearers.push(bearer);
		if (req.method !== "POST") return void res.writeHead(405).end();
		const message = JSON.parse(body) as { id?: number; method: string; params?: { protocolVersion?: string } };
		if (message.id === undefined) return void res.writeHead(202).end();
		const result =
			message.method === "initialize"
				? {
						protocolVersion: message.params?.protocolVersion ?? "2025-03-26",
						capabilities: { tools: {} },
						serverInfo: { name: "fake-mobbin", version: "1" },
					}
				: message.method === "tools/list"
					? {
							tools: [
								{
									name: "search_screens",
									description: "Search",
									inputSchema: { type: "object", properties: {} },
								},
							],
						}
					: {};
		json(res, 200, { jsonrpc: "2.0", id: message.id, result });
	});
	return { url: `${rs.origin}/mcp`, log };
}

/** A stock helper worker on the real omp in a throwaway HOME whose "browser" follows the page it is given. */
async function startWorker() {
	const home = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-mcp-helper-")));
	cleanups.push(() => fs.rm(home, { recursive: true, force: true }));
	const project = path.join(home, "project");
	const bin = path.join(home, "bin");
	await fs.mkdir(path.join(home, "agent"), { recursive: true });
	await fs.mkdir(project, { recursive: true });
	await fs.mkdir(bin, { recursive: true });
	const opened = path.join(home, "opened.log");
	const browser = `#!/bin/sh\necho "$1" >> "${opened}"\nexec curl -sL -o /dev/null "$1"\n`;
	for (const name of ["open", "xdg-open"]) await fs.writeFile(path.join(bin, name), browser, { mode: 0o755 });
	const child: ChildProcessWithoutNullStreams = spawn(
		"bun",
		[path.resolve("resources/gui-bridge/stock-helper/host.ts"), "stock"],
		{
			stdio: ["pipe", "pipe", "pipe"],
			env: {
				...process.env,
				PATH: `${bin}${path.delimiter}${process.env.PATH ?? ""}`,
				HOME: home,
				USERPROFILE: home,
				PI_CODING_AGENT_DIR: path.join(home, "agent"),
				PI_CONFIG_DIR: ".omp-config",
				PI_NOTIFICATIONS: "off",
				OMP_PROFILE: "",
				PI_PROFILE: "",
				XDG_CONFIG_HOME: "",
				XDG_DATA_HOME: "",
				XDG_STATE_HOME: "",
				XDG_CACHE_HOME: path.join(home, ".cache"),
				OMP_PACKAGE_ROOT: realRoot,
			},
		},
	);
	cleanups.push(() => child.kill());
	let stderr = "";
	child.stderr.on("data", chunk => {
		stderr += String(chunk);
	});
	const waiting = new Map<number, (answer: { result?: unknown; error?: string }) => void>();
	createInterface({ input: child.stdout }).on("line", line => {
		const answer = JSON.parse(line) as { id: number; result?: unknown; error?: string };
		waiting.get(answer.id)?.(answer);
		waiting.delete(answer.id);
	});
	let sequence = 0;
	const ask = <T>(method: string, params: Record<string, unknown>): Promise<T> => {
		const id = ++sequence;
		const { promise, resolve, reject } = Promise.withResolvers<T>();
		waiting.set(id, answer =>
			answer.error !== undefined
				? reject(new Error(`${answer.error}\n${stderr.slice(-2000)}`))
				: resolve(answer.result as T),
		);
		child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
		return promise;
	};
	return { ask, home, project, opened };
}

type Row = {
	name: string;
	authState?: string;
	authed?: boolean;
	enabled: boolean;
	status?: string;
	toolCount?: number;
	lastError?: string;
};

/**
 * The credential rows stock wrote to `agent.db`, as `agent::user_mcp` (native/momo/crates/agent/src/agent/user_mcp.rs)
 * reads them: `provider = 'mcp_oauth:profile:<profile>:<url>'`, `credential_type = 'oauth'`, no `disabled_cause`, an
 * unsealed `data` (no `salt`, or no `salt` column at all on omp 19.2.0) holding `access` and a numeric `expires`.
 */
function credentialRows(home: string) {
	const db = new DatabaseSync(path.join(home, "agent", "agent.db"), { readOnly: true });
	try {
		// omp 19.2.0's table has no `salt` column (its rows are never sealed); `user_mcp` reads it as NULL then too.
		const hasSalt =
			db.prepare("SELECT 1 FROM pragma_table_info('auth_credentials') WHERE name = 'salt'").get() !== undefined;
		return db
			.prepare(
				`SELECT provider, credential_type AS type, data, ${hasSalt ? "salt" : "NULL AS salt"}, disabled_cause AS disabled FROM auth_credentials WHERE provider LIKE 'mcp_oauth:%' ORDER BY id`,
			)
			.all() as Array<{
			provider: string;
			type: string;
			data: string;
			salt: string | null;
			disabled: string | null;
		}>;
	} finally {
		db.close();
	}
}

describe.skipIf(!existsSync(path.join(realRoot, "package.json")) || process.platform === "win32")(
	"MCP without a session on the installed omp",
	() => {
		it("lists newly added servers, respects bot access, and can turn one back on without a live bridge", async () => {
			const { ask, project: cwd } = await startWorker();
			const list = async (hostMcp?: string[]) =>
				(await ask<{ servers: Row[] }>("folder.mcpServers", { cwd, hostMcp })).servers.find(
					row => row.name === "docs",
				);
			expect(await list()).toBeUndefined();
			const server = { cwd, name: "docs", scope: "user" };
			await ask("mcp.add", { ...server, config: { transport: "stdio", command: "example-docs" } });
			expect(await list(["docs"])).toMatchObject({ enabled: true, scope: "user" });
			expect(await list([])).toMatchObject({ enabled: false, offReason: { kind: "botScope" } });
			for (const method of ["mcp.test", "mcp.signIn"]) {
				expect(await ask(method, { ...server, hostMcp: [] })).toMatchObject({
					ok: false,
					error: expect.stringContaining("Blocked"),
				});
			}
			await expect(ask("mcp.action", { ...server, action: "reconnect", hostMcp: [] })).rejects.toThrow("Blocked");
			await ask("mcp.action", { ...server, action: "disable" });
			expect(await list()).toMatchObject({ enabled: false, offReason: { kind: "disabled" } });
			await ask("mcp.action", { ...server, action: "enable" });
			expect(await list()).toMatchObject({ enabled: true });
			await ask("mcp.action", { ...server, action: "remove" });
			expect(await list()).toBeUndefined();
		});

		it("adopts only the chosen external server and never lists its credentials", async () => {
			const { ask, home, project: cwd } = await startWorker();
			await fs.mkdir(path.join(home, ".codex"), { recursive: true });
			await fs.writeFile(
				path.join(home, ".codex", "config.toml"),
				'[mcp_servers.docs]\ncommand="docs"\nargs=["--local"]\nenv_vars=["DOCS_KEY"]\n',
			);
			await fs.writeFile(
				path.join(home, ".claude.json"),
				JSON.stringify({ mcpServers: { chat: { command: "chat", env: { CHAT_KEY: "private-value" } } } }),
			);
			const list = async () => (await ask<{ servers: Row[] }>("folder.mcpServers", { cwd })).servers;
			const before = await list();
			expect(before).toEqual(
				expect.arrayContaining([
					expect.objectContaining({
						name: "docs",
						offReason: expect.objectContaining({ kind: "otherTool", tool: "Codex" }),
					}),
					expect.objectContaining({ name: "chat", enabled: false }),
				]),
			);
			expect(JSON.stringify(before)).not.toContain("private-value");
			await expect(ask("mcp.action", { cwd, name: "docs", action: "adopt", hostMcp: [] })).rejects.toThrow(
				"Blocked",
			);
			await ask("mcp.action", { cwd, name: "docs", action: "adopt" });
			const saved = JSON.parse(await fs.readFile(path.join(home, "agent", "mcp.json"), "utf8"));
			expect(Object.keys(saved.mcpServers)).toEqual(["docs"]);
			expect(saved.mcpServers.docs.env.DOCS_KEY).toBe(`\${DOCS_KEY}`);
			const rows = await list();
			expect(rows.filter(row => row.name === "docs")).toHaveLength(1);
			expect(rows.find(row => row.name === "docs")).toMatchObject({ enabled: true, scope: "user", alsoIn: "Codex" });
		});
		it("updates one existing server in place, preserving masked secrets only for the same target", async () => {
			const { ask, home, project: cwd } = await startWorker();
			const server = { cwd, name: "local", scope: "user" };
			const config = {
				transport: "stdio",
				command: "docs",
				args: ["--token", "private-argument"],
				env: { KEY: "private-value" },
			};
			await ask("mcp.add", { ...server, config });
			const listing = await ask<{ servers: { edit: typeof config }[] }>("folder.mcpServers", { cwd });
			expect(JSON.stringify(listing)).not.toContain("private-value");
			expect(JSON.stringify(listing)).not.toContain("private-argument");
			const edit = { ...listing.servers[0].edit, transport: "stdio", edit: true };
			await ask("mcp.add", { ...server, config: edit });
			const read = async () =>
				JSON.parse(await fs.readFile(path.join(home, "agent", "mcp.json"), "utf8")).mcpServers.local;
			expect((await read()).env.KEY).toBe("private-value");
			expect((await read()).args).toEqual(["--token", "private-argument"]);
			await expect(ask("mcp.add", { ...server, config: { ...edit, command: "other" } })).rejects.toThrow("Re-enter");
			await ask("mcp.add", { ...server, config: { ...edit, command: "other", args: ["--local"], env: {} } });
			expect(await read()).toEqual({ type: "stdio", command: "other", args: ["--local"], env: {} });
		});
		it("keeps project servers visible without probing them when project config is off", async () => {
			const { ask, home, project: cwd } = await startWorker();
			await fs.writeFile(path.join(home, "agent", "config.yml"), "mcp:\n  enableProjectConfig: false\n");
			const server = { cwd, name: "project-docs", scope: "project" };
			await ask("mcp.add", { ...server, config: { transport: "stdio", command: "example-docs" } });
			const list = await ask<{ servers: Row[] }>("folder.mcpServers", { cwd });
			expect(list.servers.find(row => row.name === server.name)).toMatchObject({
				enabled: false,
				offReason: { kind: "projectConfigOff" },
			});
			expect(await ask("mcp.test", server)).toMatchObject({
				ok: false,
				error: expect.stringContaining("not found"),
			});
		});

		it("adds a Mobbin-shaped server, signs in through DCR and PKCE, lists its tools and refreshes the token", async () => {
			const mobbin = await fakeMobbin();
			const { ask, home, project, opened } = await startWorker();

			const added = await ask<{ added: boolean; server: Row }>("mcp.add", {
				cwd: project,
				name: "mobbin",
				scope: "user",
				config: { transport: "http", url: mobbin.url },
			});
			expect(added).toMatchObject({ added: true, server: { name: "mobbin", enabled: true, authState: "required" } });
			const config = JSON.parse(await fs.readFile(path.join(home, "agent", "mcp.json"), "utf8"));
			expect(config.mcpServers.mobbin).toMatchObject({ type: "http", url: mobbin.url });

			const before = await ask<{ servers: Row[] }>("folder.mcpServers", { cwd: project });
			expect(before.servers.find(row => row.name === "mobbin")).toMatchObject({
				authState: "required",
				authed: false,
			});
			expect(await ask("mcp.test", { cwd: project, name: "mobbin" })).toMatchObject({ ok: false });

			// #186: the sign-in tests the server at once with the stored token (the first one expired at once, so stock's
			// own handling refreshes it first), and says it connects with its tools.
			expect(await ask("mcp.signIn", { cwd: project, name: "mobbin" })).toEqual({
				ok: true,
				connected: true,
				toolCount: 1,
			});
			// The page went to the browser once, registered one public client with a loopback redirect, for the resource.
			expect((await fs.readFile(opened, "utf8")).trim().split("\n")).toHaveLength(1);
			expect(mobbin.log.registered).toHaveLength(1);
			expect(mobbin.log.registered[0]).toMatchObject({ token_endpoint_auth_method: "none" });
			expect(String((mobbin.log.registered[0].redirect_uris as string[])[0])).toMatch(
				/^http:\/\/(?:localhost|127\.0\.0\.1):\d+\//,
			);
			expect(mobbin.log.resources).toEqual([mobbin.url]);
			expect(mobbin.log.grants).toEqual(["authorization_code", "refresh_token"]);
			// The row a Claude Code, Codex or Antigravity tab's launch reads (`agent::user_mcp`), keyed and shaped as it
			// looks it up; its Rust test (`a_credential_row_as_stock_writes_it_signs_in_every_backend`) holds the same row.
			const rows = credentialRows(home);
			expect(rows).toHaveLength(1);
			expect(rows[0]).toMatchObject({
				provider: `mcp_oauth:profile:default:${mobbin.url}`,
				type: "oauth",
				salt: null,
				disabled: null,
			});
			const data = JSON.parse(rows[0].data) as Record<string, unknown>;
			expect(data).toMatchObject({ access: "access-2", refresh: "refresh-1" });
			expect(typeof data.expires).toBe("number");
			expect(Object.keys(data).sort()).toEqual(
				expect.arrayContaining(["access", "clientId", "expires", "refresh", "tokenUrl"]),
			);
			// The listing shows the live test's result, not `disconnected, 0 tools`.
			const signedIn = await ask<{ servers: Row[] }>("folder.mcpServers", { cwd: project });
			expect(signedIn.servers.find(row => row.name === "mobbin")).toMatchObject({
				authState: "authorized",
				status: "connected",
				toolCount: 1,
				toolNames: ["search_screens"],
			});
			// Stock keeps the credential by the server's url (agent.db): the config entry stays as it was added.
			const saved = JSON.parse(await fs.readFile(path.join(home, "agent", "mcp.json"), "utf8"));
			expect(saved.mcpServers.mobbin).toMatchObject({ type: "http", url: mobbin.url });

			// The refreshed token is good for an hour: the live test uses it as it is.
			const tested = await ask("mcp.test", { cwd: project, name: "mobbin" });
			expect(tested).toEqual({ ok: true, toolNames: ["search_screens"], toolCount: 1 });
			expect(mobbin.log.grants).toEqual(["authorization_code", "refresh_token"]);
			expect(mobbin.log.bearers.length).toBeGreaterThan(0);
			expect(new Set(mobbin.log.bearers)).toEqual(new Set(["access-2"]));

			const after = await ask<{ servers: Row[] }>("folder.mcpServers", { cwd: project });
			expect(after.servers.find(row => row.name === "mobbin")).toMatchObject({
				authState: "authorized",
				authed: true,
				status: "connected",
				toolCount: 1,
			});
			// Nothing runs out within five minutes: `mcp.refresh` leaves the token as it is.
			expect(await ask("mcp.refresh", { cwd: project })).toEqual({ refreshed: [] });
			expect(mobbin.log.grants).toEqual(["authorization_code", "refresh_token"]);
		}, 120_000);

		it("refreshes a sign-in that runs out soon for a tab no omp session refreshes it for (#186)", async () => {
			// Every refreshed token lives a minute: inside `mcp.refresh`'s lead, so each pass refreshes it again.
			const mobbin = await fakeMobbin({ refreshedFor: 60 });
			const { ask, home, project } = await startWorker();
			await ask("mcp.add", {
				cwd: project,
				name: "mobbin",
				scope: "user",
				config: { transport: "http", url: mobbin.url },
			});
			expect(await ask("mcp.signIn", { cwd: project, name: "mobbin" })).toMatchObject({ ok: true, connected: true });
			const before = JSON.parse(credentialRows(home)[0].data) as { access: string; expires: number };

			expect(await ask("mcp.refresh", { cwd: project })).toEqual({ refreshed: ["mobbin"] });
			const after = JSON.parse(credentialRows(home)[0].data) as { access: string; expires: number };
			expect(after.access).not.toBe(before.access);
			expect(after.expires).toBeGreaterThanOrEqual(before.expires);
			expect(mobbin.log.grants.filter(grant => grant === "refresh_token")).toHaveLength(2);
			// Still one row under the same key: a launch finds the fresh token where it found the old one.
			expect(credentialRows(home).map(row => row.provider)).toEqual([`mcp_oauth:profile:default:${mobbin.url}`]);
		}, 120_000);

		it("answers one sign-in at a time, ends one the GUI cancels, and refuses an unknown server", async () => {
			const mobbin = await fakeMobbin();
			const { ask, project, home } = await startWorker();
			// A "browser" that never comes back: the sign-in waits for the person.
			await fs.writeFile(path.join(home, "bin", "open"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
			await fs.writeFile(path.join(home, "bin", "xdg-open"), "#!/bin/sh\nexit 0\n", { mode: 0o755 });
			await ask("mcp.add", {
				cwd: project,
				name: "mobbin",
				scope: "user",
				config: { transport: "http", url: mobbin.url },
			});

			const pending = ask("mcp.signIn", { cwd: project, name: "mobbin" });
			// Waits for the authorize request to be built (the client registered) before the second claim and the cancel.
			const deadline = Date.now() + 30_000;
			while (mobbin.log.registered.length === 0 && Date.now() < deadline)
				await new Promise(resolve => setTimeout(resolve, 50));
			expect(await ask("mcp.signIn", { cwd: project, name: "other" })).toEqual({ busy: "mobbin" });
			expect(await ask("mcp.signInCancel", { name: "other" })).toEqual({ cancelled: false });
			expect(await ask("mcp.signInCancel", { name: "mobbin" })).toEqual({ cancelled: true });
			expect(await pending).toEqual({ ok: false, error: "cancelled" });

			expect(await ask("mcp.signIn", { cwd: project, name: "missing" })).toEqual({
				ok: false,
				error: 'Server "missing" not found.',
			});
		}, 120_000);
	},
);
