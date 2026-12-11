/**
 * The Settings MCP list and the live-session sync on the installed omp (stock pinned): two scenarios, each a real
 * `omp --mode rpc-ui` with the bridge's MCP module, in a temp HOME and agent dir.
 *
 * 1. A server that answers 401 with an OAuth challenge lists as needing a sign-in, and once another omp of this
 *    computer stored its credential (what a sign-in in another tab does), `mcp_sync` connects it and its tool is
 *    the live session's (the user's report, 21 Oct 2026: signed in, `No such tool: xd://mcp__…` in the session).
 * 2. Servers only Codex's `~/.codex/config.toml` declares list as found in another tool; adopting one makes exactly
 *    that one active, the other stays off, and no other Codex capability (its skills) appears.
 * 3. Two bots' chats share one host server (modes/bots.ts, extensions/mcp-bot-scope.ts): the one its owner allowed
 *    lists and calls it; the other lists it as not allowed and has no tool of it until its owner allows it; once
 *    revoked, a call through the tool the chat already held is refused before it reaches the server.
 * 4. Before any payload reaches a bot chat: a fresh one is held to the scope its spawn carried by the bridge's own
 *    factory (no area loaded), and a restarted one to its journal's as soon as the bots module loads after stock's
 *    boot `session_start`.
 */
import { spawn, spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as http from "node:http";
import type { AddressInfo } from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { newBridgeAddress, removeBridgeAddress } from "./bridge-client";
import { INSTALLED_OMP, OMP_COMMAND, stopOmpDaemon } from "./test-bridge-probe";
import { removeWhenFree } from "./test-folders";

const installed = fs.existsSync(INSTALLED_OMP);
const TOKEN = "good-token-0123456789";

/**
 * Answers stock's streamable HTTP client at /mcp: 401 with an OAuth challenge at once until a request carries the
 * token, then one tool. With `oauth`, it is also its own authorization server (RFC 9728 resource metadata, RFC 8414
 * server metadata, dynamic client registration, an authorize endpoint that approves at once, a token endpoint), so
 * the bridge's real sign-in runs end to end; without it nothing ever signs it in.
 */
function fakeOAuthMcp(oauth = true, toolName = () => "echo"): Promise<{ url: string; close: () => void }> {
	const server = http.createServer((req, res) => {
		let body = "";
		req.on("data", chunk => {
			body += String(chunk);
		});
		req.on("end", () => {
			const origin = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
			const url = new URL(req.url ?? "/", origin);
			const json = (status: number, value: unknown) => {
				res.writeHead(status, { "Content-Type": "application/json" });
				res.end(JSON.stringify(value));
			};
			if (oauth && url.pathname.startsWith("/.well-known/oauth-protected-resource"))
				return json(200, { resource: `${origin}/mcp`, authorization_servers: [origin] });
			if (oauth && url.pathname.startsWith("/.well-known/oauth-authorization-server"))
				return json(200, {
					issuer: origin,
					authorization_endpoint: `${origin}/authorize`,
					token_endpoint: `${origin}/token`,
					registration_endpoint: `${origin}/register`,
					response_types_supported: ["code"],
					grant_types_supported: ["authorization_code", "refresh_token"],
					code_challenge_methods_supported: ["S256"],
					token_endpoint_auth_methods_supported: ["none"],
				});
			if (oauth && url.pathname === "/register")
				return json(201, { client_id: "fake-client", ...(JSON.parse(body || "{}") as object) });
			if (oauth && url.pathname === "/authorize") {
				const back = new URL(url.searchParams.get("redirect_uri") ?? "");
				back.searchParams.set("code", "fake-code");
				back.searchParams.set("state", url.searchParams.get("state") ?? "");
				res.writeHead(302, { Location: back.toString() }).end();
				return;
			}
			if (oauth && url.pathname === "/token")
				return json(200, { access_token: TOKEN, token_type: "Bearer", expires_in: 3600, refresh_token: "refresh" });
			if (!oauth || req.headers.authorization !== `Bearer ${TOKEN}`) {
				res.writeHead(401, {
					"WWW-Authenticate": `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource"`,
					"Content-Type": "application/json",
				});
				res.end(JSON.stringify({ error: "invalid_token" }));
				return;
			}
			if (req.method !== "POST") {
				res.writeHead(405).end();
				return;
			}
			const message = JSON.parse(body) as { id?: number; method: string; params?: { protocolVersion?: string } };
			if (message.id === undefined) {
				res.writeHead(202).end();
				return;
			}
			const result =
				message.method === "initialize"
					? {
							protocolVersion: message.params?.protocolVersion ?? "2025-03-26",
							capabilities: { tools: {} },
							serverInfo: { name: "fake-oauth", version: "1" },
						}
					: message.method === "tools/list"
						? {
								tools: [
									{ name: toolName(), description: "Echo", inputSchema: { type: "object", properties: {} } },
								],
							}
						: {};
			json(200, { jsonrpc: "2.0", id: message.id, result });
		});
	});
	const { promise, resolve } = Promise.withResolvers<{ url: string; close: () => void }>();
	server.listen(0, "127.0.0.1", () => {
		resolve({ url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/mcp`, close: () => server.close() });
	});
	return promise;
}

const STDIO_SERVER = `
const readline = require("node:readline");
readline.createInterface({ input: process.stdin }).on("line", line => {
	const request = JSON.parse(line);
	if (request.id === undefined) return;
	const result = request.method === "initialize"
		? { protocolVersion: request.params?.protocolVersion ?? "2024-11-05", capabilities: { tools: {} }, serverInfo: { name: "stdio-probe", version: "1" } }
		: request.method === "tools/list"
			? { tools: [{ name: "ping", description: "Ping", inputSchema: { type: "object", properties: {} } }] }
			: {};
	process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: request.id, result }) + "\\n");
});
`;

/** A plain HTTP MCP server with one tool, `echo`, that keeps the arguments of every call it answers. */
function plainMcp(): Promise<{ url: string; calls: unknown[]; close: () => void }> {
	const calls: unknown[] = [];
	const server = http.createServer((req, res) => {
		let body = "";
		req.on("data", chunk => {
			body += String(chunk);
		});
		req.on("end", () => {
			if (req.method !== "POST") {
				res.writeHead(405).end();
				return;
			}
			const message = JSON.parse(body) as {
				id?: number;
				method: string;
				params?: { protocolVersion?: string; arguments?: unknown };
			};
			if (message.id === undefined) {
				res.writeHead(202).end();
				return;
			}
			let result: unknown = {};
			if (message.method === "initialize")
				result = {
					protocolVersion: message.params?.protocolVersion ?? "2025-03-26",
					capabilities: { tools: {} },
					serverInfo: { name: "shared-probe", version: "1" },
				};
			else if (message.method === "tools/list")
				result = {
					tools: [
						{
							name: "echo",
							description: "Echo",
							inputSchema: { type: "object", properties: { from: { type: "string" } } },
						},
					],
				};
			else if (message.method === "tools/call") {
				calls.push(message.params?.arguments);
				result = { content: [{ type: "text", text: "echoed" }] };
			}
			res.writeHead(200, { "Content-Type": "application/json" });
			res.end(JSON.stringify({ jsonrpc: "2.0", id: message.id, result }));
		});
	});
	const { promise, resolve } = Promise.withResolvers<{ url: string; calls: unknown[]; close: () => void }>();
	server.listen(0, "127.0.0.1", () => {
		resolve({
			url: `http://127.0.0.1:${(server.address() as AddressInfo).port}/mcp`,
			calls,
			close: () => server.close(),
		});
	});
	return promise;
}

