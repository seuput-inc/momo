/**
 * gui-bridge modes/bot-write-guard.ts (#645): a bot chat on omp reaches Momo's control tools only as `bash` lines
 * (stock's `tools.commands` mounts the core's host tools), so the guard lets through a line that stock's classifier
 * says runs no program when every command is one of the core's `momo_*` tools, and keeps refusing everything else:
 * other programs, redirections, other tools, `eval`, and writes outside the bot's folder, with Windows and POSIX
 * spellings. Stock's classifier and tokenizer are faked here (test-tool-commands.ts); the real ones run in
 * bridge-bot-tool-commands-stock.test.ts.
 */
import { mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, describe, expect, it, vi } from "vitest";
import CATALOG from "../../native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json" with { type: "json" };
import { botWriteRefusal } from "../../resources/gui-bridge/modes/bot-write-guard";
import POLICY from "../../resources/gui-bridge/modes/bot-write-policy.json" with { type: "json" };
import { toolCommandSession } from "./test-tool-commands";

vi.mock("../../resources/gui-bridge/omp/pi-coding-agent/tools/shell-tokenize", () => import("./test-tool-commands"));

const root = realpathSync(mkdtempSync(join(tmpdir(), "momo-bot-guard-")));
afterAll(() => rmSync(root, { recursive: true, force: true }));
const platform = process.platform;
afterEach(() => Object.defineProperty(process, "platform", { value: platform }));

const HOST = ["momo_item", "momo_session_open", "momo_report", "momo_sessions", "momo_ptc", "gui_visualize"];
const WIN = String.raw`C:\Users\admin\Desktop\github\momo`;
const PLAN = `momo_ptc --json '{"steps":[{"id":"list","tool":"momo_sessions","args":{}}]}'`;
const ALLOWED = [
	PLAN,
	"momo_ptc --json @plan.json",
	"momo_item --action list",
	`momo_session_open --folder '${WIN}' --message 'Fix the guard'`,
	`momo_session_open --folder "${WIN}" --message hi`,
	"momo_session_open --folder /Users/owner/github/momo --message hi",
	"momo_report --kind done",
	"momo_item --action list && momo_sessions",
	"momo_item --help",
];
// Lines stock would vouch for that reach other tools.
const OTHER_TOOLS = [
	"momo_ptc --json @plan.json && gui_visualize --x 1",
	"gui_visualize --x 1",
	"momo_item --action list && gui_visualize --x 1",
	"ast_edit --path /Users/owner/github/momo/a.ts",
	"momo_fake --x 1",
];
const session = toolCommandSession([...ALLOWED, ...OTHER_TOOLS], HOST);
type Session = Parameters<typeof botWriteRefusal>[2];
const bash = (command: string, s: unknown = session) =>
	botWriteRefusal(root, { toolName: "bash", input: { command } }, s as Session);

