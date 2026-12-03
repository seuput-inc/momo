/**
 * The stock helper's folder reads (resources/gui-bridge/stock-helper/folder.ts): what a tab on another backend shows
 * in Settings, Skills and Extensions with no omp session open in its folder (Item 160 B1/B2). On the real omp, when
 * this machine has one, a folder's own project files are read for that folder alone, in a throwaway HOME and agent
 * dir: its project setting, skill, context file and MCP server, never another folder's.
 */
import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { existsSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { afterEach, describe, expect, it } from "vitest";

const tempDirs: string[] = [];
const children: ChildProcessWithoutNullStreams[] = [];
afterEach(async () => {
	for (const child of children.splice(0)) child.kill();
	await Promise.all(tempDirs.splice(0).map(dir => fs.rm(dir, { recursive: true, force: true })));
});

const realRoot = path.join(os.homedir(), ".bun", "install", "global", "node_modules", "@oh-my-pi", "pi-coding-agent");

function startWorker(home: string) {
	const child = spawn("bun", [path.resolve("resources/gui-bridge/stock-helper/host.ts"), "stock"], {
		stdio: ["pipe", "pipe", "pipe"],
		env: {
			...process.env,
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
	});
	children.push(child);
	child.stderr.resume();
	const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
	let sequence = 0;
	return async <T>(method: string, params: Record<string, unknown>): Promise<T> => {
		const id = ++sequence;
		child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
		const { value } = await lines.next();
		const answer = JSON.parse(value as string) as { id: number; result?: T; error?: string };
		expect(answer.id).toBe(id);
		if (answer.error !== undefined) throw new Error(answer.error);
		return answer.result as T;
	};
}

async function writeTree(root: string, files: Record<string, string>): Promise<void> {
	for (const [file, text] of Object.entries(files)) {
		await fs.mkdir(path.dirname(path.join(root, file)), { recursive: true });
		await fs.writeFile(path.join(root, file), text);
	}
}

describe.skipIf(!existsSync(path.join(realRoot, "package.json")))("the real stock omp's folder reads", () => {
	it("reads a folder's own setting, skill, context file and MCP server, and none of another folder's", async () => {
		const home = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "omp-gui-folder-")));
		tempDirs.push(home);
		const projectA = path.join(home, "project-a");
		const projectB = path.join(home, "project-b");
		await fs.mkdir(path.join(home, "agent"), { recursive: true });
		await writeTree(projectA, {
			".omp/config.yml": "security:\n  enabled: true\n",
			".omp/skills/alpha-review/SKILL.md":
				"---\nname: alpha-review\ndescription: Reviews project A's changes.\n---\n\nReview the diff.\n",
			"AGENTS.md": "# Project A\n\nRun the tests first.\n",
			".omp/mcp.json": JSON.stringify({ mcpServers: { "alpha-docs": { command: "alpha-docs-server" } } }),
		});
		await fs.mkdir(projectB, { recursive: true });
		const ask = startWorker(home);

		const settings = await ask<{ values: Record<string, unknown> }>("folder.settings", {
			cwd: projectA,
			paths: ["security.enabled"],
		});
		expect(settings.values["security.enabled"]).toBe(true);
		const schema = await ask<{ entries: unknown[] }>("folder.settingsSchema", { cwd: projectA });
		expect(schema.entries.length).toBeGreaterThan(0);

		const skillsA = await ask<{ skills: Array<{ name: string }> }>("folder.skills", { cwd: projectA });
		expect(skillsA.skills.map(skill => skill.name)).toContain("alpha-review");
		const detail = await ask<{ name: string }>("folder.skillDetail", { cwd: projectA, name: "alpha-review" });
		expect(detail).toMatchObject({ name: "alpha-review" });

		const contextPaths = async (cwd: string) =>
			(
				await ask<{ files: Array<{ files: Array<{ path: string }> }> }>("folder.contextFiles", { cwd })
			).files.flatMap(row => row.files.map(file => file.path));
		expect(await contextPaths(projectA)).toContain(path.join(projectA, "AGENTS.md"));
		await expect(ask("folder.hooks", { cwd: projectA })).resolves.toMatchObject({ hooks: expect.any(Array) });
		const servers = await ask<{ servers: Array<{ name: string; scope: string }> }>("folder.mcpServers", {
			cwd: projectA,
		});
		expect(servers.servers).toContainEqual(expect.objectContaining({ name: "alpha-docs", scope: "project" }));
		await expect(ask("folder.securityDashboard", { cwd: projectA })).resolves.toMatchObject({
			enabled: true,
			scans: [],
			operations: [],
		});

		// Project B shares the worker (its discovery cache too): none of project A's files answer for it.
		const settingsB = await ask<{ values: Record<string, unknown> }>("folder.settings", {
			cwd: projectB,
			paths: ["security.enabled"],
		});
		expect(settingsB.values["security.enabled"]).not.toBe(true);
		const skillsB = await ask<{ skills: Array<{ name: string }> }>("folder.skills", { cwd: projectB });
		expect(skillsB.skills.map(skill => skill.name)).not.toContain("alpha-review");
		expect(await contextPaths(projectB)).not.toContain(path.join(projectA, "AGENTS.md"));
		const serversB = await ask<{ servers: Array<{ name: string }> }>("folder.mcpServers", { cwd: projectB });
		expect(serversB.servers.map(server => server.name)).not.toContain("alpha-docs");

		await expect(ask("folder.skills", { cwd: "relative" })).rejects.toThrow(/absolute/);
	}, 90_000);
});
