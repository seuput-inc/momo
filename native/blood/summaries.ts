import {
	applySummaryChange,
	failureOf,
	hostedSummaries,
	isSessionDown,
	isUnsavedSession,
	type SessionSummary,
	type SummaryAgent,
	type SummaryDelta,
	summaryAgentSnapshot,
	unsavedSessionKey,
	type VersionedSummaries,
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
	const versions = ["a.1", "a.2", "a.10", "b.1"];
	const updates: { held: VersionedSummaries | null; change: SummaryDelta | VersionedSummaries }[] = [];
	const snapshots = [
		[],
		[row("a", "old")],
		[row("b", "b"), row("a", "old"), row("b", "last")],
		[row("tab:🍑", "t"), row("", "empty")],
	];
	for (const current of [null, ...versions]) {
		for (const sessions of snapshots) {
			const held = current === null ? null : { version: current, sessions };
			for (const version of versions) {
				updates.push({ held, change: { version, sessions: [row("new", "full")] } });
				for (const base of versions) {
					for (const remove of [[], ["b", "b"], ["a", "missing", ""]]) {
						for (const set of [[], [row("a", "new")], [row("c", "first"), row("b", "new"), row("c", "last")]]) {
							updates.push({ held, change: { base, version, remove, set } });
						}
					}
				}
			}
		}
	}
	const compact = ({ sessionPath, tabId }: SessionSummary) => ({ sessionPath, tabId });
	const project = (copy: VersionedSummaries | null) =>
		copy && { version: copy.version, sessions: copy.sessions.map(compact) };
	compare(
		"summary_apply",
		updates.map(({ held, change }) => ({
			held: project(held),
			change: "sessions" in change ? project(change) : { ...change, set: change.set.map(compact) },
		})),
		(_, i) => project(applySummaryChange(updates[i].held, updates[i].change)),
	);
}
