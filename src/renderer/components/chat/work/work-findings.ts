/**
 * What a finished card's verdict reads of the main agent's other calls (`stepOperations`) and of its whole turn
 * (`turnScope`), and the plain-text summary Copy puts on the clipboard, derived from the run's ledger alone (no model
 * call). Pure; `ExecutionGroup.tsx` draws it.
 */
import type { CheckKind } from "../../../../../resources/gui-bridge/command-verdict-core";
import { TURN_EDIT_TOOLS } from "../../../../shared/turn-edits";
import { agentDesktopCall, isAgentDesktopLookupMiss } from "../../../lib/agent-desktop-name";
import { resultText } from "../../../lib/format";
import { xdevWriteTarget } from "../../../lib/xdev";
import type { ToolEntry } from "../../../stores/tools";
import { acpFileTitlePath, editArgumentPaths, projectPath } from "../../tools/edit-args";
import { getToolActivity } from "../../tools/tool-header";
import type { WorkTurn } from "../chat-stream-utils";
import { isInterruptedError } from "./WorkStatus";
import {
	type CommandCall,
	commandOperation,
	type OperationCall,
	runKinds,
	type StepCall,
	type TurnScope,
} from "./work-checks";
import { guardRefusal, isSkippedWork } from "./work-view";

/** A call whose failure or success can decide a verdict: an edit, or any other call that is no read, search or `wait`. */
function decides(entry: ToolEntry): boolean {
	return (
		entry.toolName !== "wait" &&
		(TURN_EDIT_TOOLS.includes(entry.toolName) ||
			!["read", "search"].includes(getToolActivity(entry.toolName, entry.args).activity))
	);
}

/**
 * The card's main-agent calls other than commands (those come from the ledger, `commandOperation`) that can decide its
 * verdict: each settled failed call that is no read, search, `wait` or agent-desktop look that missed (`isAgentDesktopLookupMiss`), and the later calls of the same tool, the only
 * ones that can fix it. A card without such a failure has none, and costs nothing past the scan.
 */
export function stepOperations(entries: readonly (readonly [string, ToolEntry])[], stoppedAt?: number): StepCall[] {
	const settled = (entry: ToolEntry) =>
		entry.status !== "aborted" &&
		entry.status !== "pending" &&
		entry.status !== "running" &&
		!isInterruptedError(entry, stoppedAt);
	// An agent-desktop look that found nothing or asked wrongly decides nothing, as a read's or a search's does not.
	const isAgentDesktopLookupCall = (entry: ToolEntry) => {
		const desktop = agentDesktopCall(entry.toolName, entry.args);
		return desktop !== undefined && isAgentDesktopLookupMiss(desktop, entry.result);
	};
	// A call the shared-checkout guard refused is protection: neither a failure nor a fix.
	const failure = (entry: ToolEntry) =>
		entry.toolName !== "bash" &&
		(entry.status === "error" || entry.isError) &&
		settled(entry) &&
		guardRefusal(entry) === null &&
		!isAgentDesktopLookupCall(entry) &&
		decides(entry);
	const first = entries.findIndex(([, entry]) => failure(entry));
	if (first < 0) return [];
	// Every edit tool fixes a file the same way (`callKeys`): they are one tool here.
	const family = (entry: ToolEntry) =>
		TURN_EDIT_TOOLS.includes(entry.toolName) && !xdevWriteTarget(entry.args) ? "edit" : entry.toolName;
	const tools = new Set(entries.slice(first).flatMap(([, entry]) => (failure(entry) ? [family(entry)] : [])));
	return entries.slice(first).flatMap(([toolCallId, entry]) => {
		if (!tools.has(family(entry)) || !settled(entry)) return [];
		const failed = entry.status === "error" || entry.isError;
		if (failed && !failure(entry)) return [];
		// What the failed call answered says why it failed: the verdict's cause, never an empty "Error".
		const text = failed ? resultText(entry.result).trim() : "";
		return [
			{
				toolCallId,
				toolName: entry.toolName,
				args: entry.args,
				startTime: entry.startTime,
				...(entry.endTime !== null ? { endTime: entry.endTime } : {}),
				outcome: failed ? ("failed" as const) : ("passed" as const),
				...(text ? { text } : {}),
			},
		];
	});
}

/**
 * A turn's main-agent calls as each of its cards' verdicts reads them (`TurnScope`): its `entries` in order, the
 * `commands` its ledger read of them (`workOutcomes`), and how the turn stands. Every success fixes a failure that ended
 * before it, the last call that went anywhere (a stopped one included) is the turn's last step, and each check kind's
 * last run is the one that can still say it failed.
 */