/** The live session's view: the bridge's row for `name` and the session's tools that name it. */
const PROBE_HELPERS = `
import { renameSync } from "node:fs";
import { methods as mcp } from "./extensions/mcp";
// The test reads the report as soon as it exists: Bun.write creates the file before it writes it, and on Windows the
// test read it empty (omp-latest 44511132073), so a report appears only whole.
const writeReport = async (file, out) => {
	await Bun.write(file + ".tmp", JSON.stringify(out));
	renameSync(file + ".tmp", file);
};
const until = async (check, ms) => {
	const end = Date.now() + ms;
	while (Date.now() < end) {
		const value = await check();
		if (value) return value;
		await Bun.sleep(100);
	}
	return check();
};
const view = async (env, session, name) => ({
	row: (await mcp.get_mcp_servers({}, env)).servers.find(server => server.name === name),
	tools: session.getEnabledToolNames().filter(tool => tool.includes(name)),
});
`;

function signInProbe(report: string, go: string): string {
	return `${PROBE_HELPERS}
export default function (pi) {
	pi.on("session_start", async (_event, ctx) => {
		const out = {};
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			const env = { pi, session: () => session, context: () => ctx, emit: () => {} };
			await until(async () => (await view(env, session, "fake")).row?.authState === "required", 20_000);
			out.before = await view(env, session, "fake");
			await Bun.write(${JSON.stringify(`${report}.ready`)}, "1");
			await until(() => Bun.file(${JSON.stringify(go)}).exists(), 60_000);
			out.sync = await mcp.mcp_sync({ names: ["fake"] }, env);
			out.synced = await view(env, session, "fake");
			await until(async () => (await view(env, session, "fake")).row?.status === "connected", 15_000);
			out.after = await view(env, session, "fake");
			await Bun.write(${JSON.stringify(`${report}.changed`)}, "1");
			out.test = await mcp.mcp_test({ name: "fake" }, env);
		} catch (error) {
			out.error = error.stack ?? String(error);
		}
		await writeReport(${JSON.stringify(report)}, out);
	});
}
`;
}

/**
 * The real add and sign-in paths: `mcp_add` of a server that answers 401 at once, then `mcp_reauth` while another
 * server still refuses. The open_url frame the flow emits is followed as a browser would.
 */
