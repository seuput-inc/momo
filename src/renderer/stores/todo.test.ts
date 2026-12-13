/**
 * Todo store snapshot archive: the first setPhases after a reset is session
 * hydration (never a change), later identical re-applies (every agent_end
 * re-pulls state) dedupe by name, content and status, and only real edits append
 * transcript snapshots — capped so the archive keeps the newest entries.
 * Dock card visibility: open work shows; a finished list lingers only until
 * the turn that finished it ends.
 */

import { afterEach, describe, expect, it } from "vitest";
import type { TodoPhase } from "../../shared/rpc-types";
import { reportLatency } from "../test-support/interaction-latency";
import { selectTodoCardVisible, useTodoStore } from "./todo";

function phase(name: string, ...tasks: Array<[string, string]>): TodoPhase {
	return {
		name,
		tasks: tasks.map(([content, status]) => ({ content, status: status as TodoPhase["tasks"][number]["status"] })),
	};
}

afterEach(() => {
	useTodoStore.getState().reset();
});

describe("todo snapshot archive", () => {
	it("keeps untouched rows stable without publishing identical reads, while honoring new editor ids", () => {
		const { setPhases } = useTodoStore.getState();
		const first = phase("Build", ["scaffold", "pending"]);
		const second = phase("Run", ["test", "pending"], ["publish", "blocked"]);
		setPhases([first, second]);
		const previous = useTodoStore.getState();
		setPhases(structuredClone([first, second]));
		expect(useTodoStore.getState()).toBe(previous);
		const renamed = { ...first, id: "stable", tasks: [{ ...first.tasks[0]!, id: "task-a" }] };
		setPhases([renamed, second]);
		expect(useTodoStore.getState().phases[0]).toEqual(renamed);
		expect(useTodoStore.getState().history).toEqual([]);
		setPhases([renamed, phase("Run", ["test", "completed"], ["publish", "blocked"])]);
		expect(useTodoStore.getState().phases[1]?.tasks[1]).toBe(previous.phases[1]?.tasks[1]);
		expect(useTodoStore.getState().history).toHaveLength(1);
	});

	it("clears a late reminder even when the list is already empty", () => {
		const { setPhases, showReminder } = useTodoStore.getState();
		setPhases([]);
		showReminder(phase("Run", ["test", "pending"]).tasks);
		setPhases([]);
		expect(useTodoStore.getState()).toMatchObject({ reminderVisible: false, reminderTodos: [] });
	});

	it("treats the first setPhases as hydration and records no snapshot", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		expect(useTodoStore.getState().history).toEqual([]);
		expect(useTodoStore.getState().historyHydrated).toBe(true);
	});

	it("reads a snapshot without a list (an older host, another backend's lane) as no list instead of throwing", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		for (const missing of [undefined, null, {} as unknown as TodoPhase[]]) {
			expect(() => useTodoStore.getState().setPhases(missing)).not.toThrow();
			expect(useTodoStore.getState().phases).toEqual([]);
		}
		const noTasks = { name: "Build" } as unknown as TodoPhase;
		useTodoStore.getState().setPhases([noTasks]);
		expect(useTodoStore.getState().phases).toEqual([{ name: "Build", id: "phase:0:Build", tasks: [] }]);
	});

	it("appends a snapshot only when the phases semantically change", () => {
		const store = useTodoStore.getState();
		store.setPhases([phase("Build", ["scaffold", "pending"])]);
		// Every agent_end re-pulls state with identical phases — no archive noise.
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		expect(useTodoStore.getState().history).toEqual([]);

		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"], ["wire", "in_progress"])]);
		const history = useTodoStore.getState().history;
		expect(history).toHaveLength(1);
		expect(history[0]?.phases[0]?.tasks.map(task => task.status)).toEqual(["completed", "in_progress"]);
	});

	it("updates one snapshot while the same todo list progresses", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"], ["wire", "pending"])]);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "in_progress"], ["wire", "pending"])]);
		const id = useTodoStore.getState().history[0]?.id;
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"], ["wire", "completed"])]);

		const history = useTodoStore.getState().history;
		expect(history).toHaveLength(1);
		expect(history[0]?.id).toBe(id);
		expect(history[0]?.phases[0]?.tasks.map(task => task.status)).toEqual(["completed", "completed"]);
	});
	it("never coalesces idle progress into the preceding run's final snapshot", () => {
		const store = useTodoStore.getState();
		store.setPhases([phase("Build", ["scaffold", "pending"], ["wire", "pending"])]);
		store.setTurnActive(true);
		store.setPhases([phase("Build", ["scaffold", "completed"], ["wire", "pending"])]);
		store.setTurnActive(false);
		const final = useTodoStore.getState().history.at(-1);
		store.setPhases([phase("Build", ["scaffold", "completed"], ["wire", "completed"])]);
		const history = useTodoStore.getState().history;
		expect(history).toHaveLength(2);
		expect(history[0]).toBe(final);
		expect(history[0]?.duringTurn).toBe(true);
		expect(history[1]?.duringTurn).toBe(false);
		expect(history[0]?.phases[0]?.tasks[1]?.status).toBe("pending");
	});
	it("starts a new archive group on the next run even with the same task list", () => {
		const store = useTodoStore.getState();
		store.setPhases([phase("Build", ["scaffold", "pending"])]);
		store.setTurnActive(true);
		store.setPhases([phase("Build", ["scaffold", "in_progress"])]);
		store.setTurnActive(false);
		store.setTurnActive(true);
		store.setPhases([phase("Build", ["scaffold", "completed"])]);
		expect(useTodoStore.getState().history).toHaveLength(2);
	});

	it("records an explicit clear transition as an empty snapshot", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		useTodoStore.getState().setPhases([]);
		const history = useTodoStore.getState().history;
		expect(history).toHaveLength(1);
		expect(history[0]?.phases).toEqual([]);
	});

	it("caps the archive at the newest entries", () => {
		for (let i = 0; i < 35; i++) {
			useTodoStore.getState().setPhases([phase("Build", [`task-${i}`, "pending"])]);
		}
		const history = useTodoStore.getState().history;
		expect(history).toHaveLength(30);
		expect(history.at(-1)?.phases[0]?.tasks[0]?.content).toBe("task-34");
	});

	it("resets the archive with the session", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		expect(useTodoStore.getState().history).toHaveLength(1);
		useTodoStore.getState().reset();
		expect(useTodoStore.getState().history).toEqual([]);
		expect(useTodoStore.getState().historyHydrated).toBe(false);
	});
});

