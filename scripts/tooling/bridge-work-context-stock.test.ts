import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { expect, it } from "vitest";
import { fakeAgent, sse, startOmp, startProvider } from "./bridge-todo-stock-rig";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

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
