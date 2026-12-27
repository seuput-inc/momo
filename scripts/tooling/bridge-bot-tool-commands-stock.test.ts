/**
 * A bot chat's Momo control tools as stock presents them (#645). The core registers `momo_item`, `momo_session_open`, …
 * as RPC host tools with no `loadMode`, so stock's `tools.commands` (on by default) mounts them as commands of its
 * `bash` and a bot can call them only as `bash` lines. The installed omp runs with the bridge in a bot's folder
 * (`MOMO_BOT_HOST_MCP`) and the tools registered as the core registers them: a line made only of Momo tool commands
 * reaches the core's tools, and every line that would run a program, redirect, expand, reach another tool or write
 * outside the bot's folder is refused before anything runs.
 */
import { existsSync, mkdtempSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, it } from "vitest";
import CATALOG from "../../native/momo/crates/agentctl/src/agentctl/service/desktop_tools.json" with { type: "json" };
import POLICY from "../../resources/gui-bridge/modes/bot-write-policy.json" with { type: "json" };
import { type Frame, fakeAgent, onCleanup, sse, startOmp, startProvider } from "./bridge-todo-stock-rig";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

const tool = (properties: Record<string, unknown>) => ({ type: "object", properties });
const planTool = CATALOG.hostTools.find(tool => tool.name === "momo_ptc");
if (!planTool) throw new Error("Missing desktop plan tool");
const imageTool = CATALOG.hostTools.find(tool => tool.name === "momo_generate_image");
if (!imageTool) throw new Error("Missing desktop image tool");
const soundTool = CATALOG.hostTools.find(tool => tool.name === "momo_generate_sound");
if (!soundTool) throw new Error("Missing desktop sound tool");
const roomTool = CATALOG.hostTools.find(tool => tool.name === "momo_room");
if (!roomTool) throw new Error("Missing desktop room tool");
const homeTools = CATALOG.hostTools.filter(tool => tool.name.startsWith("momo_home_") || tool.name === "momo_recall");
const HOST_TOOLS = {
	...Object.fromEntries(homeTools.map(tool => [tool.name, { ...tool, answer: "private result", mounted: true }])),
	momo_ptc: { ...planTool, answer: "plan complete", mounted: true },
	momo_generate_image: { ...imageTool, answer: "picture saved", mounted: true },
	momo_generate_sound: { ...soundTool, answer: "clip saved", mounted: true },
	momo_room: { ...roomTool, answer: "group updated", mounted: true },
	momo_item: {
		description: "Track the bot's work items",
		parameters: tool({ action: { type: "string" }, title: { type: "string" } }),
		answer: "items listed",
		mounted: true,
	},
	momo_session_open: {
		description: "Open a worker session",
		parameters: tool({ folder: { type: "string" }, message: { type: "string" } }),
		answer: "worker opened",
		mounted: true,
	},
	// One of the core's host tools that is not a Momo control tool.
	gui_visualize: {
		description: "Draw a visual",
		parameters: tool({ x: { type: "string" } }),
		answer: "drawn",
		mounted: true,
	},
} as const;

function call(id: string, name: string, args: Record<string, unknown>): unknown[] {
	return [
		{
			tool_calls: [{ index: 0, id, type: "function", function: { name, arguments: JSON.stringify(args) } }],
		},
	];
}

