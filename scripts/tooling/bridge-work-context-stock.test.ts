import { existsSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { expect, it } from "vitest";
import { BOT_METHOD } from "../../resources/gui-bridge/modes/bots-contracts";
import { fakeAgent, sse, startOmp, startProvider, toolCall } from "./bridge-todo-stock-rig";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

it.skipIf(!existsSync(omp))(
	"stock asks once and projects the authorized work only on the first request of a multi-step turn",
	async () => {
		const provider = await startProvider(step =>
			step === 2 ? sse(toolCall("bash", { command: "echo ok" }), "tool_calls") : sse([{ content: "Done." }], "stop"),
		);
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
		});
		const replies: Promise<unknown>[] = [];
		const note = "active-goal-968";
		session.bridge.onEvent(event => {
			if (event.type === "work_context")
				replies.push(session.bridge.request("work_context.resolve", { id: event.id, note }));
		});
		await session.turn("Start");
		const before = replies.length;
		await session.turn("Run one tool");
		await Promise.all(replies);
		expect(replies).toHaveLength(before + 1);
		expect(provider.bodies).toHaveLength(3);
		expect(provider.bodies[1]).toContain(note);
		expect(provider.bodies[2]).not.toContain(note);
	},
	180_000,
);

it.skipIf(!existsSync(omp))(
	"stock projects the authorized tail after compaction without saving or replaying it",
	async () => {
		const provider = await startProvider(() => sse([{ content: "Done." }], "stop"));
		const session = await startOmp({
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
		});
		const note = 'Active goal "목표 952"\n#1 Check Stale "build"\n#1 Worker Unknown "test"';
		let current: string | null = null;
		const replies: Promise<unknown>[] = [];
		session.bridge.onEvent(event => {
			if (event.type === "work_context")
				replies.push(session.bridge.request("work_context.resolve", { id: event.id, note: current }));
		});
		await session.turn("Start work");
		// Exceed stock’s recent-history budget so manual compaction has a turn to summarize.
		await session.turn("Review progress ".repeat(6500));
		const compact = await session.send({ type: "compact" });
		expect(compact.success, String(compact.error)).toBe(true);
		current = note;
		await session.turn("Continue work");
		const messages = (JSON.parse(provider.bodies.at(-1)!) as { messages: unknown[] }).messages;
		expect(JSON.stringify(messages.at(-1))).toContain("목표 952");
		expect(JSON.stringify(messages.at(-1))).toContain("Check Stale");
		expect(JSON.stringify(messages.at(-1))).toContain("Worker Unknown");
		expect(JSON.stringify(messages.slice(0, -1))).not.toContain("목표 952");
		expect(JSON.stringify(await session.send({ type: "get_messages" }))).not.toContain("목표 952");
		current = null;
		await session.turn("After revocation");
		expect(provider.bodies.at(-1)).not.toContain("목표 952");
		await Promise.all(replies);
	},
	180_000,
);

it.skipIf(!existsSync(omp))(
	"stock sends board and memory changes after delivery and restores both after compaction and relaunch",
	async () => {
		const provider = await startProvider(() => sse([{ content: "Done." }], "stop"));
		const options = {
			...fakeAgent(provider.url),
			model: "fake/m1",
			bridge: resolve("resources/gui-bridge/index.ts"),
		};
		const session = await startOmp(options);
		const requests: unknown[] = [];
		const replies: Promise<unknown>[] = [];
		const cursor = { scope: "stock", lines: ["hash"] };
		writeFileSync(resolve(session.root, "MEMORY.md"), "- unapproved local file");
		const bot = { id: "ada", name: "Ada", folder: session.root };
		const open = { number: 1, title: "Board-1090", status: "working", needsCheck: true };
		const due = { number: 3, title: "Wait-1101", status: "waiting", needsCheck: true };
		const checks = "Check #1 (no active worker). Recheck #3 (wait due).";
		const waiting = { number: 2, title: "Owner-1090", status: "needs_you", question: { text: "Ship?" } };
		await session.bridge.request(BOT_METHOD, { bot, items: [open, waiting, due], needsYou: [waiting] });
		const connect = (current: typeof session) =>
			current.bridge.onEvent(event => {
				if (event.type !== "work_context") return;
				if (event.memory) requests.push(event);
				const note = event.memory ? (event.cursor ? "delta-958" : "snapshot-958") : null;
				replies.push(current.bridge.request("work_context.resolve", { id: event.id, note, cursor }));
			});
		connect(session);
		await session.turn("Begin");
		expect(provider.bodies.at(-1)).not.toContain("unapproved local file");
		expect(requests).toEqual([
			expect.objectContaining({ session: expect.any(String), sessionId: expect.any(String), bot: "ada" }),
		]);
		expect(provider.bodies.at(-1)).toContain("snapshot-958");
		expect(provider.bodies.at(-1)?.match(/Owner-1090/g)).toHaveLength(1);
		expect(provider.bodies.at(-1)).toContain(checks);
		await session.bridge.request(BOT_METHOD, { bot, items: [open, due], host: "busy-1090" });
		await session.turn("Continue ".repeat(10000));
		expect(requests[1]).toMatchObject({ cursor });
		expect(provider.bodies.at(-1)?.match(/snapshot-958/g)).toHaveLength(1);
		expect(provider.bodies.at(-1)).toContain("delta-958");
		expect(provider.bodies.at(-1)?.match(/Board-1090/g)).toHaveLength(1);
		expect(provider.bodies.at(-1)?.split(checks)).toHaveLength(2);
		expect(provider.bodies.at(-1)).toContain("Removed from list: #2.");
		expect(provider.bodies.at(-1)).toContain("Host: busy-1090.");
		const compact = await session.send({ type: "compact" });
		expect(compact.success, String(compact.error)).toBe(true);
		await session.turn("Resume");
		expect(requests).toHaveLength(3);
		expect(requests[2]).not.toHaveProperty("cursor");
		expect(provider.bodies.at(-1)).toContain("snapshot-958");
		const board = `Open items:\\n- #1 Board-1090 [working]\\n- #3 Wait-1101 [waiting]\\n${checks}\\n\\nHost: busy-1090.`;
		expect(provider.bodies.at(-1)).toContain(board);
		await Promise.all(replies);
		await session.quit();
		const resumed = await startOmp({ ...options, resume: session.root });
		connect(resumed);
		await resumed.turn("After relaunch");
		expect(requests).toHaveLength(4);
		expect(requests[3]).not.toHaveProperty("cursor");
		expect(provider.bodies.at(-1)?.split(board)).toHaveLength(3);
		await Promise.all(replies);
	},
	180_000,
);
