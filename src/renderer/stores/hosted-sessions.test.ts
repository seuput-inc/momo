/**
 * A row finds its computer's summary by its session file whatever the spelling (#42): a Windows host's list may say
 * `C:\…` where its omp says `c:/…`, and a bot's chat working with no tab here is found by its file alone.
 */
import { describe, expect, it } from "vitest";
import type { SessionSummary } from "../../shared/session-summary";
import { summaryMap, tabSummary } from "./hosted-sessions";

const summary = (sessionPath: string, over: Partial<SessionSummary> = {}): SessionSummary => ({
	sessionPath,
	tabId: `t-${sessionPath}`,
	cwd: "C:\\Users\\admin\\.momo\\bots\\w",
	kind: "agent",
	status: "running",
	agents: [],
	...over,
});

describe("summaries by session file", () => {
	it("finds a Windows file by any case, slash or extended prefix, and keeps exact keys first", () => {
		const running = summary("c:/Users/admin/.omp/agent/sessions/w/x.jsonl");
		const map = summaryMap([running, summary("/Users/me/s.jsonl")], { windows: true });
		expect(map.get("C:\\Users\\admin\\.omp\\agent\\sessions\\w\\x.jsonl")).toBe(running);
		expect(map.get("\\\\?\\C:\\USERS\\admin\\.omp\\agent\\sessions\\w\\x.jsonl")).toBe(running);
		expect(map.has("c:\\users\\admin\\.omp\\agent\\sessions\\w\\x.jsonl")).toBe(true);
		expect(map.get("C:\\Users\\admin\\.omp\\agent\\sessions\\w\\y.jsonl")).toBeUndefined();
		expect(map.get("/Users/me/s.jsonl")?.sessionPath).toBe("/Users/me/s.jsonl");
		// A POSIX path stays case-sensitive.
		expect(map.get("/users/me/s.jsonl")).toBeUndefined();
		expect([...map.keys()]).toEqual(["c:/Users/admin/.omp/agent/sessions/w/x.jsonl", "/Users/me/s.jsonl"]);
	});

	it("finds a drive path with no host rules too (a Windows app's own list, a host that has not said)", () => {
		const running = summary("C:\\s\\x.jsonl");
		expect(summaryMap([running]).get("c:/s/x.jsonl")).toBe(running);
	});

	it("finds a tab's summary on its computer by its file spelled another way", () => {
		const running = summary("c:/s/x.jsonl");
		const state = {
			summaries: { "": { version: "e.1", sessions: [running] }, win: { version: "e.1", sessions: [running] } },
		};
		expect(tabSummary(state, { id: "t", sessionPath: "C:\\s\\x.jsonl" })).toBe(running);
		expect(tabSummary(state, { id: "t", sessionPath: "C:\\s\\x.jsonl", device: "win" }, { windows: true })).toBe(
			running,
		);
		expect(tabSummary(state, { id: "t", sessionPath: "C:\\s\\other.jsonl" })).toBeUndefined();
	});
});
