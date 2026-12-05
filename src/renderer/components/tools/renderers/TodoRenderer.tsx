import { CheckCircle2, Circle, CircleDot, ListTodo, MinusCircle, XCircle } from "lucide-react";
import type { TodoTask } from "../../../../shared/rpc-types";
import { cx } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import type { ToolRendererProps } from "../ToolCard";
import { resultBodyText, resultDetails } from "./result";

/** Task payload inside `details.phases` — rpc TodoTask plus the optional blocker note. */
type TodoDetailsTask = TodoTask & { blocker?: string };

interface TodoDetailsPhase {
	name: string;
	tasks: TodoDetailsTask[];
}

/** Task that transitioned to completed in this update (details.completedTasks). */
interface TodoCompletionTransition {
	phase: string;
	content: string;
}

const STATUS_META: Record<TodoTask["status"], { icon: typeof Circle; color: string }> = {
	pending: { icon: Circle, color: "var(--sc-text-subtle)" },
	in_progress: { icon: CircleDot, color: "var(--sc-accent)" },
	completed: { icon: CheckCircle2, color: "var(--sc-success)" },
	blocked: { icon: XCircle, color: "var(--sc-warning)" },
	abandoned: { icon: MinusCircle, color: "var(--sc-text-subtle)" },
};

function asPhases(value: unknown): TodoDetailsPhase[] {
	if (!Array.isArray(value)) return [];
	const phases: TodoDetailsPhase[] = [];
	for (const entry of value) {
		if (entry == null || typeof entry !== "object") continue;
		const record = entry as Record<string, unknown>;
		if (typeof record.name !== "string" || !Array.isArray(record.tasks)) continue;
		const tasks = record.tasks.filter(
			(task): task is TodoDetailsTask =>
				task != null && typeof task === "object" && typeof (task as TodoDetailsTask).content === "string",
		);
		phases.push({ name: record.name, tasks });
	}
	return phases;
}

function asCompletedTasks(value: unknown): TodoCompletionTransition[] {
	if (!Array.isArray(value)) return [];
	return value.filter(
		(entry): entry is TodoCompletionTransition =>
			entry != null &&
			typeof entry === "object" &&
			typeof (entry as TodoCompletionTransition).phase === "string" &&
			typeof (entry as TodoCompletionTransition).content === "string",
	);
}

/** Single-op `{op,task?,phase?}` plus the legacy `{ops:[...]}` batch shape. */
interface TodoArgOp {
	op?: string;
	task?: string;
	phase?: string;
}

function normalizeTodoOps(args: Record<string, unknown>): TodoArgOp[] {
	if (Array.isArray(args.ops)) {
		return args.ops.filter((entry): entry is TodoArgOp => entry != null && typeof entry === "object");
	}
	return typeof args.op === "string" ? [args as TodoArgOp] : [];
}

/**
 * Phases the latest update touched, plus the active (in_progress) phase —
 * port of the TUI's computeTouchedPhases. `null` = no usable signal.
 */
function computeTouchedPhases(
	args: Record<string, unknown>,
	phases: TodoDetailsPhase[],
	completedTasks: TodoCompletionTransition[],
): Set<string> | null {
	const touched = new Set<string>();
	for (const phase of phases) {
		if (phase.tasks.some(task => task.status === "in_progress")) touched.add(phase.name);
	}
	for (const transition of completedTasks) touched.add(transition.phase);
	for (const op of normalizeTodoOps(args)) {
		if (op.op === "init") {
			for (const phase of phases) touched.add(phase.name);
			break;
		}
		if (typeof op.phase === "string" && op.phase) {
			const named = phases.find(phase => phase.name === op.phase);
			if (named) touched.add(named.name);
		}
		if (typeof op.task === "string" && op.task) {
			const located = phases.find(phase => phase.tasks.some(task => task.content === op.task));
			if (located) touched.add(located.name);
		}
	}
	return touched.size > 0 ? touched : null;
}

const ROMAN_PAIRS: Array<[number, string]> = [
	[1000, "M"],
	[900, "CM"],
	[500, "D"],
	[400, "CD"],
	[100, "C"],
	[90, "XC"],
	[50, "L"],
	[40, "XL"],
	[10, "X"],
	[9, "IX"],
	[5, "V"],
	[4, "IV"],
	[1, "I"],
];

/** One-based ASCII roman numeral for display (I, II, III, IV, …). A copy of
 * stock `phaseRomanNumeral` (pi-coding-agent/src/tools/details/todo.ts), which the renderer
 * cannot import; todo-stock.test.ts pins it to stock. */
export function phaseRomanNumeral(oneBasedIndex: number): string {
	if (oneBasedIndex <= 0) return "";
	let out = "";
	let rem = oneBasedIndex;
	for (const [value, sym] of ROMAN_PAIRS) {
		while (rem >= value) {
			out += sym;
			rem -= value;
		}
	}
	return out;
}

/**
 * Todo: phase→task tree with status icons, per-phase progress bars,
 * touched-phase emphasis, and just-completed task highlighting. Reads the
 * snapshot from `details.phases` (live partialResult first while streaming).
 */
