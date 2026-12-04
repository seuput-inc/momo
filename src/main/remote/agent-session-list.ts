/**
 * A paired host's saved sessions as an AGENT may list them (`sessions.list` with `forAgents: true`), apart from the
 * list its people see. The host keeps every row so a session open in a tab elsewhere can still be matched by path,
 * but a session the user hid from agents on that host (`agentHidden`) comes with its title, automatic title and
 * first message emptied and `agentHidden: true`; the asking computer lists it as hidden. A host older than this
 * answers the plain array and cannot say which rows are hidden, so its rows are refused rather than shown.
 */
import type { SessionInfo } from "../../shared/ipc-types";

export interface AgentSessionList {
	forAgents: true;
	sessions: AgentSessionRow[];
}

export type AgentSessionRow = SessionInfo & { agentHidden?: true };

/** The host's side: its rows with every hidden one emptied of what would name it. */
export function agentSessionList(rows: readonly SessionInfo[], hidden: ReadonlySet<string>): AgentSessionList {
	return {
		forAgents: true,
		sessions: rows.map(row => {
			if (!hidden.has(row.path)) return row;
			const { autoTitle: _named, ...rest } = row;
			return { ...rest, title: null, firstMessage: "", agentHidden: true as const };
		}),
	};
}

/** The asking side: the rows of a host's answer, or an error when the host could not keep hidden rows apart. */
export function agentSessionRows(answer: unknown, deviceName: string): AgentSessionRow[] {
	if (
		answer &&
		typeof answer === "object" &&
		!Array.isArray(answer) &&
		(answer as Partial<AgentSessionList>).forAgents === true &&
		Array.isArray((answer as Partial<AgentSessionList>).sessions)
	)
		return (answer as AgentSessionList).sessions;
	throw new Error(
		`${deviceName} runs an older Momo that cannot keep the sessions hidden from agents apart; update it to list its saved sessions.`,
	);
}
