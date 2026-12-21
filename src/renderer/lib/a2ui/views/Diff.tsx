import { createPatch, OMIT_HEADERS } from "diff";
import { useMemo } from "react";
import { Card } from "../../../components/common";
import { editRecordDiff } from "../../../components/tools/edit-args";
import { DiffView } from "../../diff";
import { useT } from "../../i18n";
import { PREVIEW_SCROLL_LG } from "../../preview";
import { readText, type ViewProps } from "./props";

function compare(before: string, after: string): string {
	if (before === after) return "";
	// Snippets normally omit both final newlines. Avoid two EOF notices in a one-line edit.
	const snippets = !before.endsWith("\n") && !after.endsWith("\n");
	const lines = (text: string) => (snippets && text ? `${text}\n` : text);
	// Bound the line search for unrelated inputs. Fall back to the edit tool's whole replacement.
	const patch = createPatch("", lines(before), lines(after), undefined, undefined, {
		headerOptions: OMIT_HEADERS,
		maxEditLength: 512,
	});
	if (patch !== undefined) return patch;
	// Start a hunk so a removed SQL comment ("--- ...") isn't read as a file header.
	const range = (text: string) => (text ? `1,${text.split("\n").length}` : "0,0");
	const replacement = editRecordDiff({ old_text: before, new_text: after });
	return `@@ -${range(before)} +${range(after)} @@\n${replacement}`;
}

export default function Comparison({ props }: Pick<ViewProps, "props">) {
	const t = useT();
	const path = readText(props.path);
	const before = readText(props.before);
	const after = readText(props.after);
	const patch = readText(props.patch ?? props.diff);
	const diff = useMemo(() => patch || compare(before, after), [patch, before, after]);
	return (
		<Card className="min-w-0 overflow-hidden" padding="none" data-a2ui-diff>
			{path && (
				<div className="border-b border-(--sc-line) px-3 py-2 font-mono text-sc-xs [overflow-wrap:anywhere]">
					{path}
				</div>
			)}
			{diff ? (
				<DiffView
					className={PREVIEW_SCROLL_LG}
					diff={diff}
					filePath={path}
					language={readText(props.language)}
					unifiedOnly
					variant="chat"
				/>
			) : (
				<div className="px-3 py-2 text-sc-sm text-(--sc-text-muted)">{t("tools.edit.noChanges")}</div>
			)}
		</Card>
	);
}