export function TodoRenderer({ args, result, isError, isPartial, partialResult }: ToolRendererProps) {
	const t = useT();
	const details = resultDetails(result);
	const liveDetails = resultDetails(partialResult);
	const phases = asPhases(details?.phases ?? liveDetails?.phases).filter(phase => phase.tasks.length > 0);
	const completedTasks = asCompletedTasks(details?.completedTasks ?? liveDetails?.completedTasks);

	if (isError) {
		const errorText = resultBodyText(result).trim() || resultBodyText(partialResult).trim();
		return (
			<div className="flex items-start gap-1.5 text-omp-sm text-[var(--sc-danger)]">
				<XCircle className="size-(--sc-icon-sm) mt-0.5 shrink-0" />
				<span className="whitespace-pre-wrap">{errorText || t("todoPanel.updateFailed")}</span>
			</div>
		);
	}

	if (phases.length === 0) {
		// Provider text on the fallback path (todo summary or refusal note).
		const fallback = resultBodyText(result).trim() || resultBodyText(partialResult).trim();
		return <div className="text-omp-sm italic text-[var(--sc-text-subtle)]">{fallback || t("tools.todo.empty")}</div>;
	}

	// Tasks that just transitioned to completed, keyed by phase — rendered in
	// success color (instead of dim) to mark the completion transition.
	const justCompletedByPhase = new Map<string, Set<string>>();
	for (const transition of completedTasks) {
		let keys = justCompletedByPhase.get(transition.phase);
		if (!keys) {
			keys = new Set<string>();
			justCompletedByPhase.set(transition.phase, keys);
		}
		keys.add(transition.content);
	}

	const multiPhase = phases.length > 1;
	const touched = multiPhase ? computeTouchedPhases(args, phases, completedTasks) : null;
	const totalTasks = phases.reduce((count, phase) => count + phase.tasks.length, 0);

	return (
		<div className="flex flex-col gap-2">
			<div className="flex items-center gap-1.5 text-omp-sm text-[var(--sc-text-muted)]">
				<ListTodo className="size-(--sc-icon-sm) text-[var(--sc-text-subtle)]" />
				{t("tools.todo.phases", { count: phases.length })}
				<span className="text-[var(--sc-text-subtle)]">·</span>
				{t("tools.todo.tasks", { count: totalTasks })}
				{isPartial && <span className="text-[var(--sc-accent)]">{t("tools.todo.updating")}</span>}
			</div>
			{phases.map((phase, phaseIndex) => {
				const doneCount = phase.tasks.filter(task => task.status === "completed").length;
				const isTouched = touched?.has(phase.name) ?? false;
				const justCompleted = justCompletedByPhase.get(phase.name);
				return (
					<div key={`${phaseIndex}:${phase.name}`}>
						<div className="mb-1 flex items-center gap-2">
							<span
								className={cx(
									"text-omp-sm font-semibold",
									isTouched ? "text-[var(--sc-accent)]" : "text-[var(--sc-text)]",
								)}
							>
								{multiPhase ? `${phaseRomanNumeral(phaseIndex + 1)}. ` : ""}
								{phase.name}
							</span>
							<div
								className="h-1 flex-1 overflow-hidden rounded-full bg-[var(--sc-selected)]" // surface-ok: progress bar track
							>
								<div
									className="h-full origin-left rounded-full bg-[var(--sc-success)] transition-transform duration-(--sc-duration-med) ease-(--sc-ease-standard)"
									style={{ transform: `scaleX(${phase.tasks.length ? doneCount / phase.tasks.length : 0})` }}
								/>
							</div>
							<span className="font-mono text-omp-xxs tabular-nums text-[var(--sc-text-subtle)]">
								{doneCount}/{phase.tasks.length}
							</span>
						</div>
						<div className="flex flex-col gap-0.5">
							{phase.tasks.map((task, taskIndex) => {
								const meta = STATUS_META[task.status] ?? STATUS_META.pending;
								const Icon = meta.icon;
								const isNewlyCompleted =
									task.status === "completed" && (justCompleted?.has(task.content) ?? false);
								return (
									<div
										key={`${taskIndex}:${task.content}`}
										className="flex items-start gap-1.5 px-1 text-omp-sm"
									>
										<Icon className="size-(--sc-icon-sm) mt-0.5 shrink-0" style={{ color: meta.color }} />
										<span
											className={cx(
												"min-w-0 flex-1 leading-[1.4]",
												task.status === "completed" &&
													(isNewlyCompleted
														? "text-[var(--sc-success)] line-through"
														: "text-[var(--sc-text-subtle)] line-through"),
												task.status === "abandoned" &&
													"text-[var(--sc-text-subtle)] line-through opacity-60",
												task.status === "in_progress" && "text-[var(--sc-text)]",
												(task.status === "pending" || task.status === "blocked") &&
													"text-[var(--sc-text-muted)]",
											)}
										>
											{task.content}
										</span>
										{task.status === "blocked" && (
											<span className="shrink-0 text-omp-xxs font-medium text-[var(--sc-danger)]">
												{task.blocker
													? `${t("todoPanel.status.blocked")}: ${task.blocker}`
													: t("todoPanel.status.blocked")}
											</span>
										)}
									</div>
								);
							})}
						</div>
					</div>
				);
			})}
		</div>
	);
}
