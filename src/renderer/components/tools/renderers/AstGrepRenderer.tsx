import { Braces } from "lucide-react";
import { oneLine, resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import { PREVIEW_SCROLL_MD } from "../../../lib/preview";
import { Badge } from "../../common";
import type { ToolRendererProps } from "../ToolCard";
import { AstMetaBadges, ParseIssues } from "./AstEditRenderer";
import { countMatches, GroupedMatchList, parseDisplayGroups } from "./GrepRenderer";
import { ToolTextPreview } from "./ToolTextPreview";
import { asNumber, asString, effectiveResult, firstNonEmpty, ToolHeader, ToolMutedNote } from "./tool-frame";

/**
 * AST grep, after stock pi-coding-agent `ui/tools/ast-grep.tsx`.
 */
export function AstGrepRenderer(props: ToolRendererProps) {
	const { args, isError, isPartial } = props;
	const t = useT();
	const pattern = firstNonEmpty(args, "pattern", "pat") ?? "";
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const text = resultText(effective);
	const groups =
		isError || details == null ? [] : parseDisplayGroups(asString(details.displayContent) ?? text, undefined);
	const matchCount = asNumber(details?.matchCount) ?? countMatches(groups);
	const fileCount = asNumber(details?.fileCount) ?? groups.length;
	const filesSearched = asNumber(details?.filesSearched) ?? 0;
	const limitReached = details?.limitReached === true;
	const scope = asString(details?.scopePath);
	const hasParseErrors = Array.isArray(details?.parseErrors) && details.parseErrors.length > 0;
	const settled = details != null && !isPartial && !isError;
	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Braces className="size-(--sc-icon-sm) shrink-0 text-(--sc-md-code)" />
				<span className="min-w-0 flex-1 truncate text-(--sc-text)" title={pattern || undefined}>
					{oneLine(pattern) || t("tools.astgrep.fallback")}
				</span>
			</ToolHeader>
			{settled && (
				<AstMetaBadges filesSearched={filesSearched} limitReached={limitReached} scope={scope}>
					<Badge>{t("tools.grep.matches", { count: matchCount, plural: matchCount === 1 ? "" : "es" })}</Badge>
					<Badge>{t("tools.grep.files", { count: fileCount })}</Badge>
				</AstMetaBadges>
			)}
			{settled && matchCount > 0 && <GroupedMatchList groups={groups} matchCount={matchCount} />}
			{settled && limitReached && (
				<div className="text-omp-sm text-(--sc-warning)">{t("tools.astgrep.limitReached")}</div>
			)}
			{settled && matchCount === 0 && <ToolMutedNote>{t("tools.astgrep.noMatches")}</ToolMutedNote>}
			{settled && matchCount === 0 && hasParseErrors && (
				<div className="text-omp-sm text-(--sc-warning)">{t("tools.astgrep.misScoped")}</div>
			)}
			{settled && <ParseIssues details={details} />}
			{isPartial && <ToolMutedNote>{t("tools.astgrep.matching")}</ToolMutedNote>}
			{!isPartial && (isError || details == null) && (
				<ToolTextPreview
					isError={isError}
					scrollClass={PREVIEW_SCROLL_MD}
					text={text || t("tools.astgrep.noMatches")}
				/>
			)}
		</div>
	);
}