function addAndSignInProbe(report: string, url: string, add = true): string {
	return `${PROBE_HELPERS}
export default function (pi) {
	pi.on("session_start", async (_event, ctx) => {
		const out = { opened: 0 };
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			const emit = frame => {
				if (frame.method !== "open_url") return;
				out.opened++;
				void fetch(frame.url, { redirect: "follow" }).catch(error => { out.browser = String(error); });
			};
			const env = { pi, session: () => session, context: () => ctx, emit };
			if (${add}) {
				// Added once stock's startup connect has answered (\`other\`'s 401), as a person adds one in Settings: while
				// it runs, the omp still has mcp.json open, and on Windows stock's writer then fails its rename over it with
				// EPERM (5 of 5 runs at session_start, none after the wait or 4 s on; macOS renames over an open file).
				await until(async () => (await view(env, session, "other")).row?.lastError, 15_000);
				out.add = await mcp.mcp_add({ name: "fake", scope: "user", config: { transport: "http", url: ${JSON.stringify(url)} } }, env);
				out.added = await until(async () => {
					const { row } = await view(env, session, "fake");
					return row?.lastError ? row : undefined;
				}, 15_000);
			}
			out.reauth = await mcp.mcp_reauth({ name: "fake" }, env);
			// Signed in, and \`other\`'s 401 of the same reload is back (it may land after the reload's window, too).
			await until(async () => {
				const fake = await view(env, session, "fake");
				const other = await view(env, session, "other");
				return fake.row?.status === "connected" && other.row?.lastError !== undefined;
			}, 15_000);
			out.after = { fake: await view(env, session, "fake"), other: await view(env, session, "other") };
		} catch (error) {
			out.error = error.stack ?? String(error);
		}
		await writeReport(${JSON.stringify(report)}, out);
	});
}
`;
}

/**
 * Two sign-ins nobody finishes in the browser: one whose paste-back dialog the person dismisses, one the GUI cancels
 * (`mcp_reauth_cancel`) while that dialog is open, which must close the dialog.
 */
function cancelProbe(report: string): string {
	return `${PROBE_HELPERS}
export default function (pi) {
	pi.on("session_start", async () => {
		const out = { opened: 0, asked: 0, dismissedByFlow: false };
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			let mode = "dismiss";
			const ui = {
				notify: () => {},
				input: (_title, _prompt, opts) => {
					out.asked++;
					if (mode === "dismiss") return Bun.sleep(300).then(() => undefined);
					return new Promise(resolve => {
						opts?.signal?.addEventListener("abort", () => {
							out.dismissedByFlow = true;
							resolve(undefined);
						});
					});
				},
			};
			const emit = frame => {
				if (frame.method === "open_url") out.opened++;
			};
			const env = { pi, session: () => session, context: () => ({ ui }), emit };
			await until(async () => (await view(env, session, "fake")).row?.authState === "required", 20_000);
			out.dismissed = await mcp.mcp_reauth({ name: "fake" }, env);
			mode = "hold";
			const pending = mcp.mcp_reauth({ name: "fake" }, env);
			await until(() => out.asked === 2, 10_000);
			out.cancel = await mcp.mcp_reauth_cancel({ name: "fake" }, env);
			out.cancelled = await pending;
			out.after = await view(env, session, "fake");
		} catch (error) {
			out.error = error.stack ?? String(error);
		}
		await writeReport(${JSON.stringify(report)}, out);
	});
}
`;
}

/**
 * One bot's chat on the shared server: `steps` are the scopes main hands it in turn, and after each the chat's view,
 * and a call (`from` names it) through the tool the chat held when the scope was first handed.
 */
function botScopeProbe(
	report: string,
	botId: string,
	steps: Array<{ hostMcp: string[] | null; call?: string }>,
): string {
	return `${PROBE_HELPERS}
import { install, methods as bots } from "./modes/bots";
export default function (pi) {
	install(pi);
	pi.on("session_start", async (_event, ctx) => {
		const out = { steps: [] };
		try {
			// Stock creates its agent.db at start: a second omp of the same fresh agent dir starts once this one is up.
			await Bun.write(${JSON.stringify(`${report}.ready`)}, "1");
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			const env = { pi, session: () => session, context: () => ctx, emit: () => {} };
			await until(async () => (await view(env, session, "shared")).row?.status === "connected", 20_000);
			out.before = await view(env, session, "shared");
			const held = session.getToolByName(out.before.tools[0]);
			const bot = { id: ${JSON.stringify(botId)}, name: ${JSON.stringify(botId)}, folder: session.sessionManager.getCwd(), paused: false, firstRun: false };
			for (const step of ${JSON.stringify(steps)}) {
				await bots["agent_control.bot"]({ bot, items: [], needsYou: [], live: [], hostMcp: step.hostMcp }, env);
				const allowed = step.hostMcp === null || step.hostMcp.includes("shared");
				if (allowed) await until(async () => (await view(env, session, "shared")).row?.status === "connected", 15_000);
				const seen = { view: await view(env, session, "shared"), own: session.getToolByName(out.before.tools[0]) !== undefined };
				if (step.call) {
					const tool = held ?? session.getToolByName(out.before.tools[0]);
					try {
						const result = await tool.execute("probe-" + step.call, { from: step.call });
						seen.call = { ok: JSON.stringify(result.content) };
					} catch (error) {
						seen.call = { error: String(error?.message ?? error) };
					}
				}
				out.steps.push(seen);
			}
			out.reauth = await mcp.mcp_reauth({ name: "shared" }, env);
			out.synced = await mcp.mcp_sync({}, env);
			out.after = await view(env, session, "shared");
		} catch (error) {
			out.error = error.stack ?? String(error);
		}
		await writeReport(${JSON.stringify(report)}, out);
	});
}
`;
}

