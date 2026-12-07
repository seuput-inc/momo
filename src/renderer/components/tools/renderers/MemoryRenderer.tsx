import { Brain } from "lucide-react";
import { resultDetails, resultText } from "../../../lib/format";
import { useT } from "../../../lib/i18n";
import type { ToolRendererProps } from "../ToolCard";
import { ToolSurface, ToolTextPreview } from "./ToolTextPreview";
import {
	asNumber,
	asRecord,
	asString,
	asTrimmedString,
	effectiveResult,
	mapDefined,
	ToolHeader,
	ToolMutedNote,
} from "./tool-frame";

/**
 * Memory tools wire shape (retain / recall / reflect — packages/coding-agent/src/tools/memory-render.ts).
 */

const MAX_BULLETS = 12;

function retainContents(args: Record<string, unknown>): string[] {
	return mapDefined(args.items, item => asTrimmedString(asRecord(item)?.content));
}

/** Memory: operation header + retain bullets / recall matches / reflect answer. */
export function MemoryRenderer(props: ToolRendererProps & { operation?: "retain" | "recall" | "reflect" }) {
	const { args, isError, isPartial, operation } = props;
	const t = useT();
	const effective = effectiveResult(props);
	const details = resultDetails(effective);
	const text = resultText(effective).trim();
	const query = asString(args.query) ?? "";
	const bullets = retainContents(args);

	const foundMatch = text.match(/^Found (\d+) relevant/);
	const isRetain = bullets.length > 0;
	const isRecall = !isRetain && (foundMatch != null || text.startsWith("No relevant memories"));
	const inferred = isRetain ? "retain" : isRecall ? "recall" : query ? "reflect" : "memory";
	const operationLabel = t(`tools.memory.operation.${operation ?? inferred}`);
	const count = asNumber(details?.count);
	const recallBody = isRecall && foundMatch ? text.replace(/^[^\n]*\n+/, "").trim() : "";

	return (
		<div className="flex flex-col gap-1.5">
			<ToolHeader>
				<Brain className="size-(--sc-icon-sm) shrink-0 text-(--sc-custom-msg-label)" />
				<span className="shrink-0 text-(--sc-text)">{operationLabel}</span>
				{query && <span className="min-w-0 flex-1 truncate text-(--sc-text-subtle)">{query}</span>}
				{isRecall && (
					<span className="ml-auto shrink-0 text-omp-xs text-(--sc-text-subtle)">
						{foundMatch ? t("tools.memory.found", { count: foundMatch[1] }) : t("tools.memory.noMatches")}
					</span>
				)}
				{isRetain && count != null && (
					<span className="ml-auto shrink-0 text-omp-xs text-(--sc-text-subtle)">
						{t("tools.memory.count", { count })}
					</span>
				)}
			</ToolHeader>

			{isRetain && (
				<ToolSurface className="font-sans leading-[1.6]">
					{bullets.slice(0, MAX_BULLETS).map((content, i) => (
						<div key={i} className="flex gap-1.5">
							<span className="shrink-0 text-(--sc-text-subtle)">•</span>
							<span className="min-w-0 flex-1 truncate text-(--sc-tool-output)" title={content}>
								{content}
							</span>
						</div>
					))}
					{bullets.length > MAX_BULLETS && (
						<div className="text-omp-xs text-(--sc-text-subtle)">
							{t("tools.memory.more", { count: bullets.length - MAX_BULLETS })}
						</div>
					)}
					{text && <div className="mt-0.5 text-omp-xs text-(--sc-text-subtle)">{text.replace(/\.$/, "")}</div>}
				</ToolSurface>
			)}

			{!isRetain && (recallBody || text) ? (
				<ToolTextPreview text={recallBody || text} isError={isError} scrollClass="max-h-48 overflow-auto" />
			) : null}

			{!isRetain && !recallBody && !text && (
				<ToolMutedNote>{isPartial ? t("tools.memory.processing") : t("tools.memory.done")}</ToolMutedNote>
			)}
		</div>
	);
}
