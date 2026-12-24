/**
 * What `scripts/session-pace.ts` and `scripts/session-checks.ts` say of a session's time. The fold that measures it is
 * the bridge's (`resources/gui-bridge/session-pace-core.ts`), the one behind the `Pace:` line of a child's done report,
 * which `agentctl/service/pace.rs` words.
 *
 * Measured (4 Nov 2026, over that day's sessions): tool execution was 2 to 3 minutes of sessions whose wall was 22 to
 * 120 minutes; the rest was 90 to 230 model calls at a median of 4 to 6 s each.
 */

import { type Pace, paceFold } from "../../resources/gui-bridge/session-pace-core";

export { checkRun, type Pace, type ToolRow, unionSeconds } from "../../resources/gui-bridge/session-pace-core";

/** Model calls per tool call from which a session is reading and thinking instead of working. */
export const WASTE_CALL_RATIO = 1.5;
/** Polling shell commands or `proc://` reads from which a session should have backgrounded the job and `wait`ed. */
export const WASTE_POLLS = 5;
/**
 * Tool calls below which the ratio says nothing: every session ends with one answer past its last tool call, so one
 * tool call always reads 2.0 and two read 1.5 (measured on a two-call child, 4 Nov 2026).
 */
export const WASTE_MIN_TOOL_CALLS = 10;
/** Reads of one file from which the session should have kept what it read. */
export const WASTE_READS = 10;

export function pace(lines: Iterable<string>): Pace {
	const fold = paceFold();
	for (const line of lines) fold.add(line);
	return fold.result();
}

export function percentile(values: number[], p: number): number {
	if (values.length === 0) return 0;
	const sorted = [...values].sort((a, b) => a - b);
	return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * p))] ?? 0;
}

export function toolCalls(result: Pace): number {
	return Object.values(result.tools).reduce((sum, row) => sum + row.calls, 0);
}

export function toolErrors(result: Pace): number {
	return Object.values(result.tools).reduce((sum, row) => sum + row.errors, 0);
}

/**
 * What the brief that opened this session can cut next time, or undefined: a file read `WASTE_READS` times or
 * more, or, past `WASTE_MIN_TOOL_CALLS`, `WASTE_CALL_RATIO` model calls per tool call or more (the session thought
 * and re-read instead of acting).
 */
export function waste(result: Pace): string | undefined {
	const parts: string[] = [];
	if (result.repeatRead && result.repeatRead.count >= WASTE_READS)
		parts.push(`read ${result.repeatRead.path} ×${result.repeatRead.count}`);
	const calls = toolCalls(result);
	if (calls >= WASTE_MIN_TOOL_CALLS && result.modelCalls / calls >= WASTE_CALL_RATIO)
		parts.push(`${(result.modelCalls / calls).toFixed(1)} model calls per tool call`);
	if (result.polls >= WASTE_POLLS) {
		const kinds = Object.entries(result.pollKinds ?? {})
			.sort((a, b) => b[1] - a[1])
			.map(([kind, count]) => `${kind} ×${count}`);
		parts.push(`polled ×${result.polls}${kinds.length > 0 ? ` (${kinds.join(", ")})` : ""}`);
	}
	return parts.length > 0 ? parts.join(", ") : undefined;
}

const span = (s: number): string => (s < 90 ? `${Math.round(s)} s` : `${Math.round(s / 60)} min`);

/**
 * `checks ×46 31 min (82% of tools)`: the checks started, the tool time one ran through, and its share of tool time;
 * `, 12 min saved by reuse` when `momo check` runs reused earlier results.
 */
function checksPart(result: Pace): string | undefined {
	if (!result.checks) return undefined;
	const share = result.toolS > 0 ? Math.round((result.checks.seconds / result.toolS) * 100) : 0;
	const saved = result.checks.savedS ? `, ${span(result.checks.savedS)} saved by reuse` : "";
	return `checks ×${result.checks.runs} ${span(result.checks.seconds)} (${share}% of tools${saved})`;
}

/** The one line a done report ends with: `Pace: wall 22 min · model+between-calls 20 min (156 calls, median 4.0 s) · tools 2 min · checks ×3 61 s (51% of tools) · errors 6`. */
export function paceLine(result: Pace): string {
	const parts = [
		`wall ${span(result.wallS)}`,
		`model+between-calls ${span(result.modelS)} (${result.modelCalls} calls, median ${percentile(result.thinkGaps, 0.5).toFixed(1)} s)`,
		`tools ${span(result.toolS)}`,
	];
	const checks = checksPart(result);
	if (checks) parts.push(checks);
	if (result.idleS > 0) parts.push(`idle ${span(result.idleS)}`);
	parts.push(`errors ${toolErrors(result)}`);
	const cut = waste(result);
	if (cut) parts.push(`waste: ${cut}`);
	return `Pace: ${parts.join(" · ")}`;
}
