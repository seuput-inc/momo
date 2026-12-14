import { useCallback } from "react";
import type { SkillHubCall, SkillHubParams } from "../../shared/skills-hub";

// The device selects the host. Bot-scoped requests identify their target in params.
export function useSkillHub(device: string | null, cwd?: string): SkillHubCall {
	return useCallback(
		<P extends SkillHubParams>(params: P) =>
			window.omp.bots.learning<{ op: "skillHub"; params: P }>("", device, {
				op: "skillHub",
				params: { ...params, cwd },
			}),
		[device, cwd],
	);
}