/**
 * A bot chat's `shared` tool asked through stock's own `tool_call` hooks before any bot payload: `journal` keeps a
 * payload allowing nothing on the branch and loads the bots module only after stock's boot `session_start` (as the
 * bridge does at first use); otherwise the bridge's factory runs beside this probe with the spawn's scope.
 */
function bootScopeProbe(report: string, journal: boolean): string {
	return `${PROBE_HELPERS}
import { botMcpScope } from "./extensions/mcp-bot-scope";
import { install } from "./modes/bots";
export default function (pi) {
	pi.on("session_start", async () => {
		const out = {};
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			const env = { pi, session: () => session, context: () => ({}), emit: () => {} };
			out.scopeAtStart = botMcpScope();
			if (${journal}) {
				const bot = { id: "bot-j", name: "bot-j", folder: session.sessionManager.getCwd(), paused: false, firstRun: false };
				session.sessionManager.appendCustomEntry("momo.bot", { bot, items: [], needsYou: [], live: [], hostMcp: [] });
			}
			await until(async () => (await view(env, session, "shared")).tools.length > 0, 20_000);
			const tool = (await view(env, session, "shared")).tools[0];
			if (${journal}) install(pi);
			out.scope = botMcpScope();
			out.verdict = await session.extensionRunner.emitToolCall({ type: "tool_call", toolCallId: "probe", toolName: tool, input: { from: "boot" } });
			const check = (toolName, input) => session.extensionRunner.emitToolCall({ type: "tool_call", toolCallId: "file", toolName, input });
			out.local = (await check("write", {path: "skills/helper/SKILL.md", content: "ok"}))?.block ?? false;
			const patch = (...lines) => check("edit", {input: ["*** Begin Patch", ...lines, "*** End Patch"].join("\\n")});
			out.edit = (await patch("*** Add File: skills/example.md", "+ok"))?.block ?? false;
			out.mixed = (await patch("*** Add File: skills/example.md", "+ok", "*** Add File: ../outside.md", "+no"))?.reason;
			out.rename = (await patch("*** Update File: SOUL.md", "*** Move to: ../outside.md", "@@", "-old", "+new"))?.reason;
			out.external = (await check("write", {path: "../outside.md", content: "no"}))?.reason;
			out.read = (await check("read", {path: "../outside.md"}))?.block ?? false;
			out.worker = (await check("momo_session_open", {folder:"../project", item:"1"}))?.block ?? false;
		} catch (error) {
			out.error = error.stack ?? String(error);
		}
		await writeReport(${JSON.stringify(report)}, out);
	});
}
`;
}

/** Another omp of the same agent dir signs in: it stores the credential as the bridge's OAuth flow does. */
function credentialProbe(url: string): string {
	return `
import { mcpOAuthCredentialId } from "@oh-my-pi/pi-coding-agent/mcp/oauth-flow";
export default function (pi) {
	pi.on("session_start", async () => {
		const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
		await session.modelRegistry.authStorage.credentials.set(mcpOAuthCredentialId(${JSON.stringify(url)}), {
			type: "oauth", access: ${JSON.stringify(TOKEN)}, refresh: "refresh", expires: Date.now() + 3_600_000,
		});
		console.error("signed=ok");
	});
}
`;
}

function adoptProbe(report: string): string {
	return `${PROBE_HELPERS}
import { probe } from "./health";
import { loadAllExtensions } from "@oh-my-pi/pi-coding-agent/modes/components/extensions/state-manager";
export default function (pi) {
	pi.on("session_start", async (_event, ctx) => {
		const out = {};
		try {
			const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session;
			const env = { pi, session: () => session, context: () => ctx, emit: () => {} };
			const cwd = session.sessionManager.getCwd();
			const capability = await import("@oh-my-pi/pi-coding-agent/capability");
			out.hasForeignUserHelpers = typeof capability.isUserSourceEnabled === "function";
			out.mcpUnavailable = await probe(env, ["mcp", "mcpToggle", "mcpAdopt", "mcpAdd", "mcpReload"]);
			if (out.hasForeignUserHelpers) {
				out.before = { alpha: await view(env, session, "alpha"), beta: await view(env, session, "beta") };
				out.stockReasons = (await loadAllExtensions(cwd)).filter(item => item.kind === "mcp").map(item => [item.name, item.state, item.disabledReason]);
				out.adopted = await mcp.mcp_action({ name: "alpha", action: "adopt" }, env);
				await until(async () => (await view(env, session, "alpha")).row?.status === "connected", 15_000);
				out.after = { alpha: await view(env, session, "alpha"), beta: await view(env, session, "beta") };
				out.codexOptedIn = capability.isUserSourceEnabled("codex");
				out.skills = session.skills.map(skill => skill.name);
			} else {
				// omp 19.3.0+ dropped foreign ~/ discovery (~/.codex) along with isForeignUserProvider/isUserSourceEnabled,
				// while keeping project-level .codex/config.toml discovery.
				out.homeListed = (await mcp.get_mcp_servers({}, env)).servers.map(server => server.name);
				try {
					await mcp.mcp_action({ name: "alpha", action: "adopt" }, env);
				} catch (error) {
					out.adoptError = { code: error?.code, message: error?.message ?? String(error) };
				}
				await until(async () => (await view(env, session, "proj-codex")).row?.status === "connected", 15_000);
				out.projectBefore = await view(env, session, "proj-codex");
				out.disabled = await mcp.mcp_action({ name: "proj-codex", action: "disable" }, env);
				out.projectDisabled = await view(env, session, "proj-codex");
				out.enabled = await mcp.mcp_action({ name: "proj-codex", action: "enable" }, env);
				await until(async () => (await view(env, session, "proj-codex")).row?.status === "connected", 15_000);
				out.reloaded = await mcp.mcp_reload({}, env);
				out.projectAfter = await view(env, session, "proj-codex");
			}
		} catch (error) {
			out.error = error.stack ?? String(error);
		}
		await writeReport(${JSON.stringify(report)}, out);
	});
}
`;
}

