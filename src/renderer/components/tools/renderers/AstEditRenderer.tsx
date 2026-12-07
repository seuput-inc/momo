import { FileCode2 } from "lucide-react";
import type { ReactNode } from "react";
import { cx, oneLine, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { Badge } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { ToolSurface, ToolTextPreview } from "./ToolTextPreview";
import { asNumber, asRecords, asString, asStringArray, effectiveResult, ToolHeader, ToolMutedNote } from "./tool-frame";

/**
 * ast_edit: staged AST rewrite preview. Reads the structured details envelope
 * (AstEditToolDetails): replacement/file counts, searched count, scope, limit
 * flag, parse errors, and the pre-formatted `displayContent` change tree.
 * The change tree is rendered as per-file groups of styled +/- lines, mirroring
 * the TUI renderer (packages/coding-agent/src/tools/ast-edit.ts). A `proposed`
 * badge marks the staged (not-yet-applied) state; xd://resolve applies it.
 */

type ChangeRow =
	| { type: "header"; text: string; depth: number }
	| { type: "add" | "remove"; lineNo: string; content: string }
	| { type: "context"; content: string };

interface ChangeGroup {
	rows: ChangeRow[];
}

const HEADER_RE = /^(#+)\s+(.*)$/;
/** displayContent lines: `-315│code` / `+315│code` (formatCodeFrameLine). */
const DISPLAY_LINE_RE = /^\s*([+-])(\d+)│(.*)$/;
/** Model-text fallback lines: `-315:code` (hash mode) or `-315:10 code`. */
const MODEL_LINE_RE = /^([+-])(\d+)(?::\d+)?[: ](.*)$/;
/** Non-change groups the tool appends to the plain-text result; the renderer
 * surfaces them from structured details instead (mirrors the TUI filters). */
const SKIP_GROUP_PREFIXES = ["Staged as a proposal", "Limit reached", "Safety cap reached", "Parse issues"];

/** Split the result text into blank-line-separated groups, then parse each
 * group into header / + / - / context rows. Shared with the collapsed row's diff stat. */
export function parseChangeGroups(text: string): ChangeGroup[] {
	if (!text.trim()) return [];
	const rawGroups: string[][] = [];
	let current: string[] = [];
	for (const line of text.split("\n")) {
		if (line.trim() === "") {
			if (current.length > 0) {
				rawGroups.push(current);
				current = [];
			}
			continue;
		}
		current.push(line);
	}
	if (current.length > 0) rawGroups.push(current);

	const groups: ChangeGroup[] = [];
	for (const raw of rawGroups) {
		const first = raw[0]!;
		if (SKIP_GROUP_PREFIXES.some(prefix => first.startsWith(prefix))) continue;
		const rows: ChangeRow[] = [];
		for (const line of raw) {
			const header = HEADER_RE.exec(line);
			if (header) {
				rows.push({ type: "header", text: header[2]!.trimEnd(), depth: header[1]!.length });
				continue;
			}
			const display = DISPLAY_LINE_RE.exec(line);
			if (display) {
				rows.push({ type: display[1] === "+" ? "add" : "remove", lineNo: display[2]!, content: display[3]! });
				continue;
			}
			const model = MODEL_LINE_RE.exec(line);
			if (model) {
				rows.push({ type: model[1] === "+" ? "add" : "remove", lineNo: model[2]!, content: model[3]! });
				continue;
			}
			rows.push({ type: "context", content: line });
		}
		groups.push({ rows });
	}
	return groups;
}

/** Shared scope/searched/limit badge strip for ast-edit and ast-grep. */
export function AstMetaBadges({
	children,
	scope,
	filesSearched,
	limitReached,
}: {
	children: ReactNode;
	scope?: string;
	filesSearched: number;
	limitReached: boolean;
}) {
	const t = useT();
	return (
		<div className="flex flex-wrap items-center gap-1">
			{children}
			{scope && (
				<span title={scope} className="min-w-0">
					<Badge className="max-w-64 truncate">{t("tools.astedit.scope", { path: scope })}</Badge>
				</span>
			)}
			{filesSearched > 0 && <Badge>{t("tools.astedit.searched", { count: filesSearched })}</Badge>}
			{limitReached && <Badge variant="warning">{t("tools.astedit.limitChip")}</Badge>}
		</div>
	);
}

/** ast-grep/ast-edit `parseErrors` (capped at stock's PARSE_ERRORS_LIMIT, `parseErrorsTotal` before the cap). */
export function ParseIssues({ details }: { details: Record<string, unknown> | undefined }) {
	const t = useT();
	const parseErrors = asStringArray(details?.parseErrors);
	if (parseErrors.length === 0) return null;
	const parseErrorsTotal = asNumber(details?.parseErrorsTotal) ?? parseErrors.length;
	return (
		<ToolSurface className="py-1.5 leading-[1.45]">
			<div className="text-(--sc-warning)">
				{parseErrorsTotal > parseErrors.length
					? t("tools.astedit.parseIssuesCapped", { shown: parseErrors.length, total: parseErrorsTotal })
					: t("tools.astedit.parseIssues", { count: parseErrors.length })}
			</div>
			{parseErrors.map((err, i) => (
				<div key={i} className="whitespace-pre-wrap text-(--sc-warning)">
					- {err}
				</div>
			))}
			{parseErrorsTotal > parseErrors.length && (
				<div className="text-(--sc-text-subtle)">
					{t("tools.astedit.parseMore", { count: parseErrorsTotal - parseErrors.length })}
				</div>
			)}
		</ToolSurface>
	);
}

export function AstEditRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial } = props;
	const t = useT();
	const ops = asRecords(args.ops);
	const fullPattern = ops.length === 1 ? (asString(ops[0]?.pat) ?? "") : "";
	const pattern = oneLine(fullPattern);
	const argPaths = asStringArray(args.paths);

	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const text = resultText(effective);

	const totalReplacements = asNumber(details?.totalReplacements) ?? 0;
	const filesTouched = asNumber(details?.filesTouched) ?? 0;
	const filesSearched = asNumber(details?.filesSearched) ?? 0;
	const limitReached = details?.limitReached === true;
	const staged = details?.applied === false;
	const scope = asString(details?.scopePath) || argPaths.join(", ");
	const parseErrorCount = Array.isArray(details?.parseErrors) ? details.parseErrors.length : 0;
	const displayContent = asString(details?.displayContent) ?? "";

	const settled = details != null && !isPartial && !isError;
	const zeroResult = details != null && totalReplacements === 0;
	const groups = isError || zeroResult ? [] : parseChangeGroups(displayContent || text);

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<FileCode2 className="size-(--sc-icon-sm) shrink-0 text-(--sc-md-code)" />
				<span className="min-w-0 flex-1 truncate text-(--sc-text)" title={fullPattern || undefined}>
					{pattern || t("tools.astedit.fallback")}
				</span>
				{ops.length > 1 && <Badge>{t("tools.astedit.rewrites", { count: ops.length })}</Badge>}
				{staged && !isPartial && !isError && totalReplacements > 0 && (
					<Badge variant="warning">{t("tools.astedit.proposed")}</Badge>
				)}
			</ToolHeader>

			{settled && (
				<AstMetaBadges filesSearched={filesSearched} limitReached={limitReached} scope={scope}>
					<Badge>{t("tools.astedit.replacements", { count: totalReplacements })}</Badge>
					{totalReplacements > 0 && <Badge>{t("tools.astedit.files", { count: filesTouched })}</Badge>}
				</AstMetaBadges>
			)}

			{groups.length > 0 && (
				<div className="flex max-h-72 flex-col gap-1.5 overflow-y-auto">
					{groups.map((group, gi) => (
						<ToolSurface className="px-0 leading-[1.45]" key={gi}>
							{group.rows.map((row, ri) => {
								if (row.type === "header") {
									return (
										<div
											key={ri}
											className={cx(
												"truncate px-2",
												row.text.endsWith("/") || row.depth === 1
													? "text-(--sc-accent)"
													: "text-(--sc-text-subtle)",
											)}
										>
											{row.text}
										</div>
									);
								}
								if (row.type === "context") {
									return (
										<div key={ri} className="whitespace-pre-wrap px-2 text-(--sc-tool-output)">
											{row.content}
										</div>
									);
								}
								const added = row.type === "add";
								return (
									<div
										key={ri}
										className={cx(
											"flex gap-2 px-2",
											added
												? "bg-(--sc-diff-added)/10 text-(--sc-diff-added)"
												: "bg-(--sc-diff-removed)/10 text-(--sc-diff-removed)",
										)}
									>
										<span className="w-8 shrink-0 select-none text-right tabular-nums opacity-60">
											{row.lineNo}
										</span>
										<span className="shrink-0 select-none opacity-60">{added ? "+" : "-"}</span>
										<span className="min-w-0 flex-1 whitespace-pre-wrap">{row.content}</span>
									</div>
								);
							})}
						</ToolSurface>
					))}
				</div>
			)}

			{limitReached && !isPartial && !isError && (
				<div className="text-omp-sm text-(--sc-warning)">{t("tools.astedit.limitReached")}</div>
			)}

			{!isPartial && !isError && <ParseIssues details={details} />}

			{isPartial && <ToolMutedNote>{t("tools.astedit.editing")}</ToolMutedNote>}
			{isError && <ToolTextPreview text={text || t("tools.astedit.failed")} isError />}
			{settled && zeroResult && parseErrorCount === 0 && (
				<ToolMutedNote>{t("tools.astedit.noReplacements")}</ToolMutedNote>
			)}
		</div>
	);
}
