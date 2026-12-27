import { existsSync } from "node:fs";
import { afterAll, expect, it } from "vitest";
import { atEnd, CLEANUP_MS, runCleanups, startOmp, startProvider } from "./bridge-agent-mail-stock-harness";
import { INSTALLED_OMP as omp } from "./test-bridge-probe";

afterAll(runCleanups, CLEANUP_MS);

it.skipIf(!existsSync(omp)).each([false, true])(
	"stock sends the plain worker's current scope on each turn (bot opener %s)",
	async bot => {
		const provider = await startProvider();
		provider.release();
		atEnd(() => provider.close());
		const session = await startOmp(provider);
		expect(await session.bridge.request("settings_get", { paths: ["tools.approvalMode"] })).toMatchObject({
			values: { "tools.approvalMode": "yolo" },
		});
		await session.bridge.request("agent_control.worker", { from: "Coordinator", worktree: false, bot });
		for (const mode of ["yolo", "write"]) {
			expect(
				await session.bridge.request("settings_set", { path: "tools.approvalMode", value: mode }),
			).toMatchObject({
				value: mode,
				provenance: { globalValue: mode },
			});
			const turns = provider.turns;
			await session.send({ type: "prompt", message: "scope check" });
			await expect
				.poll(() => session.frames.filter(frame => frame.type === "agent_end").length, { timeout: 30_000 })
				.toBe(turns + 1);
			const body = provider.bodies[turns];
			expect(body).toContain("<momo-worker>");
			expect(body.includes("Work only in this session's folder")).toBe(mode !== "yolo");
			expect(body.includes("worktree: false")).toBe(mode === "yolo");
			expect(body.includes("OS temp roots (/tmp, %TEMP%, $TMPDIR)")).toBe(bot && mode === "yolo");
			expect(body.includes("Never ask or set needs_you for Momo disk care")).toBe(bot && mode === "yolo");
			expect(body).toContain("Provider safety approvals always require interactive confirmation.");
		}
	},
	150_000,
);
