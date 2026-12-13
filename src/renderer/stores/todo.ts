import { createStore } from "zustand/vanilla";
import type { TodoDriftState } from "../../../resources/gui-bridge/todo-drift-contracts";
import type { TodoPhase, TodoTask } from "../../shared/rpc-types";
import { createScopedStoreHook } from "./session-runtime-context";

export interface UiTodoTask extends TodoTask {
	id: string;
}

export interface UiTodoPhase extends Omit<TodoPhase, "tasks"> {
	id: string;
	tasks: UiTodoTask[];
}

/**
 * One archived todo state: appended whenever the phases actually change after
 * the session's first hydration, rendered as a transcript snapshot row. The
 * first setPhases after a reset is hydration (get_state pull), never a
 * change; later identical re-applies (every agent_end re-pulls state) are
 * compared by name, content and status so the archive only carries real edits.
 */
export interface TodoSnapshot {
	id: string;
	ts: number;
	phases: TodoPhase[];
	/** Captured at the edit: idle changes must never rewrite a finished run. */
	duringTurn?: boolean;
	/** Separates runs and idle periods when coalescing progress updates. */
	epoch?: number;
	/** Capture-time run identity; independent of projected/hidden transcript messages. */
	turnStartedAt?: number;
	/** Closed by agent_end; a later todo-only turn cannot borrow this run's card. */
	endedAt?: number;
}

/** Archive cap — the transcript keeps the newest snapshots, drops the oldest. */
const HISTORY_LIMIT = 30;

export interface TodoStore {
	phases: UiTodoPhase[];
	reminderVisible: boolean;
	reminderTodos: TodoTask[];
	/** Change archive since the session's first hydration (transcript rows). */
	history: TodoSnapshot[];
	/** False until the first post-reset setPhases — that one is hydration, not a change. */
	historyHydrated: boolean;
	/** Mirrors the session's agent run (agent_start → agent_end, or a get_state snapshot). */
	turnActive: boolean;
	turnStartedAt: number | null;
	/**
	 * The last turn that ended in this tab, noted as it ends: the work board's "Current work" counts its changes while
	 * idle. Kept with the tab's runtime, so a board or strip mounted after the turn (a phone opening the strip) has it.
	 */
	lastTurn: { start: number; end: number } | null;
	/** A wire message/authoritative transcript replaced the provisional receipt clock. */
	turnSourceKnown: boolean;
	historyEpoch: number;
	/**
	 * Keep an all-closed list on the dock: set when the running turn finishes it
	 * (released when that turn ends) or when the user reopens it explicitly.
	 */
	keepClosedVisible: boolean;
	/**
	 * When the list last changed and whether it is behind the work (the bridge's reading: get_state `todoDrift` and
	 * `todo_drift` frames); null until one arrives. A change seen here reads as fresh at once, ahead of the bridge.
	 */
	drift: TodoDriftState | null;
	setDrift: (drift: TodoDriftState | null) => void;
	setPhases: (phases: readonly TodoPhase[] | null | undefined) => void;
	setTurnActive: (active: boolean, turnStartedAt?: number) => void;
	revealClosed: () => void;
	autoClearCompleted: () => void;
	showReminder: (todos: TodoTask[]) => void;
	clearReminder: () => void;
	reset: () => void;
}

const initialState = {
	phases: [] as UiTodoPhase[],
	reminderVisible: false,
	reminderTodos: [] as TodoTask[],
	history: [] as TodoSnapshot[],
	historyHydrated: false,
	turnActive: false,
	turnStartedAt: null as number | null,
	lastTurn: null as { start: number; end: number } | null,
	turnSourceKnown: false,
	historyEpoch: 0,
	keepClosedVisible: false,
	drift: null as TodoDriftState | null,
};

/**
 * A snapshot without a list reads as no list: a paired host older than the field (or a backend lane that left it
 * out) must never throw here, because `applySessionState` runs inside the tab's ready sync and a throw skipped the
 * rest of it (clearing a stale stream, the approval read, the queue read).
 */
function normalizePhases(phases: readonly TodoPhase[] | null | undefined, previous: UiTodoPhase[]): UiTodoPhase[] {
	if (!Array.isArray(phases)) return previous.length ? [] : previous;
	const next = phases.map((phase: TodoPhase, phaseIndex) => {
		const old = previous[phaseIndex];
		const existingPhaseId = "id" in phase && typeof phase.id === "string" ? phase.id : null;
		const phaseId = existingPhaseId ?? `phase:${phaseIndex}:${phase.name}`;
		const tasks: readonly TodoTask[] = Array.isArray(phase.tasks) ? phase.tasks : [];
		const normalized = tasks.map((task, taskIndex) => {
			const prior = old?.tasks[taskIndex];
			const id = "id" in task && typeof task.id === "string" ? task.id : `${phaseId}:task:${taskIndex}`;
			return prior && prior.id === id && prior.content === task.content && prior.status === task.status
				? prior
				: { ...task, id };
		});
		return old &&
			old.id === phaseId &&
			old.name === phase.name &&
			old.tasks.length === normalized.length &&
			normalized.every((task, index) => task === old.tasks[index])
			? old
			: { ...phase, id: phaseId, tasks: normalized };
	});
	return next.length === previous.length && next.every((phase, index) => phase === previous[index]) ? previous : next;
}

/** UI ids never enter history. For coalescing progress within a turn, ignore status too. */
function sameTodo(left: TodoPhase[], right: TodoPhase[], includeStatus: boolean): boolean {
	return (
		left.length === right.length &&
		left.every((phase, index) => {
			const other = right[index]!;
			return (
				phase === other ||
				(phase.name === other.name &&
					phase.tasks.length === other.tasks.length &&
					phase.tasks.every((task, i) => {
						const prior = other.tasks[i]!;
						return task.content === prior.content && (!includeStatus || task.status === prior.status);
					}))
			);
		})
	);
}

