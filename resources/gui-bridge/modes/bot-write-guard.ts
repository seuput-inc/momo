import { realpathSync, statSync } from "node:fs";
import { basename, dirname, isAbsolute, join, sep } from "node:path";
import { BOT_HOST_MCP_ENV } from "../extensions/mcp-bot-scope";
import { momoControlTool, type ToolCommandSession, toolCommandLine } from "../tool-command-line";
import { plainWords, toolRefusal } from "../turn-scope";
import { coordinatorQueries, coordinatorWords } from "./bot-write-commands";
import POLICY from "./bot-write-policy.json" with { type: "json" };

/** How a bot chat runs Momo's control tools on omp, added where a refused call looks like an attempt at one. */
const TOOL_COMMAND_HINT =
	"Momo 도구(momo_item, momo_session_open 등)는 bash에서 다른 명령·리다이렉션(<, >)·$·백틱·주석 없이 Momo 도구 명령만으로 된 줄로 실행하세요(사용법: momo_item --help). eval 안에서는 실행되지 않습니다. $나 >가 든 긴 본문은 봇 폴더에 JSON 파일로 쓴 뒤 --json @파일.json으로 넘기세요.";

let folder = process.env[BOT_HOST_MCP_ENV] === undefined ? undefined : process.cwd();
export function holdBotFolder(root: string): void {
	folder ??= root;
}

interface Session extends ToolCommandSession {
	sessionManager?: { getCwd?(): string; getArtifactsDir?(): string | null };
	getToolByName?(name: string):
		| {
				mode?: string;
				mcpServerName?: string;
				matcherPaths?(args: unknown): readonly string[] | undefined;
				servesToolCommandLine?(command: string): boolean;
		  }
		| undefined;
}

type Event = { toolName: string; input?: unknown };

