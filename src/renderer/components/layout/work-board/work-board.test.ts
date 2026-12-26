import { describe, expect, it } from "vitest";
import type { ExtensionUIRequest, SubagentSnapshot, TodoTask } from "../../../../shared/rpc-types";
import type { AskKind } from "../../../lib/attention";
import { translate } from "../../../lib/i18n";
import { questionLabel, requestLabel } from "../../../lib/question-inbox";
import type { UiTodoTask } from "../../../stores/todo";
import {
	boardCounts,
	goalMeta,
	isWaitingSubagent,
	liveSubagents,
	TODO_BOARD_ROWS,
	todoBoard,
	workingSubagents,
} from "./work-board";

describe("goal row figure", () => {
	it("names the larger share used of the budget and the time, else the time run", () => {
		expect(goalMeta(null)).toBeUndefined();
		expect(goalMeta({ enabled: true, tokenBudget: 200_000, tokensUsed: 50_000 } as never)).toBe("25%");
		expect(
			goalMeta({
				enabled: true,
				tokenBudget: 200_000,
				tokensUsed: 50_000,
				timeLimitSeconds: 100,
				timeUsedSeconds: 90,
			} as never),
		).toBe("90%");
		expect(goalMeta({ enabled: true, tokenBudget: 100, tokensUsed: 250 } as never)).toBe("100%");
		expect(goalMeta({ enabled: true, timeUsedSeconds: 90 } as never)).toBe("1m 30s");
		expect(goalMeta({ enabled: true } as never)).toBeUndefined();
	});
});

describe("todoBoard", () => {
	const task = (content: string, status: TodoTask["status"]) => ({ id: content, content, status });
	const phase = (...tasks: UiTodoTask[]) => {
		const name = tasks[0]?.content ?? "Empty";
		return { id: name, name, tasks };
	};

	it("counts done over total and names the active task, leaving abandoned ones out", () => {
		const board = todoBoard([
			phase(task("a", "completed"), task("b", "in_progress")),
			phase(task("c", "pending"), task("d", "abandoned")),
		]);
		expect(board).toMatchObject({ done: 1, total: 3, active: "b", hidden: 0 });
		expect(board?.rows.map(row => row.content)).toEqual(["b", "c"]);
	});

	it("has no board for an empty or fully abandoned list", () => {
		expect(todoBoard([])).toBeNull();
		expect(todoBoard([phase(task("x", "abandoned"))])).toBeNull();
	});

	it("shows a window around the first open task and counts the rest", () => {
		const tasks = Array.from({ length: 20 }, (_, index) => task(`t${index}`, index < 9 ? "completed" : "pending"));
		const board = todoBoard([phase(...tasks)]);
		expect(board?.rows).toHaveLength(TODO_BOARD_ROWS);
		expect(board?.rows[0]?.content).toBe("t9");
		expect(board?.hidden).toBe(20 - 9 - TODO_BOARD_ROWS);
		expect(board?.active).toBeNull();
		expect(board?.done).toBe(9);
		expect(board?.segments).toHaveLength(20);
	});

	it("folds a finished list whole: no struck-through rows, short or long", () => {
		for (const length of [3, 10]) {
			const tasks = Array.from({ length }, (_, index) => task(`t${index}`, "completed"));
			expect(todoBoard([phase(...tasks)])).toMatchObject({ rows: [], hidden: 0, done: length });
		}
	});

	it("folds every finished task into one count wherever it sits, and lists the unfinished ones in order", () => {
		// The user's report: three done before the task in progress folded, two done after it stayed listed.
		const board = todoBoard([
			phase(
				task("a", "completed"),
				task("b", "completed"),
				task("c", "completed"),
				task("d", "in_progress"),
				task("e", "completed"),
				task("f", "completed"),
				task("g", "pending"),
			),
			phase(task("h", "completed"), task("i", "pending")),
		]);
		expect(board?.rows.map(row => row.content)).toEqual(["d", "g", "i"]);
		expect(board?.rows.every(row => row.status !== "completed")).toBe(true);
		expect(board).toMatchObject({ hidden: 0, done: 6, total: 9 });
	});

	it("counts the unfinished tasks past the row cap, never a finished one", () => {
		const statuses = ["pending", "completed", "pending", "pending", "completed", "pending", "pending", "pending"];
		const board = todoBoard([
			phase(...statuses.map((status, index) => task(`t${index}`, status as TodoTask["status"]))),
		]);
		expect(board?.rows.map(row => row.content)).toEqual(["t0", "t2", "t3", "t5", "t6"]);
		expect(board).toMatchObject({ done: 2, hidden: 1 });
	});
});

