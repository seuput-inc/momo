import {
	type FamilyState,
	familyCounts,
	isFoldedSubagent,
	isShownOpened,
	openedChildStatus,
	subagentFamilyState,
} from "../../src/renderer/components/layout/sidebar/sidebar-family";
import type { Compare } from "./verify";

export function verifyFamilies(compare: Compare) {
	const facts = Array.from({ length: 32 }, (_, bits) => ({
		waiting: !!(bits & 1),
		running: !!(bits & 2),
		finished: !!(bits & 4),
		failed: !!(bits & 8),
		unmerged: !!(bits & 16),
	}));
	compare("family_status", facts, openedChildStatus);
	const statuses = [
		"started",
		"running",
		"pending",
		"parked",
		"idle",
		"stale",
		"failed",
		"completed",
		"aborted",
		"cancelled",
		"restart-cut",
		"canceled",
		"unknown",
		"",
	];
	compare("family_agent", [...new Set(statuses.flatMap(s => [s, s.toUpperCase(), " " + s, s + " "]))], status => ({
		state: subagentFamilyState(status),
		folded: isFoldedSubagent(status),
	}));
	const opened = facts.flatMap(fact => [true, false, undefined].map(held => ({ facts: fact, held })));
	compare("family_shown", opened, ({ facts, held }) => isShownOpened({ status: openedChildStatus(facts), held }));
	const rosters = [[], ...statuses.flatMap(a => [[a], ...statuses.map(b => [a, b])]), statuses];
	const states: FamilyState[] = ["running", "waiting", "done", "failed", "unmerged", "idle"];
	const groups = [[], ...states.map(s => [s]), states, ["running", "running", "waiting"] satisfies FamilyState[]];
	const agents = (roster: string[]) => roster.map(status => ({ status }));
	compare(
		"family_counts",
		rosters.flatMap(roster =>
			groups.flatMap(children => [false, true].map(include => ({ roster, children, include }))),
		),
		({ roster, children, include }) =>
			familyCounts(
				agents(roster),
				children.map(state => ({ state })),
				include,
			),
	);
}
