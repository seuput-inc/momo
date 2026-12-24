/**
 * Direct `Route::Core` IPC channel names for the 3-backend multi-agent runtime.
 * Kept in its own dependency-free module so `src/shared/omp-api.ts`
 * never pulls `src/shared/agent-backends.ts` (`zod/mini` schemas) onto the first screen.
 */

export const AGENT_LIST_BACKENDS = "agent:list-backends";
export const AGENT_DETECT_BACKENDS = "agent:detect-backends";
export const AGENT_RESOLVE_BACKEND = "agent:resolve-backend";
export const AGENT_HEALTH_CHECK = "agent:health-check";
