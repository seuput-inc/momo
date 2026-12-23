import { existsSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { expect, it } from "vitest";
import { parse } from "yaml";
import { fakeAgent, type Omp, sse, startOmp, startProvider } from "./bridge-todo-stock-rig";
import { INSTALLED_OMP } from "./test-bridge-probe";

async function rolePicks(omp: Omp) {
	const { roles } = await omp.bridge.request<{ roles: Array<{ id: string; model?: string }> }>("model_roles", {
		compact: true,
	});
	return Object.fromEntries(roles.map(role => [role.id, role.model]));
}

it.skipIf(!existsSync(INSTALLED_OMP))(
	"keeps session and preset edits out of shared model roles",
	async () => {
		const { url } = await startProvider(() => sse([{ content: "done" }], "stop"));
		const options = { ...fakeAgent(url), model: "fake/m1", bridge: resolve("resources/gui-bridge/index.ts") };
		const globalConfig = () => parse(readFileSync(join(options.agentDir, "config.yml"), "utf8"));
		const first = await startOmp(options);
		await first.bridge.request("model_role_set", { role: "smol", modelId: "fake/m1" });
		expect(globalConfig().modelRoles).toEqual({ smol: "fake/m1" });
		const { entries } = await first.bridge.request<{
			entries: Array<{ path: string; options?: Array<{ value: string }> }>;
		}>("settings_schema");
		const storage = entries.find(entry => entry.path === "modelRoleStorage");
		expect(storage?.options).toBeDefined();
		if (!storage?.options?.some(option => option.value === "session")) return; // Older stock has only global and project.

		await first.turn("start");
		await first.bridge.request("settings_set", { path: "modelRoleStorage", value: "session" });
		await first.bridge.request("model_role_set", { role: "smol", modelId: null });
		await first.bridge.request("model_role_set", { role: "task", modelId: "fake/m1" });
		expect(globalConfig().modelRoles).toEqual({ smol: "fake/m1" });
		expect(await rolePicks(first)).toMatchObject({ smol: undefined, task: "fake/m1" });
		await first.quit();

		const resumed = await startOmp({ ...options, resume: first.root });
		expect(await rolePicks(resumed)).toMatchObject({ smol: undefined, task: "fake/m1" });
		await resumed.bridge.request("settings_set", { path: "modelRoleStorage", value: "global" });
		const modelPresets = { saved: { modelRoles: { plan: "fake/m1" } } };
		await resumed.bridge.request("settings_set", { path: "modelPresets", value: modelPresets });
		await resumed.bridge.request("settings_set", { path: "modelPreset", value: "saved" });
		await resumed.quit();

		// A session on a saved preset keeps its edits local even with global storage.
		const preset = await startOmp(options);
		expect(await rolePicks(preset)).toMatchObject({ plan: "fake/m1", task: undefined });
		await preset.bridge.request("model_role_set", { role: "task", modelId: "fake/m1" });
		expect(await rolePicks(preset)).toMatchObject({ plan: "fake/m1", task: "fake/m1" });
		const saved = globalConfig();
		expect(saved.modelPresets).toEqual(modelPresets);
		expect(saved.modelRoles).toEqual({ smol: "fake/m1" });
	},
	150_000,
);
