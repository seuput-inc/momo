import { Bug } from "lucide-react";
import { useState } from "react";
import { resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { DisclosureButton } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolSurface, ToolTextPreview } from "./ToolTextPreview";
import {
	asArray,
	asBoolean,
	asNumber,
	asRecord,
	asString,
	effectiveResult,
	firstNonEmpty,
	ToolColorDot,
	ToolHeader,
} from "./tool-frame";

/**
 * Debug wire shape: `{ content: [{ type: "text", text }], details }` where
 * `details` is `DebugToolDetails` (packages/coding-agent/src/tools/debug.ts).
 */

interface StackFrame {
	name: string;
	file?: string;
	line?: number;
}

interface VariableRow {
	name: string;
	value: string;
	type?: string;
}

interface BreakpointRow {
	line?: number;
	verified?: boolean;
	condition?: string;
	message?: string;
}

function extractFrames(details: Record<string, unknown> | undefined): StackFrame[] {
	const out: StackFrame[] = [];
	for (const f of asArray(details?.stackFrames)) {
		const fr = asRecord(f);
		if (!fr) {
			if (typeof f === "string") out.push({ name: f });
		} else {
			const source = asRecord(fr.source);
			out.push({
				name: firstNonEmpty(fr, "name", "function") ?? "??",
				file: firstNonEmpty(source, "path", "name") ?? asString(fr.file),
				line: asNumber(fr.line),
			});
		}
		if (out.length >= 50) break;
	}
	return out;
}

function extractVariables(details: Record<string, unknown> | undefined): VariableRow[] {
	const out: VariableRow[] = [];
	for (const v of asArray(details?.variables)) {
		const vr = asRecord(v);
		const name = asString(vr?.name);
		if (!vr || name === undefined) continue;
		out.push({
			name,
			value: asString(vr.value) ?? JSON.stringify(vr.value ?? ""),
			type: asString(vr.type),
		});
		if (out.length >= 100) break;
	}
	return out;
}

function extractBreakpoints(details: Record<string, unknown> | undefined): BreakpointRow[] {
	const out: BreakpointRow[] = [];
	for (const b of asArray(details?.breakpoints)) {
		const br = asRecord(b);
		if (!br) continue;
		out.push({
			line: asNumber(br.line),
			verified: asBoolean(br.verified),
			condition: asString(br.condition),
			message: asString(br.message),
		});
		if (out.length >= 50) break;
	}
	return out;
}

const SNAPSHOT_FIELDS: ReadonlyArray<[string, string]> = [
	["id", "Session "],
	["adapter", "Adapter: "],
	["status", "Status: "],
	["cwd", "CWD: "],
	["program", "Program: "],
	["stopReason", "Stop reason: "],
	["frameName", "Frame: "],
];

/** Session snapshot lines, mirroring formatSessionSnapshot in debug.ts. */
function snapshotLines(snapshot: Record<string, unknown>): string[] {
	const lines: string[] = [];
	for (const [key, prefix] of SNAPSHOT_FIELDS) {
		const value = asString(snapshot[key]);
		if (value !== undefined) lines.push(`${prefix}${value}`);
	}
	const sourcePath = asString(asRecord(snapshot.source)?.path);
	const line = asNumber(snapshot.line);
	if (sourcePath !== undefined && line !== undefined) {
		const col = asNumber(snapshot.column);
		lines.push(`Location: ${sourcePath}:${line}${col !== undefined ? `:${col}` : ""}`);
	}
	const exitCode = asNumber(snapshot.exitCode);
	if (exitCode !== undefined) lines.push(`Exit code: ${exitCode}`);
	return lines;
}

const SNAPSHOT_ACTIONS = new Set(["launch", "attach", "restart", "pause", "continue", "disconnect", "terminate"]);