/** Pending, running, or blocked work keeps the dock card up; completed/abandoned tasks are closed. */
function hasOpenTask(phases: readonly { tasks: readonly { status: TodoTask["status"] }[] }[]): boolean {
	return phases.some(phase =>
		phase.tasks.some(task => task.status === "pending" || task.status === "in_progress" || task.status === "blocked"),
	);
}

export const createTodoStore = () =>
	createStore<TodoStore>()((set, get) => ({
		...initialState,
		setPhases: phases => {
			const state = get();
			const next = normalizePhases(phases, state.phases);
			if (
				state.historyHydrated &&
				next === state.phases &&
				((!state.reminderVisible && !state.reminderTodos.length) || hasOpenTask(next))
			)
				return;
			const changed = state.historyHydrated && !sameTodo(next, state.phases, true);
			const live = {
				phases: next,
				historyHydrated: true,
				// A list the running turn just finished stays up until that turn ends;
				// hydrating an already-finished list (restore, turn start) does not.
				keepClosedVisible:
					next.some(phase => phase.tasks.length > 0) && (state.keepClosedVisible || (state.turnActive && changed)),
				// Progress answers the reminder, and a list without open work has nothing left to remind about.
				...(changed || !hasOpenTask(next) ? { reminderVisible: false, reminderTodos: [] } : {}),
			};
			if (!changed) {
				set(live);
				return;
			}
			const archivedPhases = next.map(phase => ({
				name: phase.name,
				tasks: phase.tasks.map(task => ({ content: task.content, status: task.status })),
			}));
			const previous = state.history.at(-1);
			const snapshot: TodoSnapshot =
				previous && previous.epoch === state.historyEpoch && sameTodo(previous.phases, archivedPhases, false)
					? { ...previous, phases: archivedPhases }
					: {
							id: `todo-snapshot-${Date.now()}-${state.history.length}`,
							ts: Date.now(),
							phases: archivedPhases,
							duringTurn: state.turnActive,
							epoch: state.historyEpoch,
							turnStartedAt: state.turnActive ? (state.turnStartedAt ?? undefined) : undefined,
						};
			const history =
				previous?.id === snapshot.id ? [...state.history.slice(0, -1), snapshot] : [...state.history, snapshot];
			if (history.length > HISTORY_LIMIT) history.shift();
			// A person's edit or an agent's todo call: fresh at once; the bridge's next reading confirms it.
			set({ ...live, history, drift: { changedAt: Date.now(), stale: null, received: [], receivedCount: 0 } });
		},
		setDrift: drift => set({ drift }),
		setTurnActive: (active, sourceTimestamp) =>
			set(state => {
				const changed = active !== state.turnActive;
				const sourceStart = Number.isFinite(sourceTimestamp) ? sourceTimestamp : undefined;
				const sourceKnown = active && (sourceStart !== undefined || (!changed && state.turnSourceKnown));
				const startedAt = !active
					? null
					: changed
						? (sourceStart ?? Date.now())
						: sourceStart === undefined
							? state.turnStartedAt
							: Math.min(state.turnStartedAt ?? sourceStart, sourceStart);
				if (!changed && startedAt === state.turnStartedAt && sourceKnown === state.turnSourceKnown) return state;
				const epoch = state.historyEpoch + Number(changed);
				const endedAt = active ? undefined : Date.now();
				const history = state.history.map(snapshot => {
					if (!active && snapshot.duringTurn && snapshot.epoch === state.historyEpoch) {
						return { ...snapshot, endedAt };
					}
					if (active && startedAt !== null) {
						if (snapshot.epoch === epoch && snapshot.duringTurn && snapshot.turnStartedAt !== startedAt) {
							return { ...snapshot, turnStartedAt: startedAt };
						}
						// A source timestamp can precede its presentation-frame receipt.
						if (snapshot.endedAt !== undefined && snapshot.endedAt > startedAt) {
							return { ...snapshot, endedAt: startedAt };
						}
					}
					return snapshot;
				});
				return {
					turnActive: active,
					turnStartedAt: startedAt,
					...(changed && !active && state.turnStartedAt !== null
						? { lastTurn: { start: state.turnStartedAt, end: endedAt ?? Date.now() } }
						: {}),
					turnSourceKnown: sourceKnown,
					historyEpoch: epoch,
					history,
					// Timestamp refinement does not release a finished list.
					keepClosedVisible: changed ? state.keepClosedVisible && active : state.keepClosedVisible,
				};
			}),
		revealClosed: () => set(state => ({ keepClosedVisible: state.phases.some(phase => phase.tasks.length > 0) })),
		autoClearCompleted: () =>
			set({
				phases: [],
				keepClosedVisible: false,
				reminderVisible: false,
				reminderTodos: [],
				historyHydrated: true,
			}),
		showReminder: todos => set({ reminderVisible: true, reminderTodos: todos }),
		clearReminder: () => set({ reminderVisible: false, reminderTodos: [] }),
		reset: () => set(initialState),
	}));

/** Whether the dock shows the todo card: open work, a list the running turn just finished, or a reminder. */
export function selectTodoCardVisible(state: TodoStore): boolean {
	return state.reminderVisible || state.keepClosedVisible || hasOpenTask(state.phases);
}

const defaultTodoStore = createTodoStore();
export const useTodoStore = createScopedStoreHook("todo", defaultTodoStore);
