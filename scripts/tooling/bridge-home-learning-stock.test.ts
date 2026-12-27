import { existsSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { expect, it } from "vitest";
import { fakeAgent, sse, startOmp, startProvider, toolCall } from "./bridge-todo-stock-rig";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

// Guard the stdout contract consumed by the native home tracker. A failed
// real check, a config write, an edit and the rerun all belong to one turn.
it.skipIf(!existsSync(omp))(
	"stock supplies paired foreground check results and a completed assistant for home learning",
	async () => {
		const check = () => toolCall("bash", { command: "bun test" });
		const steps = [
			check(),
			toolCall("write", { path: "config.json", content: "{}\n" }),
			toolCall("edit", { input: '@@:open config.json\n@@:find\n{}\n@@:rep\n{"enabled": true}' }),
			check(),
		];
		const provider = await startProvider(step =>
			step <= steps.length ? sse(steps[step - 1], "tool_calls") : sse([{ content: "Done." }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
			env: { PI_EDIT_VARIANT: "sloppy" },
		});
		writeFileSync(
			join(session.root, "config.test.ts"),
			'import { test, expect } from "bun:test"\nimport { readFileSync } from "node:fs"\n' +
				'test("config assertion", () => expect(JSON.parse(readFileSync("config.json","utf8")).enabled).toBe(true))\n',
		);
		const frames = await session.turn("Restore the missing configuration file");
		const starts = frames.filter(f => f.type === "tool_execution_start");
		const ends = frames.filter(f => f.type === "tool_execution_end");
		expect(starts.map(f => f.toolName)).toEqual(["bash", "write", "edit", "bash"]);
		expect(starts[0].args).toMatchObject({ command: "bun test" });
		expect(starts[1].args).toMatchObject({ path: "config.json" });
		expect(starts[3].args).toEqual(starts[0].args);
		expect(ends.map(f => f.toolCallId)).toEqual(starts.map(f => f.toolCallId));
		expect(ends.map(f => f.isError)).toEqual([true, false, false, false]);
		expect(ends[0].result).toMatchObject({
			content: [{ type: "text", text: expect.stringContaining("assertion") }],
			details: { exitCode: 1 },
		});
		expect(ends[2].result?.details).toMatchObject({ path: expect.stringMatching(/[/\\]config\.json$/) });
		expect(ends[3].result).toMatchObject({ content: [{ type: "text", text: expect.stringContaining("1 pass") }] });
		// On a foreground pass stock may omit the zero exit code.
		const success = ends[3].result?.details as { exitCode?: number; async?: unknown } | undefined;
		expect(success?.exitCode ?? 0).toBe(0);
		expect(success?.async).toBeUndefined();
		const messages = frames.filter(f => f.type === "message_end").map(f => f.message);
		expect(messages[0]).toMatchObject({ role: "user" });
		expect(messages.at(-1)).toMatchObject({ role: "assistant", stopReason: "stop" });
		expect(frames.filter(f => f.type === "agent_end")).toHaveLength(1);
	},
	180_000,
);