describe("todo dock card visibility", () => {
	const visible = () => selectTodoCardVisible(useTodoStore.getState());

	it("shows while any task is pending, in progress, or blocked", () => {
		for (const status of ["pending", "in_progress", "blocked"]) {
			useTodoStore.getState().reset();
			useTodoStore.getState().setPhases([phase("Build", ["done", "completed"], ["open", status])]);
			expect(visible()).toBe(true);
		}
	});

	it("hides a cleared list and a list without tasks", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		useTodoStore.getState().setPhases([]);
		expect(visible()).toBe(false);
		useTodoStore.getState().setPhases([phase("Empty")]);
		expect(visible()).toBe(false);
	});

	it("holds a list the running turn finished until that turn ends", () => {
		useTodoStore.getState().setTurnActive(true);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "in_progress"])]);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"], ["idea", "abandoned"])]);
		expect(visible()).toBe(true);
		useTodoStore.getState().setTurnActive(false);
		expect(visible()).toBe(false);
		// agent_end re-pulls the same finished list — it stays gone.
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"], ["idea", "abandoned"])]);
		expect(visible()).toBe(false);
	});

	it("hides immediately when an idle edit closes the last open task", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		expect(visible()).toBe(false);
	});

	it("does not hold a finished list a new turn merely re-hydrates", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		useTodoStore.getState().setTurnActive(true);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		expect(visible()).toBe(false);
	});

	it("reveals a finished list on request until the next turn ends", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		useTodoStore.getState().revealClosed();
		expect(visible()).toBe(true);
		// Idle state snapshots do not take it away again.
		useTodoStore.getState().setTurnActive(false);
		expect(visible()).toBe(true);
		useTodoStore.getState().setTurnActive(true);
		useTodoStore.getState().setTurnActive(false);
		expect(visible()).toBe(false);
	});

	it("clears the reminder once the list progresses or has no open work", () => {
		const open = phase("Build", ["scaffold", "pending"], ["wire", "pending"]);
		useTodoStore.getState().setPhases([open]);
		useTodoStore.getState().showReminder(open.tasks);
		// Re-pulling the unchanged list keeps the reminder up.
		useTodoStore.getState().setPhases([open]);
		expect(useTodoStore.getState().reminderVisible).toBe(true);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"], ["wire", "pending"])]);
		expect(useTodoStore.getState()).toMatchObject({ reminderVisible: false, reminderTodos: [] });

		useTodoStore.getState().showReminder(open.tasks);
		useTodoStore.getState().setPhases([]);
		expect(useTodoStore.getState().reminderVisible).toBe(false);
		expect(visible()).toBe(false);
	});

	it("drops the turn and any held list on reset", () => {
		useTodoStore.getState().setTurnActive(true);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "pending"])]);
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		useTodoStore.getState().reset();
		expect(useTodoStore.getState()).toMatchObject({ turnActive: false, keepClosedVisible: false });
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"])]);
		expect(visible()).toBe(false);
	});
});