describe("a bot chat's Momo tool commands", () => {
	it("accepts the documented local item query alone, piped and chained to another read", async () => {
		const items = `"\${MOMO_CLI_COMMAND:-momo}" bot item list`;
		for (const command of [items, `${items} | head -40`, `ls /tmp && ${items} | head -40`])
			expect(await bash(command), command).toBeUndefined();
		for (const other of ["ls /tmp;", "ls /tmp\n", "ls /tmp ||", 'ls "$MOMO_SCRATCH_DIR" &&'])
			expect(await bash(`${other} ${items} | head -40`), other).toBe(POLICY.refusal);
	});

	it("accepts paired bot lists with the same device option as project lists", async () => {
		for (const prefix of POLICY.cliPrefixes) {
			for (const command of [
				"bot item list --scope group --status waiting",
				'bot item show item-1 --room "Ops team"',
				"bot list --on 맥북",
				"bot list --on Mini && ls /tmp",
				'bot list --on "Mac Book" | head -40',
				"bot list --on=Mini --json",
			])
				expect(await bash(prefix + command), prefix + command).toBeUndefined();
		}
	});

	it("requires cross-shell device names on Windows", async () => {
		Object.defineProperty(process, "platform", { value: "win32" });
		for (const cli of ['"%MOMO_CLI_COMMAND%"', "& $env:MOMO_CLI_COMMAND"]) {
			expect(await bash(`${cli} bot list --on "Mac Book"`)).toBeUndefined();
			for (const arg of ["'Mac Book'", "'Mini; touch file'", '"Mini%TEMP%"', '"$env:TEMP"', '"Mini\\name"'])
				expect(await bash(`${cli} bot list --on ${arg}`), arg).toBe(POLICY.refusal);
		}
	});

	it("keeps paired bot queries read-only across the whole shell command", async () => {
		const bots = `"\${MOMO_CLI_COMMAND:-momo}" bot list --on`;
		for (const command of [
			bots,
			`${bots} Mini --model other`,
			`${bots} Mini && momo bot item done 3`,
			`touch file && ${bots} Mini`,
			`${bots} Mini | tee file`,
			`${bots} Mini; touch file`,
			`${bots} Mini & touch file`,
			`${bots} "$(touch file)"`,
			`${bots} \`touch file\``,
			`${bots} Mini > file`,
			`${bots} Mini | head -40 >> file`,
			"momo bot item list --on Mini",
			"momo bot item show 1 --on Mini",
			"momo bot item done 1 --room Team",
			"momo bot work list --on Mini",
			"momo bot pause Ada --on Mini",
		])
			expect(await bash(command), command).toBe(POLICY.refusal);
	});

	it("permits only a standalone emergency restart of this chat", async () => {
		expect(POLICY.restartSelf).toHaveLength(3);
		for (const command of POLICY.restartSelf) {
			expect(await bash(command)).toBeUndefined();
			expect(
				await botWriteRefusal(root, { toolName: "bash", input: { command, timeout: 30 } }, undefined),
			).toBeUndefined();
			for (const unsafe of [`${command} Ada`, `${command} && momo sessions`, `${command} > .omp/config`]) {
				expect(await bash(unsafe)).toBe(POLICY.refusal);
			}
			expect(await botWriteRefusal(root, { toolName: "bash", input: { command, env: {} } }, undefined)).toBe(
				POLICY.refusal,
			);
		}
		expect(await bash("momo bot restart-self")).toBe(POLICY.refusal);
		expect(await bash(`"\${MOMO_CLI_COMMAND:-momo}" bot restart-self`)).toBe(POLICY.refusal);
	});

	it("runs a line made only of the core's momo_* tools, on Windows with single quotes too", async () => {
		for (const os of ["darwin", "linux", "win32"]) {
			Object.defineProperty(process, "platform", { value: os });
			for (const command of ALLOWED) expect(await bash(command), `${os}: ${command}`).toBeUndefined();
		}
	});

	it("requires file input for restricted characters even when stock accepts them as literals", async () => {
		for (const value of ["$from", "`date`", "<", ">"]) {
			const command = `momo_sessions && momo_item --action add --title '${value}'`;
			expect(await bash(command, toolCommandSession([command], HOST))).toContain(POLICY.refusal);
		}
	});

	it("refuses a line of tool commands that reaches any other tool, or a momo_* tool the core did not register", async () => {
		for (const command of OTHER_TOOLS) expect(await bash(command), command).toContain(POLICY.refusal);
		expect(await bash(PLAN, toolCommandSession([PLAN], ["momo_sessions"]))).toContain(POLICY.refusal);
		expect(
			await bash(PLAN, {
				...session,
				hasRpcHostTool() {
					throw new Error("host tool registry unavailable");
				},
			}),
		).toContain(POLICY.refusal);
	});

	it("refuses every line stock does not vouch for, and says how to call Momo's tools when it named one", async () => {
		for (const command of [
			`${PLAN} && echo x > ${WIN}\\foo.md`,
			"momo_ptc --json @plan.json > ../escaped",
			`momo_item --action list && echo x > ${WIN}\\foo.md`,
			`momo_item --action list; Copy-Item -Path SOUL.md -Destination ${WIN}\\foo.md`,
			`momo_item --action list > /Users/owner/github/momo/foo.md`,
			`momo_item --action "$(touch /Users/owner/github/momo/foo.md)"`,
			"momo_item --action list `touch x`",
			`cmd /c "momo_item --action list & echo x > ${WIN}\\foo.md"`,
			`powershell -Command "momo_item; Set-Content -Path ${WIN}\\foo.md -Value x"`,
		]) {
			const refusal = await bash(command);
			expect(refusal, command).toContain(POLICY.refusal);
			expect(refusal, command).toContain("momo_item --help");
		}
		for (const command of [
			`Copy-Item -Path SOUL.md -Destination ${WIN}\\foo.md`,
			`echo x > ${WIN}\\foo.md`,
			"echo x > /Users/owner/github/momo/foo.md",
			"git worktree add ../wt",
			"bun run build",
			"cargo build",
		])
			expect(await bash(command), command).toBe(POLICY.refusal);
	});

	it("refuses Momo's lines where the session cannot vouch for them: no session, an omp without the classifier", async () => {
		for (const s of [
			undefined,
			{ hasRpcHostTool: () => true },
			{ getToolByName: () => ({}), hasRpcHostTool: () => true },
			{
				getToolByName: () => ({
					servesToolCommandLine: () => {
						throw new Error("stock changed");
					},
				}),
				hasRpcHostTool: () => true,
			},
			{ getToolByName: session.getToolByName },
		])
			expect(
				await botWriteRefusal(
					root,
					{ toolName: "bash", input: { command: "momo_item --action list" } },
					s as Session,
				),
				JSON.stringify(s),
			).toContain(POLICY.refusal);
		expect(
			await botWriteRefusal(
				root,
				{ toolName: "run_command", input: { command: "momo_item --action list" } },
				session,
			),
		).toContain(POLICY.refusal);
	});

	it("keeps eval closed and file writes inside the bot's folder", async () => {
		const call = (toolName: string, input: unknown) => botWriteRefusal(root, { toolName, input }, session);
		expect(await call("eval", { code: 'await tools.momo_item({ action: "list" })' })).toContain("momo_item --help");
		for (const toolName of ["python", "node_repl", "task", "ssh"])
			expect(await call(toolName, {})).toBe(POLICY.refusal);
		for (const path of [`${WIN}\\foo.md`, "/Users/owner/github/momo/foo.md", join(root, "..", "foo.md"), "../foo.md"])
			expect(await call("write", { path, content: "x" }), path).toBe(POLICY.refusal);
		expect(await call("mcp__files__write_file", { path: join(root, "a.md") })).toBe(POLICY.refusal);
		for (const toolName of ["momo_item", "momo_session_open", "mcp__momo__momo_item"])
			expect(await call(toolName, { action: "list" }), toolName).toBeUndefined();
	});

	it("never refuses any of the core's control tools, as a tool command line, a direct call or Momo's MCP name", async () => {
		const control = CATALOG.hostTools.map(tool => tool.name).filter(name => name.startsWith("momo_"));
		expect(control).toEqual(
			expect.arrayContaining(["momo_item", "momo_session_open", "momo_merge", "momo_schedule", "momo_ptc"]),
		);
		const lines = control.map(name => `${name} --help`);
		const every = toolCommandSession(lines, control);
		const names = [...control, "momo_ui", "momo_a2ui"];
		const calls = [...names, ...names.map(name => `mcp__momo__${name}`), "a2ui"];
		for (const os of ["darwin", "linux", "win32"]) {
			Object.defineProperty(process, "platform", { value: os });
			for (const command of lines) expect(await bash(command, every), `${os}: ${command}`).toBeUndefined();
			for (const toolName of calls)
				expect(await botWriteRefusal(root, { toolName, input: {} }, every as Session), toolName).toBeUndefined();
		}
	});
});
