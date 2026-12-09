import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { describe, expect, it } from "vitest";
import { RM_TEMP } from "../test-fake-omp";
import {
	findGitBash,
	managedAgentDesktop,
	managedGitRoot,
	managedToolEnv,
	managedToolsDir,
	mergePathLists,
} from "./paths";

const bun = spawnSync("bun", ["-e", "console.log(process.execPath)"], { encoding: "utf8" }).stdout?.trim() ?? "";

describe("PATH lists", () => {
	it("appends only new entries, comparing case- and slash-insensitively on Windows", () => {
		const base = "C:\\Windows\\System32;C:\\Users\\a\\.bun\\bin\\";
		expect(
			mergePathLists(
				base,
				["c:\\windows\\system32;C:\\Program Files\\Git\\cmd", "C:\\Users\\a\\.bun\\bin"],
				"win32",
				";",
			),
		).toBe("C:\\Windows\\System32;C:\\Users\\a\\.bun\\bin\\;C:\\Program Files\\Git\\cmd");
		expect(mergePathLists("/usr/bin:/Bin", ["/bin", "/usr/bin"], "darwin", ":")).toBe("/usr/bin:/Bin:/bin");
	});
});

it("resolves development and packaged native binaries from Node ESM", () => {
	const moduleUrl = new URL("../native-bin.ts", import.meta.url).href;
	const packaged = join(tmpdir(), "Packaged Resources");
	const script = `import { configureNativeBin, nativeBinPath } from ${JSON.stringify(moduleUrl)};
console.log(nativeBinPath("momo-core"));
configureNativeBin({ packaged: true, resourcesPath: ${JSON.stringify(packaged)} });
console.log(nativeBinPath("momo-core"));`;
	const result = spawnSync("node", ["--experimental-strip-types", "--input-type=module", "-e", script], {
		cwd: tmpdir(),
		encoding: "utf8",
		windowsHide: true,
	});
	expect(result.status, result.stderr).toBe(0);
	const binary = process.platform === "win32" ? "momo-core.exe" : "momo-core";
	expect(result.stdout.trim().split(/\r?\n/)).toEqual([
		join(__dirname, "../../..", ".cache", "momo-bin", `${process.platform}-${process.arch}`, binary),
		join(packaged, "momo-bin", binary),
	]);
});

describe("managed tools", () => {
	it("lives under %LOCALAPPDATA%\\momo\\tools on Windows and userData elsewhere", () => {
		expect(managedToolsDir("win32", { LOCALAPPDATA: "L" }, "H", "U")).toBe(join("L", "momo", "tools"));
		expect(managedToolsDir("win32", {}, "H", "U")).toBe(join("H", "AppData", "Local", "momo", "tools"));
		expect(managedToolsDir("darwin", { LOCALAPPDATA: "L" }, "H", "U")).toBe(join("U", "tools"));
	});

	it("appends existing managed bin dirs and points GIT_INSTALL_ROOT at a managed PortableGit", () => {
		const tools = join("T", "tools");
		const git = managedGitRoot(tools);
		const present = new Set([join(git, "cmd"), join(git, "bin", "bash.exe"), join(tools, "node", "bin")]);
		const exists = (file: string) => present.has(file);
		expect(managedToolEnv({ PATH: "A;B" }, tools, "win32", exists)).toEqual({
			PATH: `A;B;${join(git, "cmd")}`,
			GIT_INSTALL_ROOT: git,
		});
		// The user's own GIT_INSTALL_ROOT wins.
		expect(managedToolEnv({ PATH: "", GIT_INSTALL_ROOT: "mine" }, tools, "win32", exists)).not.toHaveProperty(
			"GIT_INSTALL_ROOT",
		);
		// No PortableGit yet: nothing to point at.
		expect(managedToolEnv({ PATH: "" }, tools, "win32", () => false)).toEqual({ PATH: "" });
		expect(managedToolEnv({ PATH: "/usr/bin" }, tools, "darwin", exists)).toEqual({
			PATH: ["/usr/bin", join(tools, "node", "bin")].join(":"),
		});
	});

	it("keeps agent-desktop and its macOS helper in one folder that is on PATH once it exists, on both platforms", () => {
		const tools = join("T", "tools");
		const dir = join(tools, "agent-desktop");
		expect(managedAgentDesktop(tools, "darwin")).toBe(join(dir, "agent-desktop"));
		expect(managedAgentDesktop(tools, "win32")).toBe(join(dir, "agent-desktop.exe"));
		for (const platform of ["darwin", "win32"] as const) {
			const sep = platform === "win32" ? ";" : ":";
			expect(managedToolEnv({ PATH: "A" }, tools, platform, file => file === dir)).toEqual({
				PATH: ["A", dir].join(sep),
			});
			expect(managedToolEnv({ PATH: "A" }, tools, platform, () => false).PATH).toBe("A");
		}
	});
});