export function turnScope(
	entries: readonly (readonly [string, ToolEntry])[],
	commands: readonly CommandCall[],
	end: Pick<WorkTurn, "running" | "failedEnd" | "answer"> & Partial<Pick<WorkTurn, "stops">>,
): TurnScope {
	const fixes: OperationCall[] = [];
	const lastRuns = new Map<CheckKind, number>();
	for (const command of commands) {
		if (command.agentName !== undefined) continue;
		if (command.status === "passed") fixes.push(commandOperation(command));
		const start = command.startTime ?? Number.NEGATIVE_INFINITY;
		for (const kind of runKinds(command)) lastRuns.set(kind, Math.max(lastRuns.get(kind) ?? start, start));
	}
	let lastStep: string | undefined;
	let lastStart = Number.NEGATIVE_INFINITY;
	for (const [key, entry] of entries) {
		if (entry.status === "pending" || entry.status === "running" || isSkippedWork(entry)) continue;
		if (entry.startTime >= lastStart) {
			lastStart = entry.startTime;
			lastStep = key;
		}
		if (entry.toolName !== "bash" && entry.status === "done" && !entry.isError && decides(entry))
			fixes.push({
				toolName: entry.toolName,
				args: entry.args,
				outcome: "passed",
				startTime: entry.startTime,
				...(entry.endTime !== null ? { endTime: entry.endTime } : {}),
			});
	}
	return {
		running: end.running,
		failedEnd: end.failedEnd,
		fixes,
		lastRuns,
		...(lastStep !== undefined && !end.answer && !end.stops?.has(lastStep) ? { lastStep } : {}),
	};
}

/** A call in one line for Copy summary: the command as typed, the files an edit touched, the device written. */
export function operationLabel(call: OperationCall, cwd: string): string {
	if (typeof call.args.command === "string") {
		const command = call.args.command.trim().replace(/\s+/g, " ");
		return command.length > 80 ? `${command.slice(0, 79)}…` : command;
	}
	const device = call.toolName === "write" ? xdevWriteTarget(call.args) : null;
	if (device) return `xd://${device}`;
	const titledPath = acpFileTitlePath(call.toolName, cwd);
	if (titledPath) return `File ${titledPath}`;
	const paths = editArgumentPaths(call.args).map(path => projectPath(path, cwd));
	return paths.length ? `${call.toolName} ${paths.join(", ")}` : call.toolName;
}

export interface WorkSummaryInput {
	/** The head as shown: its time and facts. */
	head: string;
	cause?: string;
	files: readonly { path: string; added?: number; removed?: number; deleted?: boolean }[];
	/** Each check as the head words it ("128 tests passed", "type check failed"). */
	checks: readonly { passed: boolean; label: string }[];
	/** Each failed call a later run of the same call fixed (`operationLabel`). */
	recovered: readonly string[];
	/** Each failed call nothing fixed that the work went on past or still runs past (`WorkVerdict.passedOver`). */
	passedOver: readonly string[];
	previewUrl?: string;
	/** Already in the UI's language. */
	labels: {
		cause: string;
		changed: string;
		checks: string;
		recovered: string;
		passedOver: string;
		preview: string;
		deleted: string;
	};
}

/** The card as plain text a person can paste into a message or a ticket. */
export function workSummaryText(input: WorkSummaryInput): string {
	const blocks = [input.head];
	if (input.cause) blocks.push(`${input.labels.cause}: ${input.cause}`);
	if (input.files.length) {
		const lines = input.files.map(file =>
			file.deleted
				? `- ${file.path} (${input.labels.deleted})`
				: file.added !== undefined
					? `- ${file.path} +${file.added} -${file.removed ?? 0}`
					: `- ${file.path}`,
		);
		blocks.push([input.labels.changed, ...lines].join("\n"));
	}
	if (input.checks.length) {
		blocks.push(
			[input.labels.checks, ...input.checks.map(check => `- ${check.passed ? "✓" : "✕"} ${check.label}`)].join("\n"),
		);
	}
	if (input.recovered.length) {
		blocks.push([input.labels.recovered, ...input.recovered.map(label => `- ✕ → ✓ ${label}`)].join("\n"));
	}
	if (input.passedOver.length) {
		blocks.push([input.labels.passedOver, ...input.passedOver.map(label => `- ✕ ${label}`)].join("\n"));
	}
	if (input.previewUrl) blocks.push(`${input.labels.preview}: ${input.previewUrl}`);
	return blocks.join("\n\n");
}
