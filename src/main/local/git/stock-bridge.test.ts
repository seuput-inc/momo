import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import * as fs from "node:fs/promises";
import * as os from "node:os";
import * as path from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { describe, expect, it, onTestFinished } from "vitest";
import { parseDocument } from "yaml";
import type { RpcCommand, RpcResponse } from "../../../shared/rpc-types";
import { GuiBridgeClient, newBridgeAddress, removeBridgeAddress } from "../../bridge-client";
import { OMP_COMMAND, INSTALLED_OMP as omp, stockFixtureEnv } from "../../test-bridge-probe";
import { writeFakeBin } from "../../test-fake-omp";
import { StockRpc } from "../../test-stock-rpc";
import type { LocalCommandContext } from "../types";
import { handlers as workspace } from "../workspace";
import { gitSync, initRepo, pathExists } from "./test-repos";
import { createWorktree, removeWorktree } from "./worktree";

describe.skipIf(!existsSync(omp))("installed stock worktree bridge", () => {
	it("makes worktrees without stock, recognises old and stock checkouts, moves stock sessions, and writes PR push metadata", async () => {
		const scratch = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "momo-stock-git-")));
		onTestFinished(() => fs.rm(scratch, { recursive: true, force: true }));
		const savedMomoHome = process.env.OMP_GUI_TEST_MOMO_HOME;
		process.env.OMP_GUI_TEST_MOMO_HOME = scratch;
		onTestFinished(() => {
			if (savedMomoHome === undefined) delete process.env.OMP_GUI_TEST_MOMO_HOME;
			else process.env.OMP_GUI_TEST_MOMO_HOME = savedMomoHome;
		});
		const agent = path.join(scratch, "agent");
		// Stock's default worktree folder under this home (`~/.omp/wt`): Momo removes what stock makes there.
		const root = path.join(scratch, ".omp", "wt");
		const repo = path.join(scratch, "repo");
		const origin = path.join(scratch, "origin");
		const bin = path.join(scratch, "bin");
		const address = newBridgeAddress();
		await fs.mkdir(agent, { mode: 0o700 });
		await fs.mkdir(bin);
		const isolatedConfig = path.join(agent, "config.yml");
		const settings = parseDocument("{}");
		settings.setIn(["worktree", "base"], root);
		settings.setIn(["worktree", "clone"], false);
		await fs.writeFile(isolatedConfig, settings.toString());
		// A model that is never called: rpc mode refuses to start without a default model, and a CI runner has none.
		await fs.writeFile(
			path.join(agent, "models.yml"),
			"providers:\n  fixture:\n    baseUrl: http://127.0.0.1:9/v1\n    api: openai-completions\n    apiKey: unused\n    models:\n      - id: idle\n",
		);
		await initRepo(origin);
		gitSync(origin, "checkout", "-q", "-b", "feature");
		await fs.writeFile(path.join(origin, "feature.txt"), "PR head\n");
		gitSync(origin, "add", ".");
		gitSync(origin, "commit", "-q", "-m", "PR head");
		const oid = gitSync(origin, "rev-parse", "HEAD");
		gitSync(scratch, "clone", "-q", origin, repo);
		gitSync(repo, "checkout", "-q", "main");
		const payload = path.join(scratch, "pr.json");
		await fs.writeFile(
			payload,
			JSON.stringify({
				number: 42,
				title: "Local PR",
				url: "https://github.com/test/repo/pull/42",
				baseRefName: "main",
				headRefName: "feature",
				headRefOid: oid,
				isCrossRepository: false,
				maintainerCanModify: true,
			}),
		);
		const gh = `import { readFileSync } from 'node:fs';\nif (process.argv[2] === 'pr' && process.argv[3] === 'view') console.log(readFileSync(process.env.OMP_TEST_PR, 'utf8')); else { console.error('Unexpected gh invocation'); process.exit(1); }\n`;
		// The product starts only `gh.exe` on Windows (`resolveBin`), so the stand-in is compiled there.
		await writeFakeBin(bin, "gh", gh);
		const child = spawn(
			OMP_COMMAND.file,
			[
				...OMP_COMMAND.args,
				"--mode",
				"rpc-ui",
				"--no-session",
				"--no-extensions",
				"--no-skills",
				"--no-rules",
				"--model",
				"fixture/idle",
				"-e",
				path.resolve("resources/gui-bridge/index.ts"),
			],
			{
				cwd: repo,
				env: {
					...stockFixtureEnv(scratch),
					OMP_GUI_BRIDGE: address,
					OMP_WORKTREE_DIR: "",
					OMP_TEST_PR: payload,
					PATH: [bin, path.join(os.homedir(), ".bun", "bin"), process.env.PATH].join(path.delimiter),
					OMP_PROFILE: "",
					PI_PROFILE: "",
				},
				stdio: ["pipe", "pipe", "pipe"],
			},
		);
		const bridge = new GuiBridgeClient(address);
		let stderr = "";
		child.stderr.on("data", chunk => {
			stderr += chunk.toString();
		});
		const rpc = new StockRpc(frame => child.stdin.write(`${JSON.stringify(frame)}\n`), { timeout: 30_000 });
		const lines = createInterface({ input: child.stdout });
		lines.on("line", line => {
			try {
				const frame = JSON.parse(line) as RpcResponse;
				if (frame.type === "response") rpc.onResponse(frame);
			} catch {
				/* Stock may print startup diagnostics. */
			}
		});
		try {
			await expect.poll(() => existsSync(address) || child.exitCode !== null, { timeout: 60_000 }).toBe(true);
			expect(child.exitCode, stderr).toBeNull();
			await bridge.connect();
			const ready = await rpc.stock({ type: "get_state" });
			expect(ready.success, stderr).toBe(true);
			const ctx: LocalCommandContext = {
				cwd: repo,
				bridge,
				omp: {
					bin: omp,
					version: "18.8.7",
					async run() {
						throw new Error("This test must use the live bridge");
					},
				},
				async send<T>(command: { type: string; [key: string]: unknown }) {
					const response = await rpc.stock(command as RpcCommand);
					if (!response.success) throw new Error(response.error);
					return response.data as T;
				},
			};
			const created = await createWorktree(repo, { name: "gui" });
			expect(created.path).toBe(path.join(scratch, "momo", "workspaces", "repo", "gui"));
			await removeWorktree({ path: created.path });
			expect(await pathExists(created.path)).toBe(false);
			const stock = await bridge.request<{ path: string }>("worktree_lifecycle_create");
			await removeWorktree({ path: stock.path });
			// The user's branch prefix replaces stock's `wt/` and keeps the timestamp; a malformed one is refused.
			const prefixed = await bridge.request<{ path: string; branch: string }>("worktree_lifecycle_create", {
				branchPrefix: "alice/",
			});
			expect(prefixed.branch).toMatch(/^alice\/\d/);
			await removeWorktree({ path: prefixed.path });
			await expect(bridge.request("worktree_lifecycle_create", { branchPrefix: "a b" })).rejects.toThrow(
				"branchPrefix",
			);
			const legacy = path.join(root, "gui-legacy-7654321");
			gitSync(repo, "worktree", "add", "-q", "-b", "omp/gui/legacy", legacy);
			await removeWorktree({ path: legacy });
			expect(await pathExists(legacy)).toBe(false);
			const checkout = await bridge.request<{ path: string; branch: string }>("git.pr_checkout", {
				number: 42,
				repo: "test/repo",
			});
			expect(checkout.branch).toBe("pr-42");
			expect(gitSync(checkout.path, "rev-parse", "HEAD")).toBe(oid);
			for (const [key, value] of Object.entries({
				ompPrHeadRef: "feature",
				ompPrUrl: "https://github.com/test/repo/pull/42",
				ompPrIsCrossRepository: "false",
			})) {
				expect(gitSync(repo, "config", `branch.pr-42.${key}`)).toBe(value);
			}
			await removeWorktree({ path: checkout.path });
			gitSync(repo, "branch", "-f", "pr-42", "main");
			await expect(bridge.request("git.pr_checkout", { number: 42, repo: "test/repo" })).rejects.toThrow(
				"force=true",
			);
			const relative = path.join(repo, "relative");
			await fs.mkdir(relative);
			const moved = (await workspace.move_session({ type: "move_session", path: "relative" }, ctx)) as {
				cwd: string;
			};
			expect(await fs.realpath(moved.cwd)).toBe(relative);
			await fs.writeFile(path.join(relative, "ordinary.txt"), "file");
			for (const [input, reason] of [
				["ordinary.txt", "Not a directory"],
				["missing", "Directory does not exist"],
				[path.join("ordinary.txt", "child"), "Directory does not exist"],
			] as const) {
				const target = await bridge.request<{ path: string }>("workspace.resolve_path", { path: input });
				await expect(workspace.move_session({ type: "move_session", path: input }, ctx)).rejects.toEqual(
					new Error(`${reason}: ${target.path}`),
				);
			}
			const movedUrl = (await workspace.move_session(
				{ type: "move_session", path: pathToFileURL(repo).href },
				ctx,
			)) as { cwd: string };
			expect(await fs.realpath(movedUrl.cwd)).toBe(repo);
			const movedHome = (await workspace.move_session({ type: "move_session", path: "~" }, ctx)) as { cwd: string };
			expect(await fs.realpath(movedHome.cwd)).toBe(scratch);
		} finally {
			bridge.close();
			rpc.rejectAll("test teardown");
			lines.close();
			child.stdin.end();
			child.kill("SIGTERM");
			if (child.exitCode === null && child.signalCode === null)
				await new Promise<void>(resolve => child.once("exit", () => resolve()));
			removeBridgeAddress(address);
		}
	}, 120_000);
});
