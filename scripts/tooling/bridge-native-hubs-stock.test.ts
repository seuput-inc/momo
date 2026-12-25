import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, readFile, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { expect, it, vi } from "vitest";
import { loadMomoMcp, momoRoot } from "../../resources/gui-bridge/extensions/mcp-projection";
import { toolSource } from "../../resources/gui-bridge/tool-presentation";
import { GuiBridgeClient, newBridgeAddress, removeBridgeAddress } from "./bridge-client";
import { INSTALLED_OMP, OMP_COMMAND, stockFixtureEnv, stopOmpDaemon } from "./test-bridge-probe";
import { removeWhenFree } from "./test-folders";

it("distinguishes a grouped MCP command from an extension registered with the same prefix", () => {
	const session = {
		hasBuiltInTool: (name: string) => name === "bash",
		getToolByName: (name: string) => (name === "mcp-helper" ? { name } : undefined),
	};
	expect(toolSource(session, "mcp-helper")).toBe("extension");
	expect(toolSource(session, "mcp-docs")).toBe("mcp");
	expect(toolSource(session, "mcp__docs_search")).toBe("mcp");
	expect(toolSource(session, "bash")).toBe("builtin");
});

it("reads a private profile's own Momo folder, not the person's", () => {
	vi.stubEnv("MOMO_TEST_MOMO_HOME", "");
	vi.stubEnv("MOMO_PRIVATE_HOME", join("/", "profile"));
	try {
		expect(momoRoot()).toBe(join("/", "profile", ".momo"));
		vi.stubEnv("MOMO_TEST_MOMO_HOME", join("/", "test"));
		expect(momoRoot()).toBe(join("/", "test", ".momo"));
	} finally {
		vi.unstubAllEnvs();
	}
});

it("uses Momo's user and project precedence, overrides and URL-scoped credentials", async () => {
	const home = await mkdtemp(join(tmpdir(), "momo-mcp-files-"));
	vi.stubEnv("MOMO_TEST_MOMO_HOME", home);
	try {
		const cwd = join(home, "project");
		const user = join(home, ".momo");
		const project = join(cwd, ".momo");
		await mkdir(user);
		await mkdir(project, { recursive: true });
		const url = "https://docs.example/mcp";
		await writeFile(
			join(user, "mcp-auth.json"),
			JSON.stringify({
				[url]: { access: "private" },
				"https://expired.example": { access: "expired", expires: 1 },
			}),
		);
		await writeFile(
			join(user, "mcp.json"),
			JSON.stringify({
				mcpServers: {
					shadowed: { command: "ignored" },
					stale: { url: "https://expired.example" },
					cli: { command: "test", env: { KEY: "!secret" } },
					override: { url, headers: { authorization: "explicit" } },
					needsLogin: { url: "https://other.example", auth: { type: "oauth" } },
					momo: { command: "never" },
					"momo-memory": { command: "never" },
				},
				disabledServers: ["off"],
				enabledServers: ["docs"],
			}),
		);
		await writeFile(
			join(project, "mcp.json"),
			JSON.stringify({
				mcpServers: {
					shadowed: { enabled: false, command: "disabled" },
					off: { command: "never" },
					docs: { url, enabled: false, auth: { type: "oauth" }, headers: { Authorization: "old" } },
				},
			}),
		);
		const { configs } = await loadMomoMcp(cwd, { expand: value => value });
		expect(configs).toEqual({
			docs: { type: "http", url, headers: { Authorization: "Bearer private" } },
			override: { type: "http", url, headers: { authorization: "explicit" } },
		});
		expect((await loadMomoMcp(cwd, { enableProjectConfig: false })).configs.shadowed).toMatchObject({
			command: "ignored",
		});
		await writeFile(
			join(user, "mcp.json"),
			JSON.stringify({ enableProjectConfig: false, mcpServers: { shadowed: { command: "only-global" } } }),
		);
		expect((await loadMomoMcp(cwd)).configs).toEqual({ shadowed: { type: "stdio", command: "only-global" } });
		const redirected = join(home, "redirected");
		const legacy = join(redirected, ".omp");
		await mkdir(legacy, { recursive: true });
		await writeFile(join(legacy, "mcp.json"), JSON.stringify({ mcpServers: { legacy: { command: "never" } } }));
		await symlink(legacy, join(redirected, ".momo"), "junction");
		await writeFile(join(user, "mcp.json"), "{}");
		expect((await loadMomoMcp(redirected)).configs).toEqual({});
	} finally {
		vi.unstubAllEnvs();
		await removeWhenFree(home);
	}
});

