import type { HostFacts } from "./shell-host/facts";

type AgentPaths = Pick<HostFacts, "ompAgentDir">;

/** The external omp profile the native shell resolves at launch, before main constructs any services. */
let host: AgentPaths | undefined;

export function bindAgentPaths(facts: AgentPaths): void {
	host = facts;
}

export function agentDir(): string {
	const profile = host?.ompAgentDir;
	if (!profile) throw new Error("Missing omp agent directory from the native shell");
	return profile;
}
