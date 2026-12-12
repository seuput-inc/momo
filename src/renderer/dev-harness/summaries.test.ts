import { build } from "vite";
import { afterEach, expect, it, vi } from "vitest";
import { applySummaryChange, type SummariesChanged } from "../../shared/session-summary";
import { createHarnessSummaries } from "./summaries";

afterEach(() => {
	vi.useRealTimers();
});

it("bundles the harness summary driver for browsers without main or externalized Node modules", async () => {
	await build({
		configFile: false,
		logLevel: "silent",
		publicDir: false,
		build: {
			write: false,
			minify: false,
			lib: { entry: "src/renderer/dev-harness/summaries.ts", formats: ["es"], fileName: "summaries" },
		},
		plugins: [
			{
				name: "check-harness-imports",
				generateBundle() {
					const ids = [...this.getModuleIds()];
					expect(ids.some(id => id.endsWith("/dev-harness/summaries.ts"))).toBe(true);
					expect(ids.filter(id => /\/src\/main\/|^node:|browser-external/.test(id))).toEqual([]);
				},
			},
		],
	});
});

function setup() {
	vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
	const changes: SummariesChanged[] = [];
	const driver = createHarnessSummaries({ subagentsOf: () => [], onChange: change => changes.push(change) });
	return { driver, changes };
}

it("initializes fixture tabs, batches changes, and flushes deltas on a read", async () => {
	const { driver, changes } = setup();
	await Promise.resolve();
	const initial = driver.current();
	expect(initial.sessions.some(row => row.tabId === "tab-1")).toBe(true);
	driver.tab("new", { status: "running" });
	driver.progress("new", { id: "a", index: 1, assignment: "Title: First task", model: "model" });
	driver.progress("new", { id: "a", index: 1, task: "follow up" });
	vi.advanceTimersByTime(119);
	expect(changes).toEqual([]);
	vi.advanceTimersByTime(1);
	expect(changes).toHaveLength(1);
	const next = driver.current();
	expect(applySummaryChange(initial, changes[0].change)?.sessions).toEqual(expect.arrayContaining(next.sessions));
	expect(next.sessions.find(row => row.tabId === "new")).toMatchObject({
		sessionPath: "tab:new",
		agents: [{ title: "First task", model: "model", status: "running" }],
	});
	driver.lifecycle("new", { id: "a", index: 1, status: "completed" });
	expect(driver.current().sessions.find(row => row.tabId === "new")?.agents).toEqual([]);
	driver.tab("new", null);
	driver.current();
	expect(changes.at(-1)?.change).toMatchObject({ remove: ["tab:new"] });
});

it("ignores a superseded registry read and prioritizes requests for the same file", async () => {
	const { driver } = setup();
	driver.tab("running", { sessionPath: "file", status: "running" });
	driver.tab("waiting", { sessionPath: "file", ask: "input" });
	const row = { index: 1, agent: "task", status: "running", lastUpdate: 123 };
	driver.restart("running", [{ ...row, id: "old" }]);
	driver.restart("running", [{ ...row, id: "revived", live: false }]);
	await Promise.resolve();
	const rows = () => driver.current().sessions.filter(session => session.sessionPath === "file");
	expect(rows()).toMatchObject([{ tabId: "waiting" }]);
	driver.tab("waiting", { ask: undefined });
	expect(rows()).toMatchObject([{ tabId: "running", agents: [{ id: "revived", status: "stale", startedAt: 123 }] }]);
	expect(driver.current()).toBe(driver.current());
});

it("keeps host publications separate from local lifecycle and progress frames", async () => {
	const { driver, changes } = setup();
	await Promise.resolve();
	const initial = driver.current();
	expect(driver.hostCurrent("host")).toBeNull();
	driver.host("host", initial.sessions);
	expect(changes).toEqual([{ device: "host", change: driver.hostCurrent("host") }]);
	expect(driver.current()).toBe(initial);
	driver.lifecycle("tab-1", { id: "a", index: 1, status: "started", description: "Title: Temporary" });
	const agents = () => driver.current().sessions.find(row => row.tabId === "tab-1")?.agents;
	expect(agents()).toMatchObject([{ status: "running", title: "Temporary" }]);
	vi.advanceTimersByTime(50);
	driver.progress("tab-1", {
		id: "a",
		index: 1,
		task: "Complete assignment thoroughly:\n\nTitle: Original",
		tokens: 99,
	});
	driver.lifecycle("tab-1", { id: "a", index: 1, status: "failed" });
	expect(agents()).toMatchObject([{ status: "failed", title: "Original", tokens: 99 }]);
	expect(driver.hostCurrent("host")?.sessions).toEqual(initial.sessions);
});
