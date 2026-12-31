import { create } from "zustand";
import type { AgentAppEvent } from "../../shared/agent-control";

type Completion = Extract<AgentAppEvent, { kind: "mcp-sign-in" }>;

// The browser can finish before the tool result is painted, or while its row is virtualized.
export const useMcpSignIns = create<{ recent: Completion[] }>()(() => ({ recent: [] }));

export function recordSignIn(event: Completion) {
	useMcpSignIns.setState(({ recent }) => ({ recent: [event, ...recent.slice(0, 63)] }));
}