/** Debug adapter: action badge, session snapshot, stack frames, variables. */
export function DebugRenderer(props: ToolRendererProps) {
	const { args, isError } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const action = (asString(args.action) ?? asString(details?.action) ?? "debug").replaceAll("_", " ");
	const program = asString(args.program);
	const snapshot = asRecord(details?.snapshot);
	const frames = extractFrames(details);
	const variables = extractVariables(details);
	const breakpoints = extractBreakpoints(details);
	const evaluation = asRecord(details?.evaluation);
	const evalResult = asString(evaluation?.result);
	const evalType = asString(evaluation?.type);
	const output = asString(details?.output) ?? "";
	const text = resultText(effective);
	const [varsOpen, setVarsOpen] = useState(true);
	const hasStructured =
		(snapshot != null && SNAPSHOT_ACTIONS.has(action)) ||
		frames.length > 0 ||
		variables.length > 0 ||
		breakpoints.length > 0 ||
		evaluation != null;

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Bug className="size-(--sc-icon-sm) shrink-0 text-(--sc-warning)" />
				<span className="font-semibold text-(--sc-text)">{action}</span>
				{program && <span className="min-w-0 flex-1 truncate text-(--sc-text-subtle)">{program}</span>}
			</ToolHeader>

			{snapshot && (
				<ToolSurface className="leading-[1.6]">
					{snapshotLines(snapshot).map(line => (
						<div key={line} className="truncate text-(--sc-tool-output)" title={line}>
							{line}
						</div>
					))}
				</ToolSurface>
			)}

			{frames.length > 0 && (
				<ToolSurface className="max-h-48 overflow-auto leading-[1.6]">
					{frames.map((f, i) => (
						<div key={i} className="flex gap-2 transition-colors hover:bg-(--sc-selected)/50">
							<span className="w-5 shrink-0 text-right tabular-nums text-(--sc-text-subtle)">{i}</span>
							<span className="min-w-0 flex-1 truncate text-(--sc-syntax-function)">{f.name}</span>
							{f.file && (
								<span className="shrink-0 truncate text-(--sc-status-path)">
									{f.file}
									{f.line != null ? `:${f.line}` : ""}
								</span>
							)}
						</div>
					))}
				</ToolSurface>
			)}

			{evalResult !== undefined && (
				<ToolSurface className="flex gap-2 leading-[1.6]">
					<span className="min-w-0 flex-1 truncate text-(--sc-tool-output)" title={evalResult}>
						= {evalResult}
					</span>
					{evalType && <span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">{evalType}</span>}
				</ToolSurface>
			)}

			{variables.length > 0 && (
				<div>
					<DisclosureButton
						chevronClassName="size-(--sc-icon-sm)"
						className="gap-1 text-omp-xs font-semibold uppercase tracking-wider text-(--sc-text-subtle) transition-colors hover:text-(--sc-text)"
						onToggle={() => setVarsOpen(v => !v)}
						open={varsOpen}
					>
						{t("tools.debug.variables")}
					</DisclosureButton>
					{varsOpen && (
						<ToolSurface className="mt-0.5 max-h-40 overflow-auto leading-[1.6]">
							{variables.map(row => (
								<div key={row.name} className="flex gap-2">
									<span className="shrink-0 text-(--sc-syntax-variable)">{row.name}</span>
									<span className="min-w-0 flex-1 truncate text-(--sc-text-muted)" title={row.value}>
										{row.value}
									</span>
									{row.type && (
										<span className="shrink-0 text-omp-xs text-(--sc-text-subtle)">{row.type}</span>
									)}
								</div>
							))}
						</ToolSurface>
					)}
				</div>
			)}

			{breakpoints.length > 0 && (
				<ToolSurface className="max-h-32 overflow-auto leading-[1.6]">
					{breakpoints.map((bp, i) => (
						<div key={i} className="flex gap-2">
							<ToolColorDot className="mt-1.5" color={bp.verified ? "var(--sc-success)" : "var(--sc-warning)"} />
							<span className="text-(--sc-text)">{t("tools.debug.line", { line: bp.line ?? "?" })}</span>
							<span className="text-(--sc-text-subtle)">
								{bp.verified ? t("tools.debug.verified") : t("tools.debug.pending")}
							</span>
							{bp.condition && (
								<span className="truncate text-(--sc-text-muted)">
									{t("tools.debug.condition", { condition: bp.condition })}
								</span>
							)}
						</div>
					))}
				</ToolSurface>
			)}

			{output && <ToolTextPreview text={output} />}

			{!hasStructured && !output && text && <ToolTextPreview text={text} isError={isError} />}
		</div>
	);
}
