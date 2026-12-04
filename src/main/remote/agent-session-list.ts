/**
 * A paired host's saved sessions as an AGENT may list them (`sessions.list` with `forAgents: true`), apart from the
 * list its people see. The host keeps every row so a session open in a tab elsewhere can still be matched by path,
 * but a session the user hid from agents on that host (`agentHidden`) comes with its title, automatic title and
 * first message emptied and `agentHidden: true`; the asking computer lists it as hidden. A host older than this
 * answers the plain array and cannot say which rows are hidden, so its rows are refused rather than shown. A host
 * whose index has read nothing yet (no usable omp) answers `ready: false` with no rows: it cannot vouch for any open
 * session, so the asker leaves that host out as a partial answer rather than take its tabs' titles on trust.
 */
import type { SessionInfo } from "../../shared/ipc-types";

export interface AgentSessionList {
	forAgents: true;
	/** The host read its saved sessions: only then does a row's absence or presence mean anything. */
	ready: boolean;
	sessions: AgentSessionRow[];
}

export type AgentSessionRow = SessionInfo & { agentHidden?: true };

/** The host's side: its rows with every hidden one emptied of what would name it, or none while it cannot read them. */
export function agentSessionList(rows: readonly SessionInfo[] | null, hidden: ReadonlySet<string>): AgentSessionList {
	if (rows === null) return { forAgents: true, ready: false, sessions: [] };
	return {
		forAgents: true,
		ready: true,
		sessions: rows.map(row => {
			if (!hidden.has(row.path)) return row;
			const { autoTitle: _named, ...rest } = row;
			return { ...rest, title: null, firstMessage: "", agentHidden: true as const };
		}),
	};
}

/**
 * The asking side: the rows of a host's answer, or an error when the host could not keep hidden rows apart or has not
 * read its saved sessions yet (fail closed: either way nothing it lists can be vouched for).
 */
export function agentSessionRows(answer: unknown, deviceName: string): AgentSessionRow[] {
	const list =
		answer && typeof answer === "object" && !Array.isArray(answer) ? (answer as Partial<AgentSessionList>) : null;
	if (list?.forAgents === true && Array.isArray(list.sessions)) {
		if (list.ready === true) return list.sessions;
		throw new Error(`${deviceName} has not read its saved sessions yet; try again in a moment.`);
	}
	throw new Error(
		`${deviceName} runs an older Momo that cannot keep the sessions hidden from agents apart; update it to list its saved sessions.`,
	);
}
