import {
	failureOf,
	hostedSummaries,
	isSessionDown,
	isUnsavedSession,
	type SessionSummary,
	type SummaryAgent,
	summaryAgentSnapshot,
	unsavedSessionKey,
} from "../../src/shared/session-summary";
import type { Compare } from "./verify";

export function verifySummaries(compare: Compare) {
	const ids = ["", "a", "tab", "tab:", "a:b", "탭", "🍑", "\u0000", "/tmp/tab:x", "C:\\tabs"];
	const paths = ["", "tab:", "TAB:", " tab:", "tab", "x:", "/"].flatMap(prefix => ids.map(id => prefix + id));
	compare("summary_key", paths, path => ({
		key: unsavedSessionKey(path),
		unsaved: isUnsavedSession({ sessionPath: path }),
	}));
	const row = (sessionPath: string, tabId: string, openFor?: string): SessionSummary => ({
		sessionPath,
		tabId,
		openFor,
		cwd: "/",
		kind: "agent",
		status: "ready",
		agents: [],
	});
	const groups = [
		[],
		...paths.flatMap((path, i) =>
			[undefined, "", "device", "기기"].map(device => [
				row(path, "a", device),
				row(paths[(i + 1) % paths.length], "b", "peer"),
				row(path, "c"),
				row(path, "d", device),
			]),
		),
	];
	compare(
		"summary_hosted",
		groups.map(group => group.map(({ sessionPath, openFor }) => ({ sessionPath, openFor }))),
		(_, i) => hostedSummaries(groups[i]).map(session => groups[i].indexOf(session)),
	);
	const statuses = ["asleep", "starting", "ready", "running", "exited", "error", "restarting", "waiting", "ERROR", ""];
	const payloads = statuses.flatMap(status =>
		[undefined, "", "offline", "재시작 🍑"].flatMap(message =>
			[undefined, { attempt: 0, maxAttempts: 3 }, { attempt: 3, maxAttempts: 3 }].map(restart => ({
				status,
				message,
				restart,
			})),
		),
	);
	compare("summary_failure", payloads, payload => ({
		down: isSessionDown(payload),
		failure: failureOf(payload) ?? null,
	}));
	const agents: SummaryAgent[] = [];
	for (const agentSource of [undefined, "bundled", "project", "user"] as const) {
		for (const kind of [undefined, "sub", "advisor"] as const) {
			for (let mask = 0; mask < 81; mask++) {
				const field = (i: number) => [undefined, "", ids[i + 4]][Math.floor(mask / 3 ** i) % 3];
				agents.push({
					id: "agent",
					index: mask,
					agent: "review",
					status: statuses[mask % 8],
					startedAt: 1700000000000 + mask,
					agentSource,
					kind,
					title: field(0),
					parentToolCallId: field(1),
					parentSubagentId: field(2),
					sessionFile: field(3),
					tokens: 42,
					step: "ignored",
				});
			}
		}
	}
	compare("summary_agent", agents, summaryAgentSnapshot);
}