describe("todo list freshness", () => {
	const tenMinutesAgo = () => Date.now() - 10 * 60_000;
	const NONE_RECEIVED = { received: [], receivedCount: 0 };

	it("knows nothing about the list's last change until the session says", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "in_progress"])]);
		expect(useTodoStore.getState().drift).toBeNull();
	});

	it("reads a list the agent or a person just changed as fresh, whatever it was marked", () => {
		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "in_progress"], ["wire", "pending"])]);
		useTodoStore.getState().setDrift({
			changedAt: tenMinutesAgo(),
			stale: "instruction",
			received: [{ at: tenMinutesAgo() + 60_000, text: "Also wire the footer" }],
			receivedCount: 1,
		});
		const before = Date.now();

		useTodoStore.getState().setPhases([phase("Build", ["scaffold", "completed"], ["wire", "in_progress"])]);

		// The instructions counted since the last change start again with this one.
		const drift = useTodoStore.getState().drift;
		expect(drift).toEqual({ changedAt: expect.any(Number), stale: null, ...NONE_RECEIVED });
		expect(drift?.changedAt).toBeGreaterThanOrEqual(before);
	});

	it("keeps a list marked behind the work when the same list is read again", () => {
		const list = [phase("Build", ["scaffold", "in_progress"])];
		useTodoStore.getState().setPhases(list);
		const behind = { changedAt: tenMinutesAgo(), stale: "drift" as const, ...NONE_RECEIVED };
		useTodoStore.getState().setDrift(behind);

		useTodoStore.getState().setPhases(list);

		expect(useTodoStore.getState().drift).toEqual(behind);
	});

	it("forgets the reading with the session", () => {
		useTodoStore.getState().setDrift({ changedAt: tenMinutesAgo(), stale: "drift", ...NONE_RECEIVED });
		useTodoStore.getState().reset();
		expect(useTodoStore.getState().drift).toBeNull();
	});
});

it.runIf(process.env.MOMO_INTERACTION_PERF === "1")(
	"times a 5000 task refresh and progress edit",
	() => {
		const list = Array.from({ length: 50 }, (_, i) =>
			phase(
				String(i),
				...Array.from({ length: 100 }, (_, j): [string, string] => [
					`Task ${i}/${j} ${"x".repeat(100)}`,
					"pending",
				]),
			),
		);
		const { setPhases } = useTodoStore.getState();
		setPhases(list);
		const refresh: number[] = [];
		const progress: number[] = [];
		for (let i = 0; i < 200; i++) {
			const before = performance.now();
			setPhases(list);
			refresh.push(performance.now() - before);
			list[49]!.tasks[99]!.status = i % 2 ? "pending" : "completed";
			const start = performance.now();
			setPhases(list);
			progress.push(performance.now() - start);
		}
		reportLatency("Unchanged todo list", refresh);
		reportLatency("One task changed", progress);
	},
	30_000,
);