describe("liveSubagents", () => {
	const agent = (id: string, status: string, index: number): SubagentSnapshot => ({
		id,
		index,
		agent: "task",
		status,
		lastUpdate: 0,
	});

	it("keeps working and waiting agents in spawn order and drops settled ones", () => {
		const rows = liveSubagents(
			new Map([
				["c", agent("c", "running", 2)],
				["a", agent("a", "parked", 0)],
				["b", agent("b", "completed", 1)],
				["d", agent("d", "failed", 3)],
			]),
		);
		expect(rows.map(row => row.id)).toEqual(["a", "c"]);
	});
});

describe("requestLabel", () => {
	const base = { type: "extension_ui_request" } as const;
	const label = (request: ExtensionUIRequest) => requestLabel(request, translate);

	it.each([
		["bash", "bash"],
		["momo_ui", "momo_ui"],
		["a2ui", "momo_ui"],
		["mcp__momo__momo_a2ui", "momo_ui"],
		["mcp__other__momo_a2ui", "mcp__other__momo_a2ui"],
	])("labels local and paired approvals for %s consistently", (name, shown) => {
		const headline = `Allow tool: ${name}`;
		expect(
			label({
				...base,
				id: "1",
				method: "select",
				title: `${headline}\nDetails`,
				options: ["Approve", "Deny"],
			}),
		).toBe(`Allow ${shown}?`);
		expect(questionLabel("approval", headline, translate)).toBe(`Allow ${shown}?`);
	});

	it("uses a prompt's title and an ask's first question", () => {
		expect(label({ ...base, id: "2", method: "confirm", title: "Overwrite?", message: "" })).toBe("Overwrite?");
		expect(
			label({ ...base, id: "3", method: "ask", questions: [{ id: "q", question: "Which branch?", options: [] }] }),
		).toBe("Which branch?");
	});
});

describe("boardCounts", () => {
	const idle = {
		asks: [] as AskKind[],
		childrenWaiting: 0,
		childrenRunning: 0,
		agents: 0,
		agentsWorking: 0,
		jobs: 0,
		turnWorking: false,
	};

	it("counts what needs the person once: asks and waiting children", () => {
		const counts = boardCounts({ ...idle, asks: ["question", "approval"], childrenWaiting: 1 });
		expect(counts).toMatchObject({ asks: 2, children: 1, needs: 3, pulse: "waiting" });
		expect(counts.attention).toEqual({ kind: "question", count: 3 });
	});

	it("turns the pulse to waiting for a question or a waiting child, and to working while work goes on", () => {
		expect(boardCounts({ ...idle, childrenWaiting: 1, turnWorking: true })).toMatchObject({ pulse: "waiting" });
		expect(boardCounts({ ...idle, turnWorking: true })).toMatchObject({ needs: 0, pulse: "working" });
		expect(boardCounts(idle)).toMatchObject({ needs: 0, pulse: "idle" });
	});

	it("counts subagents and jobs as running and children at work apart, a parked subagent not as working", () => {
		const counts = boardCounts({ ...idle, agents: 3, agentsWorking: 1, jobs: 2, childrenRunning: 1 });
		expect(counts).toMatchObject({ running: 5, childrenRunning: 1, working: 4, pulse: "working" });
	});

	it("reads a lone running child, or a turn, as working", () => {
		expect(boardCounts({ ...idle, childrenRunning: 1 })).toMatchObject({ running: 0, working: 1, pulse: "working" });
		expect(boardCounts({ ...idle, turnWorking: true })).toMatchObject({ running: 0, working: 1, pulse: "working" });
		expect(boardCounts(idle)).toMatchObject({ needs: 0, working: 0, pulse: "idle" });
	});
});

describe("workingSubagents", () => {
	it("leaves out a parked or idle subagent, which is live but not at work", () => {
		const agent = (id: string, status: SubagentSnapshot["status"]) => ({ id, status }) as SubagentSnapshot;
		expect(
			workingSubagents([agent("a", "running"), agent("b", "parked"), agent("c", "idle")]).map(a => a.id),
		).toEqual(["a"]);
		expect(isWaitingSubagent("parked")).toBe(true);
		expect(isWaitingSubagent("running")).toBe(false);
	});
});