interface Profile {
	root: string;
	home: string;
	agentDir: string;
	project: string;
	bridge: string;
}

const cleanups: Array<() => void | Promise<void>> = [];
afterEach(async () => {
	for (const cleanup of cleanups.splice(0).reverse()) await cleanup();
});

function makeProfile(): Profile {
	const root = fs.mkdtempSync(path.join(os.tmpdir(), "momo-mcp-stock-"));
	fs.chmodSync(root, 0o700);
	const profile = {
		root,
		home: path.join(root, "home"),
		agentDir: path.join(root, "home", ".omp", "agent"),
		project: path.join(root, "project"),
		bridge: path.join(root, "bridge"),
	};
	fs.mkdirSync(profile.agentDir, { recursive: true });
	fs.mkdirSync(profile.project, { recursive: true });
	fs.cpSync(path.resolve("resources/gui-bridge"), profile.bridge, { recursive: true });
	cleanups.push(async () => {
		stopOmpDaemon(path.join(profile.home, ".omp"), ompEnv(profile));
		await removeWhenFree(root);
	});
	return profile;
}

function ompEnv(profile: Profile): Record<string, string | undefined> {
	const env: Record<string, string | undefined> = {
		...process.env,
		HOME: profile.home,
		USERPROFILE: profile.home,
		PI_CODING_AGENT_DIR: profile.agentDir,
		PI_CONFIG_DIR: ".omp",
		OMP_DAEMON_DIR: path.join(profile.root, "daemon"),
		OMP_DAEMON_TCP: undefined,
		OMP_PROFILE: "",
		PI_PROFILE: "",
		OPENAI_API_KEY: "probe-not-a-real-key",
	};
	for (const key of ["ANTHROPIC_API_KEY", "ANTHROPIC_OAUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN", "CLAUDE_CONFIG_DIR"])
		delete env[key];
	return env;
}

/** A live `omp --mode rpc-ui` with `extension`, until `report` is written. */
async function runLive(
	profile: Profile,
	extension: string,
	report: string,
	during?: () => Promise<void>,
	extra: { before?: string[]; env?: Record<string, string> } = {},
) {
	const file = path.join(profile.bridge, `probe-${path.basename(report)}.ts`);
	fs.writeFileSync(file, extension);
	const child = spawn(
		OMP_COMMAND.file,
		[...OMP_COMMAND.args, "--mode", "rpc-ui", "--no-extensions", "--no-rules", ...(extra.before ?? []), "-e", file],
		{
			cwd: profile.project,
			env: { ...ompEnv(profile), ...extra.env },
			stdio: ["pipe", "pipe", "pipe"],
		},
	);
	let stderr = "";
	child.stderr.on("data", chunk => {
		stderr += String(chunk);
	});
	child.stdout.resume();
	const exited = Promise.withResolvers<void>();
	child.once("close", () => exited.resolve());
	cleanups.push(async () => {
		if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
		await exited.promise;
	});
	const deadline = Date.now() + 110_000;
	const waitFor = async (target: string) => {
		while (!fs.existsSync(target)) {
			if (child.exitCode !== null || stderr.includes("Failed to load extension"))
				throw new Error(`omp exited or refused the probe: ${stderr.slice(-2000)}`);
			if (Date.now() > deadline) throw new Error(`no ${path.basename(target)}: ${stderr.slice(-2000)}`);
			await new Promise(resolve => setTimeout(resolve, 100));
		}
	};
	if (during) {
		await waitFor(`${report}.ready`);
		await during();
	}
	await waitFor(report);
	// Bun.write fills the file in place: a read right after it appears can see it empty ("Unexpected end of JSON input",
	// omp-latest 44492095193 on Windows).
	let out: Record<string, unknown> | undefined;
	while (!out) {
		try {
			out = JSON.parse(fs.readFileSync(report, "utf8")) as Record<string, unknown>;
		} catch (error) {
			if (Date.now() > deadline) throw error;
			await new Promise(resolve => setTimeout(resolve, 100));
		}
	}
	expect(out.error, stderr.slice(-2000)).toBeUndefined();
	return out;
}