describe("findGitBash", () => {
	it("follows stock's Git for Windows roots in order, then a git.exe on PATH with bin\\bash.exe", () => {
		const bash = (root: string) => join(root, "bin", "bash.exe");
		const roots = {
			ProgramFiles: "PF",
			"ProgramFiles(x86)": "PF86",
			LOCALAPPDATA: "LA",
			GIT_INSTALL_ROOT: "GIR",
			SCOOP: "SC",
			USERPROFILE: "UP",
		};
		const only =
			(...files: string[]) =>
			(file: string) =>
				files.includes(file);
		expect(findGitBash(roots, only(bash(join("PF", "Git")), bash("GIR")))).toBe(bash(join("PF", "Git")));
		expect(findGitBash(roots, only(bash(join("LA", "Programs", "Git")), bash("GIR")))).toBe(
			bash(join("LA", "Programs", "Git")),
		);
		expect(findGitBash(roots, only(bash("GIR")))).toBe(bash("GIR"));
		expect(findGitBash(roots, only(bash(join("UP", "scoop", "apps", "git", "current"))))).toBe(
			bash(join("UP", "scoop", "apps", "git", "current")),
		);
		const gitCmd = join("X", "Git", "cmd");
		expect(
			findGitBash(
				{ PATH: `C:\\Windows\\System32;${gitCmd}` },
				only(join(gitCmd, "git.exe"), bash(join("X", "Git"))),
			),
		).toBe(bash(join("X", "Git")));
		// WSL's System32 bash.exe is not Git Bash.
		expect(
			findGitBash({ PATH: "C:\\Windows\\System32" }, only(join("C:\\Windows\\System32", "bash.exe"))),
		).toBeNull();
	});
});

/** Stock omp's shell resolver, when this machine has omp installed (skipped otherwise, e.g. on CI). */
const stockProcmgr = join(
	process.env.HOME ?? process.env.USERPROFILE ?? "",
	".bun",
	"install",
	"global",
	"node_modules",
	"@oh-my-pi",
	"pi-utils",
	"src",
	"procmgr.ts",
);

describe.skipIf(!existsSync(stockProcmgr) || !bun)("stock omp's Windows shell", () => {
	it("is the managed PortableGit's bash.exe for an omp spawned with managedToolEnv", async () => {
		const dir = await mkdtemp(join(tmpdir(), "momo-gitbash-"));
		try {
			const tools = join(dir, "tools");
			const bash = join(managedGitRoot(tools), "bin", "bash.exe");
			await mkdir(dirname(bash), { recursive: true });
			await mkdir(join(managedGitRoot(tools), "cmd"), { recursive: true });
			await writeFile(bash, "");
			// A machine without Git for Windows: no ProgramFiles Git, nothing on PATH.
			const env = { ComSpec: "C:\\Windows\\System32\\cmd.exe", ...managedToolEnv({ PATH: "" }, tools, "win32") };
			const script = `import { resolveWindowsShell } from ${JSON.stringify(stockProcmgr)};\nconsole.log(resolveWindowsShell(JSON.parse(process.env.MOMO_ENV)));`;
			const result = spawnSync("bun", ["-e", script], {
				encoding: "utf8",
				env: { ...process.env, MOMO_ENV: JSON.stringify(env) },
			});
			expect(result.status).toBe(0);
			expect(result.stdout.trim()).toBe(bash);
			// And with the same layout, Momo's own discovery agrees with stock.
			expect(findGitBash(env)).toBe(bash);
		} finally {
			await rm(dir, RM_TEMP);
		}
	});
});