export async function botWriteRefusal(
	root: string,
	event: Event,
	session: Session | undefined,
): Promise<string | undefined> {
	const { toolName: tool, input } = event;
	if (tool === "edit" || tool === "write" || tool === "apply_patch") {
		try {
			const held = session?.getToolByName?.(tool === "apply_patch" ? "edit" : tool);
			const fields = (input ?? {}) as { path?: unknown };
			let paths: readonly string[] | undefined;
			if (tool === "write") {
				if (typeof fields.path !== "string") return POLICY.refusal;
				paths = [fields.path];
			} else if (held?.mode) {
				const { editInspect } = await import("../omp/pi-natives");
				const inspection = editInspect(held.mode, JSON.stringify(input));
				const matched = held.matcherPaths?.(input);
				if (!matched?.length) return POLICY.refusal;
				paths = [...matched, ...inspection.paths, ...inspection.fileOps.flatMap(op => (op.to ? [op.to] : []))];
			}
			if (!paths?.length) return POLICY.refusal;
			for (const raw of paths) {
				if (!(await writableTarget(raw, root, session))) return POLICY.refusal;
			}
		} catch {
			return POLICY.refusal;
		}
	} else if (tool === "bash" || tool === "run_command") {
		const command = (input as { command?: unknown } | undefined)?.command;
		const refusal =
			typeof command === "string" && command.includes("momo_")
				? `${POLICY.refusal} ${TOOL_COMMAND_HINT}`
				: POLICY.refusal;
		if (typeof command !== "string") return refusal;
		// Stock 19.9.1 accepts quoted literals. Bot tool commands still require --json @file
		// for these characters, including $from in a plan. Only the core validates plan steps.
		if (tool === "bash" && (await toolCommandLine(input, session))?.every(name => momoControlTool(name, session)))
			return /[<>`$]/.test(command) ? refusal : undefined;
		// cmd.exe does not group single-quoted arguments. Require cross-shell quoting on Windows.
		if (process.platform === "win32" && command.includes("'")) return refusal;
		if (POLICY.restartSelf.includes(command)) {
			return input &&
				typeof input === "object" &&
				Object.keys(input).every(key => key === "command" || key === "timeout")
				? undefined
				: refusal;
		}
		if (coordinatorQueries(command) || (await artifactCopy(command, session))) return undefined;
		// The CLI checks the target worktree's Git state in the actual working directory.
		// Only potential cleanup calls pay for that check. It checks the entire chain.
		const cleanup = command.split("&&").some(part => {
			const words = coordinatorWords(part);
			return words?.[0] === "git" && (words[1] === "worktree" || words[1] === "branch");
		});
		if (
			!cleanup ||
			!(await nativeCleanup(root, session?.sessionManager?.getCwd?.() ?? process.cwd(), command, input))
		)
			return refusal;
	} else if (tool === "eval") {
		// Stock's eval cells reach every session tool through its tool bridge, alongside arbitrary code.
		return `${POLICY.refusal} ${TOOL_COMMAND_HINT}`;
	} else if (
		[
			"ast_edit",
			"python",
			"node_repl",
			"task",
			"invoke_subagent",
			"exec_command",
			"vibe_spawn",
			"vibe_send",
			"debug",
			"ssh",
		].includes(tool) ||
		(tool === "lsp" && toolRefusal(tool, input)) ||
		(tool.startsWith("mcp__") &&
			POLICY.fileTools.some(name => tool.endsWith(`_${name}`)) &&
			!/^mcp__momo__momo_\w+$/.test(tool) &&
			!(tool.startsWith("mcp__momo_momo_") && session?.getToolByName?.(tool)?.mcpServerName === "momo"))
	) {
		return POLICY.refusal;
	}
	return undefined;
}

/** Stock resolves every path component as the write syscall would, including a not-yet-created file. */
async function writableTarget(raw: string, root: string | undefined, session: Session | undefined): Promise<boolean> {
	try {
		if (/[:[\]]/.test(raw.replace(/^[a-z]:[\\/]/i, "")) || raw.split(/[\\/]/).includes("..")) return false;
		const { resolveSyscallTarget, resolveToCwd } = await import("../omp/pi-coding-agent/tools/path-utils");
		const path = await resolveSyscallTarget(
			resolveToCwd(raw, session?.sessionManager?.getCwd?.() ?? process.cwd()),
			true,
		);
		if (!path) return false;
		const stat = statSync(path, { throwIfNoEntry: false });
		if (stat && (!stat.isFile() || stat.nlink !== 1)) return false;
		if (root && path.startsWith(realpathSync.native(root) + sep)) return true;
		const artifacts = session?.sessionManager?.getArtifactsDir?.();
		if (!artifacts || !isAbsolute(artifacts)) return false;
		// An artifact directory may not exist yet. A link in its place cannot grant its target.
		const expected = join(realpathSync.native(dirname(artifacts)), basename(artifacts));
		return path.startsWith(expected + sep);
	} catch {
		return false;
	}
}

/** Only a single plain file copy into this session's artifact directory. An absolute destination
 * keeps the check independent of the shell's working directory. */
async function artifactCopy(command: string, session: Session | undefined): Promise<boolean> {
	const words = plainWords(command);
	if (words?.length !== 3) return false;
	const [cmd, src, dest] = words;
	if (cmd !== "cp" || !src || src.startsWith("-") || !isAbsolute(dest) || dest.split(/[\\/]/).includes(".."))
		return false;
	try {
		const file = statSync(dest, { throwIfNoEntry: false })?.isDirectory() ? join(dest, basename(src)) : dest;
		return await writableTarget(file, undefined, session);
	} catch {
		return false;
	}
}

async function nativeCleanup(root: string, cwd: string, command: string, input: unknown): Promise<boolean> {
	// Stock bash uses the session cwd. Only Git's own -C may redirect a checked cleanup.
	if (
		input &&
		typeof input === "object" &&
		Object.keys(input).some(key =>
			["cwd", "workdir", "workingdirectory", "working_directory", "env", "environment"].includes(key.toLowerCase()),
		)
	)
		return false;
	const cli = process.env.MOMO_CLI_COMMAND;
	if (!cli || !isAbsolute(cli)) return false;
	try {
		const child = Bun.spawn([cli, "bot-write-hook"], {
			cwd,
			env: { ...process.env, MOMO_BOT_WRITE_ROOT: root },
			stdin: new Blob([JSON.stringify({ tool_name: "Bash", tool_input: { command }, cwd })]),
			stdout: "ignore",
			stderr: "ignore",
		});
		return (await child.exited) === 0;
	} catch {
		return false;
	}
}

interface GuardHost {
	on(event: "tool_call", handler: (event: Event) => Promise<{ block: true; reason: string } | undefined>): void;
	pi: { MAIN_AGENT_ID: string; AgentRegistry: { global(): { get(id: string): { session: unknown } | undefined } } };
}
const guarded = new WeakSet<object>();
export function guardBotWrites(pi: GuardHost): void {
	if (guarded.has(pi)) return;
	guarded.add(pi);
	pi.on("tool_call", async event => {
		if (!folder) return undefined;
		const session = pi.pi.AgentRegistry.global().get(pi.pi.MAIN_AGENT_ID)?.session as Session | undefined;
		const reason = await botWriteRefusal(folder, event, session);
		return reason ? { block: true, reason } : undefined;
	});
}