describe.skipIf(!installed)("MCP servers on the installed omp", () => {
	it("connects a server another session signed in to and tests its live catalog after it changes", async () => {
		const profile = makeProfile();
		const report = path.join(profile.root, "signin.json");
		const fake = await fakeOAuthMcp(true, () => (fs.existsSync(`${report}.changed`) ? "replacement" : "echo"));
		cleanups.push(fake.close);
		fs.writeFileSync(
			path.join(profile.agentDir, "mcp.json"),
			JSON.stringify({ mcpServers: { fake: { type: "http", url: fake.url } } }),
		);
		const go = path.join(profile.root, "go");
		const out = await runLive(profile, signInProbe(report, go), report, async () => {
			const signer = path.join(profile.bridge, "signer.ts");
			fs.writeFileSync(signer, credentialProbe(fake.url));
			const signed = spawnSync(
				OMP_COMMAND.file,
				[...OMP_COMMAND.args, "--mode", "rpc", "--no-session", "--no-extensions", "--no-rules", "-e", signer],
				{ cwd: profile.project, env: ompEnv(profile), encoding: "utf8", input: "", timeout: 60_000 },
			);
			expect(signed.stderr, signed.stderr.slice(-2000)).toContain("signed=ok");
			fs.writeFileSync(go, "1");
		});
		const before = out.before as { row: Record<string, unknown>; tools: string[] };
		expect(before.row).toMatchObject({ enabled: true, status: "disconnected", authState: "required" });
		expect(String(before.row.lastError)).toContain("401");
		expect(before.tools).toEqual([]);
		expect(out.sync, JSON.stringify({ synced: out.synced, after: out.after })).toMatchObject({
			connected: ["fake"],
			failed: [],
		});
		const after = out.after as { row: Record<string, unknown>; tools: string[] };
		expect(after.row).toMatchObject({ status: "connected", authState: "authorized", toolCount: 1 });
		expect(after.row.lastError).toBeUndefined();
		expect(after.tools.length).toBeGreaterThan(0);
		expect(out.test).toEqual({ ok: true, toolNames: ["replacement"], toolCount: 1 });
	}, 150_000);

	it("adds a server that answers 401 at once and signs in to it while another server still refuses", async () => {
		const profile = makeProfile();
		const fake = await fakeOAuthMcp();
		const other = await fakeOAuthMcp(false);
		cleanups.push(fake.close, other.close);
		fs.writeFileSync(
			path.join(profile.agentDir, "mcp.json"),
			JSON.stringify({ mcpServers: { other: { type: "http", url: other.url } } }),
		);
		const report = path.join(profile.root, "add-signin.json");
		const out = await runLive(profile, addAndSignInProbe(report, fake.url), report);
		// The add is saved and answered, the 401 is the server's state, not a failed add. Stock's reload waits for a
		// server only inside its startup window (250 ms, `OMP_MCP_STARTUP_TIMEOUT_MS`): a 401 that comes back later is
		// in neither the add's `warning` nor its row, so on a busy machine the row reads the 401 a moment after the add.
		expect(out.add).toMatchObject({ added: true, server: { name: "fake", enabled: true } });
		const added = out.added as Record<string, unknown> | undefined;
		expect(added).toMatchObject({ authState: "required" });
		expect(String(added?.lastError)).toContain("401");
		// The sign-in succeeds although `other` still fails to connect in the same reload.
		expect(out.reauth).toEqual({ ok: true });
		expect(out.opened).toBe(1);
		type View = { row: Record<string, unknown>; tools: string[] };
		const after = out.after as { fake: View; other: View };
		expect(after.fake.row).toMatchObject({ status: "connected", authState: "authorized", toolCount: 1 });
		expect(after.fake.tools.length).toBeGreaterThan(0);
		expect(after.other.row).toMatchObject({ status: "disconnected", authState: "required" });
	}, 150_000);

	it("ends a sign-in the person dismisses or the GUI cancels, and closes its paste-back dialog", async () => {
		const profile = makeProfile();
		const fake = await fakeOAuthMcp();
		cleanups.push(fake.close);
		fs.writeFileSync(
			path.join(profile.agentDir, "mcp.json"),
			JSON.stringify({ mcpServers: { fake: { type: "http", url: fake.url } } }),
		);
		const report = path.join(profile.root, "cancel.json");
		const out = await runLive(profile, cancelProbe(report), report);
		expect(out.error).toBeUndefined();
		expect(out.opened).toBe(2);
		expect(out.dismissed).toEqual({ ok: false, error: "cancelled" });
		expect(out.cancel).toEqual({ cancelled: true });
		expect(out.cancelled).toEqual({ ok: false, error: "cancelled" });
		expect(out.dismissedByFlow).toBe(true);
		expect((out.after as { row: Record<string, unknown> }).row).toMatchObject({ authState: "required" });
	}, 150_000);

	it("signs a server in over a stale bearer header the config carries", async () => {
		const profile = makeProfile();
		const fake = await fakeOAuthMcp();
		cleanups.push(fake.close);
		const config = path.join(profile.agentDir, "mcp.json");
		fs.writeFileSync(
			config,
			JSON.stringify({
				mcpServers: { fake: { type: "http", url: fake.url, headers: { Authorization: "Bearer stale-token" } } },
			}),
		);
		const report = path.join(profile.root, "stale-bearer.json");
		const out = await runLive(profile, addAndSignInProbe(report, fake.url, false), report);
		expect(out.error).toBeUndefined();
		expect(out.reauth).toEqual({ ok: true });
		// While the header stays, stock never reads the fresh credential: the next omp would send the stale bearer.
		const saved = JSON.parse(fs.readFileSync(config, "utf8")).mcpServers.fake as {
			headers?: Record<string, string>;
			auth?: { type?: string };
		};
		expect(saved.headers?.Authorization).toBeUndefined();
		expect(saved.auth).toMatchObject({ type: "oauth" });
	}, 150_000);

	it("uses one server Codex declares without reading the rest of Codex's config", async () => {
		const profile = makeProfile();
		const server = path.join(profile.root, "stdio-server.cjs");
		fs.writeFileSync(server, STDIO_SERVER);
		const codex = path.join(profile.home, ".codex");
		fs.mkdirSync(path.join(codex, "skills", "codex-only-skill"), { recursive: true });
		fs.writeFileSync(
			path.join(codex, "skills", "codex-only-skill", "SKILL.md"),
			"---\nname: codex-only-skill\ndescription: Only Codex reads this\n---\nBody.\n",
		);
		// Distinct args: stock folds two servers with the same command line into one (equivalence dedupe).
		const toml = (name: string) =>
			`[mcp_servers.${name}]\ncommand = ${JSON.stringify(process.execPath)}\nargs = [${JSON.stringify(server)}, ${JSON.stringify(name)}]\n`;
		fs.writeFileSync(path.join(codex, "config.toml"), `${toml("alpha")}\n${toml("beta")}`);
		const projectCodex = path.join(profile.project, ".codex");
		fs.mkdirSync(projectCodex, { recursive: true });
		fs.writeFileSync(path.join(projectCodex, "config.toml"), toml("proj-codex"));
		const report = path.join(profile.root, "adopt.json");
		const out = await runLive(profile, adoptProbe(report), report);

		expect(out.mcpUnavailable).toEqual([]);
		type View = { row: Record<string, unknown>; tools: string[] };
		if (out.hasForeignUserHelpers) {
			const before = out.before as { alpha: View; beta: View };
			for (const view of [before.alpha, before.beta]) {
				expect(view.row).toMatchObject({ enabled: false, offReason: { kind: "otherTool", provider: "codex" } });
			}
			const tool = (before.alpha.row.offReason as { tool: string }).tool;
			// Stock's dashboard says the same of both: a foreign `~/` config not opted in.
			expect(out.stockReasons).toEqual(
				expect.arrayContaining([
					["alpha", "disabled", "user-opt-in"],
					["beta", "disabled", "user-opt-in"],
				]),
			);
			expect(out.adopted).toMatchObject({ name: "alpha", action: "adopt", from: tool });

			const after = out.after as { alpha: View; beta: View };
			expect(after.alpha.row).toMatchObject({
				enabled: true,
				status: "connected",
				toolCount: 1,
				scope: "user",
				alsoIn: tool,
			});
			expect(after.alpha.row.offReason).toBeUndefined();
			expect(after.alpha.tools.length).toBeGreaterThan(0);
			expect(after.beta.row).toMatchObject({
				enabled: false,
				status: "disconnected",
				offReason: { kind: "otherTool" },
			});
			expect(after.beta.tools).toEqual([]);

			const written = JSON.parse(fs.readFileSync(path.join(profile.agentDir, "mcp.json"), "utf8")) as {
				mcpServers: Record<string, Record<string, unknown>>;
			};
			expect(Object.keys(written.mcpServers)).toEqual(["alpha"]);
			expect(written.mcpServers.alpha).toMatchObject({
				type: "stdio",
				command: process.execPath,
				args: [server, "alpha"],
			});
			expect(written.mcpServers.alpha.enabled).toBeUndefined();
			expect(out.codexOptedIn).toBe(false);
			expect(out.skills).not.toContain("codex-only-skill");
		} else {
			// omp 19.3.0+ stopped reading ~/.codex while keeping project-level .codex/config.toml.
			expect(out.homeListed).toEqual(["proj-codex"]);
			expect(out.adoptError).toEqual({
				message:
					"Importing MCP servers from other tools' user configs is not supported on this omp version; add the server directly to omp's MCP config instead.",
			});
			expect((out.projectBefore as View).row).toMatchObject({
				name: "proj-codex",
				enabled: true,
				status: "connected",
				toolCount: 1,
			});
			expect(out.disabled).toMatchObject({ name: "proj-codex", action: "disable", status: "disconnected" });
			expect((out.projectDisabled as View).row).toMatchObject({
				enabled: false,
				offReason: { kind: "disabled" },
			});
			expect(out.enabled).toMatchObject({ name: "proj-codex", action: "enable" });
			expect((out.reloaded as { servers: Array<{ name: string }> }).servers.map(s => s.name)).toContain(
				"proj-codex",
			);
			expect((out.projectAfter as View).row).toMatchObject({
				name: "proj-codex",
				enabled: true,
				status: "connected",
				toolCount: 1,
			});
		}
	}, 150_000);

	it("holds two bots' chats on one shared server to what each owner allowed, a revocation refused at once", async () => {
		const profile = makeProfile();
		const shared = await plainMcp();
		cleanups.push(shared.close);
		fs.writeFileSync(
			path.join(profile.agentDir, "mcp.json"),
			JSON.stringify({ mcpServers: { shared: { type: "http", url: shared.url } } }),
		);
		const reportA = path.join(profile.root, "bot-a.json");
		const reportB = path.join(profile.root, "bot-b.json");
		// Both chats run at once; the second starts once the first omp is up (stock's agent.db is made at start).
		let second: Promise<Record<string, unknown>> | undefined;
		const a = await runLive(
			profile,
			botScopeProbe(reportA, "bot-a", [
				{ hostMcp: ["shared"], call: "a-allowed" },
				{ hostMcp: [], call: "a-revoked" },
			]),
			reportA,
			async () => {
				second = runLive(
					profile,
					botScopeProbe(reportB, "bot-b", [
						{ hostMcp: ["other"] },
						{ hostMcp: ["shared", "other"], call: "b-allowed" },
					]),
					reportB,
				);
				second.catch(() => {});
			},
		);
		const b = await (second ?? Promise.reject(new Error("the second bot chat never started")));
		type Step = {
			view: { row: Record<string, unknown>; tools: string[] };
			own: boolean;
			call?: { ok?: string; error?: string };
		};
		const [aAllowed, aRevoked] = a.steps as Step[];
		const [bNarrowed, bAllowed] = b.steps as Step[];
		// Bot A, allowed: it lists the server with its tool and its call reaches the server.
		expect(aAllowed?.view.row).toMatchObject({ status: "connected", toolCount: 1 });
		expect(aAllowed?.view.row.offReason).toBeUndefined();
		expect(aAllowed?.call?.ok).toContain("echoed");
		// Revoked: gone from its list and its tools, and the tool it still held is refused before the server.
		expect(aRevoked?.view.row).toMatchObject({ status: "disconnected", offReason: { kind: "botScope" } });
		expect(aRevoked?.view.tools).toEqual([]);
		expect(aRevoked?.own).toBe(false);
		expect(aRevoked?.call?.error).toContain("Blocked");
		expect(a.reauth).toMatchObject({ ok: false });
		expect(String((a.reauth as { error: string }).error)).toContain('"shared"');
		// A sync of every server (another tab's change) does not bring it back.
		expect((a.after as Step["view"]).row).toMatchObject({ status: "disconnected", offReason: { kind: "botScope" } });
		// Bot B, not allowed: listed as not allowed, no tool, until its owner allows it; then its call reaches the server.
		expect(bNarrowed?.view.row).toMatchObject({ status: "disconnected", offReason: { kind: "botScope" } });
		expect(bNarrowed?.own).toBe(false);
		expect(bAllowed?.view.row).toMatchObject({ status: "connected", toolCount: 1 });
		expect(bAllowed?.call?.ok).toContain("echoed");
		expect((b.after as Step["view"]).row).toMatchObject({ status: "connected" });
		// The server answered exactly the two allowed calls.
		expect(shared.calls).toEqual(expect.arrayContaining([{ from: "a-allowed" }, { from: "b-allowed" }]));
		expect(shared.calls).toHaveLength(2);
	}, 150_000);

	it("holds a bot chat to its scope before any payload: a fresh one from its spawn, a restarted one from its journal", async () => {
		const profile = makeProfile();
		const shared = await plainMcp();
		cleanups.push(shared.close);
		fs.writeFileSync(
			path.join(profile.agentDir, "mcp.json"),
			JSON.stringify({ mcpServers: { shared: { type: "http", url: shared.url } } }),
		);
		type Boot = {
			edit: boolean;
			mixed?: string;
			rename?: string;
			local: boolean;
			external?: string;
			read: boolean;
			worker: boolean;
			scopeAtStart: unknown;
			scope: unknown;
			verdict?: { block?: boolean; reason?: string };
		};
		// Fresh: the bridge's factory with the spawn's scope, no area loaded (nothing connected, no prompt).
		const address = newBridgeAddress();
		cleanups.push(() => removeBridgeAddress(address));
		const seeded = path.join(profile.root, "boot-seed.json");
		const fresh = (await runLive(profile, bootScopeProbe(seeded, false), seeded, undefined, {
			before: ["-e", path.join(profile.bridge, "index.ts")],
			env: { MOMO_BRIDGE: address, MOMO_BOT_HOST_MCP: "[]", PI_EDIT_VARIANT: "apply_patch" },
		})) as Boot;
		// Stock's own hooks refuse it: the bridge's factory set the scope and its guard (each extension is its own module
		// graph, so this probe's copy of the scope module stays unset).
		expect(fresh.verdict, JSON.stringify(fresh)).toMatchObject({ block: true });
		expect(fresh.verdict?.reason).toContain('"shared"');
		// Restarted: no spawn scope; the bots module loads after the boot session_start, on a journaled branch.
		const journaled = path.join(profile.root, "boot-journal.json");
		const restarted = (await runLive(profile, bootScopeProbe(journaled, true), journaled, undefined, {
			env: { PI_EDIT_VARIANT: "apply_patch" },
		})) as Boot;
		expect(restarted.scopeAtStart).toBeNull();
		expect(restarted.scope).toEqual([]);
		expect(restarted.verdict, JSON.stringify(restarted)).toMatchObject({ block: true });
		expect(restarted.verdict?.reason).toContain('"shared"');
		for (const chat of [fresh, restarted]) {
			expect(chat, JSON.stringify(chat)).toMatchObject({ local: false, edit: false, read: false, worker: false });
			expect(chat.mixed).toEqual(chat.external);
			expect(chat.rename).toEqual(chat.external);
			expect(chat.external).toContain("momo_item으로 등록하고 momo_session_open");
		}
		expect(shared.calls).toEqual([]);
	}, 150_000);
});
