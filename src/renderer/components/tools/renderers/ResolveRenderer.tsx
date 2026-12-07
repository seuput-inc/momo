import { Ban, Check, X } from "lucide-react";
import { resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import type { ToolRendererProps } from "../ToolCard";
import { ToolPreBox, ToolSurface } from "./ToolTextPreview";
import {
	asNumber,
	asRecord,
	asString,
	asTrimmedString,
	effectiveResult,
	firstNonEmpty,
	ToolHeader,
} from "./tool-frame";

/**
 * xd://resolve + xd://reject (resolution device): outcome of applying or discarding a staged proposal.
 */

/** Affected-op count hidden in a source tool's details (ast_edit ops, …). */
function affectedOpCount(sourceResultDetails: unknown): number | undefined {
	const record = asRecord(sourceResultDetails);
	if (!record) return undefined;
	for (const key of ["ops", "operations", "edits", "changes"]) {
		if (Array.isArray(record[key])) return record[key].length;
	}
	for (const key of ["opsCount", "opCount", "appliedOps"]) {
		const value = asNumber(record[key]);
		if (value !== undefined) return value;
	}
	return undefined;
}

const MAX_LISTED_FILES = 6;

/** File list hidden in a source tool's details, as displayable paths. */
function affectedFiles(sourceResultDetails: unknown): string[] {
	const record = asRecord(sourceResultDetails);
	if (!record) return [];
	for (const key of ["files", "paths", "affectedFiles", "modifiedFiles"]) {
		const value = record[key];
		if (!Array.isArray(value)) continue;
		const paths = value
			.map(entry => (typeof entry === "string" ? entry : (firstNonEmpty(asRecord(entry), "path", "file") ?? "")))
			.filter(Boolean);
		if (paths.length > 0) return paths;
	}
	return [];
}

export function ResolveRenderer(props: ToolRendererProps & { operation?: "resolve" | "reject" }) {
	const { args, result, isError, isPartial, operation } = props;
	const t = useT();
	const details = resultDetails(effectiveResult(props));
	const action =
		details?.action === "discard" || args.action === "discard"
			? "discard"
			: operation === "reject"
				? "discard"
				: "apply";
	const reason = asTrimmedString(details?.reason) ?? asTrimmedString(args.reason) ?? "";
	const label = asString(details?.label) ?? "";
	const separatorIndex = label.indexOf(": ");
	const source =
		asString(details?.sourceToolName) || (separatorIndex > 0 ? label.slice(0, separatorIndex).trim() : "");
	const summary = separatorIndex > 0 ? label.slice(separatorIndex + 2).trim() : label;
	const ops = affectedOpCount(details?.sourceResultDetails);
	const files = affectedFiles(details?.sourceResultDetails);

	const verb = isPartial
		? t(action === "apply" ? "tools.resolve.resolving" : "tools.resolve.rejecting")
		: isError
			? t("tools.resolve.failed")
			: t(action === "apply" ? "tools.resolve.applied" : "tools.resolve.discarded");
	const tone = isPartial ? "accent" : isError ? "danger" : action === "apply" ? "success" : "warning";
	const Icon = isPartial ? Check : isError ? X : action === "apply" ? Check : Ban;
	const fallback = details == null ? resultText(result).trim() : "";

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader className="font-sans">
				<Icon className="size-(--sc-icon-sm) shrink-0" style={{ color: `var(--sc-${tone})` }} />
				<span className="font-semibold" style={{ color: `var(--sc-${tone})` }}>
					{verb}
				</span>
				{summary ? (
					<span className="min-w-0 flex-1 truncate text-(--sc-text)">{summary}</span>
				) : (
					<span className="flex-1" />
				)}
				{source && (
					<span className="shrink-0 rounded bg-(--sc-selected) px-1 py-px font-mono text-omp-xxs text-(--sc-text-muted)">
						{source}
					</span>
				)}
				{ops != null && (
					<span className="shrink-0 rounded bg-(--sc-selected) px-1 py-px font-mono text-omp-xxs tabular-nums text-(--sc-text-muted)">
						{t("tools.resolve.ops", { count: ops })}
					</span>
				)}
			</ToolHeader>
			{reason && <div className="text-omp-sm italic leading-[1.45] text-(--sc-text-muted)">{reason}</div>}
			{files.length > 0 && (
				<ToolSurface className="py-1.5 leading-[1.5] text-(--sc-tool-output)">
					{files.slice(0, MAX_LISTED_FILES).map(file => (
						<div key={file} className="truncate">
							{file}
						</div>
					))}
					{files.length > MAX_LISTED_FILES && (
						<div className="text-(--sc-text-subtle)">
							{t("tools.resolve.more", { count: files.length - MAX_LISTED_FILES })}
						</div>
					)}
				</ToolSurface>
			)}
			{!reason && fallback && <ToolPreBox className="max-h-40 overflow-auto" text={fallback} />}
		</div>
	);
}