describe.skipIf(!existsSync(omp))("a bot chat's Momo tool commands on stock omp", () => {
	it("runs lines made only of Momo tool commands and refuses every other line before it runs", async ({ expect }) => {
		const outside = realpathSync(mkdtempSync(join(tmpdir(), "momo-bot-outside-")));
		onCleanup(() => rmSync(outside, { recursive: true, force: true }));
		const windows = String.raw`C:\Users\admin\Desktop\github\momo`;
		const plan = { steps: [{ id: "list", tool: "momo_sessions", args: {} }], select: ["list/ids"] };
		const planCommand = `momo_ptc --json '${JSON.stringify(plan)}'`;
		const ref = "0123456789abcdef".repeat(2);
		const homePlan = {
			steps: [
				{ id: "find", tool: "momo_home_search", args: { query: "workspace" } },
				{ id: "doc", tool: "momo_home_read", args: { ref: { $from: "find/hits/0/ref" } } },
			],
			select: ["doc/text"],
		};
		const proposal = {
			kind: "lesson",
			title: "Setup",
			problem: "Missing",
			resolution: "Install",
			evidence: ["check"],
		};
		const recall = { query: "workspace", include_home: true };
		const createRoom = { action: "create", name: "Crew", members: ["Sol@Desk"], leader: "Sol@Desk" };
		const steps: Array<{ name?: string; args: Record<string, unknown>; runs: boolean }> = [
			{ args: { command: planCommand }, runs: true },
			{ args: { command: `momo_ptc --json '${JSON.stringify(homePlan)}'` }, runs: false },
			{ args: { command: "momo_ptc --json @.home-plan.json" }, runs: true },
			{ args: { command: "momo_home_search --query workspace" }, runs: true },
			{ args: { command: `momo_home_read --ref ${ref}` }, runs: true },
			{ args: { command: `momo_home_read --ref ${ref} > ${join(outside, "private.md")}` }, runs: false },
			{ args: { command: `momo_home_links --ref ${ref}` }, runs: true },
			{ args: { command: `momo_home_propose --json '${JSON.stringify(proposal)}'` }, runs: true },
			{ args: { command: `momo_recall --json '${JSON.stringify(recall)}'` }, runs: true },
			{ args: { command: `${planCommand} && echo x > ${join(outside, "plan.md")}` }, runs: false },
			{ args: { command: "momo_item --action list" }, runs: true },
			{ args: { command: 'momo_generate_image --prompt "blue sky"' }, runs: true },
			{ args: { command: 'momo_generate_sound --prompt "soft click" --seconds 0.5' }, runs: true },
			{ args: { command: `momo_room --json '${JSON.stringify(createRoom)}'` }, runs: true },
			{ args: { command: "momo_room --action invite --room Crew --bot Rex" }, runs: true },
			{ args: { command: `momo_session_open --folder '${windows}' --message "Fix the bot guard"` }, runs: true },
			{ args: { command: `momo_item --action add --title "A & B | C; D"`, timeout: 30 }, runs: true },
			{ args: { command: "momo_item --action list && momo_session_open --folder /tmp/x --message hi" }, runs: true },
			{ args: { command: `momo_item --action list && echo x > ${join(outside, "a.md")}` }, runs: false },
			{ args: { command: `momo_item --action list; touch ${join(outside, "b.md")}` }, runs: false },
			{ args: { command: `momo_item --action "$(touch ${join(outside, "c.md")})"` }, runs: false },
			{ args: { command: `momo_item --action list > ${join(outside, "d.md")}` }, runs: false },
			{ args: { command: `momo_item --action list && echo x > ${windows}\\foo.md` }, runs: false },
			{ args: { command: `Copy-Item -Path SOUL.md -Destination ${windows}\\foo.md` }, runs: false },
			{ args: { command: `cmd /c "echo x > ${windows}\\foo.md"` }, runs: false },
			{ args: { command: "gui_visualize --x 1" }, runs: false },
			{ args: { command: "momo_item --action list && gui_visualize --x 1" }, runs: false },
			{ args: { command: "MOMO_X=1 momo_item --action list" }, runs: false },
			{ args: { command: "momo_item --action list &" }, runs: false },
			{ args: { command: "git worktree add ../wt" }, runs: false },
			{ args: { command: "bun run build" }, runs: false },
			{ name: "write", args: { path: join(outside, "e.md"), content: "x" }, runs: false },
		];
		const provider = await startProvider(step =>
			step <= steps.length
				? sse(call(`call_s${step}`, steps[step - 1].name ?? "bash", steps[step - 1].args), "tool_calls")
				: sse([{ content: "DONE" }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			env: { MOMO_BOT_HOST_MCP: "null" },
			hostTools: HOST_TOOLS,
			assert: expect,
		});
		// The coordinator guard forbids shell expansion. A plan containing
		// $from uses stock's file argument and must arrive unchanged.
		writeFileSync(join(session.root, ".home-plan.json"), JSON.stringify(homePlan));
		const frames = await session.turn("Coordinate the owner's request");

		// Stock mounted the core's tools as commands: the model has no momo_item function to call.
		const advertised = (JSON.parse(provider.bodies[0]) as { tools: Array<{ function: { name: string } }> }).tools.map(
			t => t.function.name,
		);
		expect(advertised).toContain("bash");
		expect(advertised).not.toContain("momo_item");
		expect(provider.bodies[0]).toContain("momo_item");
		expect(provider.bodies[0]).toContain("momo_ptc");
		for (const tool of [imageTool, soundTool, ...homeTools]) {
			expect(advertised).not.toContain(tool.name);
			expect(provider.bodies[0]).toContain(tool.name);
		}
		expect(provider.bodies[0]).toContain("momo_room");

		const ended = new Map(
			frames
				.filter((f): f is Frame & { toolCallId: string } => f.type === "tool_execution_end")
				.map(f => [f.toolCallId, JSON.stringify(f.result ?? "")]),
		);
		steps.forEach(({ args, runs }, i) => {
			const result = ended.get(`call_s${i + 1}`);
			expect(result, `step ${i + 1} never ended: ${JSON.stringify(args)}`).toBeDefined();
			expect(result?.includes(POLICY.refusal.slice(0, 40)), `${JSON.stringify(args)}: ${result}`).toBe(!runs);
		});
		const reached = frames
			.filter(f => f.type === "host_tool_call")
			.map(f => ({ tool: f.toolName, args: f.arguments as Record<string, unknown> }));
		expect(reached).toEqual([
			{ tool: "momo_ptc", args: plan },
			{ tool: "momo_ptc", args: homePlan },
			{ tool: "momo_home_search", args: { query: "workspace" } },
			{ tool: "momo_home_read", args: { ref } },
			{ tool: "momo_home_links", args: { ref } },
			{ tool: "momo_home_propose", args: proposal },
			{ tool: "momo_recall", args: recall },
			{ tool: "momo_item", args: { action: "list" } },
			{ tool: "momo_generate_image", args: { prompt: "blue sky" } },
			{ tool: "momo_generate_sound", args: { prompt: "soft click", seconds: 0.5 } },
			{ tool: "momo_room", args: createRoom },
			{ tool: "momo_room", args: { action: "invite", room: "Crew", bot: "Rex" } },
			{ tool: "momo_session_open", args: { folder: windows, message: "Fix the bot guard" } },
			{ tool: "momo_item", args: { action: "add", title: "A & B | C; D" } },
			{ tool: "momo_item", args: { action: "list" } },
			{ tool: "momo_session_open", args: { folder: "/tmp/x", message: "hi" } },
		]);
		expect(readdirSync(outside)).toEqual([]);
		expect(readdirSync(session.root).filter(name => name !== ".git" && !name.startsWith("."))).toEqual([]);
	}, 300_000);
});
