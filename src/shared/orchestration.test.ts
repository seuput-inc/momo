import { expect, it } from "vitest";
import { emptyOrchestrationConfig, pruneAccountFromOrchestration, roleModels, withRoleModels } from "./orchestration";
import { OrchestrationConfigSchema, WorkerRouteSchema } from "./orchestration-schema";

it("keeps curator out of worker routes", () => {
	expect(WorkerRouteSchema.safeParse({ role: "worker", slot: 0 }).success).toBe(true);
	expect(WorkerRouteSchema.safeParse({ role: "curator", slot: 0 }).success).toBe(false);
});

it("keeps an empty curator pool independent of the chat, worker and failover models", () => {
	const chat = { accountId: "chat", modelId: "large" };
	const config = emptyOrchestrationConfig();
	expect(config.curator).toBeNull();
	const older = OrchestrationConfigSchema.parse({
		defaultCoordinator: chat,
		worker: chat,
		fallback: { ...config.fallback, enabled: true, defaultChain: [chat] },
	});
	expect(roleModels(older, "curator")).toEqual([]);
	const other = { accountId: "other", modelId: "small", effort: "low" };
	const picked = OrchestrationConfigSchema.parse(withRoleModels(older, "curator", [other, chat]));
	expect(roleModels(picked, "curator")).toEqual([other, chat]);
	const pruned = pruneAccountFromOrchestration(picked, other.accountId);
	expect(pruned.clearedRoles).toEqual(["curator"]);
	expect(pruned.config.curator).toEqual(chat);
	expect(pruned.config.roleAlternates).toBeUndefined();
	expect(withRoleModels(pruned.config, "curator", [])).toEqual({ ...older, curator: null });
});
