import { describe, expect, it } from "vitest";
import type { SessionInfo } from "../../shared/ipc-types";
import { indexSessionTabs } from "../../shared/session-path-match";
import { familyRows, filterSidebarRows, indexRowTabs, type SidebarFacts } from "../../shared/sidebar-rows";
import { reportLatency } from "../test-support/interaction-latency";
import { partitionSessions, rankSessions, splitSessionQuery } from "./session-search";

function row(id: string, overrides: Partial<SessionInfo> = {}): SessionInfo {
	return {
		path: `/s/${id}.jsonl`,
		id,
		title: id,
		cwd: "/work",
		created: "2026-01-01T00:00:00Z",
		modified: "2026-01-01T00:00:00Z",
		messageCount: 2,
		size: 10,
		status: "complete",
		firstMessage: "hello",
		...overrides,
	};
}

describe("rankSessions", () => {
	it("finds a renamed session by its automatic title as well as by the name", () => {
		const renamed = row("renamed", { title: "Release prep", autoTitle: "Fix the login redirect" });
		const other = row("other");
		expect(rankSessions([other, renamed], "login redirect")).toEqual([renamed]);
		expect(rankSessions([other, renamed], "release")).toEqual([renamed]);
	});

	it("narrows by repo: and path: before ranking the free text", () => {
		const app = row("app", { cwd: "/code/acme/app", firstMessage: "fix login" });
		const site = row("site", { cwd: "/code/acme/site", firstMessage: "fix login" });
		const other = row("other", { cwd: "/code/zeta/tool", firstMessage: "fix login" });
		expect(rankSessions([app, site, other], "repo:ACME/APP login")).toEqual([app]);
		expect(rankSessions([app, site, other], 'path:"acme/" repo:site')).toEqual([site]);
		expect(rankSessions([app, site, other], "path:zeta", "recent", () => "anything")).toEqual([other]);
		expect(rankSessions([app, site, other], "repo:nowhere")).toEqual([]);
	});
});

describe("splitSessionQuery", () => {
	it("keeps operator-looking text inside a word literal and drops empty operators", () => {
		expect(splitSessionQuery('myrepo:x "a b" path: repo:"Acme App" https://h/path:x')).toEqual({
			text: 'myrepo:x "a b" https://h/path:x',
			repo: ["acme app"],
			path: [],
		});
	});
});

it("ranks literal matches before fuzzy ones and breaks case-insensitive ties by recency", () => {
	const old = row("a", { title: "Notes" });
	const recent = row("b", { title: "NOTES", modified: "2026-11-01T00:00:00Z" });
	const fuzzy = row("c", { title: "A node tree export service" });
	expect(rankSessions([old, fuzzy, recent], "notes", "alpha")).toEqual([recent, old, fuzzy]);
});

it("partitions the ranked list with one lookup per row, ignoring ghosts and other devices", () => {
	const sessions = [row("a"), row("b"), row("c")];
	const tabs = [
		{ id: "ghost", sessionPath: "/s/a.jsonl", ghost: true },
		{ id: "remote", sessionPath: "/s/b.jsonl", device: "other" },
		{ id: "first", sessionPath: "/s/./c.jsonl" },
		{ id: "second", sessionPath: "/s/c.jsonl" },
	];
	const tabFor = indexSessionTabs(tabs);
	let reads = 0;
	const result = partitionSessions(sessions, path => {
		reads++;
		return tabFor(path);
	});
	expect(result.held).toEqual([sessions[2]]);
	expect(result.rest).toEqual(sessions.slice(0, 2));
	expect(reads).toBe(3);
	expect(tabFor("/s/c.jsonl")?.id).toBe("first");
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times sidebar projection and session search for 2,500 sessions and 100 tabs",
	() => {
		const sessions = Array.from({ length: 2500 }, (_, i) =>
			row(String(i), {
				title: `Task ${(i * 997) % 2500}`,
				cwd: `/work/project-${i % 25}`,
				modified: new Date(Date.UTC(2026, 0, 1) + ((i * 113) % 2500) * 60000).toISOString(),
			}),
		);
		const tabs = sessions
			.filter((_, i) => i % 25 === 0)
			.map(({ id, path, cwd, created }) => ({
				id,
				sessionPath: path,
				cwd,
				seenAt: created,
				kind: "agent" as const,
				status: "ready",
				title: null,
			}));
		const facts: SidebarFacts = {
			sessions,
			tabs,
			usedThere: new Set(),
			closed: new Set(),
			projects: [],
			removed: [],
			folder: () => ({ gone: false }),
			workspace: null,
			titleOf: session => session.title ?? "",
			hasContent: () => true,
			runOf: () => null,
			archived: new Set(),
			nested: new Set(),
			order: { pinnedSessions: [], pinnedGroups: [], groupOrder: [], sessionOrder: () => undefined },
			query: "",
			nameOf: cwd => cwd,
		};
		const sidebar: number[] = [];
		const filter: number[] = [];
		const picker: number[] = [];
		const alpha: number[] = [];
		const base = familyRows(facts, tabs);
		for (let n = -5; n < 100; n++) {
			const first = performance.now();
			const { rows } = familyRows(facts, tabs);
			const tabFor = indexRowTabs(tabs);
			const count = rows.sessions.filter(tabFor).length;
			const second = performance.now();
			const query = n % 2 === 0 ? "task 1" : "task 2";
			const filtered = filterSidebarRows(base.rows, query, facts);
			const third = performance.now();
			const ranked = rankSessions(sessions, "task", "recent");
			const tabAt = indexSessionTabs(tabs);
			const { held, rest } = partitionSessions(ranked, tabAt);
			const fourth = performance.now();
			const sorted = rankSessions(sessions, "task", "alpha");
			const fifth = performance.now();
			expect(count).toBe(tabs.length);
			expect(filtered.groups).toHaveLength(base.rows.groups.length);
			expect(held).toHaveLength(tabs.length);
			expect(rest).toHaveLength(sessions.length - tabs.length);
			expect(sorted).toHaveLength(sessions.length);
			if (n >= 0) {
				sidebar.push(second - first);
				filter.push(third - second);
				picker.push(fourth - third);
				alpha.push(fifth - fourth);
			}
		}
		reportLatency("sidebar family + open tabs", sidebar);
		reportLatency("sidebar filter", filter);
		reportLatency("picker rank + open tabs", picker);
		reportLatency("picker alphabetical", alpha);
	},
);