it.skipIf(!existsSync(INSTALLED_OMP))(
	"projects only native servers and skills on RPC startup and live sync",
	async () => {
		const home = await mkdtemp(join(tmpdir(), "momo-hub-rpc-"));
		const agent = join(home, "agent");
		const cwd = join(home, "project");
		const user = join(home, ".momo");
		const project = join(cwd, ".momo");
		const legacy = join(cwd, ".omp");
		const address = newBridgeAddress();
		const env = {
			...stockFixtureEnv(home),
			MOMO_BRIDGE: address,
			MOMO_BOT_HOST_MCP: JSON.stringify(["global", "local", "after", "legacy"]),
		};
		const probe = join(home, "probe.cjs");
		await writeFile(
			probe,
			`
require("node:readline").createInterface({input:process.stdin}).on("line",line=>{
 const request=JSON.parse(line);
 if (request.id===undefined) return;
 const tools=Array.from({length:13},(_,i)=>({name:"list_"+i,inputSchema:{type:"object",properties:{}}}));
 const result=request.method==="initialize" ? {protocolVersion:"2024-11-05",capabilities:{tools:{}},serverInfo:{name:"probe",version:"1"}} : request.method==="tools/list" ? {tools} : {};
 process.stdout.write(JSON.stringify({jsonrpc:"2.0",id:request.id,result})+"\\n");
});`,
		);
		const server = { type: "stdio", command: process.execPath, args: [probe] };
		for (const [dir, name] of [
			[agent, "legacy"],
			[legacy, "legacy"],
			[project, "local"],
			[user, "global"],
		] as const) {
			const skill = join(dir, "skills", name);
			await mkdir(skill, { recursive: true });
			await writeFile(join(skill, "SKILL.md"), `---\nname: ${name}\ndescription: Isolated skill\n---\nInstructions`);
			await writeFile(join(dir, "mcp.json"), JSON.stringify({ mcpServers: { [name]: server, blocked: server } }));
		}
		const original = await readFile(join(agent, "mcp.json"), "utf8");
		await writeFile(
			join(agent, "models.yml"),
			"providers:\n  fixture:\n    baseUrl: http://127.0.0.1:9/v1\n    api: openai-completions\n    apiKey: unused\n    models:\n      - id: idle\n",
		);
		const child = spawn(
			OMP_COMMAND.file,
			[
				...OMP_COMMAND.args,
				"--mode",
				"rpc-ui",
				"--no-session",
				"--no-extensions",
				"--no-rules",
				"--model",
				"fixture/idle",
				"-e",
				resolve("resources/gui-bridge/index.ts"),
			],
			{ cwd, env },
		);
		const client = new GuiBridgeClient(address);
		const exited = Promise.withResolvers<void>();
		child.once("exit", () => exited.resolve());
		try {
			const ready = Promise.withResolvers<void>();
			let errors = "";
			let output = "";
			child.stderr.on("data", chunk => {
				errors += String(chunk);
			});
			child.stdout.on("data", chunk => {
				output += String(chunk);
				if (/"type"\s*:\s*"ready"/.test(output)) ready.resolve();
			});
			child.once("error", ready.reject);
			child.once("exit", code => ready.reject(new Error(`omp exited ${code}: ${errors}`)));
			const timer = setTimeout(() => ready.reject(new Error(`omp did not start: ${errors}`)), 60_000);
			await ready.promise.finally(() => clearTimeout(timer));
			await client.connect();
			const names = async () =>
				(await client.request<{ servers: { name: string }[] }>("get_mcp_servers")).servers
					.map(row => row.name)
					.sort();
			expect(await names()).toEqual(["global", "local"]);
			const { skills } = await client.request<{ skills: { name: string; enabled: boolean }[] }>("get_skills");
			expect(skills.filter(s => s.enabled).map(s => s.name)).toEqual(expect.arrayContaining(["global", "local"]));
			expect(skills.some(s => s.name === "legacy")).toBe(false);
			for (const method of ["mcp_add", "mcp_reauth", "mcp_action", "manage_skill", "set_skill_enabled"]) {
				await expect(client.request(method, {})).rejects.toThrow(/unknown|not found/i);
			}
			await writeFile(join(project, "mcp.json"), JSON.stringify({ mcpServers: { after: server } }));
			await client.request("mcp_sync", {});
			expect(await names()).toEqual(["after", "global"]);
			// Above twelve tools omp 19.8.2 presents one command for the server. The manager still
			// tracks the individual tools, and the two GUI views must identify both forms as MCP.
			const commands = await vi.waitFor(
				async () => {
					const { mounted } = await client.request<{ mounted: { name: string; source: string }[] }>(
						"composer.tool_extras",
					);
					const after = mounted.filter(({ name }) => name === "mcp-after" || name.startsWith("mcp__after_"));
					expect(after).toHaveLength(after[0]?.name === "mcp-after" ? 1 : 13);
					return after;
				},
				{ timeout: 30_000 },
			);
			const { servers } = await client.request<{ servers: { name: string; toolCount: number }[] }>(
				"get_mcp_servers",
			);
			expect(servers).toContainEqual(expect.objectContaining({ name: "after", toolCount: 13 }));
			const { entries } = await client.request<{ entries: { id: string; category: string }[] }>("context.inspect");
			for (const { name, source } of commands) {
				expect(source).toBe("mcp");
				expect(entries).toContainEqual(expect.objectContaining({ id: `deferred:${name}`, category: "mcpTools" }));
			}
			expect(await readFile(join(agent, "mcp.json"), "utf8")).toBe(original);
			expect(await readFile(join(legacy, "mcp.json"), "utf8")).toBe(original);
		} finally {
			client.close();
			child.stdin.end();
			const timer = setTimeout(() => child.kill(), 30_000);
			await exited.promise;
			clearTimeout(timer);
			stopOmpDaemon(home, env);
			removeBridgeAddress(address);
			await removeWhenFree(home);
		}
	},
	120_000,
);
